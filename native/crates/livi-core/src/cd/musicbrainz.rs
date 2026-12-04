// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use super::names::{Named, Names, file, picture};

pub fn keep_cover(dir: &Path, id: &str, image: &[u8]) {
    if let Err(e) =
        std::fs::create_dir_all(dir).and_then(|()| std::fs::write(picture(dir, id), image))
    {
        eprintln!("[cd] cover not kept: {e}");
    }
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

fn parse(json: &Value, id: &str, count: usize) -> Option<Names> {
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

fn client() -> Result<reqwest::Client, Miss> {
    const AGENT: &str = concat!(
        "LIVI/",
        env!("CARGO_PKG_VERSION"),
        " ( https://github.com/f-io/LIVI )"
    );
    crate::http::builder()
        .user_agent(AGENT)
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| Miss::Never(e.to_string()))
}

const FIRST_WAIT: Duration = Duration::from_secs(5);
const LAST_WAIT: Duration = Duration::from_secs(300);

pub enum Miss {
    Later {
        why: String,
        after: Option<Duration>,
    },
    Never(String),
}

fn later(why: impl ToString) -> Miss {
    Miss::Later {
        why: why.to_string(),
        after: None,
    }
}

fn busy(status: u16) -> bool {
    status == 429 || status >= 500
}

async fn get(url: &str) -> Result<Option<Vec<u8>>, Miss> {
    let res = client()?.get(url).send().await.map_err(later)?;
    let status = res.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        let why = format!(
            "{} {}",
            res.url().host_str().unwrap_or_default(),
            status.as_u16()
        );
        if !busy(status.as_u16()) {
            return Err(Miss::Never(why));
        }
        let after = res
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok()?.trim().parse().ok())
            .map(Duration::from_secs);
        return Err(Miss::Later { why, after });
    }
    Ok(Some(res.bytes().await.map_err(later)?.to_vec()))
}

pub async fn fetch(id: &str, count: usize) -> Result<Names, Miss> {
    let url =
        format!("https://musicbrainz.org/ws/2/discid/{id}?inc=recordings+artist-credits&fmt=json");
    let Some(body) = get(&url).await? else {
        return Ok(Names::default());
    };
    let json: Value = serde_json::from_slice(&body).map_err(|e| Miss::Never(e.to_string()))?;
    Ok(parse(&json, id, count).unwrap_or_default())
}

pub async fn fetch_cover(release: &str) -> Result<Vec<u8>, Miss> {
    let url = format!("https://coverartarchive.org/release/{release}/front-250");
    Ok(get(&url).await?.unwrap_or_default())
}

pub async fn patiently<T, F>(id: &str, what: &str, ask: impl Fn() -> F) -> Option<T>
where
    F: std::future::Future<Output = Result<T, Miss>>,
{
    let mut wait = FIRST_WAIT;
    loop {
        match ask().await {
            Ok(found) => return Some(found),
            Err(Miss::Never(why)) => {
                println!("[cd] {id}: no {what} ({why})");
                return None;
            }
            Err(Miss::Later { why, after }) => {
                let pause = after.unwrap_or(wait).min(LAST_WAIT);
                println!(
                    "[cd] {id}: no {what} yet ({why}), again in {}s",
                    pause.as_secs()
                );
                tokio::time::sleep(pause).await;
                wait = (wait * 2).min(LAST_WAIT);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cd::names::cached;

    #[test]
    fn only_a_busy_server_is_asked_again() {
        assert!(busy(503) && busy(429) && busy(502));
        assert!(!busy(400) && !busy(403));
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
