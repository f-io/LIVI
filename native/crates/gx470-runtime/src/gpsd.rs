// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gx470_canbox::livi_bridge::{LiviGnssPayload, LiviGpsPayload, LiviGpsPush, push_livi_http};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tracing::{debug, info, warn};

use crate::map_state::{haversine_meters, initial_bearing_deg};

const PARKED_LAT: f64 = 40.015_975;
const PARKED_LON: f64 = -105.278_528;
const PARKED_ALT_M: f64 = 1655.0;
const PARKED_HEADING_DEG: f64 = 74.3;

/// Active road-snapped route geometry for the demo driver simulator.
#[derive(Debug, Clone, PartialEq)]
pub struct MockRouteTrack {
    pub id: String,
    pub coords: Vec<[f64; 2]>,
    pub point_speeds_ms: Vec<f64>,
}

/// Interactive dev commands sent to `MockDriver`.
#[derive(Debug, Clone)]
pub enum MockDriverCmd {
    NudgeOffRoute { meters: f64 },
}

/// Simulates a vehicle cleanly parked on Canyon Boulevard until an active route starts,
/// then drives smoothly along the route geometry with forward tangent headings.
#[derive(Debug, Clone)]
pub struct MockDriver {
    lat: f64,
    lon: f64,
    alt_m: f64,
    heading_deg: f64,
    speed_ms: f64,
    route_id: Option<String>,
    coords: Vec<[f64; 2]>,
    point_speeds_ms: Vec<f64>,
    cum_dist_m: Vec<f64>,
    progress_m: f64,
    lateral_offset_m: f64,
}

impl Default for MockDriver {
    fn default() -> Self {
        Self {
            lat: PARKED_LAT,
            lon: PARKED_LON,
            alt_m: PARKED_ALT_M,
            heading_deg: PARKED_HEADING_DEG,
            speed_ms: 0.0,
            route_id: None,
            coords: Vec::new(),
            point_speeds_ms: Vec::new(),
            cum_dist_m: Vec::new(),
            progress_m: 0.0,
            lateral_offset_m: 0.0,
        }
    }
}

fn shortest_angle_delta(from_deg: f64, to_deg: f64) -> f64 {
    let mut d = (to_deg - from_deg).rem_euclid(360.0);
    if d > 180.0 {
        d -= 360.0;
    }
    d
}

impl MockDriver {
    pub fn set_route(&mut self, track: Option<MockRouteTrack>) {
        let Some(track) = track else {
            self.route_id = None;
            self.coords.clear();
            self.point_speeds_ms.clear();
            self.cum_dist_m.clear();
            self.progress_m = 0.0;
            self.speed_ms = 0.0;
            self.lateral_offset_m = 0.0;
            return;
        };

        if self.route_id.as_deref() == Some(track.id.as_str()) {
            return;
        }
        if track.coords.len() < 2 {
            self.set_route(None);
            return;
        }

        let mut cum = Vec::with_capacity(track.coords.len());
        cum.push(0.0);
        let mut total = 0.0;
        for w in track.coords.windows(2) {
            total += haversine_meters(w[0][1], w[0][0], w[1][1], w[1][0]);
            cum.push(total);
        }

        let seamless_reroute = self.speed_ms > 1.0
            && haversine_meters(self.lat, self.lon, track.coords[0][1], track.coords[0][0]) < 200.0;
        self.lat = track.coords[0][1];
        self.lon = track.coords[0][0];
        self.progress_m = 0.0;
        if !seamless_reroute {
            self.speed_ms = 0.0;
        }
        self.lateral_offset_m = 0.0;

        if let Some(ahead) = track
            .coords
            .iter()
            .skip(1)
            .find(|pt| haversine_meters(self.lat, self.lon, pt[1], pt[0]) >= 1.0)
        {
            self.heading_deg = initial_bearing_deg(self.lat, self.lon, ahead[1], ahead[0]);
        }

        self.route_id = Some(track.id);
        self.coords = track.coords;
        self.point_speeds_ms = track.point_speeds_ms;
        self.cum_dist_m = cum;
    }

