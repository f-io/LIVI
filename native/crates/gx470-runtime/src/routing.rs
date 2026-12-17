// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::HashSet;
use std::time::Duration;

use serde_json::Value;
use tracing::debug;

use crate::gpsd::GpsFix;
use crate::map_state::{
    ActiveRoute, LaneGuidance, QueuedDestination, RouteOptions, RouteStep, RouteWaypoint,
    SearchPlace, build_offline_route, haversine_meters, initial_bearing_deg,
};
use crate::tiles::lat_lon_to_world;

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            _ => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// Parses a Photon GeoJSON response into up to 6 sorted `SearchPlace` entries.
pub fn parse_photon_response(body: &[u8], origin_lat: f64, origin_lon: f64) -> Vec<SearchPlace> {
    let Ok(root) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let Some(features) = root.get("features").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut seen = HashSet::new();
    let mut places = Vec::new();

    for (idx, feat) in features.iter().enumerate() {
        let Some(coords) = feat
            .pointer("/geometry/coordinates")
            .and_then(Value::as_array)
        else {
            continue;
        };
        if coords.len() < 2 {
            continue;
        }
        let Some(lon) = coords[0].as_f64() else {
            continue;
        };
        let Some(lat) = coords[1].as_f64() else {
            continue;
        };

        let props = feat.get("properties").unwrap_or(&Value::Null);
        let str_prop = |k: &str| {
            props
                .get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };

        let street_line = match (str_prop("housenumber"), str_prop("street")) {
            (Some(num), Some(st)) => Some(format!("{num} {st}")),
            (None, Some(st)) => Some(st),
            _ => None,
        };
        let city = str_prop("city")
            .or_else(|| str_prop("town"))
            .or_else(|| str_prop("county"));
        let state = str_prop("state");

        let name = str_prop("name")
            .or_else(|| street_line.clone())
            .or_else(|| city.clone())
            .unwrap_or_else(|| "Destination".to_string());

        let mut parts = Vec::new();
        if let Some(ref st) = street_line
            && st != &name
        {
            parts.push(st.clone());
        }
        if let Some(ref c) = city
            && c != &name
        {
            parts.push(c.clone());
        }
        if let Some(ref s) = state
            && s != &name
        {
            parts.push(s.clone());
        }
        let subtitle = if parts.is_empty() {
            format!("{lat:.4}, {lon:.4}")
        } else {
            parts.join(", ")
        };

        let dedup_key = (name.to_ascii_lowercase(), subtitle.to_ascii_lowercase());
        if !seen.insert(dedup_key) {
            continue;
        }

        let category = str_prop("osm_value")
            .or_else(|| str_prop("osm_key"))
            .unwrap_or_else(|| "place".to_string());
        let distance_m = haversine_meters(origin_lat, origin_lon, lat, lon);

        places.push(SearchPlace {
            id: format!("photon-{idx}"),
            name,
            subtitle,
            category,
            lat,
            lon,
            distance_m,
            detour_minutes: None,
        });

        if places.len() >= 6 {
            break;
        }
    }

    places
}

