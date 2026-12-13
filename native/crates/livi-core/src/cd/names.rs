// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
pub(super) const LEAD_IN: u32 = 150;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub title: String,
    pub artist: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Names {
    pub album: String,
    pub artist: String,
    pub tracks: Vec<Named>,
    #[serde(default)]
    pub release: String,
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
pub fn disc_id(first: u8, last: u8, leadout: u32, starts: &[u32]) -> String {
    let mut text = format!("{first:02X}{last:02X}{:08X}", leadout + LEAD_IN);
    for i in 0..99 {
        let at = starts.get(i).map_or(0, |s| s + LEAD_IN);
        text.push_str(&format!("{at:08X}"));
    }
    let hash = livi_crypto::sha1(&[text.as_bytes()]);
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, hash)
        .replace('+', ".")
        .replace('/', "_")
        .replace('=', "-")
}

pub(super) fn file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

pub(super) fn picture(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.jpg"))
}

pub fn cover(dir: &Path, id: &str) -> Option<Vec<u8>> {
    std::fs::read(picture(dir, id)).ok()
}

pub fn cached(dir: &Path, id: &str) -> Option<Names> {
    serde_json::from_slice(&std::fs::read(file(dir, id)).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disc_id_matches_musicbrainz() {
        let starts = [
            0, 26_932, 41_208, 65_122, 100_041, 129_055, 166_204, 193_056, 217_528, 243_640,
            268_310, 289_210, 324_574,
        ];
        assert_eq!(
            disc_id(1, 13, 340_522, &starts),
            "AmPb8trJ0v2zElMWv7x2PGGpzeI-"
        );
    }

    #[test]
    fn a_disc_id_has_the_musicbrainz_shape() {
        let id = disc_id(1, 3, 20_000, &[0, 5_000, 12_000]);
        assert_eq!(id.len(), 28);
        assert!(id.ends_with('-'));
        assert!(!id.contains(['+', '/', '=']));
        assert_ne!(id, disc_id(1, 3, 20_001, &[0, 5_000, 12_000]));
    }
}