    pub fn nudge_lateral(&mut self, meters: f64) {
        self.lateral_offset_m = meters;
    }

    pub fn total_distance_m(&self) -> f64 {
        self.cum_dist_m.last().copied().unwrap_or(0.0)
    }

    pub fn is_moving(&self) -> bool {
        let total = self.total_distance_m();
        self.coords.len() >= 2 && total >= 1.0 && self.progress_m < total - 0.5
    }

    pub fn current_fix(&self) -> GpsFix {
        let (lat, lon) = if self.lateral_offset_m.abs() > 0.1 {
            let perp = (self.heading_deg + 90.0).to_radians();
            let dn = self.lateral_offset_m * perp.cos();
            let de = self.lateral_offset_m * perp.sin();
            let cos_lat = self.lat.to_radians().cos().abs().max(0.1);
            (
                self.lat + dn / 111_132.92,
                self.lon + de / (111_320.0 * cos_lat),
            )
        } else {
            (self.lat, self.lon)
        };
        GpsFix {
            lat,
            lon,
            alt_m: Some(self.alt_m),
            speed_ms: Some(self.speed_ms),
            heading_deg: Some(self.heading_deg),
            accuracy_m: Some(2.4),
            satellites_used: 11,
            fix_mode: 3,
            connected: true,
            fix_ts_ms: now_ms(),
        }
    }

