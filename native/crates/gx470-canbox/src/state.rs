// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use serde::{Deserialize, Serialize};

/// Airflow distribution modes supported by the 2009 GX470 HVAC amplifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AirflowMode {
    Face,
    FaceFeet,
    Feet,
    FeetDefrost,
    Defrost,
}

impl AirflowMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Face => "Face",
            Self::FaceFeet => "Face + Feet",
            Self::Feet => "Feet",
            Self::FeetDefrost => "Feet + Defrost",
            Self::Defrost => "Defrost",
        }
    }

    pub fn cycle_next(self) -> Self {
        match self {
            Self::Face => Self::FaceFeet,
            Self::FaceFeet => Self::Feet,
            Self::Feet => Self::FeetDefrost,
            Self::FeetDefrost => Self::Face,
            Self::Defrost => Self::Face,
        }
    }
}

/// Decoded dual-zone climate state for the 2009 Lexus GX470.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClimateState {
    pub power: bool,
    pub ac_on: bool,
    pub auto_on: bool,
    pub dual_on: bool,
    pub recirc_on: bool,
    pub front_defrost: bool,
    pub rear_defrost: bool,
    /// Blower speed 0..=7.
    pub fan_speed: u8,
    /// Driver target temperature in °F (64 = LO, 65..=85, 86 = HI).
    pub driver_temp_f: u8,
    /// Passenger target temperature in °F (64 = LO, 65..=85, 86 = HI).
    pub passenger_temp_f: u8,
    pub airflow: AirflowMode,
    pub outside_temp_f: Option<i8>,
}

impl Default for ClimateState {
    fn default() -> Self {
        Self {
            power: true,
            ac_on: true,
            auto_on: true,
            dual_on: false,
            recirc_on: true,
            front_defrost: false,
            rear_defrost: false,
            fan_speed: 3,
            driver_temp_f: 70,
            passenger_temp_f: 70,
            airflow: AirflowMode::FaceFeet,
            outside_temp_f: Some(72),
        }
    }
}

impl ClimateState {
    pub fn format_temp(temp_f: u8) -> String {
        match temp_f {
            t if t <= 64 => "LO".to_string(),
            t if t >= 86 => "HI".to_string(),
            t => format!("{t}°F"),
        }
    }

    pub fn f_to_c(temp_f: u8) -> f32 {
        let clamped = temp_f.clamp(64, 86) as f32;
        let c = (clamped - 32.0) * 5.0 / 9.0;
        (c * 2.0).round() / 2.0
    }

    pub fn c_to_f(temp_c: f32) -> u8 {
        let f = (temp_c * 9.0 / 5.0 + 32.0).round() as i32;
        f.clamp(64, 86) as u8
    }
}

/// High-level AC commands sent from the headunit UI or LIVI CarPlay dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClimateCommand {
    PowerToggle,
    AcToggle,
    AutoToggle,
    DualToggle,
    RecircToggle,
    FrontDefrostToggle,
    RearDefrostToggle,
    FanUp,
    FanDown,
    SetFanSpeed(u8),
    DriverTempUp,
    DriverTempDown,
    PassengerTempUp,
    PassengerTempDown,
    ModeCycle,
    SetAirflow(AirflowMode),
}

/// Steering wheel audio/voice/phone buttons decoded from the GX470 bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SteeringKey {
    VolumeUp,
    VolumeDown,
    SeekUp,
    SeekDown,
    Mode,
    Voice,
    PhoneAccept,
    PhoneReject,
}

impl SteeringKey {
    /// Maps a GX470 steering wheel key to LIVI's telemetry `key` string.
    pub fn to_livi_key(self) -> &'static str {
        match self {
            Self::VolumeUp => "up",
            Self::VolumeDown => "down",
            Self::SeekUp => "next",
            Self::SeekDown => "prev",
            Self::Mode => "home",
            Self::Voice => "playPause",
            Self::PhoneAccept => "acceptPhone",
            Self::PhoneReject => "rejectPhone",
        }
    }
}

/// Transmission gear selector position for gear-aware UX and telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Gear {
    Park,
    Reverse,
    Neutral,
    Drive,
}

impl Gear {
    pub fn label(self) -> &'static str {
        match self {
            Self::Park => "P",
            Self::Reverse => "R",
            Self::Neutral => "N",
            Self::Drive => "D",
        }
    }
}

