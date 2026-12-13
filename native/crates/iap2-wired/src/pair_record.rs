// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use plist::{Dictionary, Value};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, PKCS_RSA_SHA256, PublicKeyData, RsaKeySize, SerialNumber, SignatureAlgorithm,
    date_time_ymd,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

use crate::lockdown::Fault;

#[derive(Clone, Debug)]
pub struct PairRecord(Dictionary);

struct PhoneKey(Vec<u8>);

impl PublicKeyData for PhoneKey {
    fn der_bytes(&self) -> &[u8] {
        &self.0
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        &PKCS_RSA_SHA256
    }
}

fn bad(what: &str) -> impl FnOnce(rustls::pki_types::pem::Error) -> Fault + '_ {
    move |e| Fault::Record(format!("{what}: {e}"))
}

fn rsa_der(pem: &[u8]) -> Result<Vec<u8>, Fault> {
    let body = std::str::from_utf8(pem)
        .ok()
        .and_then(|pem| pem.trim().strip_prefix("-----BEGIN RSA PUBLIC KEY-----"))
        .and_then(|pem| pem.strip_suffix("-----END RSA PUBLIC KEY-----"))
        .ok_or_else(|| Fault::Record("DevicePublicKey is no RSA key".into()))?;
    let body: String = body.split_whitespace().collect();
    STANDARD
        .decode(body)
        .map_err(|e| Fault::Record(format!("DevicePublicKey: {e}")))
}

fn certificate(name: Option<&str>) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    if let Some(name) = name {
        params.distinguished_name.push(DnType::CommonName, name);
    }
    params.serial_number = Some(SerialNumber::from(1));
    params.not_before = date_time_ymd(2020, 1, 1);
    params.not_after = date_time_ymd(2049, 12, 31);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
    ];
    params
}

impl PairRecord {
    pub fn create(
        phone_key: &[u8],
        wifi_mac: &str,
        host_id: &str,
        system_buid: &str,
    ) -> Result<Self, Fault> {
        let phone = PhoneKey(rsa_der(phone_key)?);
        let key = KeyPair::generate_rsa_for(&PKCS_RSA_SHA256, RsaKeySize::_2048)?;
        let root = certificate(None);
        let host = root.self_signed(&key)?.pem();
        let phone = certificate(Some("Device"))
            .signed_by(&phone, &Issuer::from_params(&root, &key))?
            .pem();
        let key = key.serialize_pem();
        let data = |pem: &str| Value::Data(pem.as_bytes().to_vec());
        let mut record = Dictionary::new();
        for (name, value) in [
            ("DeviceCertificate", data(&phone)),
            ("DevicePublicKey", Value::Data(phone_key.to_vec())),
            ("HostCertificate", data(&host)),
            ("HostID", host_id.into()),
            ("HostPrivateKey", data(&key)),
            ("RootCertificate", data(&host)),
            ("RootPrivateKey", data(&key)),
            ("SystemBUID", system_buid.into()),
            ("WiFiMACAddress", wifi_mac.into()),
        ] {
            record.insert(name.into(), value);
        }
        Ok(Self(record))
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, Fault> {
        let record = Self(plist::from_bytes(bytes)?);
        record.host_id()?;
        record.system_buid()?;
        record.identity()?;
        Ok(record)
    }

    pub fn to_xml(&self) -> Result<Vec<u8>, Fault> {
        let mut xml = Vec::new();
        plist::to_writer_xml(&mut xml, &self.0)?;
        Ok(xml)
    }

    pub fn public(&self) -> Dictionary {
        let mut record = self.0.clone();
        record.remove("HostPrivateKey");
        record.remove("RootPrivateKey");
        record
    }

    pub fn set_escrow(&mut self, bag: &[u8]) {
        self.0.insert("EscrowBag".into(), Value::Data(bag.to_vec()));
    }

    pub fn host_id(&self) -> Result<&str, Fault> {
        self.text("HostID")
    }

    pub fn system_buid(&self) -> Result<&str, Fault> {
        self.text("SystemBUID")
    }

    pub fn identity(&self) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), Fault> {
        let cert = CertificateDer::from_pem_slice(self.data("HostCertificate")?)
            .map_err(bad("HostCertificate"))?;
        let key = PrivateKeyDer::from_pem_slice(self.data("HostPrivateKey")?)
            .map_err(bad("HostPrivateKey"))?;
        Ok((cert, key))
    }

    fn text(&self, name: &'static str) -> Result<&str, Fault> {
        self.0
            .get(name)
            .and_then(Value::as_string)
            .ok_or(Fault::Missing(name))
    }

    fn data(&self, name: &'static str) -> Result<&[u8], Fault> {
        self.0
            .get(name)
            .and_then(Value::as_data)
            .ok_or(Fault::Missing(name))
    }
}
