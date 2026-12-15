// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::{Path, PathBuf};
use std::time::Duration;

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use livi_base::fs::{PRIVATE, write_atomic};
use serde::{Deserialize, Serialize};

use super::write_private;

pub const AUDIENCE: &str = "livi";
const KUKSA: &str = "kuksa.val";
const OWN_KEY: &str = "own.key";
const OWN_PUB: &str = "own.pub";
const ISSUER: &str = "livi";
const ISSUED: &str = "issued.jwt";
const ISSUED_SCOPE: &str = "actuate provide";
const ISSUED_VALID: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Read,
    Actuate,
    Provide,
    ProvideData,
    ProvideActuation,
    Create,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Right {
    Actuate,
    Provide,
}

#[derive(Debug, Clone, PartialEq)]
struct Scope {
    action: Action,
    path: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Grant(Vec<Scope>);

#[derive(Serialize, Deserialize)]
struct Claims {
    sub: String,
    iss: String,
    aud: Vec<String>,
    iat: u64,
    exp: u64,
    scope: String,
}

#[derive(Deserialize)]
struct Seen {
    scope: String,
}

pub struct Keys {
    checks: Vec<(PathBuf, DecodingKey)>,
    own: Option<EncodingKey>,
}

fn scope(word: &str) -> Result<Scope, String> {
    let mut parts = word.split(':');
    let mut action = match parts.next() {
        Some("read") => Action::Read,
        Some("actuate") => Action::Actuate,
        Some("provide") => Action::Provide,
        Some("create") => Action::Create,
        _ => return Err(format!("{word} has no known action")),
    };
    let mut rest: Vec<&str> = parts.collect();
    if action == Action::Provide {
        match rest.first() {
            Some(&"data") => action = Action::ProvideData,
            Some(&"actuation") => action = Action::ProvideActuation,
            _ => {}
        }
        if action != Action::Provide {
            rest.remove(0);
        }
    }
    let path = match rest.as_slice() {
        [] => None,
        [path] => {
            let segments: Vec<String> = path.split('.').map(str::to_string).collect();
            let fits = |s: &String| {
                s == "*"
                    || s == "**"
                    || (s.starts_with(|c: char| c.is_ascii_uppercase())
                        && s.chars().all(|c| c.is_ascii_alphanumeric()))
            };
            if !segments.iter().all(fits) {
                return Err(format!("{word} has no valid path"));
            }
            Some(segments)
        }
        _ => return Err(format!("{word} has too many parts")),
    };
    Ok(Scope { action, path })
}

fn covers(pattern: &[String], path: &[&str]) -> bool {
    match (pattern.split_first(), path.split_first()) {
        (None, _) => true,
        (Some((p, rest)), _) if p == "**" => {
            (0..=path.len()).any(|skip| covers(rest, &path[skip..]))
        }
        (Some(_), None) => false,
        (Some((p, rest)), Some((s, tail))) => (p == "*" || p == s) && covers(rest, tail),
    }
}

impl Grant {
    pub fn parse(scopes: &str) -> Result<Self, String> {
        scopes
            .split_whitespace()
            .map(scope)
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub fn allows(&self, right: Right, path: &str) -> bool {
        let segments: Vec<&str> = path.split('.').collect();
        self.0.iter().any(|s| {
            let fits = match right {
                Right::Actuate => s.action == Action::Actuate,
                Right::Provide => matches!(s.action, Action::Provide | Action::ProvideData),
            };
            fits && s.path.as_deref().is_none_or(|p| covers(p, &segments))
        })
    }
}

fn read_keys(dir: &Path) -> Vec<(PathBuf, DecodingKey)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "pub"))
        .collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|file| {
            let pem = std::fs::read(&file).ok()?;
            let key = DecodingKey::from_ed_pem(&pem)
                .or_else(|_| DecodingKey::from_ec_pem(&pem))
                .or_else(|_| DecodingKey::from_rsa_pem(&pem));
            match key {
                Ok(key) => Some((file, key)),
                Err(e) => {
                    eprintln!("[api] {} is no public key: {e}", file.display());
                    None
                }
            }
        })
        .collect()
}

fn own_pair(dir: &Path) -> Result<(), String> {
    if dir.join(OWN_KEY).exists() {
        return Ok(());
    }
    let pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).map_err(|e| e.to_string())?;
    write_private(&dir.join(OWN_KEY), pair.serialize_pem().as_bytes())?;
    std::fs::write(dir.join(OWN_PUB), pair.public_key_pem()).map_err(|e| e.to_string())?;
    println!("[api] created LIVI's own token key in {}", dir.display());
    Ok(())
}

pub fn issued(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(ISSUED)).ok()
}

pub fn issue(dir: &Path) -> Result<String, String> {
    let token = Keys::load(dir, true).create(ISSUED_SCOPE, ISSUED_VALID)?;
    write_atomic(&dir.join(ISSUED), &token, PRIVATE).map_err(|e| e.to_string())?;
    Ok(token)
}