/// Parses a Mapbox Search Box `/v1/forward` or Geocoding `/v6/{forward,reverse}` GeoJSON response.
pub fn parse_mapbox_search_response(
    body: &[u8],
    origin_lat: f64,
    origin_lon: f64,
) -> Vec<SearchPlace> {
    let Ok(root) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let Some(features) = root.get("features").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut places = Vec::new();
    for (idx, feat) in features.iter().enumerate() {
        let props = feat.get("properties").unwrap_or(&Value::Null);
        let coords = feat
            .pointer("/geometry/coordinates")
            .and_then(Value::as_array)
            .and_then(|c| {
                if c.len() >= 2 {
                    Some((c[0].as_f64()?, c[1].as_f64()?))
                } else {
                    None
                }
            })
            .or_else(|| {
                let c = props.get("coordinates")?;
                Some((c.get("longitude")?.as_f64()?, c.get("latitude")?.as_f64()?))
            });
        let Some((lon, lat)) = coords else {
            continue;
        };

        let name = props
            .get("name")
            .or_else(|| props.get("name_preferred"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Pinned Place")
            .to_string();

        let place_fmt = props
            .get("place_formatted")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let full_addr = props
            .get("full_address")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let raw_sub = if !full_addr.is_empty() {
            let trimmed = full_addr
                .strip_prefix(&name)
                .map(|rest| rest.trim_start_matches([',', ' ']))
                .unwrap_or(full_addr);
            if trimmed.is_empty() { place_fmt } else { trimmed }
        } else {
            place_fmt
        };
        let mut subtitle = raw_sub
            .strip_suffix(", United States")
            .or_else(|| raw_sub.strip_suffix(", USA"))
            .unwrap_or(raw_sub)
            .trim()
            .to_string();
        if subtitle.is_empty() {
            subtitle = format!("{lat:.4}, {lon:.4}");
        }

        let category = props
            .pointer("/poi_category/0")
            .or_else(|| props.get("feature_type"))
            .and_then(Value::as_str)
            .unwrap_or("place")
            .to_string();
        let id = props
            .get("mapbox_id")
            .or_else(|| feat.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("mapbox-{idx}"));

        places.push(SearchPlace {
            id,
            name,
            subtitle,
            category,
            lat,
            lon,
            distance_m: haversine_meters(origin_lat, origin_lon, lat, lon),
            detour_minutes: None,
        });

        if places.len() >= 6 {
            break;
        }
    }

    places
}

async fn fetch_mapbox_search(
    client: &reqwest::Client,
    url: &str,
    timeout_secs: u64,
    origin_lat: f64,
    origin_lon: f64,
) -> Vec<SearchPlace> {
    let Ok(Ok(resp)) =
        tokio::time::timeout(Duration::from_secs(timeout_secs), client.get(url).send()).await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(bytes) = resp.bytes().await else {
        return Vec::new();
    };
    parse_mapbox_search_response(&bytes, origin_lat, origin_lon)
}

/// Queries Mapbox Search Box / Geocoding v6 when `GX470_MAPBOX_TOKEN` is configured, falling back to Photon.
pub async fn search_places(
    client: &reqwest::Client,
    query: &str,
    bias_lat: f64,
    bias_lon: f64,
) -> Vec<SearchPlace> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let enc = percent_encode(q);
    if let Ok(token_raw) = std::env::var("GX470_MAPBOX_TOKEN") {
        let token = token_raw.trim();
        if !token.is_empty() {
            let sb_url = format!(
                "https://api.mapbox.com/search/searchbox/v1/forward?q={enc}&proximity={bias_lon:.5},{bias_lat:.5}&limit=8&access_token={token}"
            );
            let sb = fetch_mapbox_search(client, &sb_url, 5, bias_lat, bias_lon).await;
            if !sb.is_empty() {
                return sb;
            }
            let geo_url = format!(
                "https://api.mapbox.com/search/geocode/v6/forward?q={enc}&proximity={bias_lon:.5},{bias_lat:.5}&limit=8&autocomplete=true&access_token={token}"
            );
            let geo = fetch_mapbox_search(client, &geo_url, 5, bias_lat, bias_lon).await;
            if !geo.is_empty() {
                return geo;
            }
        }
    }

    let url = format!(
        "https://photon.komoot.io/api/?q={enc}&lat={bias_lat:.5}&lon={bias_lon:.5}&limit=8"
    );
    let Ok(Ok(resp)) = tokio::time::timeout(Duration::from_secs(5), client.get(&url).send()).await
    else {
        debug!("Photon search request timed out or failed");
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(bytes) = resp.bytes().await else {
        return Vec::new();
    };
    parse_photon_response(&bytes, bias_lat, bias_lon)
}

/// Reverse-geocodes `(lat, lon)` via Mapbox Geocoding v6 (when configured) or Photon, falling back to coordinates when offline.
pub async fn reverse_geocode(
    client: &reqwest::Client,
    lat: f64,
    lon: f64,
    origin_lat: f64,
    origin_lon: f64,
) -> SearchPlace {
    let fallback_dist = haversine_meters(origin_lat, origin_lon, lat, lon);
    if let Ok(token_raw) = std::env::var("GX470_MAPBOX_TOKEN") {
        let token = token_raw.trim();
        if !token.is_empty() {
            let mb_url = format!(
                "https://api.mapbox.com/search/geocode/v6/reverse?longitude={lon:.6}&latitude={lat:.6}&limit=1&access_token={token}"
            );
            if let Some(mut first) =
                fetch_mapbox_search(client, &mb_url, 4, origin_lat, origin_lon)
                    .await
                    .into_iter()
                    .next()
            {
                first.id = "dropped-pin".to_string();
                first.lat = lat;
                first.lon = lon;
                first.distance_m = fallback_dist;
                return first;
            }
        }
    }

    let url = format!(
        "https://photon.komoot.io/reverse?lon={lon:.6}&lat={lat:.6}&limit=1"
    );
    if let Ok(Ok(resp)) = tokio::time::timeout(Duration::from_secs(4), client.get(&url).send()).await
        && resp.status().is_success()
        && let Ok(bytes) = resp.bytes().await
        && let Some(mut first) = parse_photon_response(&bytes, origin_lat, origin_lon)
            .into_iter()
            .next()
    {
        // Keep exact tapped coordinates so the pin doesn't drift away from user finger
        first.id = "dropped-pin".to_string();
        first.lat = lat;
        first.lon = lon;
        first.distance_m = fallback_dist;
        return first;
    }

    SearchPlace {
        id: "dropped-pin".to_string(),
        name: "Dropped Pin".to_string(),
        subtitle: format!("{lat:.5}, {lon:.5}"),
        category: "pin".to_string(),
        lat,
        lon,
        distance_m: fallback_dist,
        detour_minutes: None,
    }
}

/// Estimates minimum lateral distance to the remaining active route and extra detour minutes.
pub fn estimate_route_detour_minutes(
    route: &ActiveRoute,
    start_idx: usize,
    place_lat: f64,
    place_lon: f64,
) -> (f64, u32) {
    if route.coordinates.is_empty() {
        return (0.0, 1);
    }
    let slice = &route.coordinates[start_idx.min(route.coordinates.len() - 1)..];
    let step = (slice.len() / 96).max(1);
    let mut min_dist_m = f64::INFINITY;
    for pt in slice.iter().step_by(step) {
        let d = haversine_meters(place_lat, place_lon, pt[1], pt[0]);
        if d < min_dist_m {
            min_dist_m = d;
        }
    }
    if let Some(last) = slice.last() {
        let d = haversine_meters(place_lat, place_lon, last[1], last[0]);
        if d < min_dist_m {
            min_dist_m = d;
        }
    }
    let detour_s = if min_dist_m <= 80.0 {
        60.0
    } else {
        // Round-trip off-corridor deviation (~25 mph arterial) plus a brief stop turn penalty.
        60.0 + (2.0 * min_dist_m) / 11.2
    };
    let detour_min = (detour_s / 60.0).ceil().clamp(1.0, 120.0) as u32;
    (min_dist_m, detour_min)
}

/// Queries Photon along the remaining route corridor and tags each result with `+N min` detour cost.
pub async fn search_places_along_route(
    client: &reqwest::Client,
    query: &str,
    route: &ActiveRoute,
    current_lat: f64,
    current_lon: f64,
) -> Vec<SearchPlace> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    if route.coordinates.len() < 2 {
        return search_places(client, q, current_lat, current_lon).await;
    }

    let cos_lat = current_lat.to_radians().cos().max(0.2);
    let nearest_idx = route
        .coordinates
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let da = (a[1] - current_lat).powi(2) + ((a[0] - current_lon) * cos_lat).powi(2);
            let db = (b[1] - current_lat).powi(2) + ((b[0] - current_lon) * cos_lat).powi(2);
            da.total_cmp(&db)
        })
        .map(|(i, _)| i)
        .unwrap_or(0);

    let mut anchors = vec![(current_lat, current_lon)];
    let rem_len = route.coordinates.len().saturating_sub(nearest_idx);
    if rem_len >= 4 {
        let mid_idx = nearest_idx + rem_len / 2;
        let mid = route.coordinates[mid_idx];
        if haversine_meters(current_lat, current_lon, mid[1], mid[0]) > 2500.0 {
            anchors.push((mid[1], mid[0]));
        }
    }

    let batches = futures_util::future::join_all(
        anchors
            .into_iter()
            .map(|(lat, lon)| search_places(client, q, lat, lon)),
    )
    .await;

    let mut seen: HashSet<(String, i64, i64)> = HashSet::new();
    let mut merged: Vec<SearchPlace> = Vec::new();
    for batch in batches {
        for mut place in batch {
            let key = (
                place.name.to_ascii_lowercase(),
                (place.lat * 1000.0).round() as i64,
                (place.lon * 1000.0).round() as i64,
            );
            if !seen.insert(key) {
                continue;
            }
            let (_off_m, detour_min) =
                estimate_route_detour_minutes(route, nearest_idx, place.lat, place.lon);
            place.distance_m = haversine_meters(current_lat, current_lon, place.lat, place.lon);
            place.detour_minutes = Some(detour_min);
            merged.push(place);
        }
    }

    merged.sort_by(|a, b| {
        a.detour_minutes
            .unwrap_or(u32::MAX)
            .cmp(&b.detour_minutes.unwrap_or(u32::MAX))
            .then_with(|| a.distance_m.total_cmp(&b.distance_m))
    });
    merged.truncate(6);
    merged
}

fn modifier_phrase(modifier: &str) -> &'static str {
    match modifier.trim().to_ascii_lowercase().as_str() {
        "left" => "left",
        "slight left" => "slight left",
        "sharp left" => "sharp left",
        "right" => "right",
        "slight right" => "slight right",
        "sharp right" => "sharp right",
        "uturn" => "U-turn",
        _ => "straight",
    }
}

fn format_step_instruction(
    maneuver_type: &str,
    modifier: &str,
    street: &str,
    dest_name: &str,
) -> String {
    let mt = maneuver_type.trim().to_ascii_lowercase();
    let mod_p = modifier_phrase(modifier);
    let onto = if street.is_empty() {
        String::new()
    } else {
        format!(" onto {street}")
    };

    match mt.as_str() {
        "arrive" => format!("Arrive at {dest_name}"),
        "depart" => {
            if street.is_empty() {
                format!("Head toward {dest_name}")
            } else {
                format!("Head on {street}")
            }
        }
        "turn" | "end of road" => format!("Turn {mod_p}{onto}"),
        "continue" | "new name" => {
            if street.is_empty() {
                "Continue straight".to_string()
            } else {
                format!("Continue onto {street}")
            }
        }
        "merge" => format!("Merge {mod_p}{onto}"),
        "on ramp" | "off ramp" => format!("Take ramp {mod_p}{onto}"),
        "fork" => format!("Keep {mod_p}{onto}"),
        "roundabout" | "rotary" => format!("Roundabout{onto}"),
        "exit roundabout" | "exit rotary" => format!("Exit roundabout{onto}"),
        _ => {
            if street.is_empty() {
                "Continue ahead".to_string()
            } else {
                format!("Follow {street}")
            }
        }
    }
}

fn normalize_lane_indication(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sharp left" => "sharp-left",
        "left" => "left",
        "slight left" => "slight-left",
        "sharp right" => "sharp-right",
        "right" => "right",
        "slight right" => "slight-right",
        "uturn" => "uturn",
        "straight" | "none" | "" => "straight",
        _ => "straight",
    }
}

fn pick_lane_indication(indications: &[Value], modifier: &str, valid: bool) -> String {
    let target = normalize_lane_indication(modifier);
    let mapped: Vec<&'static str> = indications
        .iter()
        .filter_map(Value::as_str)
        .map(normalize_lane_indication)
        .collect();
    if valid && mapped.contains(&target) {
        return target.to_string();
    }
    if let Some(&first_dir) = mapped.iter().find(|&&m| m != "straight") {
        return first_dir.to_string();
    }
    mapped
        .first()
        .copied()
        .unwrap_or("straight")
        .to_string()
}

