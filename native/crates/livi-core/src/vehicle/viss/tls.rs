// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use rcgen::{CertificateParams, DnType, KeyPair, PublicKeyData};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

use super::write_private;

const CERT: &str = "cert.pem";
const KEY: &str = "key.pem";
const OWN_KEY: &str = "own.key";

pub struct Tls {
    pub config: Arc<rustls::ServerConfig>,
    pub pin: String,
    pub own: bool,
}

pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

pub fn pin_of_spki(spki: &[u8]) -> String {
    let hash = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, spki);
    format!(
        "sha256//{}",
        base64::engine::general_purpose::STANDARD.encode(hash.as_ref())
    )
}

pub fn pin_of_cert(cert: &CertificateDer<'_>) -> Result<String, String> {
    let parsed = webpki::EndEntityCert::try_from(cert).map_err(|e| e.to_string())?;
    Ok(pin_of_spki(&parsed.subject_public_key_info()))
}

fn own_key(dir: &Path, create: bool) -> Result<KeyPair, String> {
    let file = dir.join(OWN_KEY);
    if let Ok(pem) = std::fs::read_to_string(&file) {
        return KeyPair::from_pem(&pem).map_err(|e| format!("{}: {e}", file.display()));
    }
    if !create {
        return Err(format!("{} is missing", file.display()));
    }
    let key = KeyPair::generate().map_err(|e| e.to_string())?;
    write_private(&file, key.serialize_pem().as_bytes())?;
    println!(
        "[api] created LIVI's own certificate key in {}",
        dir.display()
    );
    Ok(key)
}

fn names() -> Vec<String> {
    let mut names = vec!["localhost".into(), "livi.local".into()];
    if let Some(host) = crate::system::host::hostname() {
        names.push(format!("{host}.local"));
    }
    names.extend(["127.0.0.1".into(), "::1".into()]);
    names.dedup();
    names
}

fn own(dir: &Path) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
    let key = own_key(dir, true)?;
    let mut params = CertificateParams::new(names()).map_err(|e| e.to_string())?;
    params.distinguished_name.push(DnType::CommonName, "LIVI");
    let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
    let key = PrivateKeyDer::try_from(key.serialize_der()).map_err(str::to_string)?;
    Ok((vec![cert.der().clone()], key))
}

fn provided(
    dir: &Path,
) -> Option<Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String>> {
    let cert = std::fs::read(dir.join(CERT)).ok()?;
    let key = std::fs::read(dir.join(KEY)).ok()?;
    Some((|| {
        let chain = CertificateDer::pem_slice_iter(&cert)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("{CERT}: {e}"))?;
        let key = PrivateKeyDer::from_pem_slice(&key).map_err(|e| format!("{KEY}: {e}"))?;
        Ok((chain, key))
    })())
}

pub fn local_pin(dir: &Path) -> Result<String, String> {
    if let Some(given) = provided(dir) {
        let (chain, _) = given?;
        return chain
            .first()
            .ok_or_else(|| format!("{CERT} holds no certificate"))
            .and_then(pin_of_cert);
    }
    Ok(pin_of_spki(&own_key(dir, false)?.subject_public_key_info()))
}

pub fn load(dir: &Path) -> Result<Tls, String> {
    let (own, (chain, key)) = match provided(dir) {
        Some(given) => (false, given?),
        None => (true, own(dir)?),
    };
    let pin = pin_of_cert(
        chain
            .first()
            .ok_or_else(|| format!("{CERT} holds no certificate"))?,
    )?;
    let mut config = rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|e| e.to_string())?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Tls {
        config: Arc::new(config),
        pin,
        own,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::config_file::tests::TempDir;

    #[test]
    fn the_own_key_stays_and_a_provided_certificate_wins() {
        let dir = TempDir::new();
        assert!(local_pin(&dir.0).is_err());
        let first = load(&dir.0).unwrap();
        assert!(first.own);
        assert_eq!(
            load(&dir.0).unwrap().pin,
            first.pin,
            "a new certificate, the same key"
        );
        assert_eq!(local_pin(&dir.0).unwrap(), first.pin);

        let fleet = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec!["livi-7.fleet".to_string()])
            .unwrap()
            .self_signed(&fleet)
            .unwrap();
        std::fs::write(dir.0.join(CERT), cert.pem()).unwrap();
        std::fs::write(dir.0.join(KEY), fleet.serialize_pem()).unwrap();
        let given = load(&dir.0).unwrap();
        assert!(!given.own);
        assert_eq!(given.pin, pin_of_spki(&fleet.subject_public_key_info()));
        assert_eq!(local_pin(&dir.0).unwrap(), given.pin);
    }
}
