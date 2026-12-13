use crate::state::{AirflowMode, ClimateCommand, ClimateState, SteeringKey};
use bytes::{Buf, BytesMut};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const FRAME_SYNC: u8 = 0x2E;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProtocolProfile {
    RaiseToyota,
    SimpleSoftToyota,
}

impl ProtocolProfile {
    pub fn label(self) -> &'static str {
        match self {
            Self::RaiseToyota => "Raise (RZC) Toyota/GX470",
            Self::SimpleSoftToyota => "SimpleSoft (XP) Toyota/GX470",
        }
    }

    pub fn ac_tx_cmd_id(self) -> u8 {
        match self {
            Self::RaiseToyota => 0x8A,
            Self::SimpleSoftToyota => 0x3D,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("checksum mismatch: expected {expected:#04x}, got {actual:#04x}")]
    BadChecksum { expected: u8, actual: u8 },
    #[error("payload length {0} exceeds maximum")]
    InvalidLength(u8),
}

/// Raw 0x2E-framed UART packet used by Raise / SimpleSoft decoders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanboxFrame {
    pub msg_type: u8,
    pub payload: Vec<u8>,
}

impl CanboxFrame {
    pub fn new(msg_type: u8, payload: Vec<u8>) -> Self {
        Self { msg_type, payload }
    }

    /// Standard Raise/SimpleSoft checksum: bitwise NOT of (msg_type + len + sum(payload)) mod 256.
    pub fn compute_checksum(msg_type: u8, payload: &[u8]) -> u8 {
        let mut sum: u16 = msg_type as u16 + payload.len() as u16;
        for &b in payload {
            sum = sum.wrapping_add(b as u16);
        }
        (!(sum as u8)) & 0xFF
    }

    pub fn encode(&self) -> Vec<u8> {
        let len = self.payload.len() as u8;
        let csum = Self::compute_checksum(self.msg_type, &self.payload);
        let mut out = Vec::with_capacity(self.payload.len() + 4);
        out.push(FRAME_SYNC);
        out.push(self.msg_type);
        out.push(len);
        out.extend_from_slice(&self.payload);
        out.push(csum);
        out
    }
}

/// Streaming parser for 0x2E-framed UART bytes; skips noise and recovers from bad checksums.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: BytesMut,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    pub fn next_frame(&mut self) -> Result<Option<CanboxFrame>, ProtocolError> {
        loop {
            let Some(sync_pos) = self.buf.iter().position(|&b| b == FRAME_SYNC) else {
                self.buf.clear();
                return Ok(None);
            };
            if sync_pos > 0 {
                self.buf.advance(sync_pos);
            }
            // Minimum frame: [0x2E, type, len, checksum] = 4 bytes
            if self.buf.len() < 4 {
                return Ok(None);
            }
            let msg_type = self.buf[1];
            let len = self.buf[2];
            if len > 64 {
                self.buf.advance(1);
                return Err(ProtocolError::InvalidLength(len));
            }
            let total_len = 4 + len as usize;
            if self.buf.len() < total_len {
                return Ok(None);
            }
            let payload = self.buf[3..3 + len as usize].to_vec();
            let actual = self.buf[3 + len as usize];
            let expected = CanboxFrame::compute_checksum(msg_type, &payload);
            if actual != expected {
                // Drop only sync byte so we can re-sync on any embedded 0x2E
                self.buf.advance(1);
                return Err(ProtocolError::BadChecksum { expected, actual });
            }
            self.buf.advance(total_len);
            return Ok(Some(CanboxFrame { msg_type, payload }));
        }
    }
}

/// Decoded inbound events from the GX470 decoder box.
#[derive(Debug, Clone, PartialEq)]
pub enum DecodedEvent {
    Climate(ClimateState),
    Steering(SteeringKey),
    IgnitionAcc(bool),
    ReverseGear(bool),
    Headlights(bool),
    Unknown { msg_type: u8, payload: Vec<u8> },
}

/// Encodes a ClimateState into a Raise/SimpleSoft Toyota 0x28 AC status payload (5 bytes).
/// Byte 0: bit7=Power, bit6=A/C, bit5=Recirc, bit4=FrontDefrost, bit3=RearDefrost, bit2=Dual, bit1=Auto
/// Byte 1: bits 3..0 = Fan speed (0..=7), bits 6..4 = Airflow mode
/// Byte 2: Driver temp in °F (64=LO .. 86=HI)
/// Byte 3: Passenger temp in °F (64=LO .. 86=HI)
/// Byte 4: Outside temp (°C + 40 offset, or 0xFF if unavailable)
pub fn encode_climate_status(state: &ClimateState) -> CanboxFrame {
    let mut b0 = 0u8;
    if state.power { b0 |= 1 << 7; }
    if state.ac_on { b0 |= 1 << 6; }
    if state.recirc_on { b0 |= 1 << 5; }
    if state.front_defrost { b0 |= 1 << 4; }
    if state.rear_defrost { b0 |= 1 << 3; }
    if state.dual_on { b0 |= 1 << 2; }
    if state.auto_on { b0 |= 1 << 1; }

    let mode_bits = match state.airflow {
        AirflowMode::Face => 1u8,
        AirflowMode::FaceFeet => 2u8,
        AirflowMode::Feet => 3u8,
        AirflowMode::FeetDefrost => 4u8,
        AirflowMode::Defrost => 5u8,
    };
    let b1 = ((mode_bits & 0x07) << 4) | (state.fan_speed.min(7) & 0x0F);

    let b4 = match state.outside_temp_f {
        Some(f) => {
            let c = ((f as f32 - 32.0) * 5.0 / 9.0).round() as i32;
            (c + 40).clamp(0, 254) as u8
        }
        None => 0xFF,
    };

    CanboxFrame::new(0x28, vec![b0, b1, state.driver_temp_f, state.passenger_temp_f, b4])
}

