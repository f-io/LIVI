// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(any(test, target_os = "linux"))]
const LEAD_IN: u32 = 150;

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

#[cfg(any(test, target_os = "linux"))]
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

fn file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

fn picture(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.jpg"))
}

pub fn cover(dir: &Path, id: &str) -> Option<Vec<u8>> {
    std::fs::read(picture(dir, id)).ok()
}

pub fn keep_cover(dir: &Path, id: &str, image: &[u8]) {
    if let Err(e) =
        std::fs::create_dir_all(dir).and_then(|()| std::fs::write(picture(dir, id), image))
    {
        eprintln!("[cd] cover not kept: {e}");
    }
}

pub fn cached(dir: &Path, id: &str) -> Option<Names> {
    serde_json::from_slice(&std::fs::read(file(dir, id)).ok()?).ok()
}

pub fn keep(dir: &Path, id: &str, names: &Names) {
    let Ok(json) = serde_json::to_vec_pretty(names) else {
        return;
    };
    if let Err(e) = std::fs::create_dir_all(dir).and_then(|()| std::fs::write(file(dir, id), json))
    {
        eprintln!("[cd] names not kept: {e}");
    }
}

fn credit(v: &Value) -> String {
    v.get("artist-credit")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .map(|p| {
                    let name = p.get("name").and_then(Value::as_str).unwrap_or_default();
                    let join = p
                        .get("joinphrase")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    format!("{name}{join}")
                })
                .collect()
        })
        .unwrap_or_default()
}

fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub fn parse(json: &Value, id: &str, count: usize) -> Option<Names> {
    let releases = json.get("releases").and_then(Value::as_array)?;
    let holds = |m: &&Value| {
        m.get("discs").and_then(Value::as_array).is_some_and(|d| {
            d.iter()
                .any(|d| d.get("id").and_then(Value::as_str) == Some(id))
        })
    };
    let tracks = |m: &Value| {
        m.get("tracks")
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    };
    let (release, medium) = releases.iter().find_map(|r| {
        let media = r.get("media").and_then(Value::as_array)?;
        media
            .iter()
            .find(holds)
            .or_else(|| media.iter().find(|m| tracks(m) == count))
            .map(|m| (r, m))
    })?;
    let artist = credit(release);
    let mut list: Vec<&Value> = medium
        .get("tracks")
        .and_then(Value::as_array)?
        .iter()
        .collect();
    list.sort_by_key(|t| t.get("position").and_then(Value::as_u64).unwrap_or(0));
    Some(Names {
        album: text(release, "title"),
        release: text(release, "id"),
        tracks: list
            .into_iter()
            .map(|t| Named {
                title: text(t, "title"),
                artist: Some(credit(t))
                    .filter(|a| !a.is_empty())
                    .unwrap_or_else(|| artist.clone()),
            })
            .collect(),
        artist,
    })
}

#[cfg(feature = "net")]
fn client() -> Result<reqwest::Client, String> {
    const AGENT: &str = concat!(
        "LIVI/",
        env!("CARGO_PKG_VERSION"),
        " ( https://github.com/f-io/LIVI )"
    );
    crate::http::builder()
        .user_agent(AGENT)
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())
}

#[cfg(feature = "net")]
pub async fn fetch(id: &str, count: usize) -> Result<Names, String> {
    let client = client()?;
    let url =
        format!("https://musicbrainz.org/ws/2/discid/{id}?inc=recordings+artist-credits&fmt=json");
    let res = client.get(url).send().await.map_err(|e| e.to_string())?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Names::default());
    }
    if !res.status().is_success() {
        return Err(format!("musicbrainz {}", res.status().as_u16()));
    }
    let body = res.bytes().await.map_err(|e| e.to_string())?;
    let json: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    Ok(parse(&json, id, count).unwrap_or_default())
}

#[cfg(feature = "net")]
pub async fn fetch_cover(release: &str) -> Result<Vec<u8>, String> {
    let url = format!("https://coverartarchive.org/release/{release}/front-250");
    let res = client()?.get(url).send().await.map_err(|e| e.to_string())?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    if !res.status().is_success() {
        return Err(format!("cover art {}", res.status().as_u16()));
    }
    Ok(res.bytes().await.map_err(|e| e.to_string())?.to_vec())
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

    #[test]
    fn the_medium_with_this_disc_names_the_tracks() {
        let json = serde_json::json!({
            "releases": [{
                "id": "rel",
                "title": "Chronicles",
                "artist-credit": [
                    {"name": "Trentemøller", "joinphrase": " & "},
                    {"name": "Friends", "joinphrase": ""}
                ],
                "media": [
                    {"discs": [{"id": "other"}], "tracks": [{"position": 1, "title": "Wrong"}]},
                    {"discs": [{"id": "this"}], "tracks": [
                        {"position": 2, "title": "Moan", "artist-credit": [{"name": "Guest"}]},
                        {"position": 1, "title": "Always Something Better"}
                    ]}
                ]
            }]
        });
        let names = parse(&json, "this", 2).unwrap();
        assert_eq!(names.album, "Chronicles");
        assert_eq!(names.release, "rel");
        assert_eq!(names.artist, "Trentemøller & Friends");
        assert_eq!(names.tracks[0].title, "Always Something Better");
        assert_eq!(names.tracks[0].artist, "Trentemøller & Friends");
        assert_eq!(names.tracks[1].artist, "Guest");
    }

    #[test]
    fn names_are_kept_by_disc() {
        let dir = std::env::temp_dir().join(format!("livi-cd-names-{}", std::process::id()));
        let names = Names {
            album: "A".into(),
            ..Default::default()
        };
        keep(&dir, "x", &names);
        assert_eq!(cached(&dir, "x"), Some(names));
        assert_eq!(cached(&dir, "y"), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