pub fn revoke(dir: &Path) -> Result<(), String> {
    match std::fs::remove_file(dir.join(ISSUED)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

impl Keys {
    pub fn load(dir: &Path, create: bool) -> Self {
        let all = read_keys(dir);
        let foreign: Vec<_> = all
            .iter()
            .filter(|(file, _)| !file.ends_with(OWN_PUB))
            .cloned()
            .collect();
        if !foreign.is_empty() {
            return Self {
                checks: foreign,
                own: None,
            };
        }
        if create && let Err(e) = own_pair(dir) {
            eprintln!("[api] no own token key: {e}");
        }
        let own = std::fs::read(dir.join(OWN_KEY))
            .ok()
            .and_then(|pem| EncodingKey::from_ed_pem(&pem).ok());
        Self {
            checks: read_keys(dir),
            own,
        }
    }

    pub fn check(&self, token: &str) -> Result<Grant, String> {
        let header = jsonwebtoken::decode_header(token).map_err(|e| e.to_string())?;
        let mut last = "no key fits the token".to_string();
        for (_, key) in self
            .checks
            .iter()
            .filter(|(_, key)| key.family() == header.alg.family())
        {
            let mut validation = Validation::new_for_family(key.family());
            validation.set_audience(&[AUDIENCE]);
            validation.set_required_spec_claims(&["exp", "aud", "iss", "sub"]);
            match jsonwebtoken::decode::<Seen>(token, key, &validation) {
                Ok(data) => return Grant::parse(&data.claims.scope),
                Err(e) => last = e.to_string(),
            }
        }
        Err(last)
    }

    pub fn create(&self, scopes: &str, valid: Duration) -> Result<String, String> {
        Grant::parse(scopes)?;
        let own = self
            .own
            .as_ref()
            .ok_or("LIVI checks tokens of another issuer, it creates none itself")?;
        let now = jsonwebtoken::get_current_timestamp();
        let claims = Claims {
            sub: "livi-core".into(),
            iss: ISSUER.into(),
            aud: vec![KUKSA.into(), AUDIENCE.into()],
            iat: now,
            exp: now + valid.as_secs(),
            scope: scopes.into(),
        };
        jsonwebtoken::encode(&Header::new(Algorithm::EdDSA), &claims, own)
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::config_file::tests::TempDir;

    #[test]
    fn scopes_follow_kuksa() {
        let grant = Grant::parse(
            "read actuate:Vehicle.Cabin.HVAC provide:data:Vehicle.*.Speed actuate:Vehicle.**.IsOpen",
        )
        .unwrap();
        assert!(grant.allows(
            Right::Actuate,
            "Vehicle.Cabin.HVAC.Station.Row1.Driver.FanSpeed"
        ));
        assert!(!grant.allows(Right::Actuate, "Vehicle.Cabin.Infotainment.HMI.Key"));
        assert!(grant.allows(Right::Actuate, "Vehicle.Body.Trunk.Rear.IsOpen"));
        assert!(grant.allows(Right::Provide, "Vehicle.CurrentLocation.Speed"));
        assert!(!grant.allows(Right::Provide, "Vehicle.Speed"));
        assert!(
            Grant::parse("provide")
                .unwrap()
                .allows(Right::Provide, "Vehicle.Speed")
        );
        assert!(
            !Grant::parse("provide:actuation")
                .unwrap()
                .allows(Right::Provide, "Vehicle.Speed")
        );
        assert!(Grant::parse("fly").is_err());
        assert!(Grant::parse("read:vehicle").is_err());
    }

    #[test]
    fn livi_signs_its_own_tokens_until_another_key_is_there() {
        let dir = TempDir::new();
        let keys = Keys::load(&dir.0, true);
        let token = keys
            .create("actuate:Vehicle.Cabin", Duration::from_secs(60))
            .unwrap();
        let grant = keys.check(&token).unwrap();
        assert!(grant.allows(Right::Actuate, "Vehicle.Cabin.Infotainment.HMI.Key"));
        assert!(keys.check(&format!("{token}x")).is_err());

        let other = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).unwrap();
        std::fs::write(dir.0.join("fleet.pub"), other.public_key_pem()).unwrap();
        let fleet = Keys::load(&dir.0, true);
        assert!(fleet.create("read", Duration::from_secs(1)).is_err());
        assert!(fleet.check(&token).is_err(), "the own key no longer counts");
        let signed = jsonwebtoken::encode(
            &Header::new(Algorithm::EdDSA),
            &Claims {
                sub: "app".into(),
                iss: "fleet".into(),
                aud: vec![AUDIENCE.into()],
                iat: 0,
                exp: jsonwebtoken::get_current_timestamp() + 60,
                scope: "provide".into(),
            },
            &EncodingKey::from_ed_pem(other.serialize_pem().as_bytes()).unwrap(),
        )
        .unwrap();
        assert!(
            fleet
                .check(&signed)
                .unwrap()
                .allows(Right::Provide, "Vehicle.Speed")
        );
    }
}
