// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use super::*;

pub(super) const SPEED: i64 = 3842;
const MAX_KPH: u32 = 300;

pub(super) fn vehicle_motion() -> Accessory {
    use Format::*;
    let max_mph = (f64::from(MAX_KPH) / KM_PER_MILE).round() as u32;
    let speed = |iid, kind, name, max: u32, initial: u32| {
        car(iid, kind, name, Uint32, Value::Int(initial.into())).up_to(max)
    };
    Accessory {
        name: "vehicle motion",
        iid: 3840,
        kind: 0x0900_0001,
        services: vec![Service {
            iid: 3841,
            kind: 0x1A00_0009,
            characteristics: vec![
                speed(SPEED, 0x3000_0046, "speedKmh", MAX_KPH, 0),
                speed(SPEED + 1, 0x3000_0047, "speedMph", max_mph, 0),
                speed(SPEED + 2, 0x3000_0048, "speedMaxKmh", MAX_KPH, MAX_KPH).fixed(),
                speed(SPEED + 3, 0x3000_0049, "speedMaxMph", max_mph, max_mph).fixed(),
                car(
                    SECONDARY_SPEED,
                    0x4600_0002,
                    "showSecondarySpeed",
                    Bool,
                    Value::Bool(false),
                ),
            ],
        }],
    }
}

pub(super) const SECONDARY_SPEED: i64 = SPEED + 4;
pub(super) const TARGET_SPEED: i64 = 5122;
pub(super) const CRUISE: [&str; 5] = ["unavailable", "off", "ready", "active", "unset"];

pub(super) fn driver_assistance() -> Accessory {
    use Format::*;
    let max_mph = (f64::from(MAX_KPH) / KM_PER_MILE).round() as u32;
    let speed = |iid, kind, name, max: u32, units| {
        car(iid, kind, name, Uint32, Value::Int(0))
            .up_to(max)
            .in_units(units)
    };
    Accessory {
        name: "driver assistance",
        iid: 5120,
        kind: 0x0E00_0001,
        services: vec![Service {
            iid: 5121,
            kind: 0x1E00_0004,
            characteristics: vec![
                speed(
                    TARGET_SPEED,
                    0x3000_0046,
                    "speedKMH",
                    MAX_KPH,
                    KILOMETERS_PER_HOUR,
                ),
                speed(
                    TARGET_SPEED + 1,
                    0x3000_0047,
                    "speedMPH",
                    max_mph,
                    MILES_PER_HOUR,
                ),
                car(
                    TARGET_SPEED + 2,
                    0x4500_0005,
                    "targetSpeedState",
                    Uint8,
                    Value::Int(0),
                )
                .up_to(CRUISE.len() as u32 - 1),
                car(
                    TARGET_SPEED + 3,
                    0x4500_001C,
                    "speedLimited",
                    Bool,
                    Value::Bool(false),
                ),
            ],
        }],
    }
}

pub(super) const TRANSMISSION: i64 = 5378;
pub(super) const GEAR_SHIFT: i64 = 5381;
pub(super) const DRIVE_MODE: i64 = 5383;
pub(super) const DRIVE_MODES: [&str; 4] = ["eco", "comfort", "sport", "individual"];
const MAX_GEAR: i64 = 10;

pub(super) fn drive_state() -> Accessory {
    use Format::*;
    let modes = DRIVE_MODES.iter().map(|m| Value::str(m)).collect();
    Accessory {
        name: "drive state",
        iid: 5376,
        kind: 0x0900_0003,
        services: vec![
            Service {
                iid: TRANSMISSION - 1,
                kind: 0x1A00_0003,
                characteristics: vec![
                    car(
                        TRANSMISSION,
                        0x4100_0011,
                        "transmissionMode",
                        Uint8,
                        Value::Int(NO_MODE),
                    )
                    .up_to(u8::MAX.into()),
                    car(
                        TRANSMISSION + 1,
                        0x4100_0012,
                        "gearPosition",
                        Uint8,
                        Value::Int(0),
                    )
                    .up_to(MAX_GEAR as u32),
                ],
            },
            Service {
                iid: GEAR_SHIFT - 1,
                kind: 0x1A00_0007,
                characteristics: vec![
                    car(
                        GEAR_SHIFT,
                        0x4100_0016,
                        "gearShiftRecommendation",
                        Int8,
                        Value::Int(0),
                    )
                    .between(-1.0, 1.0, 1.0),
                ],
            },
            Service {
                iid: DRIVE_MODE - 1,
                kind: 0x1A00_0008,
                characteristics: vec![
                    car(
                        DRIVE_MODE,
                        0x3000_0038,
                        "currentIndex",
                        Uint8,
                        Value::Int(0),
                    )
                    .up_to(DRIVE_MODES.len() as u32 - 1),
                    car(
                        DRIVE_MODE + 1,
                        0x3000_0037,
                        "identifiers",
                        Array,
                        Value::Array(modes),
                    )
                    .fixed(),
                    car(
                        DRIVE_MODE + 2,
                        0x3600_0023,
                        "hidden",
                        Bool,
                        Value::Bool(true),
                    ),
                ],
            },
        ],
    }
}

