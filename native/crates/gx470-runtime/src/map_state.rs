// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use serde::{Deserialize, Serialize};

use crate::gpsd::GpsFix;

/// Available MapLibre map layers for 1-tap switching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MapLayer {
    Vector,
    Satellite,
    Topo,
}

impl MapLayer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vector => "vector",
            Self::Satellite => "satellite",
            Self::Topo => "topo",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "satellite" | "sat" => Self::Satellite,
            "topo" | "overland" => Self::Topo,
            _ => Self::Vector,
        }
    }
}

/// Location dropped onto the map via long-press with reverse-geocoded label.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DroppedPin {
    pub name: String,
    pub subtitle: String,
    pub lat: f64,
    pub lon: f64,
    pub resolving: bool,
    pub distance_m: f64,
}

/// Destination shared from the user's phone via Tailscale / HTTP `/api/route-queue`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedDestination {
    pub id: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub queued_at_ms: u64,
}

/// Place returned from Photon geocoding search.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPlace {
    pub id: String,
    pub name: String,
    pub subtitle: String,
    pub category: String,
    pub lat: f64,
    pub lon: f64,
    pub distance_m: f64,
    #[serde(default)]
    pub detour_minutes: Option<u32>,
}

impl SearchPlace {
    pub fn distance_label(&self) -> String {
        ActiveRoute::format_distance_imperial(self.distance_m)
    }

    pub fn detour_label(&self) -> String {
        self.detour_minutes
            .map(|m| format!("+{m} min"))
            .unwrap_or_default()
    }
}

/// Route preference toggles applied when fetching or ranking alternatives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteOptions {
    pub avoid_tolls: bool,
    pub avoid_highways: bool,
}

/// Intermediate stop added along an active or previewed route.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteWaypoint {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

/// Single turn-lane arrow and whether it leads onto the maneuver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaneGuidance {
    pub indication: String,
    pub valid: bool,
}

/// Single turn-by-turn navigation maneuver step.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteStep {
    pub instruction: String,
    pub street_name: String,
    pub maneuver_type: String,
    pub modifier: String,
    pub icon_key: String,
    pub distance_m: f64,
    pub location: [f64; 2],
    #[serde(default)]
    pub exit_info: String,
    #[serde(default)]
    pub lanes: Vec<LaneGuidance>,
    #[serde(default)]
    pub speed_limit_mph: Option<u32>,
}

impl RouteStep {
    pub fn distance_label(&self) -> String {
        ActiveRoute::format_distance_imperial(self.distance_m)
    }
}

/// Active route rendered natively and summarized in the Slint HUD.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveRoute {
    pub destination_name: String,
    pub distance_m: f64,
    pub eta_minutes: u32,
    pub next_maneuver: String,
    pub next_street: String,
    pub coordinates: Vec<[f64; 2]>,
    #[serde(default)]
    pub duration_s: f64,
    #[serde(default)]
    pub next_icon: String,
    #[serde(default)]
    pub next_turn_distance_m: f64,
    #[serde(default)]
    pub then_maneuver: String,
    #[serde(default)]
    pub then_icon: String,
    #[serde(default)]
    pub steps: Vec<RouteStep>,
    #[serde(default)]
    pub is_offline: bool,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub waypoints: Vec<RouteWaypoint>,
    #[serde(default)]
    pub has_tolls: bool,
    #[serde(default)]
    pub has_highways: bool,
    #[serde(default)]
    pub dest_lat: f64,
    #[serde(default)]
    pub dest_lon: f64,
    #[serde(default)]
    pub segment_congestion: Vec<u8>,
    #[serde(default)]
    pub traffic_delay_minutes: i32,
    #[serde(default)]
    pub has_traffic_data: bool,
}

impl ActiveRoute {
    pub fn format_distance_imperial(meters: f64) -> String {
        let m = meters.max(0.0);
        if m < 160.0 {
            let feet = (((m * 3.280_839_9) / 50.0).round() * 50.0).max(50.0) as u32;
            format!("{feet} ft")
        } else {
            let miles = m / 1609.344;
            if miles < 10.0 {
                format!("{miles:.1} mi")
            } else {
                format!("{miles:.0} mi")
            }
        }
    }

    pub fn maneuver_icon_key(maneuver_type: &str, modifier: &str) -> &'static str {
        let mt = maneuver_type.trim().to_ascii_lowercase();
        let md = modifier.trim().to_ascii_lowercase();
        match mt.as_str() {
            "arrive" => "arrive",
            "roundabout" | "rotary" | "exit roundabout" | "exit rotary" => "roundabout",
            "merge" => "merge",
            "fork" => match md.as_str() {
                "left" | "slight left" | "sharp left" => "fork-left",
                _ => "fork-right",
            },
            _ => match md.as_str() {
                "uturn" => "uturn",
                "sharp left" => "sharp-left",
                "left" => "left",
                "slight left" => "slight-left",
                "sharp right" => "sharp-right",
                "right" => "right",
                "slight right" => "slight-right",
                _ => "straight",
            },
        }
    }

    pub fn distance_label(&self) -> String {
        Self::format_distance_imperial(self.distance_m)
    }

    pub fn eta_label(&self) -> String {
        if self.eta_minutes >= 60 {
            let hrs = self.eta_minutes / 60;
            let mins = self.eta_minutes % 60;
            format!("{hrs} hr {mins} min")
        } else {
            format!("{} min", self.eta_minutes.max(1))
        }
    }

    pub fn traffic_badge(&self) -> (&'static str, String) {
        if !self.has_traffic_data || self.is_offline {
            return ("", String::new());
        }
        if self.traffic_delay_minutes >= 8 {
            ("heavy", format!("+{} min traffic", self.traffic_delay_minutes))
        } else if self.traffic_delay_minutes >= 2 {
            (
                "moderate",
                format!("+{} min traffic", self.traffic_delay_minutes),
            )
        } else {
            ("clear", "Clear traffic".to_string())
        }
    }
}

