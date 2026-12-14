// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::net::IpAddr;
use std::sync::Arc;

use rustls::client::ResolvesClientCert;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms, aws_lc_rs};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::sign::CertifiedKey;
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme};

use crate::cert::{HU_CERT_PEM, HU_KEY_PEM};
use crate::frame;
use livi_aa_proto::consts::frame_flags;

#[derive(Debug, PartialEq, Eq)]
pub struct Message {
    pub ch: u8,
    pub flags: u8,
    pub msg_id: u16,
    pub payload: Vec<u8>,
}

#[derive(Debug)]
pub enum Error {
    Tls(rustls::Error),
    Io(std::io::Error),
    Cert(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Tls(e) => write!(f, "tls: {e}"),
            Error::Io(e) => write!(f, "tls io: {e}"),
            Error::Cert(e) => write!(f, "tls cert: {e}"),
        }
    }
}

impl std::error::Error for Error {}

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

pub fn hu_cert() -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), Error> {
    let certs = CertificateDer::pem_slice_iter(HU_CERT_PEM.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Error::Cert("bad cert"))?;
    let key =
        PrivateKeyDer::from_pem_slice(HU_KEY_PEM.as_bytes()).map_err(|_| Error::Cert("no key"))?;
    Ok((certs, key))
}

pub fn hu_identity(provider: &CryptoProvider) -> Result<Arc<CertifiedKey>, Error> {
    let (certs, key) = hu_cert()?;
    let signing = provider
        .key_provider
        .load_private_key(key)
        .map_err(Error::Tls)?;
    Ok(Arc::new(CertifiedKey::new(certs, signing)))
}

#[derive(Debug)]
struct HuCert(Arc<CertifiedKey>);

impl ResolvesClientCert for HuCert {
    fn resolve(
        &self,
        _root_hint_subjects: &[&[u8]],
        _sigschemes: &[SignatureScheme],
    ) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }

    fn has_certs(&self) -> bool {
        true
    }
}

#[cfg(target_arch = "riscv64")]
fn suites(mut provider: CryptoProvider) -> CryptoProvider {
    provider.cipher_suites.retain(|s| {
        matches!(
            s.suite(),
            rustls::CipherSuite::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256
                | rustls::CipherSuite::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256
        )
    });
    provider
}

#[cfg(not(target_arch = "riscv64"))]
fn suites(provider: CryptoProvider) -> CryptoProvider {
    provider
}

fn client_config() -> Result<Arc<ClientConfig>, Error> {
    let provider = Arc::new(suites(aws_lc_rs::default_provider()));
    let algorithms = provider.signature_verification_algorithms;
    let identity = hu_identity(&provider)?;
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS12])
        .map_err(Error::Tls)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny(algorithms)))
        .with_client_cert_resolver(Arc::new(HuCert(identity)));
    Ok(Arc::new(config))
}

pub struct TlsEngine {
    conn: ClientConnection,
    fragments: HashMap<u8, (u8, Vec<u8>)>,
}

impl TlsEngine {
    pub fn new(peer: IpAddr) -> Result<Self, Error> {
        let conn = ClientConnection::new(client_config()?, ServerName::IpAddress(peer.into()))
            .map_err(Error::Tls)?;
        Ok(Self {
            conn,
            fragments: HashMap::new(),
        })
    }

    pub fn cipher_suite(&self) -> Option<rustls::CipherSuite> {
        self.conn.negotiated_cipher_suite().map(|s| s.suite())
    }

    pub fn is_handshaking(&self) -> bool {
        self.conn.is_handshaking()
    }

    pub fn take_output(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        while self.conn.wants_write() {
            if self.conn.write_tls(&mut out).is_err() {
                break;
            }
        }
        out
    }

    pub fn inject_handshake(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.feed(bytes).map(|_| ())
    }

    pub fn inject_record(
        &mut self,
        ch: u8,
        flags: u8,
        record: &[u8],
    ) -> Result<Vec<Message>, Error> {
        // Decrypt every frame at once to keep TLS order, but a frame may hold
        // only part of a TLS record and yield no plaintext yet: keep the
        // message open anyway, or its later frames get dropped.
        let plain = self.feed(record)?;
        let first = flags & frame_flags::FIRST != 0;
        let last = flags & frame_flags::LAST != 0;
        let (first_flags, buf) = if first {
            (flags, plain)
        } else {
            let Some((first_flags, mut buf)) = self.fragments.remove(&ch) else {
                return Ok(Vec::new());
            };
            buf.extend_from_slice(&plain);
            (first_flags, buf)
        };
        if !last {
            self.fragments.insert(ch, (first_flags, buf));
            return Ok(Vec::new());
        }
        Ok(message(ch, first_flags, buf).into_iter().collect())
    }

    pub fn encrypt(
        &mut self,
        ch: u8,
        flags: u8,
        msg_id: u16,
        data: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let mut clear = Vec::with_capacity(2 + data.len());
        clear.extend_from_slice(&msg_id.to_be_bytes());
        clear.extend_from_slice(data);
        self.conn.writer().write_all(&clear).map_err(Error::Io)?;
        let tls = self.take_output();
        Ok(frame::encode_records(ch, flags, &tls))
    }