const NO_MODE: i64 = 0;

pub(super) fn transmission(gear: &serde_json::Value, reverse: bool) -> Option<(i64, i64)> {
    let letter = |c: u8| i64::from(c);
    if reverse {
        return Some((letter(b'R'), 0));
    }
    if let Some(n) = gear.as_i64() {
        return Some(match n {
            ..0 => (letter(b'R'), 0),
            0 => (letter(b'N'), 0),
            n => (NO_MODE, n.min(MAX_GEAR)),
        });
    }
    let name = gear.as_str()?.trim().to_ascii_uppercase();
    let mode = *name.as_bytes().first()?;
    if !b"PRNDSM".contains(&mode) {
        return None;
    }
    let position = name[1..].parse::<i64>().unwrap_or(0).clamp(0, MAX_GEAR);
    Some((letter(mode), position))
}

pub(super) const TURN_SIGNALS: i64 = 4610;
pub(super) const SIGNAL_OFF: i64 = 0;
pub(super) const SIGNAL_ON: i64 = 1;

pub(super) fn indicators() -> Accessory {
    use Format::*;
    let signal = |iid, kind, name| car(iid, kind, name, Uint8, Value::Int(SIGNAL_OFF)).up_to(1);
    Accessory {
        name: "indicators",
        iid: 4608,
        kind: 0x0190_0001,
        services: vec![
            Service {
                iid: 4609,
                kind: 0x2400_0001,
                characteristics: vec![
                    signal(TURN_SIGNALS, 0x5100_0001, "turnSignalLeft"),
                    signal(TURN_SIGNALS + 1, 0x5100_0002, "turnSignalRight"),
                ],
            },
            Service {
                iid: PROXIMITY - 1,
                kind: 0x2400_0002,
                characteristics: vec![
                    alert(PROXIMITY, 0x5100_0003, "proximityAlertRearLeft"),
                    alert(PROXIMITY + 1, 0x5100_0004, "proximityAlertRearRight"),
                ],
            },
            Service {
                iid: LANE_KEEP - 1,
                kind: 0x2400_0003,
                characteristics: vec![
                    signal(LANE_KEEP, 0x5100_0006, "laneKeepAlertLeft"),
                    signal(LANE_KEEP + 1, 0x5100_0007, "laneKeepAlertRight"),
                ],
            },
        ],
    }
}

pub(super) const PROXIMITY: i64 = 4613;
pub(super) const PROXIMITY_CRITICAL: u32 = 2;
pub(super) const LANE_KEEP: i64 = 4616;

fn alert(iid: i64, kind: i64, name: &'static str) -> Characteristic {
    car(iid, kind, name, Format::Uint8, Value::Int(SIGNAL_OFF)).up_to(PROXIMITY_CRITICAL)
}

pub(super) const CLOSURES: [(&str, &str); 6] = [
    ("frontLeft", "door_front_left"),
    ("frontRight", "door_front_right"),
    ("rearLeft", "door_rear_left"),
    ("rearRight", "door_rear_right"),
    ("hood", "hood"),
    ("trunk", "trunk"),
];
const CLOSURE_ACCESSORY: i64 = 4864;
pub(super) const LATCHED: bool = true;

pub(super) fn latch_iid(closure: usize) -> i64 {
    CLOSURE_ACCESSORY + 2 + 3 * closure as i64
}

pub(super) fn closures() -> Accessory {
    use Format::*;
    let closure = |n: usize, key: &'static str| {
        let iid = latch_iid(n);
        Service {
            iid: iid - 1,
            kind: 0x1D00_0001,
            characteristics: vec![
                car(iid, 0x4200_000B, "latchState", Bool, Value::Bool(LATCHED)),
                car(
                    iid + 1,
                    0x3600_0065,
                    "vehicleLayoutKey",
                    String,
                    Value::str(key),
                )
                .fixed(),
            ],
        }
    };
    Accessory {
        name: "closures",
        iid: CLOSURE_ACCESSORY,
        kind: 0x0D00_0001,
        services: CLOSURES
            .iter()
            .enumerate()
            .map(|(n, (_, key))| closure(n, key))
            .collect(),
    }
}
