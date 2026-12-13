// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io;
use std::sync::Arc;
use std::time::Duration;

use plist::{Dictionary, Value};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, aws_lc_rs};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_rustls::TlsConnector;

use crate::pair_record::PairRecord;

const LABEL: &str = "livi-helperd";
const HOST_NAME: &str = "LIVI";
const DIALOG_OPEN: &str = "PairingDialogResponsePending";
const DIALOG_POLL: Duration = Duration::from_secs(1);

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}
pub type Socket = Box<dyn Stream>;

#[derive(Debug, thiserror::Error)]
pub enum Fault {
    #[error("connection: {0}")]
    Io(#[from] io::Error),
    #[error("plist: {0}")]
    Plist(#[from] plist::Error),
    #[error("tls: {0}")]
    Tls(#[from] rustls::Error),
    #[error("certificate: {0}")]
    Certificate(#[from] rcgen::Error),
    #[error("pair record: {0}")]
    Record(String),
    #[error("{0}")]
    Refused(String),
    #[error("{0} missing")]
    Missing(&'static str),
}

#[derive(Debug)]
struct AcceptAny(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

pub async fn tls(socket: Socket, record: &PairRecord) -> Result<Socket, Fault> {
    let provider = aws_lc_rs::default_provider();
    let verifier = AcceptAny(provider.signature_verification_algorithms);
    let (cert, key) = record.identity()?;
    let config = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_auth_cert(vec![cert], key)?;
    let name = ServerName::try_from("Device").expect("a valid name");
    let stream = TlsConnector::from(Arc::new(config))
        .connect(name, socket)
        .await?;
    Ok(Box::new(stream))
}

pub struct Lockdown(Socket);

impl Lockdown {
    pub fn new(socket: Socket) -> Self {
        Self(socket)
    }

    async fn ask<const N: usize>(
        &mut self,
        request: &str,
        fields: [(&str, Value); N],
    ) -> Result<Dictionary, Fault> {
        let mut message = Dictionary::new();
        message.insert("Label".into(), LABEL.into());
        message.insert("Request".into(), request.into());
        for (name, value) in fields {
            message.insert(name.into(), value);
        }
        let mut xml = Vec::new();
        plist::to_writer_xml(&mut xml, &message)?;
        self.0.write_u32(xml.len() as u32).await?;
        self.0.write_all(&xml).await?;
        self.0.flush().await?;

        let mut reply = vec![0; self.0.read_u32().await? as usize];
        self.0.read_exact(&mut reply).await?;
        let reply: Dictionary = plist::from_bytes(&reply)?;
        match reply.get("Error") {
            None => Ok(reply),
            Some(Value::String(e)) => Err(Fault::Refused(e.clone())),
            Some(e) => Err(Fault::Refused(format!("{e:?}"))),
        }
    }

    pub async fn value(&mut self, key: &'static str) -> Result<Value, Fault> {
        self.ask("GetValue", [("Key", key.into())])
            .await?
            .remove("Value")
            .ok_or(Fault::Missing(key))
    }

    pub async fn pair(&mut self, host_id: &str, system_buid: &str) -> Result<PairRecord, Fault> {
        let key = self.value("DevicePublicKey").await?;
        let key = key.as_data().ok_or(Fault::Missing("DevicePublicKey"))?;
        let mac = self.value("WiFiAddress").await?;
        let mac = mac.as_string().ok_or(Fault::Missing("WiFiAddress"))?;
        let mut record = PairRecord::create(key, mac, host_id, system_buid)?;
        let mut options = Dictionary::new();
        options.insert("ExtendedPairingErrors".into(), true.into());
        loop {
            let asked = self
                .ask(
                    "Pair",
                    [
                        ("HostName", HOST_NAME.into()),
                        ("PairRecord", record.public().into()),
                        ("PairingOptions", options.clone().into()),
                        ("ProtocolVersion", "2".into()),
                    ],
                )
                .await;
            match asked {
                Ok(reply) => {
                    if let Some(bag) = reply.get("EscrowBag").and_then(Value::as_data) {
                        record.set_escrow(bag);
                    }
                    return Ok(record);
                }
                Err(Fault::Refused(e)) if e == DIALOG_OPEN => tokio::time::sleep(DIALOG_POLL).await,
                Err(e) => return Err(e),
            }
        }
    }

    pub async fn start_session(mut self, record: &PairRecord) -> Result<Self, Fault> {
        let reply = self
            .ask(
                "StartSession",
                [
                    ("HostID", record.host_id()?.into()),
                    ("SystemBUID", record.system_buid()?.into()),
                ],
            )
            .await?;
        match reply.get("EnableSessionSSL").and_then(Value::as_boolean) {
            Some(true) => Ok(Self(tls(self.0, record).await?)),
            _ => Err(Fault::Missing("EnableSessionSSL")),
        }
    }

    pub async fn start_service(&mut self, service: &str) -> Result<(u16, bool), Fault> {
        let reply = self
            .ask("StartService", [("Service", service.into())])
            .await?;
        let port = reply
            .get("Port")
            .and_then(Value::as_unsigned_integer)
            .and_then(|p| u16::try_from(p).ok())
            .ok_or(Fault::Missing("Port"))?;
        let ssl = reply.get("EnableServiceSSL").and_then(Value::as_boolean);
        Ok((port, ssl.unwrap_or(false)))
    }
}

#[cfg(test)]
pub(crate) mod tests;
