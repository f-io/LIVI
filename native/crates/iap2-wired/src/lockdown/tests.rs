// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine;
use rcgen::{KeyPair, PKCS_RSA_SHA256, RsaKeySize};
use rustls::pki_types::PrivateKeyDer;
use rustls::pki_types::pem::PemObject;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DistinguishedName, ServerConfig};
use tokio::io::duplex;
use tokio_rustls::TlsAcceptor;

use super::*;

pub const SERVICE_PORT: u16 = 50123;

#[derive(Debug)]
struct Only {
    host: CertificateDer<'static>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for Only {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        assert_eq!(*end_entity, self.host);
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

pub struct Phone {
    key: KeyPair,
    pub product: &'static str,
    trusted: Mutex<Option<Dictionary>>,
    pending: AtomicUsize,
}

impl Phone {
    pub fn new(product: &'static str) -> Arc<Self> {
        Arc::new(Self {
            key: KeyPair::generate_rsa_for(&PKCS_RSA_SHA256, RsaKeySize::_2048).unwrap(),
            product,
            trusted: Mutex::new(None),
            pending: AtomicUsize::new(2),
        })
    }

    fn public_key(&self) -> Vec<u8> {
        let der = self.key.public_key_raw();
        let body = base64::engine::general_purpose::STANDARD.encode(der);
        let lines: Vec<&str> = (0..body.len())
            .step_by(64)
            .map(|at| &body[at..body.len().min(at + 64)])
            .collect();
        let body = lines.join("\n");
        format!("-----BEGIN RSA PUBLIC KEY-----\n{body}\n-----END RSA PUBLIC KEY-----\n").into()
    }

    pub async fn trust(self: &Arc<Self>) -> PairRecord {
        let record = PairRecord::create(&self.public_key(), "aa:bb", "HOST", "BUID").unwrap();
        *self.trusted.lock().unwrap() = Some(record.public());
        record
    }

    async fn tls(&self, socket: Socket) -> Socket {
        let trusted = self.trusted.lock().unwrap().clone().unwrap();
        let cert =
            |name: &str| CertificateDer::from_pem_slice(trusted[name].as_data().unwrap()).unwrap();
        let provider = aws_lc_rs::default_provider();
        let only = Only {
            host: cert("HostCertificate"),
            algorithms: provider.signature_verification_algorithms,
        };
        let config = ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_client_cert_verifier(Arc::new(only))
            .with_single_cert(
                vec![cert("DeviceCertificate")],
                PrivateKeyDer::try_from(self.key.serialize_der()).unwrap(),
            )
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        Box::new(acceptor.accept(socket).await.unwrap())
    }

    fn answer(&self, request: &Dictionary) -> Vec<(&'static str, Value)> {
        match request["Request"].as_string().unwrap() {
            "GetValue" => match request["Key"].as_string().unwrap() {
                "ProductType" => vec![("Value", self.product.into())],
                "DevicePublicKey" => vec![("Value", Value::Data(self.public_key()))],
                "WiFiAddress" => vec![("Value", "aa:bb:cc:dd:ee:ff".into())],
                other => panic!("asked for {other}"),
            },
            "Pair" => {
                let record = request["PairRecord"].as_dictionary().unwrap();
                assert!(!record.contains_key("HostPrivateKey"));
                assert!(!record.contains_key("RootPrivateKey"));
                if self.pending.load(Ordering::SeqCst) > 0 {
                    self.pending.fetch_sub(1, Ordering::SeqCst);
                    return vec![("Error", DIALOG_OPEN.into())];
                }
                *self.trusted.lock().unwrap() = Some(record.clone());
                vec![("EscrowBag", Value::Data(vec![7; 32]))]
            }
            "StartSession" => {
                let trusted = self.trusted.lock().unwrap();
                match trusted.as_ref() {
                    Some(record) if record["HostID"] == request["HostID"] => {
                        vec![("EnableSessionSSL", true.into())]
                    }
                    _ => vec![("Error", "InvalidHostID".into())],
                }
            }
            "StartService" => vec![
                ("Port", SERVICE_PORT.into()),
                ("EnableServiceSSL", true.into()),
            ],
            other => panic!("asked for {other}"),
        }
    }

    pub async fn lockdown(self: Arc<Self>, mut socket: Socket) {
        while let Ok(size) = socket.read_u32().await {
            let mut request = vec![0; size as usize];
            socket.read_exact(&mut request).await.unwrap();
            let request: Dictionary = plist::from_bytes(&request).unwrap();
            let mut reply = Dictionary::new();
            for (name, value) in self.answer(&request) {
                reply.insert(name.into(), value);
            }
            let session = reply.contains_key("EnableSessionSSL");
            let mut xml = Vec::new();
            plist::to_writer_xml(&mut xml, &reply).unwrap();
            socket.write_u32(xml.len() as u32).await.unwrap();
            socket.write_all(&xml).await.unwrap();
            socket.flush().await.unwrap();
            if session {
                socket = self.tls(socket).await;
            }
        }
    }

    pub async fn carkit(self: Arc<Self>, socket: Socket) {
        let mut socket = self.tls(socket).await;
        let mut byte = [0];
        while socket.read_exact(&mut byte).await.is_ok() {
            socket.write_all(&byte).await.unwrap();
            socket.flush().await.unwrap();
        }
    }

    fn connect(self: &Arc<Self>) -> Lockdown {
        let (ours, theirs) = duplex(1 << 16);
        tokio::spawn(self.clone().lockdown(Box::new(theirs)));
        Lockdown::new(Box::new(ours))
    }
}

#[tokio::test(start_paused = true)]
async fn pairing_waits_for_the_dialog_and_its_record_opens_a_session() {
    let phone = Phone::new("iPhone17,1");
    let record = phone.connect().pair("HOST", "BUID").await.unwrap();
    assert_eq!(phone.pending.load(Ordering::SeqCst), 0);

    let record = PairRecord::parse(&record.to_xml().unwrap()).unwrap();
    assert!(
        plist::to_value(&record.public())
            .unwrap()
            .as_dictionary()
            .unwrap()["EscrowBag"]
            .as_data()
            .is_some()
    );
    let mut lockdown = phone.connect().start_session(&record).await.unwrap();
    let (port, ssl) = lockdown
        .start_service("com.apple.carkit.service")
        .await
        .unwrap();
    assert_eq!((port, ssl), (SERVICE_PORT, true));

    let (ours, theirs) = duplex(1 << 16);
    tokio::spawn(phone.clone().carkit(Box::new(theirs)));
    let mut carkit = tls(Box::new(ours), &record).await.unwrap();
    carkit.write_all(b"\xff\x55").await.unwrap();
    carkit.flush().await.unwrap();
    let mut echo = [0; 2];
    carkit.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"\xff\x55");
}

#[tokio::test]
async fn a_forgotten_pairing_is_refused_by_name() {
    let phone = Phone::new("iPhone17,1");
    let record = phone.trust().await;
    *phone.trusted.lock().unwrap() = None;
    let Err(fault) = phone.connect().start_session(&record).await else {
        panic!("session opened");
    };
    assert_eq!(fault.to_string(), "InvalidHostID");
}

#[test]
fn a_record_without_its_key_is_not_taken() {
    let phone = Phone::new("iPhone17,1");
    let record = PairRecord::create(&phone.public_key(), "aa:bb", "HOST", "BUID").unwrap();
    let mut xml = Vec::new();
    plist::to_writer_xml(&mut xml, &record.public()).unwrap();
    assert_eq!(
        PairRecord::parse(&xml).unwrap_err().to_string(),
        "HostPrivateKey missing"
    );
}