/// Severity threshold for vehicle vitals bars and alerts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u8)]
pub enum AlertLevel {
    Normal = 0,
    Warn = 1,
    Critical = 2,
}

impl AlertLevel {
    pub fn as_i32(self) -> i32 {
        self as i32
    }
}

/// Normalized bar ratio and alert state for a single vehicle vital reading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VitalMetric {
    pub fill_ratio: f32,
    pub level: AlertLevel,
    pub alert_text: Option<&'static str>,
}

/// Combined assessment of transmission, coolant, and battery vitals.
#[derive(Debug, Clone, PartialEq)]
pub struct VitalsAssessment {
    pub trans: VitalMetric,
    pub coolant: VitalMetric,
    pub battery: VitalMetric,
    pub highest: AlertLevel,
    pub summary: String,
}

/// Live vehicle telemetry displayed in the middle GX470 strip and forwarded to LIVI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VehicleTelemetry {
    pub trans_temp_f: u16,
    pub coolant_temp_f: u16,
    pub battery_v: f32,
    pub headlights_on: bool,
    pub reverse_gear: bool,
    pub gear: Gear,
    pub audio_volume: u8,
    pub audio_muted: bool,
}

impl Default for VehicleTelemetry {
    fn default() -> Self {
        Self {
            trans_temp_f: 175,
            coolant_temp_f: 192,
            battery_v: 14.1,
            headlights_on: false,
            reverse_gear: false,
            gear: Gear::Park,
            audio_volume: 42,
            audio_muted: false,
        }
    }
}

impl VehicleTelemetry {
    /// Computes normalized progress ratios and overheat/voltage alerts for the UI vitals card.
    pub fn assess_vitals(&self) -> VitalsAssessment {
        let trans_fill = ((f32::from(self.trans_temp_f) - 100.0) / 150.0).clamp(0.05, 1.0);
        let (trans_level, trans_alert) = if self.trans_temp_f >= 235 {
            (AlertLevel::Critical, Some("TRANS HOT"))
        } else if self.trans_temp_f >= 215 {
            (AlertLevel::Warn, Some("TRANS WARM"))
        } else {
            (AlertLevel::Normal, None)
        };
        let trans = VitalMetric {
            fill_ratio: trans_fill,
            level: trans_level,
            alert_text: trans_alert,
        };

        let coolant_fill = ((f32::from(self.coolant_temp_f) - 120.0) / 120.0).clamp(0.05, 1.0);
        let (coolant_level, coolant_alert) = if self.coolant_temp_f >= 225 {
            (AlertLevel::Critical, Some("COOLANT HOT"))
        } else if self.coolant_temp_f >= 212 {
            (AlertLevel::Warn, Some("COOLANT WARM"))
        } else {
            (AlertLevel::Normal, None)
        };
        let coolant = VitalMetric {
            fill_ratio: coolant_fill,
            level: coolant_level,
            alert_text: coolant_alert,
        };

        let batt_fill = ((self.battery_v - 11.0) / 4.0).clamp(0.05, 1.0);
        let (batt_level, batt_alert) = if self.battery_v < 11.6 {
            (AlertLevel::Critical, Some("LOW BATTERY"))
        } else if self.battery_v > 15.3 {
            (AlertLevel::Critical, Some("HIGH VOLTAGE"))
        } else if self.battery_v < 12.2 {
            (AlertLevel::Warn, Some("BATT LOW"))
        } else if self.battery_v > 14.9 {
            (AlertLevel::Warn, Some("BATT HIGH"))
        } else {
            (AlertLevel::Normal, None)
        };
        let battery = VitalMetric {
            fill_ratio: batt_fill,
            level: batt_level,
            alert_text: batt_alert,
        };

        let highest = trans.level.max(coolant.level).max(battery.level);
        let summary = [trans.alert_text, coolant.alert_text, battery.alert_text]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");

        VitalsAssessment {
            trans,
            coolant,
            battery,
            highest,
            summary,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrameDirection {
    Rx,
    Tx,
}

/// Recorded raw UART frame for the live hex inspector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawFrameLog {
    pub direction: FrameDirection,
    pub timestamp_ms: u64,
    pub bytes: Vec<u8>,
    pub summary: String,
}

impl RawFrameLog {
    pub fn hex_string(&self) -> String {
        self.bytes
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" ")
    }
}