    pub fn step(&mut self, dt_s: f64) -> GpsFix {
        let total = self.total_distance_m();
        if self.coords.len() < 2 || total < 1.0 || self.progress_m >= total - 0.5 {
            if let Some(last) = self.coords.last()
                && total >= 1.0
                && self.progress_m >= total - 0.5
            {
                self.lat = last[1];
                self.lon = last[0];
                self.progress_m = total;
            }
            self.speed_ms = 0.0;
            return self.current_fix();
        }

        let dt = dt_s.clamp(0.0, 1.0);
        let cur_seg = self
            .cum_dist_m
            .partition_point(|&d| d < self.progress_m)
            .saturating_sub(1)
            .min(self.coords.len() - 2);
        let road_speed = self
            .point_speeds_ms
            .get(cur_seg)
            .copied()
            .filter(|v| v.is_finite() && *v > 1.0)
            .unwrap_or(12.5);
        let mut target_speed = road_speed;
        if cur_seg + 2 < self.coords.len() {
            let dist_to_corner = haversine_meters(
                self.lat,
                self.lon,
                self.coords[cur_seg + 1][1],
                self.coords[cur_seg + 1][0],
            );
            if dist_to_corner < 20.0 {
                let b0 = initial_bearing_deg(
                    self.coords[cur_seg][1],
                    self.coords[cur_seg][0],
                    self.coords[cur_seg + 1][1],
                    self.coords[cur_seg + 1][0],
                );
                let b1 = initial_bearing_deg(
                    self.coords[cur_seg + 1][1],
                    self.coords[cur_seg + 1][0],
                    self.coords[cur_seg + 2][1],
                    self.coords[cur_seg + 2][0],
                );
                if shortest_angle_delta(b0, b1).abs() > 30.0 {
                    target_speed = target_speed.min(9.5);
                }
            }
        }
        let rem = (total - self.progress_m).max(0.0);
        if rem < 35.0 {
            target_speed = target_speed.min(4.5 + (rem / 35.0) * 8.0);
        }

        let max_accel = 35.0 * dt;
        let max_decel = 8.0 * dt;
        if self.speed_ms < target_speed {
            self.speed_ms = (self.speed_ms + max_accel).min(target_speed);
        } else {
            self.speed_ms = (self.speed_ms - max_decel).max(target_speed);
        }
        self.progress_m = (self.progress_m + self.speed_ms * dt).min(total);

        let seg_idx = self
            .cum_dist_m
            .partition_point(|&d| d < self.progress_m)
            .saturating_sub(1)
            .min(self.coords.len() - 2);
        let d0 = self.cum_dist_m[seg_idx];
        let d1 = self.cum_dist_m[seg_idx + 1];
        let seg_len = d1 - d0;
        let t = if seg_len > 1e-4 {
            ((self.progress_m - d0) / seg_len).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let a = self.coords[seg_idx];
        let b = self.coords[seg_idx + 1];
        self.lat = a[1] + (b[1] - a[1]) * t;
        self.lon = a[0] + (b[0] - a[0]) * t;

        if seg_len >= 0.5 {
            let seg_bearing = initial_bearing_deg(a[1], a[0], b[1], b[0]);
            let blend = if dt == 0.0 { 1.0 } else { 1.0 - (-5.5 * dt).exp() };
            let delta = shortest_angle_delta(self.heading_deg, seg_bearing);
            self.heading_deg = (self.heading_deg + delta * blend).rem_euclid(360.0);
        }

        if self.progress_m >= total - 0.5
            && let Some(last) = self.coords.last()
        {
            self.lat = last[1];
            self.lon = last[0];
            self.progress_m = total;
            self.speed_ms = 0.0;
        }

        self.current_fix()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct GpsdConfig {
    pub addr: String,
    pub mock: bool,
}

impl Default for GpsdConfig {
    fn default() -> Self {
        Self {
            addr: "127.0.0.1:2947".to_string(),
            mock: false,
        }
    }
}

/// Latest parsed GPS telemetry from `gpsd` or mock overland drive simulation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpsFix {
    pub lat: f64,
    pub lon: f64,
    pub alt_m: Option<f64>,
    pub speed_ms: Option<f64>,
    pub heading_deg: Option<f64>,
    pub accuracy_m: Option<f64>,
    pub satellites_used: u32,
    pub fix_mode: u8,
    pub connected: bool,
    pub fix_ts_ms: u64,
}

impl Default for GpsFix {
    fn default() -> Self {
        Self {
            lat: 40.015,
            lon: -105.2705,
            alt_m: Some(1655.0),
            speed_ms: Some(0.0),
            heading_deg: Some(0.0),
            accuracy_m: None,
            satellites_used: 0,
            fix_mode: 0,
            connected: false,
            fix_ts_ms: 0,
        }
    }
}

impl GpsFix {
    pub fn has_fix(&self) -> bool {
        self.fix_mode >= 2 && self.lat.is_finite() && self.lon.is_finite()
    }

    pub fn speed_mph(&self) -> f64 {
        self.speed_ms.unwrap_or(0.0).max(0.0) * 2.236_936_29
    }

    pub fn elevation_ft(&self) -> i32 {
        (self.alt_m.unwrap_or(0.0) * 3.280_839_9).round() as i32
    }

    pub fn compass_cardinal(&self) -> &'static str {
        let deg = self.heading_deg.unwrap_or(0.0).rem_euclid(360.0);
        const DIRS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
        let idx = ((deg + 22.5) / 45.0).floor() as usize % 8;
        DIRS[idx]
    }

    pub fn fix_label(&self) -> String {
        if !self.connected {
            return "GPS WAIT".to_string();
        }
        match self.fix_mode {
            m if m >= 3 => format!("3D · {} SAT", self.satellites_used),
            2 => format!("2D · {} SAT", self.satellites_used),
            _ => "NO FIX".to_string(),
        }
    }

    pub fn to_livi_gps_push(&self) -> Option<LiviGpsPush> {
        if !self.has_fix() {
            return None;
        }
        let fix_mode = if self.fix_mode >= 3 { "3d" } else { "2d" };
        Some(LiviGpsPush {
            gps: LiviGpsPayload {
                lat: self.lat,
                lng: self.lon,
                alt: self.alt_m,
                heading: self.heading_deg,
                speed_ms: self.speed_ms,
                accuracy_m: self.accuracy_m,
                satellites: Some(self.satellites_used),
                fix_ts: (self.fix_ts_ms > 0).then_some(self.fix_ts_ms),
            },
            gnss: LiviGnssPayload {
                connected: self.connected,
                fix_quality: "gps".to_string(),
                fix_mode: fix_mode.to_string(),
                satellites_used: self.satellites_used,
            },
        })
    }
}

/// Rolling `gpsd` parser state combining `TPV` fixes with `SKY` satellite counts.
#[derive(Debug, Default, Clone)]
pub struct GpsState {
    pub last_fix: GpsFix,
    pub satellites_used: u32,
    pub connected: bool,
}

/// Parses a single JSON line from `gpsd` (`TPV` or `SKY`).
pub fn parse_gpsd_line(line: &str, state: &mut GpsState) -> Option<GpsFix> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let class = v.get("class").and_then(Value::as_str)?;
    match class {
        "SKY" => {
            state.connected = true;
            let used = v
                .get("uSat")
                .and_then(Value::as_u64)
                .map(|n| n as u32)
                .or_else(|| {
                    v.get("satellites").and_then(Value::as_array).map(|arr| {
                        arr.iter()
                            .filter(|s| s.get("used").and_then(Value::as_bool) == Some(true))
                            .count() as u32
                    })
                });
            if let Some(count) = used {
                state.satellites_used = count;
                state.last_fix.satellites_used = count;
                state.last_fix.connected = true;
                if state.last_fix.has_fix() {
                    return Some(state.last_fix.clone());
                }
            }
            None
        }
        "TPV" => {
            state.connected = true;
            let mode = v.get("mode").and_then(Value::as_u64).unwrap_or(0) as u8;
            let lat = v.get("lat").and_then(Value::as_f64);
            let lon = v.get("lon").and_then(Value::as_f64);
            let alt_m = v
                .get("altMSL")
                .or_else(|| v.get("altHAE"))
                .or_else(|| v.get("alt"))
                .and_then(Value::as_f64);
            let speed_ms = v.get("speed").and_then(Value::as_f64);
            let heading_deg = v.get("track").and_then(Value::as_f64);
            let epx = v.get("epx").and_then(Value::as_f64);
            let epy = v.get("epy").and_then(Value::as_f64);
            let accuracy_m = match (epx, epy) {
                (Some(x), Some(y)) => Some(x.max(y)),
                (Some(x), None) | (None, Some(x)) => Some(x),
                (None, None) => state.last_fix.accuracy_m,
            };

            state.last_fix.connected = true;
            state.last_fix.fix_mode = mode;
            state.last_fix.satellites_used = state.satellites_used;
            if let Some(lat) = lat {
                state.last_fix.lat = lat;
            }
            if let Some(lon) = lon {
                state.last_fix.lon = lon;
            }
            if alt_m.is_some() {
                state.last_fix.alt_m = alt_m;
            }
            if speed_ms.is_some() {
                state.last_fix.speed_ms = speed_ms;
            }
            if heading_deg.is_some() {
                state.last_fix.heading_deg = heading_deg;
            }
            state.last_fix.accuracy_m = accuracy_m;
            state.last_fix.fix_ts_ms = now_ms();

            if lat.is_some() && lon.is_some() {
                Some(state.last_fix.clone())
            } else {
                None
            }
        }
        "VERSION" | "DEVICES" | "WATCH" => {
            state.connected = true;
            None
        }
        _ => None,
    }
}