    fn feed(&mut self, mut bytes: &[u8]) -> Result<Vec<u8>, Error> {
        while !bytes.is_empty() {
            let n = self.conn.read_tls(&mut bytes).map_err(Error::Io)?;
            self.conn.process_new_packets().map_err(Error::Tls)?;
            if n == 0 {
                return Err(Error::Io(std::io::Error::other("tls input stalled")));
            }
        }
        let mut plain = Vec::new();
        match self.conn.reader().read_to_end(&mut plain) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(Error::Io(e)),
        }
        Ok(plain)
    }
}

fn message(ch: u8, flags: u8, buf: Vec<u8>) -> Option<Message> {
    if buf.len() < 2 {
        return None;
    }
    Some(Message {
        ch,
        flags,
        msg_id: u16::from_be_bytes([buf[0], buf[1]]),
        payload: buf[2..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::FrameSplitter;
    use rustls::server::{ClientHello, ResolvesServerCert};
    use rustls::{ServerConfig, ServerConnection};

    #[derive(Debug)]
    struct PhoneCert(Arc<CertifiedKey>);

    impl ResolvesServerCert for PhoneCert {
        fn resolve(&self, _client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
            Some(self.0.clone())
        }
    }

    fn phone() -> ServerConnection {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let identity = hu_identity(&provider).unwrap();
        let config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS12])
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(PhoneCert(identity)));
        ServerConnection::new(Arc::new(config)).unwrap()
    }

    fn pump(phone: &mut ServerConnection, bytes: &[u8]) -> Vec<u8> {
        let mut input = bytes;
        while !input.is_empty() {
            phone.read_tls(&mut input).unwrap();
            phone.process_new_packets().unwrap();
        }
        let mut out = Vec::new();
        while phone.wants_write() {
            phone.write_tls(&mut out).unwrap();
        }
        out
    }

    fn handshake() -> (TlsEngine, ServerConnection) {
        let mut hu = TlsEngine::new("10.10.0.14".parse().unwrap()).unwrap();
        let mut phone = phone();
        for _ in 0..8 {
            let to_phone = hu.take_output();
            let to_hu = pump(&mut phone, &to_phone);
            hu.inject_handshake(&to_hu).unwrap();
            if !hu.is_handshaking() && !phone.is_handshaking() {
                break;
            }
        }
        let _ = pump(&mut phone, &hu.take_output());
        assert!(!hu.is_handshaking());
        assert!(!phone.is_handshaking());
        (hu, phone)
    }

    #[test]
    fn the_handshake_completes_over_frames() {
        handshake();
    }

    #[test]
    fn a_message_from_the_phone_is_decrypted_with_its_channel() {
        let (mut hu, mut phone) = handshake();
        phone.writer().write_all(&[0x80, 0x01, 0x08, 0x07]).unwrap();
        let records = pump(&mut phone, &[]);
        let wire = frame::encode_records(3, frame_flags::ENC_SIGNAL, &records);

        let mut s = FrameSplitter::default();
        s.push(&wire);
        let f = s.next_frame().unwrap();
        let msgs = hu.inject_record(f.ch, f.flags, &f.payload).unwrap();
        assert_eq!(
            msgs,
            vec![Message {
                ch: 3,
                flags: frame_flags::ENC_SIGNAL,
                msg_id: 0x8001,
                payload: vec![8, 7]
            }]
        );
    }

    #[test]
    fn a_message_to_the_phone_arrives_in_clear() {
        let (mut hu, mut phone) = handshake();
        let wire = hu
            .encrypt(4, frame_flags::ENC_SIGNAL, 0x8004, &[8, 1, 16, 1])
            .unwrap();
        let mut s = FrameSplitter::default();
        s.push(&wire);
        let f = s.next_frame().unwrap();
        assert_eq!((f.ch, f.flags), (4, frame_flags::ENC_SIGNAL));
        pump(&mut phone, &f.payload);
        let mut clear = Vec::new();
        phone.reader().read_to_end(&mut clear).ok();
        assert_eq!(clear, vec![0x80, 0x04, 8, 1, 16, 1]);
    }

    #[test]
    fn fragmented_cleartext_is_reassembled() {
        let (mut hu, mut phone) = handshake();
        phone.writer().write_all(&[0x00, 0x05, 1, 2]).unwrap();
        let first = pump(&mut phone, &[]);
        phone.writer().write_all(&[3, 4]).unwrap();
        let last = pump(&mut phone, &[]);
        assert!(hu.inject_record(1, 0x09, &first).unwrap().is_empty());
        let msgs = hu.inject_record(1, 0x0a, &last).unwrap();
        assert_eq!(
            msgs,
            vec![Message {
                ch: 1,
                flags: 0x09,
                msg_id: 5,
                payload: vec![1, 2, 3, 4]
            }]
        );
    }

    #[test]
    fn a_message_whose_tls_record_is_split_over_frames_comes_through() {
        let (mut hu, mut phone) = handshake();
        phone.writer().write_all(&[0x00, 0x07, 0x08, 0x03]).unwrap();
        let records = pump(&mut phone, &[]);
        let (a, b) = records.split_at(records.len() / 2);
        let enc = frame_flags::ENCRYPTED;
        assert!(
            hu.inject_record(0, enc | frame_flags::FIRST, a)
                .unwrap()
                .is_empty()
        );
        let msgs = hu.inject_record(0, enc | frame_flags::LAST, b).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].msg_id, 0x0007);
        assert_eq!(msgs[0].payload, vec![8, 3]);
    }
}
