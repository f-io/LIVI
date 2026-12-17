// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::state::{AirflowMode, ClimateState, SteeringKey, VehicleTelemetry};
use serde::{Deserialize, Serialize};
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Mirrors LIVI's `TELEMETRY.md` `climate.*` contract (CarPlay Ultra two-way climate sync).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiviClimatePayload {
    pub source: String,
    pub on: bool,
    pub auto: bool,
    pub ac: bool,
    pub max_defrost: bool,
    pub recirculation: bool,
    pub zones_synced: bool,
    pub driver_target_c: f32,
    pub passenger_target_c: f32,
    pub fan_level: u8,
    pub fan_auto: bool,
    pub front_window_heating: u8,
    pub rear_window_heating: u8,
    pub vent_upper: bool,
    pub vent_middle: bool,
    pub vent_lower: bool,
    pub vents_auto: bool,
}

impl From<&ClimateState> for LiviClimatePayload {
    fn from(s: &ClimateState) -> Self {
        let (vent_upper, vent_middle, vent_lower) = match s.airflow {
            AirflowMode::Face => (false, true, false),
            AirflowMode::FaceFeet => (false, true, true),
            AirflowMode::Feet => (false, false, true),
            AirflowMode::FeetDefrost => (true, false, true),
            AirflowMode::Defrost => (true, false, false),
        };
        Self {
            source: "external".to_string(),
            on: s.power,
            auto: s.auto_on,
            ac: s.ac_on,
            max_defrost: s.front_defrost,
            recirculation: s.recirc_on,
            zones_synced: !s.dual_on,
            driver_target_c: ClimateState::f_to_c(s.driver_temp_f),
            passenger_target_c: ClimateState::f_to_c(s.passenger_temp_f),
            fan_level: s.fan_speed.min(7),
            fan_auto: s.auto_on,
            front_window_heating: u8::from(s.front_defrost),
            rear_window_heating: u8::from(s.rear_defrost),
            vent_upper,
            vent_middle,
            vent_lower,
            vents_auto: s.auto_on,
        }
    }
}

/// Top-level JSON pushed to LIVI's HTTP `/telemetry` endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiviTelemetryPush {
    pub climate: LiviClimatePayload,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ambient_c: Option<f32>,
    pub coolant_c: f32,
    pub transmission_c: f32,
    pub battery_v: f32,
    pub lights: bool,
    pub night_mode: bool,
    pub dark_mode: bool,
    pub reverse: bool,
    pub gear: String,
}

impl LiviTelemetryPush {
    pub fn from_gx470(climate: &ClimateState, tel: &VehicleTelemetry) -> Self {
        let gear = if tel.reverse_gear {
            "R"
        } else {
            tel.gear.label()
        };
        Self {
            climate: LiviClimatePayload::from(climate),
            ambient_c: climate
                .outside_temp_f
                .map(|f| ((f as f32 - 32.0) * 5.0 / 9.0 * 2.0).round() / 2.0),
            coolant_c: ((tel.coolant_temp_f as f32 - 32.0) * 5.0 / 9.0).round(),
            transmission_c: ((tel.trans_temp_f as f32 - 32.0) * 5.0 / 9.0).round(),
            battery_v: tel.battery_v,
            lights: tel.headlights_on,
            night_mode: tel.headlights_on,
            dark_mode: tel.headlights_on,
            reverse: tel.reverse_gear,
            gear: gear.to_string(),
        }
    }
}

/// GPS fix payload matching LIVI's `TELEMETRY.md` `gps.*` contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiviGpsPayload {
    pub lat: f64,
    pub lng: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accuracy_m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub satellites: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_ts: Option<u64>,
}

/// GNSS status payload matching LIVI's `TELEMETRY.md` `gnss` contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiviGnssPayload {
    pub connected: bool,
    pub fix_quality: String,
    pub fix_mode: String,
    pub satellites_used: u32,
}

/// Combined GPS + GNSS JSON pushed to LIVI's HTTP `/telemetry` endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiviGpsPush {
    pub gps: LiviGpsPayload,
    pub gnss: LiviGnssPayload,
}

/// Writes `state/climate.json` atomically so LIVI can restore or sync climate state.
pub async fn write_livi_climate_file(path: &Path, climate: &ClimateState) -> std::io::Result<()> {
    let payload = LiviClimatePayload::from(climate);
    let json = serde_json::to_string_pretty(&payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let tmp = path.with_extension("json.tmp");
    tokio::fs::write(&tmp, json).await?;
    tokio::fs::rename(&tmp, path).await
}

/// Pushes a JSON telemetry update directly to LIVI's `/telemetry` HTTP endpoint (e.g. `127.0.0.1:4000`).
pub async fn push_livi_http(addr: &str, body_json: &str) -> std::io::Result<()> {
    let mut stream = TcpStream::connect(addr).await?;
    let req = format!(
        "POST /telemetry HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_json}",
        body_json.len()
    );
    stream.write_all(req.as_bytes()).await?;
    let mut resp = [0u8; 128];
    let _ = stream.read(&mut resp).await;
    Ok(())
}

/// Pushes a steering-wheel key press (`{"key": "next"}`) to LIVI.
pub async fn push_livi_key(addr: &str, key: SteeringKey) -> std::io::Result<()> {
    let body = format!(r#"{{"key":"{}"}}"#, key.to_livi_key());
    push_livi_http(addr, &body).await
}
