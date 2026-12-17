// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::map_state::{SearchPlace, haversine_meters};

const PLACE_MATCH_RADIUS_M: f64 = 45.0;
const MAX_FAVORITES: usize = 24;
const MAX_RECENTS: usize = 12;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedPlace {
    pub id: String,
    pub name: String,
    pub subtitle: String,
    pub lat: f64,
    pub lon: f64,
    #[serde(default)]
    pub updated_at_ms: u64,
}

impl SavedPlace {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        subtitle: impl Into<String>,
        lat: f64,
        lon: f64,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            subtitle: subtitle.into(),
            lat,
            lon,
            updated_at_ms: now_ms(),
        }
    }

    pub fn from_coords(
        prefix: &str,
        name: impl Into<String>,
        subtitle: impl Into<String>,
        lat: f64,
        lon: f64,
    ) -> Self {
        let ts = now_ms();
        Self {
            id: format!("{prefix}-{}-{ts}", (lat * 10_000.0).round() as i64),
            name: name.into(),
            subtitle: subtitle.into(),
            lat,
            lon,
            updated_at_ms: ts,
        }
    }

    pub fn matches_location(&self, lat: f64, lon: f64) -> bool {
        haversine_meters(self.lat, self.lon, lat, lon) <= PLACE_MATCH_RADIUS_M
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacesStore {
    pub home: Option<SavedPlace>,
    pub work: Option<SavedPlace>,
    #[serde(default)]
    pub favorites: Vec<SavedPlace>,
    #[serde(default)]
    pub recents: Vec<SavedPlace>,
}

impl PlacesStore {
    pub fn seeded_default() -> Self {
        Self {
            home: Some(SavedPlace {
                id: "home-default".to_string(),
                name: "Home".to_string(),
                subtitle: "Boulder, CO".to_string(),
                lat: 40.0255,
                lon: -105.2520,
                updated_at_ms: 0,
            }),
            work: None,
            favorites: vec![
                SavedPlace {
                    id: "fav-chautauqua".to_string(),
                    name: "Chautauqua Park".to_string(),
                    subtitle: "Baseline Rd, Boulder, CO".to_string(),
                    lat: 40.0044,
                    lon: -105.2927,
                    updated_at_ms: 0,
                },
                SavedPlace {
                    id: "fav-flagstaff".to_string(),
                    name: "Flagstaff Mtn Trailhead".to_string(),
                    subtitle: "Flagstaff Rd, Boulder, CO".to_string(),
                    lat: 39.9968,
                    lon: -105.3075,
                    updated_at_ms: 0,
                },
            ],
            recents: Vec::new(),
        }
    }

    pub fn load_or_default(path: &Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else {
            return Self::seeded_default();
        };
        serde_json::from_slice::<Self>(&bytes).unwrap_or_else(|_| Self::seeded_default())
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp_name = path
            .file_name()
            .map(|n| format!("{}.tmp", n.to_string_lossy()))
            .unwrap_or_else(|| "places.json.tmp".to_string());
        let tmp_path = path.with_file_name(tmp_name);
        let data = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(&tmp_path, data)?;
        std::fs::rename(tmp_path, path)
    }

    pub fn set_home(&mut self, mut place: SavedPlace) {
        if place.name.trim().is_empty() {
            place.name = "Home".to_string();
        }
        place.updated_at_ms = now_ms();
        self.home = Some(place);
    }

    pub fn set_work(&mut self, mut place: SavedPlace) {
        if place.name.trim().is_empty() {
            place.name = "Work".to_string();
        }
        place.updated_at_ms = now_ms();
        self.work = Some(place);
    }

    pub fn is_favorite(&self, lat: f64, lon: f64) -> bool {
        self.favorites.iter().any(|f| f.matches_location(lat, lon))
    }

    pub fn toggle_favorite(&mut self, mut place: SavedPlace) -> bool {
        let existing_len = self.favorites.len();
        self.favorites
            .retain(|f| f.id != place.id && !f.matches_location(place.lat, place.lon));
        if self.favorites.len() != existing_len {
            return false;
        }
        place.updated_at_ms = now_ms();
        self.favorites.insert(0, place);
        self.favorites.truncate(MAX_FAVORITES);
        true
    }

    pub fn remove_favorite(&mut self, id: &str) -> bool {
        let before = self.favorites.len();
        self.favorites.retain(|f| f.id != id);
        self.favorites.len() != before
    }

    pub fn record_recent(&mut self, mut place: SavedPlace) {
        let name_key = place.name.trim().to_ascii_lowercase();
        self.recents.retain(|r| {
            !r.matches_location(place.lat, place.lon)
                && (name_key.is_empty() || r.name.trim().to_ascii_lowercase() != name_key)
        });
        place.updated_at_ms = now_ms();
        self.recents.insert(0, place);
        self.recents.truncate(MAX_RECENTS);
    }

    pub fn remove_recent(&mut self, id: &str) -> bool {
        let before = self.recents.len();
        self.recents.retain(|r| r.id != id);
        self.recents.len() != before
    }

    /// Searches saved Home, Work, Favorites, and Recents offline when cellular search is unavailable.
    pub fn search_local(&self, query: &str, origin_lat: f64, origin_lon: f64) -> Vec<SearchPlace> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut results: Vec<SearchPlace> = Vec::new();
        let candidates = self
            .home
            .iter()
            .map(|p| ("home", p))
            .chain(self.work.iter().map(|p| ("work", p)))
            .chain(self.favorites.iter().map(|p| ("favorite", p)))
            .chain(self.recents.iter().map(|p| ("recent", p)));

        for (category, place) in candidates {
            let name_lc = place.name.to_ascii_lowercase();
            let sub_lc = place.subtitle.to_ascii_lowercase();
            if !name_lc.contains(&needle) && !sub_lc.contains(&needle) {
                continue;
            }
            if results
                .iter()
                .any(|existing| place.matches_location(existing.lat, existing.lon))
            {
                continue;
            }
            results.push(SearchPlace {
                id: place.id.clone(),
                name: place.name.clone(),
                subtitle: place.subtitle.clone(),
                category: category.to_string(),
                lat: place.lat,
                lon: place.lon,
                distance_m: haversine_meters(origin_lat, origin_lon, place.lat, place.lon),
                detour_minutes: None,
            });
        }

        results.sort_by(|a, b| a.distance_m.total_cmp(&b.distance_m));
        results.truncate(6);
        results
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