/// Decodes an incoming Raise/SimpleSoft frame into a typed event.
pub fn decode_frame(frame: &CanboxFrame) -> DecodedEvent {
    match frame.msg_type {
        0x28 if frame.payload.len() >= 4 => {
            let b0 = frame.payload[0];
            let b1 = frame.payload[1];
            let driver_f = frame.payload[2].clamp(64, 86);
            let pass_f = frame.payload[3].clamp(64, 86);
            let outside_temp_f = frame.payload.get(4).and_then(|&v| {
                if v == 0xFF {
                    None
                } else {
                    let c = v as i32 - 40;
                    Some(((c as f32 * 9.0 / 5.0) + 32.0).round() as i8)
                }
            });
            let airflow = match (b1 >> 4) & 0x07 {
                1 => AirflowMode::Face,
                2 => AirflowMode::FaceFeet,
                3 => AirflowMode::Feet,
                4 => AirflowMode::FeetDefrost,
                5 => AirflowMode::Defrost,
                _ => AirflowMode::FaceFeet,
            };
            DecodedEvent::Climate(ClimateState {
                power: (b0 & (1 << 7)) != 0,
                ac_on: (b0 & (1 << 6)) != 0,
                recirc_on: (b0 & (1 << 5)) != 0,
                front_defrost: (b0 & (1 << 4)) != 0,
                rear_defrost: (b0 & (1 << 3)) != 0,
                dual_on: (b0 & (1 << 2)) != 0,
                auto_on: (b0 & (1 << 1)) != 0,
                fan_speed: (b1 & 0x0F).min(7),
                driver_temp_f: driver_f,
                passenger_temp_f: pass_f,
                airflow,
                outside_temp_f,
            })
        }
        0x20 if !frame.payload.is_empty() => {
            let key = match frame.payload[0] {
                0x01 => Some(SteeringKey::VolumeUp),
                0x02 => Some(SteeringKey::VolumeDown),
                0x03 => Some(SteeringKey::SeekUp),
                0x04 => Some(SteeringKey::SeekDown),
                0x07 => Some(SteeringKey::Mode),
                0x08 => Some(SteeringKey::Voice),
                0x09 => Some(SteeringKey::PhoneAccept),
                0x0A => Some(SteeringKey::PhoneReject),
                _ => None,
            };
            match key {
                Some(k) => DecodedEvent::Steering(k),
                None => DecodedEvent::Unknown {
                    msg_type: frame.msg_type,
                    payload: frame.payload.clone(),
                },
            }
        }
        0x24 if !frame.payload.is_empty() => {
            DecodedEvent::ReverseGear((frame.payload[0] & 0x01) != 0)
        }
        0x14 if !frame.payload.is_empty() => {
            DecodedEvent::Headlights((frame.payload[0] & 0x01) != 0)
        }
        _ => DecodedEvent::Unknown {
            msg_type: frame.msg_type,
            payload: frame.payload.clone(),
        },
    }
}

/// Encodes an AC button press/release pair for Raise (`0x8A`) or SimpleSoft (`0x3D`) Toyota boxes.
pub fn encode_climate_command(
    profile: ProtocolProfile,
    cmd: ClimateCommand,
) -> Vec<CanboxFrame> {
    let key_code = match cmd {
        ClimateCommand::PowerToggle => 0x01,
        ClimateCommand::AcToggle => 0x02,
        ClimateCommand::AutoToggle => 0x04,
        ClimateCommand::DualToggle => 0x05,
        ClimateCommand::RecircToggle => 0x07,
        ClimateCommand::FrontDefrostToggle => 0x06,
        ClimateCommand::RearDefrostToggle => 0x09,
        ClimateCommand::FanUp => 0x0A,
        ClimateCommand::FanDown => 0x0B,
        ClimateCommand::DriverTempUp => 0x0C,
        ClimateCommand::DriverTempDown => 0x0D,
        ClimateCommand::PassengerTempUp => 0x0E,
        ClimateCommand::PassengerTempDown => 0x0F,
        ClimateCommand::ModeCycle => 0x11,
        ClimateCommand::SetFanSpeed(lvl) => 0x20 + (lvl.min(7)),
        ClimateCommand::SetAirflow(mode) => match mode {
            AirflowMode::Face => 0x31,
            AirflowMode::FaceFeet => 0x32,
            AirflowMode::Feet => 0x33,
            AirflowMode::FeetDefrost => 0x34,
            AirflowMode::Defrost => 0x35,
        },
    };
    let msg_id = profile.ac_tx_cmd_id();
    vec![
        CanboxFrame::new(msg_id, vec![key_code, 0x01]), // Press
        CanboxFrame::new(msg_id, vec![key_code, 0x00]), // Release
    ]
}

/// Parses a space-separated hex string (e.g. "2E 28 05 C2 23 46 46 3E A1") into bytes.
pub fn parse_hex_bytes(input: &str) -> Result<Vec<u8>, String> {
    input
        .split_whitespace()
        .map(|tok| u8::from_str_radix(tok.trim_start_matches("0x"), 16).map_err(|e| e.to_string()))
        .collect()
}