fn extract_lanes_from_ix(ix: &Value, modifier: &str) -> Vec<LaneGuidance> {
    let Some(lanes_arr) = ix.get("lanes").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(lanes_arr.len().min(6));
    for lane in lanes_arr.iter().take(6) {
        let valid = lane.get("valid").and_then(Value::as_bool).unwrap_or(false);
        let indications = lane
            .get("indications")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        out.push(LaneGuidance {
            indication: pick_lane_indication(indications, modifier, valid),
            valid,
        });
    }
    out
}

fn parse_step_lanes(step: &Value, prev_step: Option<&Value>, modifier: &str) -> Vec<LaneGuidance> {
    if let Some(ix0) = step
        .get("intersections")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
    {
        let lanes = extract_lanes_from_ix(ix0, modifier);
        if !lanes.is_empty() {
            return lanes;
        }
    }
    if let Some(prev) = prev_step
        && let Some(prev_ixs) = prev.get("intersections").and_then(Value::as_array)
    {
        for ix in prev_ixs.iter().rev() {
            let lanes = extract_lanes_from_ix(ix, modifier);
            if !lanes.is_empty() {
                return lanes;
            }
        }
    }
    Vec::new()
}

fn parse_exit_info(step: &Value) -> String {
    if let Some(exits) = step
        .get("exits")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let short = exits.split(';').next().unwrap_or(exits).trim();
        return format!("Exit {short}");
    }
    if let Some(dests) = step
        .get("destinations")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let clean = dests.split(';').next().unwrap_or(dests).trim();
        let truncated: String = clean.chars().take(36).collect();
        return truncated;
    }
    String::new()
}

fn detect_road_classes(leg_steps: &[&Value]) -> (bool, bool) {
    let mut has_tolls = false;
    let mut has_highways = false;
    for st in leg_steps {
        if let Some(ixs) = st.get("intersections").and_then(Value::as_array) {
            for ix in ixs {
                if let Some(classes) = ix.get("classes").and_then(Value::as_array) {
                    for c in classes.iter().filter_map(Value::as_str) {
                        match c.to_ascii_lowercase().as_str() {
                            "toll" => has_tolls = true,
                            "motorway" => has_highways = true,
                            _ => {}
                        }
                    }
                }
            }
        }
        let name = st.get("name").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let rf = st.get("ref").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        if name.contains("toll") || name.contains("turnpike") || name.contains("express lane") {
            has_tolls = true;
        }
        if name.contains("interstate")
            || name.contains("freeway")
            || name.contains("expressway")
            || name.contains("turnpike")
            || rf.starts_with("i ")
            || rf.starts_with("i-")
            || rf.starts_with("us ")
        {
            has_highways = true;
        }
    }
    (has_tolls, has_highways)
}

#[inline]
fn round_to_5_mph(mph: f64) -> u32 {
    ((mph / 5.0).round() as i32 * 5).clamp(15, 75) as u32
}

fn parse_leg_maxspeed_mph(leg: &Value) -> Vec<Option<u32>> {
    let Some(arr) = leg.pointer("/annotation/maxspeed").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .map(|entry| {
            let spd = entry.get("speed").and_then(Value::as_f64)?;
            if !spd.is_finite() || spd <= 0.0 {
                return None;
            }
            let unit = entry.get("unit").and_then(Value::as_str).unwrap_or("km/h");
            let mph = if unit.eq_ignore_ascii_case("mph") {
                spd
            } else {
                spd * 0.621_371
            };
            Some(mph.round() as u32)
        })
        .collect()
}

fn parse_leg_congestion(leg: &Value) -> Vec<u8> {
    let Some(arr) = leg.pointer("/annotation/congestion").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .map(|v| match v.as_str().unwrap_or("low") {
            "moderate" => 1,
            "heavy" => 2,
            "severe" => 3,
            _ => 0,
        })
        .collect()
}

fn maxspeed_hint_for_slice(hints: &[Option<u32>]) -> Option<u32> {
    let mut vals: Vec<u32> = hints
        .iter()
        .copied()
        .flatten()
        .filter(|&v| (10..=85).contains(&v))
        .collect();
    if vals.is_empty() {
        return None;
    }
    vals.sort_unstable();
    Some(vals[vals.len() / 2])
}

fn infer_step_speed_limit_mph(
    step: &Value,
    step_dist_m: f64,
    step_dur_s: f64,
    mtype: &str,
    maxspeed_hint_mph: Option<u32>,
) -> Option<u32> {
    if mtype == "arrive" || step_dist_m < 15.0 {
        return None;
    }
    if let Some(v) = maxspeed_hint_mph
        && (10..=85).contains(&v)
    {
        return Some(round_to_5_mph(f64::from(v)));
    }
    let mut is_motorway = false;
    if let Some(ixs) = step.get("intersections").and_then(Value::as_array) {
        for ix in ixs {
            if let Some(classes) = ix.get("classes").and_then(Value::as_array)
                && classes
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|c| c.eq_ignore_ascii_case("motorway"))
            {
                is_motorway = true;
            }
        }
    }
    let name = step
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let rf = step
        .get("ref")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.contains("interstate")
        || name.contains("freeway")
        || name.contains("expressway")
        || name.contains("turnpike")
        || rf.starts_with("i ")
        || rf.starts_with("i-")
    {
        is_motorway = true;
    }
    let is_highway = !is_motorway
        && (!rf.is_empty()
            || name.contains("highway")
            || name.contains("boulevard")
            || name.contains("parkway"));
    let avg_mph = if step_dur_s > 1.0 && step_dist_m > 30.0 {
        (step_dist_m / step_dur_s) * 2.236_936
    } else {
        0.0
    };
    let raw = if is_motorway {
        if avg_mph > 1.0 {
            (avg_mph * 1.18).clamp(55.0, 75.0)
        } else {
            65.0
        }
    } else if is_highway {
        if avg_mph > 1.0 {
            (avg_mph * 1.18).clamp(30.0, 60.0)
        } else {
            40.0
        }
    } else if avg_mph > 1.0 {
        (avg_mph * 1.15).clamp(25.0, 45.0)
    } else {
        25.0
    };
    Some(round_to_5_mph(raw))
}

