// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use super::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Engines {
    pub combustion: Option<Rpm>,
    pub electric: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rpm {
    pub max: u32,
    pub redline: u32,
}

pub(super) const ENGINE_RPM: i64 = 2562;
pub(super) const ENGINE_POWER: i64 = 2818;
pub(super) const COOLANT: i64 = 2566;
pub(super) const RPM_REDLINE_IID: i64 = 2564;
pub(super) const COOLANT_MARKERS: (f64, f64) = (60.0, 115.0);

pub(super) fn combustion_engine(rpm: Rpm) -> Accessory {
    use Format::*;
    let max = rpm.max.max(1);
    let speed = |iid, kind, name, initial: u32| {
        car(iid, kind, name, Uint32, Value::Int(initial.min(max).into()))
            .up_to(max)
            .in_units(REVOLUTIONS_PER_MINUTE)
    };
    let temperature = |iid, kind, name, initial: f64| {
        car(iid, kind, name, Float, Value::Real(initial))
            .between(-40.0, 200.0, 1.0)
            .in_units(CELSIUS)
    };
    Accessory {
        name: "combustion engine",
        iid: 2560,
        kind: 0x0900_0005,
        services: vec![
            Service {
                iid: 2561,
                kind: 0x1A00_000F,
                characteristics: vec![
                    speed(ENGINE_RPM, 0x3000_0024, "rotationalSpeed", 0),
                    speed(2563, 0x3000_004E, "rotationalSpeedMax", max).fixed(),
                    speed(
                        RPM_REDLINE_IID,
                        0x3000_004F,
                        "rotationalSpeedMarkerRedline",
                        rpm.redline,
                    )
                    .fixed(),
                    state(RPM_STATE, 0x3000_0060, "rotationalSpeedState"),
                ],
            },
            Service {
                iid: COOLANT - 1,
                kind: 0x1A00_0010,
                characteristics: vec![
                    temperature(COOLANT, 0x3000_001D, "temperature", 0.0),
                    temperature(COOLANT + 1, 0x3000_0054, "temperatureMin", 40.0).fixed(),
                    temperature(COOLANT + 2, 0x3000_0055, "temperatureMax", 130.0).fixed(),
                    temperature(
                        COOLANT + 3,
                        0x3000_0056,
                        "temperatureMarkerCold",
                        COOLANT_MARKERS.0,
                    )
                    .fixed(),
                    temperature(
                        COOLANT + 4,
                        0x3000_0057,
                        "temperatureMarkerHot",
                        COOLANT_MARKERS.1,
                    )
                    .fixed(),
                    state(COOLANT + 5, 0x3000_001E, "temperatureState"),
                ],
            },
        ],
    }
}

pub(super) const RPM_STATE: i64 = 2572;
pub(super) const NORMAL: i64 = 0;
pub(super) const RPM_REDLINE: i64 = 1;
pub(super) const COLD: i64 = 1;
pub(super) const HOT: i64 = 2;
pub(super) const LOW: i64 = 1;
pub(super) const CRITICAL_LOW: i64 = 2;
pub(super) const CRITICAL_LOW_PCT: f64 = 5.0;
pub(super) const POWER_STATES: [&str; 6] = [
    "NORMAL",
    "INACTIVE",
    "ECO",
    "BOOST_UNAVAILABLE",
    "BOOST_AVAILABLE",
    "BOOST",
];
const POWER_LIMITS: (f64, f64) = (-100.0, 300.0);

fn state(iid: i64, kind: i64, name: &'static str) -> Characteristic {
    car(iid, kind, name, Format::Uint8, Value::Int(NORMAL)).up_to(2)
}

pub(super) fn temperature_state(c: f64, (cold, hot): (f64, f64)) -> i64 {
    if c <= cold {
        COLD
    } else if c >= hot {
        HOT
    } else {
        NORMAL
    }
}

pub(super) fn level_state(pct: f64) -> i64 {
    if pct <= CRITICAL_LOW_PCT {
        CRITICAL_LOW
    } else if pct <= LOW_FUEL_PCT as f64 {
        LOW
    } else {
        NORMAL
    }
}

fn power(iid: i64, kind: i64, name: &'static str, kw: f64) -> Characteristic {
    car(iid, kind, name, Format::Float, Value::Real(kw))
        .between(-1000.0, 1000.0, 0.1)
        .in_units(KILOWATTS)
}

pub(super) fn electric_engine() -> Accessory {
    use Format::*;
    let (min, max) = POWER_LIMITS;
    Accessory {
        name: "electric engine",
        iid: 2816,
        kind: 0x0900_0004,
        services: vec![Service {
            iid: 2817,
            kind: 0x1A00_000D,
            characteristics: vec![
                power(ENGINE_POWER, 0x3000_0028, "power", 0.0),
                power(ENGINE_POWER + 1, 0x3000_0050, "powerMin", min),
                power(ENGINE_POWER + 2, 0x3000_0051, "powerMax", max),
                power(
                    ENGINE_POWER + 3,
                    0x3000_0052,
                    "powerMarkerAvailableMin",
                    min,
                ),
                power(
                    ENGINE_POWER + 4,
                    0x3000_0053,
                    "powerMarkerAvailableMax",
                    max,
                ),
                car(
                    ENGINE_POWER + 5,
                    0x3600_0067,
                    "powerState",
                    Uint8,
                    Value::Int(NORMAL),
                )
                .up_to(POWER_STATES.len() as u32 - 1),
            ],
        }],
    }
}