/// Commands pushed from `gx470-runtime` to connected MapLibre Chromium tabs over `/ws/map`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum MapCommand {
    SetTheme {
        dark: bool,
    },
    SetLayer {
        layer: String,
    },
    SetFollow {
        follow: bool,
        pitch: f64,
    },
    Zoom {
        delta: f64,
    },
    Recenter,
    GpsUpdate {
        lat: f64,
        lon: f64,
        #[serde(rename = "headingDeg")]
        heading_deg: f64,
        #[serde(rename = "speedMs")]
        speed_ms: f64,
    },
    SetRoute {
        route: Option<ActiveRoute>,
    },
}

/// Events sent from MapLibre Chromium tabs to `gx470-runtime` over `/ws/map`.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum MapClientEvent {
    #[serde(rename_all = "camelCase")]
    Ready {
        #[serde(default)]
        has_pmtiles: bool,
        #[serde(default)]
        active_layer: String,
    },
    #[serde(rename_all = "camelCase")]
    CameraState {
        #[serde(default)]
        zoom: f64,
        #[serde(default)]
        pitch: f64,
        #[serde(default)]
        bearing: f64,
        #[serde(default)]
        follow: bool,
    },
}

const EARTH_RADIUS_M: f64 = 6_371_000.0;

pub fn haversine_meters(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let phi1 = lat1.to_radians();
    let phi2 = lat2.to_radians();
    let dphi = (lat2 - lat1).to_radians();
    let dlambda = (lon2 - lon1).to_radians();
    let a = (dphi * 0.5).sin().powi(2) + phi1.cos() * phi2.cos() * (dlambda * 0.5).sin().powi(2);
    let c = 2.0 * a.sqrt().atan2((1.0 - a).sqrt());
    EARTH_RADIUS_M * c
}

pub fn initial_bearing_deg(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let phi1 = lat1.to_radians();
    let phi2 = lat2.to_radians();
    let dlambda = (lon2 - lon1).to_radians();
    let y = dlambda.sin() * phi2.cos();
    let x = phi1.cos() * phi2.sin() - phi1.sin() * phi2.cos() * dlambda.cos();
    y.atan2(x).to_degrees().rem_euclid(360.0)
}

fn bearing_cardinal(deg: f64) -> &'static str {
    const DIRS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    let idx = ((deg + 22.5) / 45.0).floor() as usize % 8;
    DIRS[idx]
}

/// Builds a direct offline route summary & interpolated polyline when offline or before Valhalla responds.
pub fn build_offline_route(from: &GpsFix, dest: &QueuedDestination) -> ActiveRoute {
    let distance_m = haversine_meters(from.lat, from.lon, dest.lat, dest.lon);
    let bearing = initial_bearing_deg(from.lat, from.lon, dest.lat, dest.lon);
    let cardinal = bearing_cardinal(bearing);
    // 45 mph (~20.1168 m/s) conservative average for offline ETA estimation.
    let eta_minutes = (distance_m / (45.0 * 0.447_04) / 60.0).ceil().max(1.0) as u32;

    const STEPS: usize = 7;
    let mut coordinates = Vec::with_capacity(STEPS + 1);
    for i in 0..=STEPS {
        let t = i as f64 / STEPS as f64;
        let lon = from.lon + (dest.lon - from.lon) * t;
        let lat = from.lat + (dest.lat - from.lat) * t;
        coordinates.push([lon, lat]);
    }

    let next_maneuver = format!("Head {cardinal}");
    let next_street = format!("Toward {}", dest.name);
    let duration_s = distance_m / (45.0 * 0.447_04);
    let step = RouteStep {
        instruction: format!("{next_maneuver} toward {}", dest.name),
        street_name: next_street.clone(),
        maneuver_type: "depart".to_string(),
        modifier: "straight".to_string(),
        icon_key: "straight".to_string(),
        distance_m,
        location: [from.lon, from.lat],
        exit_info: String::new(),
        lanes: Vec::new(),
        speed_limit_mph: None,
    };

    ActiveRoute {
        destination_name: dest.name.clone(),
        distance_m,
        eta_minutes,
        next_maneuver,
        next_street,
        coordinates,
        duration_s,
        next_icon: "straight".to_string(),
        next_turn_distance_m: distance_m,
        then_maneuver: String::new(),
        then_icon: String::new(),
        steps: vec![step],
        is_offline: true,
        summary: "Direct".to_string(),
        waypoints: Vec::new(),
        has_tolls: false,
        has_highways: false,
        dest_lat: dest.lat,
        dest_lon: dest.lon,
        segment_congestion: Vec::new(),
        traffic_delay_minutes: 0,
        has_traffic_data: false,
    }
}