fn parse_single_osrm_route(
    route: &Value,
    dest_name: &str,
    waypoints: &[RouteWaypoint],
) -> Option<ActiveRoute> {
    let distance_m = route.get("distance").and_then(Value::as_f64).unwrap_or(0.0);
    let duration_s = route.get("duration").and_then(Value::as_f64).unwrap_or(0.0);

    let coord_vals = route
        .pointer("/geometry/coordinates")
        .and_then(Value::as_array)?;
    let mut coordinates = Vec::with_capacity(coord_vals.len());
    for pt in coord_vals {
        if let Some(arr) = pt.as_array()
            && arr.len() >= 2
            && let (Some(lon), Some(lat)) = (arr[0].as_f64(), arr[1].as_f64())
        {
            coordinates.push([lon, lat]);
        }
    }
    if coordinates.len() < 2 {
        return None;
    }

    let mut raw_steps: Vec<(&Value, Option<u32>)> = Vec::new();
    let mut summaries: Vec<String> = Vec::new();
    let mut segment_congestion: Vec<u8> = Vec::new();
    let mut saw_congestion_annotation = false;
    if let Some(legs) = route.get("legs").and_then(Value::as_array) {
        for leg in legs {
            if let Some(s) = leg
                .get("summary")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                summaries.push(s.to_string());
            }
            let leg_cong = parse_leg_congestion(leg);
            if !leg_cong.is_empty() {
                saw_congestion_annotation = true;
                segment_congestion.extend(leg_cong);
            }
            let maxspeeds = parse_leg_maxspeed_mph(leg);
            let mut cursor = 0usize;
            if let Some(leg_steps) = leg.get("steps").and_then(Value::as_array) {
                for st in leg_steps {
                    let segs = st
                        .pointer("/geometry/coordinates")
                        .and_then(Value::as_array)
                        .map(|a| a.len().saturating_sub(1))
                        .unwrap_or(0);
                    let hint = if !maxspeeds.is_empty() && segs > 0 && cursor < maxspeeds.len() {
                        let end = (cursor + segs).min(maxspeeds.len());
                        maxspeed_hint_for_slice(&maxspeeds[cursor..end])
                    } else {
                        None
                    };
                    cursor = cursor.saturating_add(segs);
                    raw_steps.push((st, hint));
                }
            }
        }
    }

    let raw_step_vals: Vec<&Value> = raw_steps.iter().map(|(st, _)| *st).collect();
    let heavy_or_severe = segment_congestion.iter().filter(|&&c| c >= 2).count();
    let moderate_cnt = segment_congestion.iter().filter(|&&c| c == 1).count();
    let total_cong_segs = segment_congestion.len().max(1);
    let duration_typical = route.get("duration_typical").and_then(Value::as_f64);
    let has_traffic_data = duration_typical.is_some() || saw_congestion_annotation;
    let traffic_delay_minutes = if let Some(typ) = duration_typical
        && typ.is_finite()
        && typ > 10.0
    {
        ((duration_s - typ) / 60.0).round().max(0.0) as i32
    } else if saw_congestion_annotation {
        let weighted = (heavy_or_severe as f64 * 0.45 + moderate_cnt as f64 * 0.15)
            / (total_cong_segs as f64);
        ((duration_s * weighted) / 60.0).round() as i32
    } else {
        0
    };
    if segment_congestion.iter().all(|&c| c == 0) {
        segment_congestion.clear();
    } else {
        segment_congestion.truncate(coordinates.len().saturating_sub(1));
    }
    let (has_tolls, has_highways) = detect_road_classes(&raw_step_vals);
    let mut steps = Vec::with_capacity(raw_steps.len());
    for (idx, (st, maxspeed_hint)) in raw_steps.iter().enumerate() {
        let street = st
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                st.get("ref")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("")
            .to_string();

        let dist = st.get("distance").and_then(Value::as_f64).unwrap_or(0.0);
        let step_dur_s = st.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
        let man = st.get("maneuver").unwrap_or(&Value::Null);
        let mtype = man
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("continue")
            .to_string();
        let modifier = man
            .get("modifier")
            .and_then(Value::as_str)
            .unwrap_or("straight")
            .to_string();
        let loc = man
            .get("location")
            .and_then(Value::as_array)
            .and_then(|a| {
                if a.len() >= 2 {
                    Some([a[0].as_f64()?, a[1].as_f64()?])
                } else {
                    None
                }
            })
            .unwrap_or(coordinates[0]);

        let icon_key = ActiveRoute::maneuver_icon_key(&mtype, &modifier).to_string();
        let instruction = format_step_instruction(&mtype, &modifier, &street, dest_name);
        let prev_step = idx.checked_sub(1).and_then(|p| raw_step_vals.get(p).copied());
        let lanes = parse_step_lanes(st, prev_step, &modifier);
        let exit_info = parse_exit_info(st);
        let speed_limit_mph =
            infer_step_speed_limit_mph(st, dist, step_dur_s, &mtype, *maxspeed_hint);

        steps.push(RouteStep {
            instruction,
            street_name: street,
            maneuver_type: mtype,
            modifier,
            icon_key,
            distance_m: dist,
            location: loc,
            exit_info,
            lanes,
            speed_limit_mph,
        });
    }

    let (next_maneuver, next_street, next_icon, next_turn_distance_m, then_maneuver, then_icon) =
        if steps.len() >= 2 {
            let upcoming = &steps[1];
            let turn_dist = steps[0].distance_m.max(0.0);
            let street = if upcoming.street_name.is_empty() {
                upcoming.instruction.clone()
            } else {
                upcoming.street_name.clone()
            };
            let (then_m, then_i) = steps
                .get(2)
                .map(|s| (s.instruction.clone(), s.icon_key.clone()))
                .unwrap_or_default();
            (
                upcoming.instruction.clone(),
                street,
                upcoming.icon_key.clone(),
                turn_dist,
                then_m,
                then_i,
            )
        } else if let Some(first) = steps.first() {
            (
                first.instruction.clone(),
                if first.street_name.is_empty() {
                    first.instruction.clone()
                } else {
                    first.street_name.clone()
                },
                first.icon_key.clone(),
                distance_m,
                String::new(),
                String::new(),
            )
        } else {
            (
                format!("Head toward {dest_name}"),
                dest_name.to_string(),
                "straight".to_string(),
                distance_m,
                String::new(),
                String::new(),
            )
        };

    let eta_minutes = (duration_s / 60.0).ceil().max(1.0) as u32;
    let summary = if !summaries.is_empty() {
        format!("Via {}", summaries.join(" · "))
    } else if !next_street.is_empty() {
        format!("Via {next_street}")
    } else {
        "Recommended".to_string()
    };
    let last_pt = coordinates.last().copied().unwrap_or(coordinates[0]);

    Some(ActiveRoute {
        destination_name: dest_name.to_string(),
        distance_m,
        eta_minutes,
        next_maneuver,
        next_street,
        coordinates,
        duration_s,
        next_icon,
        next_turn_distance_m,
        then_maneuver,
        then_icon,
        steps,
        is_offline: false,
        summary,
        waypoints: waypoints.to_vec(),
        has_tolls,
        has_highways,
        dest_lat: last_pt[1],
        dest_lon: last_pt[0],
        segment_congestion,
        traffic_delay_minutes,
        has_traffic_data,
    })
}

/// Decodes an encoded Valhalla polyline6 string into `[lon, lat]` coordinates.
pub fn decode_polyline6(encoded: &str) -> Vec<[f64; 2]> {
    let bytes = encoded.as_bytes();
    let mut idx = 0usize;
    let mut lat = 0_i64;
    let mut lon = 0_i64;
    let mut out = Vec::new();

    let next_delta = |idx: &mut usize| -> Option<i64> {
        let mut result = 0_i64;
        let mut shift = 0_u32;
        loop {
            let b = *bytes.get(*idx)? as i64 - 63;
            *idx += 1;
            if shift < 60 {
                result |= (b & 0x1f) << shift;
            }
            shift += 5;
            if b < 0x20 {
                break;
            }
        }
        Some(if (result & 1) != 0 {
            !(result >> 1)
        } else {
            result >> 1
        })
    };

    while idx < bytes.len() {
        let Some(dlat) = next_delta(&mut idx) else {
            break;
        };
        let Some(dlon) = next_delta(&mut idx) else {
            break;
        };
        lat = lat.saturating_add(dlat);
        lon = lon.saturating_add(dlon);
        out.push([(lon as f64) * 1e-6, (lat as f64) * 1e-6]);
    }
    out
}

fn valhalla_maneuver_kind(code: u64) -> (&'static str, &'static str) {
    match code {
        0..=3 => ("depart", "straight"),
        4..=6 => ("arrive", "straight"),
        9 => ("turn", "slight right"),
        10 => ("turn", "right"),
        11 => ("turn", "sharp right"),
        12 | 13 => ("turn", "uturn"),
        14 => ("turn", "sharp left"),
        15 => ("turn", "left"),
        16 => ("turn", "slight left"),
        17 => ("on ramp", "straight"),
        18 => ("on ramp", "right"),
        19 => ("on ramp", "left"),
        20 => ("off ramp", "right"),
        21 => ("off ramp", "left"),
        22 => ("fork", "straight"),
        23 => ("fork", "right"),
        24 => ("fork", "left"),
        25 => ("merge", "straight"),
        26 => ("roundabout", "straight"),
        27 => ("exit roundabout", "straight"),
        _ => ("continue", "straight"),
    }
}