async fn push_gps_to_livi(livi_addr: &Option<String>, fix: &GpsFix, last_push_ms: &mut u64) {
    let Some(addr) = livi_addr else {
        return;
    };
    let now = now_ms();
    if now.saturating_sub(*last_push_ms) < 950 {
        return;
    }
    let Some(payload) = fix.to_livi_gps_push() else {
        return;
    };
    let Ok(json) = serde_json::to_string(&payload) else {
        return;
    };
    *last_push_ms = now;
    let addr = addr.clone();
    tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_millis(500), push_livi_http(&addr, &json)).await;
    });
}

/// Runs either a road-snapped mock demo driver loop or a live `gpsd` JSON stream client.
pub async fn run_gpsd_loop(
    cfg: GpsdConfig,
    tx: watch::Sender<GpsFix>,
    livi_addr: Option<String>,
    mut mock_route_rx: watch::Receiver<Option<MockRouteTrack>>,
    mut mock_cmd_rx: tokio::sync::mpsc::UnboundedReceiver<MockDriverCmd>,
) {
    let mut last_push_ms = 0u64;

    if cfg.mock {
        info!("Starting mock gpsd loop (road-snapped Boulder demo driver)");
        let mut driver = MockDriver::default();
        let initial_track = mock_route_rx.borrow_and_update().clone();
        if initial_track.is_some() {
            driver.set_route(initial_track);
        }
        let init_fix = driver.current_fix();
        let _ = tx.send(init_fix.clone());
        push_gps_to_livi(&livi_addr, &init_fix, &mut last_push_ms).await;

        let mut interval = tokio::time::interval(Duration::from_millis(100));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut idle_ticks = 0u32;

        loop {
            tokio::select! {
                changed = mock_route_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let track = mock_route_rx.borrow_and_update().clone();
                    driver.set_route(track);
                    idle_ticks = 0;
                    let fix = driver.current_fix();
                    let _ = tx.send(fix.clone());
                    push_gps_to_livi(&livi_addr, &fix, &mut last_push_ms).await;
                }
                cmd = mock_cmd_rx.recv() => {
                    if let Some(MockDriverCmd::NudgeOffRoute { meters }) = cmd {
                        driver.nudge_lateral(meters);
                        let fix = driver.current_fix();
                        let _ = tx.send(fix.clone());
                        push_gps_to_livi(&livi_addr, &fix, &mut last_push_ms).await;
                    }
                }
                _ = interval.tick() => {
                    if driver.is_moving() {
                        idle_ticks = 0;
                        let fix = driver.step(0.1);
                        let _ = tx.send(fix.clone());
                        push_gps_to_livi(&livi_addr, &fix, &mut last_push_ms).await;
                    } else {
                        idle_ticks = idle_ticks.saturating_add(1);
                        if idle_ticks >= 10 {
                            idle_ticks = 0;
                            let fix = driver.current_fix();
                            let _ = tx.send(fix.clone());
                            push_gps_to_livi(&livi_addr, &fix, &mut last_push_ms).await;
                        }
                    }
                }
            }
        }
        return;
    }

    let mut state = GpsState::default();
    loop {
        match tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(&cfg.addr)).await {
            Ok(Ok(stream)) => {
                info!(addr = %cfg.addr, "Connected to gpsd");
                let (reader_half, mut writer_half) = stream.into_split();
                if let Err(err) = writer_half
                    .write_all(b"?WATCH={\"enable\":true,\"json\":true}\n")
                    .await
                {
                    warn!(%err, "Failed writing gpsd WATCH request");
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    continue;
                }
                let mut lines = BufReader::new(reader_half).lines();
                loop {
                    match lines.next_line().await {
                        Ok(Some(line)) => {
                            if let Some(fix) = parse_gpsd_line(&line, &mut state) {
                                let _ = tx.send(fix.clone());
                                push_gps_to_livi(&livi_addr, &fix, &mut last_push_ms).await;
                            }
                        }
                        Ok(None) => {
                            debug!("gpsd closed connection; retrying");
                            break;
                        }
                        Err(err) => {
                            warn!(%err, "gpsd read error; reconnecting");
                            break;
                        }
                    }
                }
            }
            Ok(Err(err)) => {
                debug!(addr = %cfg.addr, %err, "gpsd unavailable; retrying in 3s");
            }
            Err(_) => {
                debug!(addr = %cfg.addr, "gpsd connect timed out; retrying in 3s");
            }
        }

        if state.connected {
            state.connected = false;
            state.last_fix.connected = false;
            let _ = tx.send(state.last_fix.clone());
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}