pub(super) const BATTERY_LEVEL: i64 = 6402;
pub(super) const BATTERY_TEMPERATURE: i64 = 6406;
pub(super) const BATTERY_RANGE: Distance = Distance {
    km: 6413,
    hidden: Some(6415),
    names: ["distanceKM", "distanceMiles", "hidden"],
};
pub(super) const BATTERY_MARKERS: (f64, f64) = (0.0, 45.0);

pub(super) fn high_voltage_battery() -> Accessory {
    use Format::*;
    let percent = |iid, kind, name, initial| {
        car(iid, kind, name, Uint8, Value::Int(initial))
            .up_to(100)
            .in_units(PERCENT)
    };
    let temperature = |iid, kind, name, initial: f64| {
        car(iid, kind, name, Float, Value::Real(initial))
            .between(-40.0, 100.0, 0.5)
            .in_units(CELSIUS)
    };
    let (cold, hot) = BATTERY_MARKERS;
    Accessory {
        name: "high voltage battery",
        iid: 6400,
        kind: 0x0900_0007,
        services: vec![
            Service {
                iid: BATTERY_LEVEL - 1,
                kind: 0x1A00_0006,
                characteristics: vec![
                    percent(BATTERY_LEVEL, 0x3000_0031, "batteryLevel", 0),
                    percent(
                        BATTERY_LEVEL + 1,
                        0x3000_004C,
                        "batteryLevelMarkerLow",
                        LOW_FUEL_PCT,
                    )
                    .fixed(),
                    state(BATTERY_LEVEL + 2, 0x3000_0035, "batteryLevelState"),
                ],
            },
            Service {
                iid: BATTERY_TEMPERATURE - 1,
                kind: 0x1A00_0011,
                characteristics: vec![
                    temperature(BATTERY_TEMPERATURE, 0x3000_001D, "temperature", 20.0),
                    temperature(
                        BATTERY_TEMPERATURE + 1,
                        0x3000_0054,
                        "temperatureMin",
                        -20.0,
                    )
                    .fixed(),
                    temperature(BATTERY_TEMPERATURE + 2, 0x3000_0055, "temperatureMax", 60.0)
                        .fixed(),
                    temperature(
                        BATTERY_TEMPERATURE + 3,
                        0x3000_0056,
                        "temperatureMarkerCold",
                        cold,
                    )
                    .fixed(),
                    temperature(
                        BATTERY_TEMPERATURE + 4,
                        0x3000_0057,
                        "temperatureMarkerHot",
                        hot,
                    )
                    .fixed(),
                    state(BATTERY_TEMPERATURE + 5, 0x3000_001E, "temperatureState"),
                ],
            },
            distance(BATTERY_RANGE.km - 1, 0x1A00_0016, BATTERY_RANGE),
        ],
    }
}

pub(super) const CHARGE_PORT: i64 = 6658;
pub(super) const CHARGE_POWER: i64 = 6660;
pub(super) const PORT_NONE: i64 = 0;
pub(super) const PORT_SIDES: [(&str, i64); 2] = [("RIGHT", 2), ("LEFT", 4)];

pub(super) fn charging() -> Accessory {
    use Format::*;
    Accessory {
        name: "charging",
        iid: 6656,
        kind: 0x0900_0008,
        services: vec![
            Service {
                iid: CHARGE_PORT - 1,
                kind: 0x1900_0002,
                characteristics: vec![
                    car(
                        CHARGE_PORT,
                        0x4100_0013,
                        "portSideIndicator",
                        Uint8,
                        Value::Int(0),
                    )
                    .up_to(4),
                ],
            },
            Service {
                iid: CHARGE_POWER - 1,
                kind: 0x1900_0003,
                characteristics: vec![power(CHARGE_POWER, 0x3000_0028, "power", 0.0)],
            },
        ],
    }
}

pub(super) const ELECTRIC_GAUGE: i64 = 1;

pub(super) fn ui_control(engines: Engines) -> Accessory {
    use Format::*;
    let emphasized = if engines.combustion.is_some() {
        NORMAL
    } else {
        ELECTRIC_GAUGE
    };
    let both = engines.combustion.is_some() && engines.electric;
    Accessory {
        name: "ui control",
        iid: 6144,
        kind: 0x0110_0001,
        services: vec![Service {
            iid: 6145,
            kind: 0x1110_0004,
            characteristics: vec![
                car(
                    6146,
                    0x4100_0007,
                    "uiEmphasizedEngineGauge",
                    Uint8,
                    Value::Int(emphasized),
                )
                .up_to(1)
                .fixed(),
                car(
                    6147,
                    0x4100_0008,
                    "uiSecondaryEngineGaugeHidden",
                    Bool,
                    Value::Bool(!both),
                )
                .fixed(),
            ],
        }],
    }
}