fn parse_single_valhalla_trip(
    trip: &Value,
    dest_name: &str,
    waypoints: &[RouteWaypoint],
) -> Option<ActiveRoute> {
    let legs = trip.get("legs").and_then(Value::as_array)?;
    let unit_meters = match trip
        .get("units")
        .and_then(Value::as_str)
        .unwrap_or("kilometers")
    {
        "miles" | "mi" => 1609.344,
        _ => 1000.0,
    };
    let summary = trip.get("summary").unwrap_or(&Value::Null);
    let distance_m = summary
        .get("length")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        * unit_meters;
    let duration_s = summary
        .get("time")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);

    let mut coordinates: Vec<[f64; 2]> = Vec::new();
    let mut steps: Vec<RouteStep> = Vec::new();
    let mut has_tolls = false;
    let mut has_highways = false;
    let mut street_summaries: Vec<String> = Vec::new();

    for leg in legs {
        let shape_offset = coordinates.len();
        let leg_coords = leg
            .get("shape")
            .and_then(Value::as_str)
            .map(decode_polyline6)
            .unwrap_or_default();
        if leg_coords.is_empty() {
            continue;
        }
        if !coordinates.is_empty()
            && coordinates.last() == leg_coords.first()
        {
            coordinates.extend_from_slice(&leg_coords[1..]);
        } else {
            coordinates.extend_from_slice(&leg_coords);
        }

        if let Some(mans) = leg.get("maneuvers").and_then(Value::as_array) {
            for man in mans {
                let code = man.get("type").and_then(Value::as_u64).unwrap_or(8);
                let (mtype, modifier) = valhalla_maneuver_kind(code);
                let street = man
                    .get("street_names")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                if !street.is_empty()
                    && street_summaries.len() < 2
                    && !street_summaries.contains(&street)
                {
                    street_summaries.push(street.clone());
                }
                if man.get("toll").and_then(Value::as_bool).unwrap_or(false) {
                    has_tolls = true;
                }
                if man.get("highway").and_then(Value::as_bool).unwrap_or(false) {
                    has_highways = true;
                }
                let dist = man.get("length").and_then(Value::as_f64).unwrap_or(0.0) * unit_meters;
                let dur = man.get("time").and_then(Value::as_f64).unwrap_or(0.0);
                let begin_idx = man
                    .get("begin_shape_index")
                    .and_then(Value::as_u64)
                    .map(|u| shape_offset + (u as usize))
                    .unwrap_or(shape_offset);
                let loc = coordinates
                    .get(begin_idx)
                    .or_else(|| coordinates.first())
                    .copied()
                    .unwrap_or([0.0, 0.0]);
                let raw_inst = man
                    .get("instruction")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format_step_instruction(mtype, modifier, &street, dest_name));
                let exit_info = man
                    .get("sign")
                    .and_then(|s| s.get("exit_number_elements"))
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(|el| el.get("text"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                let icon_key = ActiveRoute::maneuver_icon_key(mtype, modifier).to_string();
                let spd = if dur > 2.0 && dist > 30.0 && mtype != "arrive" {
                    Some(round_to_5_mph(((dist / dur) * 2.236_936).clamp(25.0, 75.0)))
                } else {
                    None
                };

                steps.push(RouteStep {
                    instruction: raw_inst,
                    street_name: street,
                    maneuver_type: mtype.to_string(),
                    modifier: modifier.to_string(),
                    icon_key,
                    distance_m: dist,
                    location: loc,
                    exit_info,
                    lanes: Vec::new(),
                    speed_limit_mph: spd,
                });
            }
        }
    }

    if coordinates.len() < 2 {
        return None;
    }
    let last_pt = coordinates.last().copied().unwrap_or(coordinates[0]);
    let (next_maneuver, next_street, next_icon, next_turn_distance_m, then_maneuver, then_icon) =
        if steps.len() >= 2 {
            let up = &steps[1];
            let (tm, ti) = steps
                .get(2)
                .map(|s| (s.instruction.clone(), s.icon_key.clone()))
                .unwrap_or_default();
            (
                up.instruction.clone(),
                if up.street_name.is_empty() {
                    up.instruction.clone()
                } else {
                    up.street_name.clone()
                },
                up.icon_key.clone(),
                steps[0].distance_m.max(0.0),
                tm,
                ti,
            )
        } else if let Some(first) = steps.first() {
            (
                first.instruction.clone(),
                first.street_name.clone(),
                first.icon_key.clone(),
                distance_m,
                String::new(),
                String::new(),
            )
        } else {
            (
                format!("Head toward {dest_name}"),
                dest_name.to_string(),
                "straight".to_string(),
                distance_m,
                String::new(),
                String::new(),
            )
        };

    let summary_txt = if street_summaries.is_empty() {
        "Offline Valhalla".to_string()
    } else {
        format!("Via {}", street_summaries.join(" · "))
    };

    Some(ActiveRoute {
        destination_name: dest_name.to_string(),
        distance_m,
        eta_minutes: (duration_s / 60.0).ceil().max(1.0) as u32,
        next_maneuver,
        next_street,
        coordinates,
        duration_s,
        next_icon,
        next_turn_distance_m,
        then_maneuver,
        then_icon,
        steps,
        is_offline: false,
        summary: summary_txt,
        waypoints: waypoints.to_vec(),
        has_tolls,
        has_highways,
        dest_lat: last_pt[1],
        dest_lon: last_pt[0],
        segment_congestion: Vec::new(),
        traffic_delay_minutes: 0,
        has_traffic_data: false,
    })
}

/// Parses a Valhalla `/route` response (primary `trip` + up to 2 `alternates`).
pub fn parse_valhalla_routes(
    body: &[u8],
    dest_name: &str,
    waypoints: &[RouteWaypoint],
) -> Vec<ActiveRoute> {
    let Ok(root) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(trip) = root.get("trip")
        && let Some(route) = parse_single_valhalla_trip(trip, dest_name, waypoints)
    {
        out.push(route);
    }
    if let Some(alts) = root.get("alternates").and_then(Value::as_array) {
        for alt in alts.iter().take(2) {
            if let Some(trip) = alt.get("trip")
                && let Some(route) = parse_single_valhalla_trip(trip, dest_name, waypoints)
            {
                out.push(route);
            }
        }
    }
    out
}

/// Parses up to 3 alternative OSRM / Mapbox Directions routes into `ActiveRoute` candidates.
pub fn parse_osrm_routes(
    body: &[u8],
    dest_name: &str,
    waypoints: &[RouteWaypoint],
) -> Vec<ActiveRoute> {
    let Ok(root) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    if root.get("code").and_then(Value::as_str) != Some("Ok") {
        return Vec::new();
    }
    let Some(routes_arr) = root.get("routes").and_then(Value::as_array) else {
        return Vec::new();
    };
    routes_arr
        .iter()
        .take(3)
        .filter_map(|r| parse_single_osrm_route(r, dest_name, waypoints))
        .collect()
}

/// Parses an OSRM route JSON response into a road-snapped `ActiveRoute` with turn steps.
pub fn parse_osrm_route(body: &[u8], dest_name: &str) -> Option<ActiveRoute> {
    parse_osrm_routes(body, dest_name, &[]).into_iter().next()
}

pub fn rank_routes_for_options(mut routes: Vec<ActiveRoute>, options: RouteOptions) -> Vec<ActiveRoute> {
    routes.sort_by(|a, b| {
        let score = |r: &ActiveRoute| -> f64 {
            let mut s = r.duration_s;
            if options.avoid_tolls && r.has_tolls {
                s += 3600.0;
            }
            if options.avoid_highways && r.has_highways {
                s += 3600.0;
            }
            s
        };
        score(a).total_cmp(&score(b))
    });
    routes
}

