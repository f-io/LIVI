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

/// Live vehicle telemetry displayed in the middle GX470 strip and forwarded to LIVI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VehicleTelemetry {
    pub trans_temp_f: u16,
    pub coolant_temp_f: u16,
    pub battery_v: f32,
    pub headlights_on: bool,
    pub reverse_gear: bool,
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
            audio_volume: 42,
            audio_muted: false,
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