fn build_offline_route_with_waypoints(
    from: &GpsFix,
    dest_name: &str,
    dest_lat: f64,
    dest_lon: f64,
    waypoints: &[RouteWaypoint],
) -> ActiveRoute {
    let mut route = build_offline_route(
        from,
        &QueuedDestination {
            id: "offline".to_string(),
            name: dest_name.to_string(),
            lat: dest_lat,
            lon: dest_lon,
            source: "headunit".to_string(),
            queued_at_ms: 0,
        },
    );
    if waypoints.is_empty() {
        return route;
    }
    let mut pts = Vec::with_capacity(waypoints.len() + 2);
    pts.push([from.lon, from.lat]);
    for wp in waypoints {
        pts.push([wp.lon, wp.lat]);
    }
    pts.push([dest_lon, dest_lat]);
    let mut dist = 0.0;
    for w in pts.windows(2) {
        dist += haversine_meters(w[0][1], w[0][0], w[1][1], w[1][0]);
    }
    route.coordinates = pts;
    route.distance_m = dist;
    route.duration_s = dist / (45.0 * 0.447_04);
    route.eta_minutes = (route.duration_s / 60.0).ceil().max(1.0) as u32;
    route.waypoints = waypoints.to_vec();
    route.segment_congestion.clear();
    route.summary = format!("Direct · {} stops", waypoints.len() + 1);
    route
}

/// Computes up to 3 road-snapped route alternatives (via Mapbox if token configured, else OSRM, with offline fallback).
pub async fn compute_route_alternatives(
    client: &reqwest::Client,
    from: &GpsFix,
    dest_name: &str,
    dest_lat: f64,
    dest_lon: f64,
    waypoints: &[RouteWaypoint],
    options: RouteOptions,
) -> Vec<ActiveRoute> {
    let mut coord_parts = Vec::with_capacity(waypoints.len() + 2);
    coord_parts.push(format!("{:.6},{:.6}", from.lon, from.lat));
    for wp in waypoints {
        coord_parts.push(format!("{:.6},{:.6}", wp.lon, wp.lat));
    }
    coord_parts.push(format!("{:.6},{:.6}", dest_lon, dest_lat));
    let coord_str = coord_parts.join(";");

    let mut excludes = Vec::new();
    if options.avoid_tolls {
        excludes.push("toll");
    }
    if options.avoid_highways {
        excludes.push("motorway");
    }
    let exclude_q = if excludes.is_empty() {
        String::new()
    } else {
        format!("&exclude={}", excludes.join(","))
    };

    if let Ok(token) = std::env::var("GX470_MAPBOX_TOKEN")
        && !token.trim().is_empty()
    {
        let url = format!(
            "https://api.mapbox.com/directions/v5/mapbox/driving-traffic/{coord_str}?alternatives=true&overview=full&geometries=geojson&steps=true&annotations=maxspeed,speed,congestion&access_token={}{exclude_q}",
            token.trim()
        );
        if let Ok(Ok(resp)) = tokio::time::timeout(Duration::from_secs(6), client.get(&url).send()).await
            && resp.status().is_success()
            && let Ok(bytes) = resp.bytes().await
        {
            let parsed = parse_osrm_routes(&bytes, dest_name, waypoints);
            if !parsed.is_empty() {
                return rank_routes_for_options(parsed, options);
            }
        }
    }

    if let Ok(valhalla_raw) = std::env::var("GX470_VALHALLA_URL") {
        let valhalla_base = valhalla_raw.trim().trim_end_matches('/');
        if !valhalla_base.is_empty() {
            let mut locations = Vec::with_capacity(waypoints.len() + 2);
            locations.push(serde_json::json!({ "lat": from.lat, "lon": from.lon }));
            for wp in waypoints {
                locations.push(serde_json::json!({ "lat": wp.lat, "lon": wp.lon }));
            }
            locations.push(serde_json::json!({ "lat": dest_lat, "lon": dest_lon }));
            let body = serde_json::json!({
                "locations": locations,
                "costing": "auto",
                "costing_options": {
                    "auto": {
                        "use_tolls": if options.avoid_tolls { 0.0 } else { 1.0 },
                        "use_highways": if options.avoid_highways { 0.0 } else { 1.0 },
                    }
                },
                "alternates": 2,
                "directions_options": { "units": "miles" }
            });
            let url = format!("{valhalla_base}/route");
            if let Ok(payload) = serde_json::to_vec(&body)
                && let Ok(Ok(resp)) = tokio::time::timeout(
                    Duration::from_secs(5),
                    client
                        .post(&url)
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                        .body(payload)
                        .send(),
                )
                .await
                && resp.status().is_success()
                && let Ok(bytes) = resp.bytes().await
            {
                let parsed = parse_valhalla_routes(&bytes, dest_name, waypoints);
                if !parsed.is_empty() {
                    return rank_routes_for_options(parsed, options);
                }
            }
        }
    }

    let custom_osrm = std::env::var("GX470_OSRM_URL")
        .ok()
        .filter(|s| !s.is_empty());
    let base = custom_osrm
        .as_deref()
        .unwrap_or("https://router.project-osrm.org")
        .trim_end_matches('/');

    // Custom self-hosted OSRM/Valhalla instances often support `&exclude=...`; public demo rejects it.
    if custom_osrm.is_some() && !exclude_q.is_empty() {
        let url_excl = format!(
            "{base}/route/v1/driving/{coord_str}?alternatives=3&overview=full&geometries=geojson&steps=true&annotations=speed{exclude_q}"
        );
        if let Ok(Ok(resp)) = tokio::time::timeout(Duration::from_secs(6), client.get(&url_excl).send()).await
            && resp.status().is_success()
            && let Ok(bytes) = resp.bytes().await
        {
            let parsed = parse_osrm_routes(&bytes, dest_name, waypoints);
            if !parsed.is_empty() {
                return rank_routes_for_options(parsed, options);
            }
        }
    }

    let url = format!(
        "{base}/route/v1/driving/{coord_str}?alternatives=3&overview=full&geometries=geojson&steps=true&annotations=speed"
    );
    if let Ok(Ok(resp)) = tokio::time::timeout(Duration::from_secs(6), client.get(&url).send()).await
        && resp.status().is_success()
        && let Ok(bytes) = resp.bytes().await
    {
        let parsed = parse_osrm_routes(&bytes, dest_name, waypoints);
        if !parsed.is_empty() {
            return rank_routes_for_options(parsed, options);
        }
    }

    vec![build_offline_route_with_waypoints(
        from, dest_name, dest_lat, dest_lon, waypoints,
    )]
}

/// Computes a real road-snapped route via OSRM, falling back cleanly to `build_offline_route`.
pub async fn compute_route(
    client: &reqwest::Client,
    from: &GpsFix,
    dest_name: &str,
    dest_lat: f64,
    dest_lon: f64,
) -> ActiveRoute {
    compute_route_alternatives(
        client,
        from,
        dest_name,
        dest_lat,
        dest_lon,
        &[],
        RouteOptions::default(),
    )
    .await
    .into_iter()
    .next()
    .unwrap_or_else(|| {
        build_offline_route_with_waypoints(from, dest_name, dest_lat, dest_lon, &[])
    })
}

/// Live remaining-distance, road snapping, speed-limit, & next-maneuver calculation for active guidance.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteProgress {
    pub closest_coord_idx: usize,
    pub remaining_distance_m: f64,
    pub remaining_minutes: u32,
    pub next_turn_distance_m: f64,
    pub next_maneuver: String,
    pub next_street: String,
    pub next_icon: String,
    pub then_maneuver: String,
    pub then_icon: String,
    pub upcoming_step_idx: usize,
    pub exit_info: String,
    pub lanes: Vec<LaneGuidance>,
    pub snapped_lat: f64,
    pub snapped_lon: f64,
    pub snapped_bearing_deg: f64,
    pub cross_track_m: f64,
    pub speed_limit_mph: Option<u32>,
    pub arrived: bool,
    pub reached_waypoint_idx: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffRouteAction {
    OnRoute,
    OffRoutePending,
    Reroute,
}

/// Hysteresis + cooldown tracker so minor GPS bounce never triggers spurious route recalculations.
#[derive(Debug, Clone, Default)]
pub struct OffRouteTracker {
    off_since_ms: Option<u64>,
    last_reroute_ms: u64,
    route_gen: u64,
}

#[inline]
fn angle_diff_deg(a: f64, b: f64) -> f64 {
    let mut d = (a - b).rem_euclid(360.0);
    if d > 180.0 {
        d = 360.0 - d;
    }
    d
}

impl OffRouteTracker {
    pub fn reset(&mut self, route_gen: u64) {
        self.off_since_ms = None;
        self.route_gen = route_gen;
    }

    pub fn evaluate(
        &mut self,
        route_gen: u64,
        now_ms: u64,
        is_offline: bool,
        arrived: bool,
        cross_track_m: f64,
        gps_heading_deg: Option<f64>,
        route_bearing_deg: f64,
        speed_ms: f64,
    ) -> OffRouteAction {
        if route_gen != self.route_gen {
            self.reset(route_gen);
        }
        if is_offline || arrived {
            self.off_since_ms = None;
            return OffRouteAction::OnRoute;
        }
        let wrong_way = speed_ms > 4.0
            && gps_heading_deg.is_some_and(|h| angle_diff_deg(h, route_bearing_deg) > 125.0);
        let is_off = cross_track_m > 45.0 || (wrong_way && cross_track_m > 22.0);
        if !is_off {
            self.off_since_ms = None;
            return OffRouteAction::OnRoute;
        }
        if self.last_reroute_ms > 0 && now_ms.saturating_sub(self.last_reroute_ms) < 8_000 {
            return OffRouteAction::OffRoutePending;
        }
        let since = *self.off_since_ms.get_or_insert(now_ms);
        let elapsed = now_ms.saturating_sub(since);
        if (cross_track_m > 90.0 && elapsed >= 500) || elapsed >= 2_500 {
            self.last_reroute_ms = now_ms;
            self.off_since_ms = None;
            return OffRouteAction::Reroute;
        }
        OffRouteAction::OffRoutePending
    }
}

/// Projects `(lat, lon)` onto segment `[a, b]` (`[lon, lat]`) in local tangent plane meters.
/// Returns `(snapped_lat, snapped_lon, distance_m, segment_bearing_deg)`.
pub fn project_onto_segment(lat: f64, lon: f64, a: [f64; 2], b: [f64; 2]) -> (f64, f64, f64, f64) {
    let cos_lat = (((a[1] + b[1]) * 0.5).to_radians().cos()).abs().max(0.1);
    let m_per_deg_lat = 111_132.92_f64;
    let m_per_deg_lon = 111_320.0_f64 * cos_lat;
    let dx_ab = (b[0] - a[0]) * m_per_deg_lon;
    let dy_ab = (b[1] - a[1]) * m_per_deg_lat;
    let dx_ap = (lon - a[0]) * m_per_deg_lon;
    let dy_ap = (lat - a[1]) * m_per_deg_lat;
    let len2 = dx_ab * dx_ab + dy_ab * dy_ab;
    let t = if len2 > 1e-6 {
        ((dx_ap * dx_ab + dy_ap * dy_ab) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let slat = a[1] + (b[1] - a[1]) * t;
    let slon = a[0] + (b[0] - a[0]) * t;
    let dist_m = haversine_meters(lat, lon, slat, slon);
    let bearing = if len2 > 0.25 {
        initial_bearing_deg(a[1], a[0], b[1], b[0])
    } else {
        0.0
    };
    (slat, slon, dist_m, bearing)
}

/// Precomputed world coordinates, cumulative distances, bounding box, and step indices for fast rendering & progress.
#[derive(Debug, Clone)]
pub struct RouteIndex {
    pub world_coords: Vec<(f64, f64)>,
    pub cum_dist_m: Vec<f64>,
    pub step_coords: Vec<usize>,
    pub min_wx: f64,
    pub max_wx: f64,
    pub min_wy: f64,
    pub max_wy: f64,
}

#[inline]
fn approx_dist2_deg(lat0: f64, lon0: f64, cos_lat: f64, lat1: f64, lon1: f64) -> f64 {
    let dlat = lat1 - lat0;
    let dlon = (lon1 - lon0) * cos_lat;
    dlat * dlat + dlon * dlon
}

fn nearest_coord_fast(
    coords: &[[f64; 2]],
    lat: f64,
    lon: f64,
    cos_lat: f64,
    start_idx: usize,
    end_idx: usize,
) -> usize {
    let len = coords.len();
    if len == 0 {
        return 0;
    }
    let lo = start_idx.min(len - 1);
    let hi = end_idx.min(len).max(lo + 1);
    let mut best_idx = lo;
    let mut best_d2 = f64::INFINITY;
    for (offset, pt) in coords[lo..hi].iter().enumerate() {
        let d2 = approx_dist2_deg(lat, lon, cos_lat, pt[1], pt[0]);
        if d2 < best_d2 {
            best_d2 = d2;
            best_idx = lo + offset;
        }
    }
    best_idx
}

impl RouteIndex {
    pub fn build(route: &ActiveRoute) -> Self {
        let n = route.coordinates.len();
        let mut world_coords = Vec::with_capacity(n);
        let mut cum_dist_m = Vec::with_capacity(n);
        let mut min_wx = 1.0_f64;
        let mut max_wx = 0.0_f64;
        let mut min_wy = 1.0_f64;
        let mut max_wy = 0.0_f64;

        let mut total = 0.0_f64;
        let mut prev: Option<[f64; 2]> = None;
        for &pt in &route.coordinates {
            let (wx, wy) = lat_lon_to_world(pt[1], pt[0]);
            world_coords.push((wx, wy));
            min_wx = min_wx.min(wx);
            max_wx = max_wx.max(wx);
            min_wy = min_wy.min(wy);
            max_wy = max_wy.max(wy);
            if let Some(p) = prev {
                total += haversine_meters(p[1], p[0], pt[1], pt[0]);
            }
            cum_dist_m.push(total);
            prev = Some(pt);
        }

        let mut step_coords = Vec::with_capacity(route.steps.len());
        if n > 0 && !route.steps.is_empty() {
            let mut cursor = 0usize;
            let mut cum_expected = 0.0_f64;
            for st in &route.steps {
                let cos_lat = st.location[1].to_radians().cos().abs().max(0.1);
                let est = cum_dist_m
                    .partition_point(|&d| d < cum_expected)
                    .min(n - 1)
                    .max(cursor);
                let win_lo = est.saturating_sub(128).max(cursor);
                let win_hi = (est + 256).min(n);
                let candidate = nearest_coord_fast(
                    &route.coordinates,
                    st.location[1],
                    st.location[0],
                    cos_lat,
                    win_lo,
                    win_hi,
                );
                let pt = route.coordinates[candidate];
                let idx = if haversine_meters(st.location[1], st.location[0], pt[1], pt[0]) <= 80.0
                    || (win_lo == cursor && win_hi == n)
                {
                    candidate
                } else {
                    nearest_coord_fast(
                        &route.coordinates,
                        st.location[1],
                        st.location[0],
                        cos_lat,
                        cursor,
                        n,
                    )
                };
                cursor = idx;
                cum_expected += st.distance_m.max(0.0);
                step_coords.push(idx);
            }
        }

        Self {
            world_coords,
            cum_dist_m,
            step_coords,
            min_wx,
            max_wx,
            min_wy,
            max_wy,
        }
    }
}

pub fn compute_route_progress_indexed(
    route: &ActiveRoute,
    index: &RouteIndex,
    gps: &GpsFix,
    hint_idx: usize,
) -> RouteProgress {
    let n = route.coordinates.len();
    if n == 0 {
        return RouteProgress {
            closest_coord_idx: 0,
            remaining_distance_m: route.distance_m,
            remaining_minutes: route.eta_minutes.max(1),
            next_turn_distance_m: route.next_turn_distance_m,
            next_maneuver: route.next_maneuver.clone(),
            next_street: route.next_street.clone(),
            next_icon: route.next_icon.clone(),
            then_maneuver: route.then_maneuver.clone(),
            then_icon: route.then_icon.clone(),
            upcoming_step_idx: 0,
            exit_info: route.steps.first().map(|s| s.exit_info.clone()).unwrap_or_default(),
            lanes: route.steps.first().map(|s| s.lanes.clone()).unwrap_or_default(),
            snapped_lat: gps.lat,
            snapped_lon: gps.lon,
            snapped_bearing_deg: gps.heading_deg.unwrap_or(0.0),
            cross_track_m: 0.0,
            speed_limit_mph: route.steps.first().and_then(|s| s.speed_limit_mph),
            arrived: false,
            reached_waypoint_idx: None,
        };
    }

    let cos_lat = gps.lat.to_radians().cos().abs().max(0.1);
    let win_lo = hint_idx.saturating_sub(32).min(n - 1);
    let win_hi = (hint_idx + 256).min(n);
    let local_best = nearest_coord_fast(&route.coordinates, gps.lat, gps.lon, cos_lat, win_lo, win_hi);
    let local_pt = route.coordinates[local_best];
    let closest_idx = if haversine_meters(gps.lat, gps.lon, local_pt[1], local_pt[0]) <= 150.0
        || (win_lo == 0 && win_hi == n)
    {
        local_best
    } else {
        nearest_coord_fast(&route.coordinates, gps.lat, gps.lon, cos_lat, 0, n)
    };

    let (snapped_lat, snapped_lon, cross_track_m, mut snapped_bearing_deg) = if n >= 2 {
        let mut best: Option<(f64, f64, f64, f64)> = None;
        for &seg_start in [closest_idx.saturating_sub(1), closest_idx].iter() {
            if seg_start + 1 < n {
                let cand = project_onto_segment(
                    gps.lat,
                    gps.lon,
                    route.coordinates[seg_start],
                    route.coordinates[seg_start + 1],
                );
                if best.is_none_or(|b| cand.2 < b.2) {
                    best = Some(cand);
                }
            }
        }
        best.unwrap_or((
            route.coordinates[closest_idx][1],
            route.coordinates[closest_idx][0],
            haversine_meters(
                gps.lat,
                gps.lon,
                route.coordinates[closest_idx][1],
                route.coordinates[closest_idx][0],
            ),
            gps.heading_deg.unwrap_or(0.0),
        ))
    } else {
        (
            route.coordinates[0][1],
            route.coordinates[0][0],
            haversine_meters(gps.lat, gps.lon, route.coordinates[0][1], route.coordinates[0][0]),
            gps.heading_deg.unwrap_or(0.0),
        )
    };
    if snapped_bearing_deg == 0.0 && n >= 2 {
        let a = route.coordinates[closest_idx.min(n - 2)];
        let b = route.coordinates[(closest_idx + 1).min(n - 1)];
        if haversine_meters(a[1], a[0], b[1], b[0]) >= 0.5 {
            snapped_bearing_deg = initial_bearing_deg(a[1], a[0], b[1], b[0]);
        } else {
            snapped_bearing_deg = gps.heading_deg.unwrap_or(0.0);
        }
    }

    let total_m = index.cum_dist_m.last().copied().unwrap_or(0.0);
    let covered_m = index.cum_dist_m.get(closest_idx).copied().unwrap_or(0.0);
    let acc = (total_m - covered_m).max(0.0);

    let lead_in = if closest_idx + 1 < n {
        let next_pt = route.coordinates[closest_idx + 1];
        let cur_pt = route.coordinates[closest_idx];
        let seg = haversine_meters(cur_pt[1], cur_pt[0], next_pt[1], next_pt[0]);
        let direct = haversine_meters(gps.lat, gps.lon, next_pt[1], next_pt[0]);
        (direct - seg).max(0.0)
    } else {
        haversine_meters(
            gps.lat,
            gps.lon,
            route.coordinates[closest_idx][1],
            route.coordinates[closest_idx][0],
        )
    };

    let remaining_distance_m = (acc + lead_in).max(0.0);
    let direct_dest_m = route
        .coordinates
        .last()
        .map(|p| haversine_meters(gps.lat, gps.lon, p[1], p[0]))
        .unwrap_or(remaining_distance_m);
    let arrived = remaining_distance_m <= 35.0 && direct_dest_m <= 35.0 && route.distance_m >= 20.0;
    let reached_waypoint_idx = route
        .waypoints
        .first()
        .and_then(|wp| (haversine_meters(gps.lat, gps.lon, wp.lat, wp.lon) <= 40.0).then_some(0));

    let remaining_minutes = if route.distance_m > 1.0 && route.duration_s > 0.0 {
        let frac = (remaining_distance_m / route.distance_m).clamp(0.0, 1.0);
        ((route.duration_s * frac) / 60.0).ceil().max(1.0) as u32
    } else {
        route.eta_minutes.max(1)
    };

    if route.steps.len() >= 2 && index.step_coords.len() == route.steps.len() {
        let upcoming_idx = (index.step_coords[1..]
            .partition_point(|&c| c <= closest_idx)
            + 1)
        .min(route.steps.len() - 1);

        let target_coord = index.step_coords[upcoming_idx];
        let next_turn_distance_m = if target_coord <= closest_idx {
            haversine_meters(
                gps.lat,
                gps.lon,
                route.steps[upcoming_idx].location[1],
                route.steps[upcoming_idx].location[0],
            )
        } else {
            let target_cum = index.cum_dist_m.get(target_coord).copied().unwrap_or(total_m);
            (target_cum - covered_m).max(0.0)
        };

        let st = &route.steps[upcoming_idx];
        let next_street = if st.street_name.is_empty() {
            st.instruction.clone()
        } else {
            st.street_name.clone()
        };
        let (then_maneuver, then_icon) = route
            .steps
            .get(upcoming_idx + 1)
            .map(|nxt| (nxt.instruction.clone(), nxt.icon_key.clone()))
            .unwrap_or_default();

        let speed_limit_mph = upcoming_idx
            .checked_sub(1)
            .and_then(|i| route.steps.get(i))
            .and_then(|s| s.speed_limit_mph)
            .or_else(|| st.speed_limit_mph)
            .or_else(|| route.steps.iter().find_map(|s| s.speed_limit_mph));

        return RouteProgress {
            closest_coord_idx: closest_idx,
            remaining_distance_m,
            remaining_minutes,
            next_turn_distance_m,
            next_maneuver: st.instruction.clone(),
            next_street,
            next_icon: st.icon_key.clone(),
            then_maneuver,
            then_icon,
            upcoming_step_idx: upcoming_idx,
            exit_info: st.exit_info.clone(),
            lanes: st.lanes.clone(),
            snapped_lat,
            snapped_lon,
            snapped_bearing_deg,
            cross_track_m,
            speed_limit_mph,
            arrived,
            reached_waypoint_idx,
        };
    }

    RouteProgress {
        closest_coord_idx: closest_idx,
        remaining_distance_m,
        remaining_minutes,
        next_turn_distance_m: remaining_distance_m,
        next_maneuver: route.next_maneuver.clone(),
        next_street: route.next_street.clone(),
        next_icon: if route.next_icon.is_empty() {
            "straight".to_string()
        } else {
            route.next_icon.clone()
        },
        then_maneuver: String::new(),
        then_icon: String::new(),
        upcoming_step_idx: 0,
        exit_info: route.steps.first().map(|s| s.exit_info.clone()).unwrap_or_default(),
        lanes: route.steps.first().map(|s| s.lanes.clone()).unwrap_or_default(),
        snapped_lat,
        snapped_lon,
        snapped_bearing_deg,
        cross_track_m,
        speed_limit_mph: route.steps.first().and_then(|s| s.speed_limit_mph),
        arrived,
        reached_waypoint_idx,
    }
}

pub fn compute_route_progress(route: &ActiveRoute, gps: &GpsFix) -> RouteProgress {
    let index = RouteIndex::build(route);
    compute_route_progress_indexed(route, &index, gps, 0)
}
