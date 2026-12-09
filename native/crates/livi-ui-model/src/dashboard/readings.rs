// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::config::{CarType, SpeedUnit, TemperatureUnit};
use livi_core_proto::signals::{self, GEAR, Read, Side};
use livi_core_proto::state::{Screen, State};
use livi_core_proto::vss::paths as p;

use super::gauge::{Scale, scale};

const SPEED_MAX_SECTIONS: usize = 15;
const RPM_MAX_SECTIONS: usize = 20;
const RPM_STEP: f64 = 1000.0;
const FUEL_WARN_BELOW: i32 = 12;
const OIL_MIN_C: f64 = 40.0;
const OIL_MAX_C: f64 = 150.0;
const OIL_WARN_C: f64 = 125.0;
const MPH_PER_KPH: f64 = 0.621_371;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Turn {
    #[default]
    None,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cruise {
    #[default]
    Off,
    Standby,
    Active,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Readings {
    pub enabled: bool,
    pub speed: f64,
    pub speed_text: String,
    pub speed_label: &'static str,
    pub speed_scale: Scale,
    pub cruise: Cruise,
    pub cruise_limiter: bool,
    pub cruise_speed: f64,
    pub cruise_text: String,
    pub rpm: f64,
    pub rpm_text: String,
    pub rpm_scale: Scale,
    pub redline: f64,
    pub gear: String,
    pub turn: Turn,
    pub hazards: bool,
    pub lights: bool,
    pub high_beam: bool,
    pub parking_brake: bool,
    pub ambient: Option<String>,
    pub fuel: i32,
    pub fuel_low: bool,
    pub range: Option<String>,
    pub battery: bool,
    pub oil_text: String,
    pub oil_ratio: f64,
    pub oil_hot: bool,
    pub test: bool,
}

fn temperature(c: f64, unit: TemperatureUnit) -> f64 {
    match unit {
        TemperatureUnit::Celsius => c,
        TemperatureUnit::Fahrenheit => c * 9.0 / 5.0 + 32.0,
    }
}

fn speed(kph: f64, unit: SpeedUnit) -> f64 {
    match unit {
        SpeedUnit::Kmh => kph,
        SpeedUnit::Mph => kph * MPH_PER_KPH,
    }
}

pub fn gear(s: &impl Read) -> String {
    match signals::gear(s) {
        Some(g) => g.label(),
        None if GEAR[..2].iter().any(|g| s.value(g).is_some()) => "—".into(),
        None => "P".into(),
    }
}

pub fn readings(state: &State, screen: Screen) -> Readings {
    let c = &state.config;
    let s = &state.signals;
    let num = |path: &str| s.num(path);
    let enabled = *c.dashboard.get(screen);
    let unit = c.speed_unit;
    let temp_unit = c.temperature_unit;
    let speed_scale = scale(
        speed(f64::from(c.max_speed_kph), unit),
        f64::from(c.speed_scale_step),
        SPEED_MAX_SECTIONS,
        |v| format!("{v}"),
    );
    let rpm_scale = scale(f64::from(c.max_rpm), RPM_STEP, RPM_MAX_SECTIONS, |v| {
        format!("{}", v / 1000.0)
    });
    let test = s.flag(p::Cabin::Infotainment::HMI::Cluster::IsTestActive) == Some(true);
    let on = |path: &str| test || s.flag(path) == Some(true);
    let shown_speed = if test {
        speed_scale.max
    } else {
        speed(num(p::Speed).unwrap_or(0.0), unit)
    };
    let cruise = match (test, signals::cruise_state(s)) {
        (true, _) | (_, Some("active")) => Cruise::Active,
        (_, Some("ready" | "unset")) => Cruise::Standby,
        _ => Cruise::Off,
    };
    let cruise_speed = if test {
        Some(shown_speed / 2.0)
    } else {
        num(p::ADAS::CruiseControl::SpeedSet)
            .filter(|k| *k > 0.0 && cruise != Cruise::Off)
            .map(|k| speed(k, unit))
    };
    let rpm = if test {
        rpm_scale.max
    } else {
        num(p::Powertrain::CombustionEngine::Speed)
            .unwrap_or(0.0)
            .max(0.0)
    };
    let fuel_pct = if test {
        Some(100.0)
    } else {
        num(p::Powertrain::FuelSystem::RelativeLevel)
    };
    let fuel = fuel_pct.unwrap_or(0.0).round().clamp(0.0, 100.0) as i32;
    let oil = if test {
        OIL_MAX_C
    } else {
        num(p::Powertrain::CombustionEngine::EngineOil::Temperature).unwrap_or(0.0)
    };
    let oil_round = oil.round();
    let turn = match signals::turn_signal(s) {
        Some(Side::Left) => Turn::Left,
        Some(Side::Right) => Turn::Right,
        _ => Turn::None,
    };
    let suffix = match temp_unit {
        TemperatureUnit::Celsius => "°C",
        TemperatureUnit::Fahrenheit => "°F",
    };
    Readings {
        enabled,
        speed: shown_speed,
        speed_text: (shown_speed.round() as i64).clamp(0, 999).to_string(),
        speed_label: match unit {
            SpeedUnit::Kmh => "KPH",
            SpeedUnit::Mph => "MPH",
        },
        speed_scale,
        cruise,
        cruise_limiter: s.flag(p::ADAS::SpeedLimiter::IsActive) == Some(true),
        cruise_speed: cruise_speed.unwrap_or(0.0),
        cruise_text: cruise_speed
            .map(|s| {
                format!(
                    "{} {}",
                    (s.round() as i64).clamp(0, 999),
                    match unit {
                        SpeedUnit::Kmh => "km/h",
                        SpeedUnit::Mph => "mph",
                    }
                )
            })
            .unwrap_or_default(),
        rpm,
        rpm_text: (rpm.round() as i64).to_string(),
        rpm_scale,
        redline: f64::from(c.redline_rpm),
        gear: gear(s),
        turn,
        hazards: on(p::Body::Lights::Hazard::IsSignaling),
        lights: on(p::Body::Lights::Beam::Low::IsOn),
        high_beam: on(p::Body::Lights::Beam::High::IsOn),
        parking_brake: on(p::Chassis::ParkingBrake::IsEngaged),
        ambient: num(p::Exterior::AirTemperature)
            .map(|a| format!("{}{suffix}", temperature(a, temp_unit).round())),
        fuel,
        fuel_low: fuel_pct.is_some() && fuel <= FUEL_WARN_BELOW,
        range: num(p::Powertrain::Range)
            .filter(|m| *m >= 0.0)
            .map(|m| m / 1000.0)
            .map(|r| match unit {
                SpeedUnit::Kmh => format!("{} km", r.round()),
                SpeedUnit::Mph => format!("{} mi", (r * MPH_PER_KPH).round()),
            }),
        battery: c.car_type == Some(CarType::Electric),
        oil_text: format!("{}°", temperature(oil, temp_unit).round()),
        oil_ratio: (oil_round.clamp(OIL_MIN_C, OIL_MAX_C) - OIL_MIN_C) / (OIL_MAX_C - OIL_MIN_C),
        oil_hot: oil_round >= OIL_WARN_C,
        test,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const TEST: &str = p::Cabin::Infotainment::HMI::Cluster::IsTestActive;
    const FUEL: &str = p::Powertrain::FuelSystem::RelativeLevel;
    const OIL: &str = p::Powertrain::CombustionEngine::EngineOil::Temperature;
    const RPM: &str = p::Powertrain::CombustionEngine::Speed;
    const SET: &str = p::ADAS::CruiseControl::SpeedSet;

    fn state(signals: Value, config: Value) -> State {
        crate::testing::state(json!({ "config": config, "signals": signals }))
    }

    fn cruise(enabled: bool, active: bool, set: f64) -> Value {
        json!({
            p::ADAS::CruiseControl::IsEnabled: enabled,
            p::ADAS::CruiseControl::IsActive: active,
            SET: set,
        })
    }

    #[test]
    fn a_dash_test_swings_everything_to_full() {
        let s = state(
            json!({ TEST: true, p::Speed: 30.0, FUEL: 40 }),
            json!({ "maxSpeedKph": 260, "maxRpm": 8000 }),
        );
        let r = readings(&s, Screen::Main);
        assert_eq!(r.speed, r.speed_scale.max);
        assert_eq!(r.rpm, r.rpm_scale.max);
        assert_eq!((r.fuel, r.oil_ratio), (100, 1.0));
        assert!(r.test && r.hazards && r.lights && r.high_beam && r.parking_brake);
        assert!(!r.fuel_low && r.oil_hot);
        let off = state(json!({ TEST: false }), json!({}));
        assert!(!readings(&off, Screen::Main).test);
    }

    #[test]
    fn gears_read_short() {
        let g = |v: Value| gear(v.as_object().unwrap());
        assert_eq!(g(json!({ GEAR[0]: -1 })), "R");
        assert_eq!(g(json!({ GEAR[1]: 3 })), "3");
        assert_eq!(g(json!({ GEAR[0]: 127 })), "D");
        assert_eq!(g(json!({ GEAR[0]: -8 })), "R8");
        assert_eq!(g(json!({ GEAR[0]: 127, GEAR[1]: 12 })), "D12");
        assert_eq!(g(json!({ GEAR[0]: 200 })), "—");
        assert_eq!(g(json!({ GEAR[0]: null })), "P");
    }

    #[test]
    fn cruise_control_shows_its_target_while_it_holds() {
        let r = readings(
            &state(cruise(true, true, 120.0), json!({ "speedUnit": "mph" })),
            Screen::Main,
        );
        assert_eq!(
            (r.cruise, r.cruise_text.as_str()),
            (Cruise::Active, "75 mph")
        );
        let mut ready = cruise(true, false, 85.0);
        ready[p::ADAS::SpeedLimiter::IsActive] = json!(true);
        let r = readings(&state(ready, json!({})), Screen::Main);
        assert_eq!(
            (r.cruise, r.cruise_limiter, r.cruise_text.as_str()),
            (Cruise::Standby, true, "85 km/h")
        );
        let r = readings(&state(cruise(true, false, 0.0), json!({})), Screen::Main);
        assert_eq!((r.cruise, r.cruise_text.as_str()), (Cruise::Standby, ""));
        let r = readings(&state(cruise(false, false, 85.0), json!({})), Screen::Main);
        assert_eq!((r.cruise, r.cruise_text.as_str()), (Cruise::Off, ""));
    }

    #[test]
    fn speed_and_temperatures_follow_the_units() {
        let s = state(
            json!({ p::Speed: 100.0, p::Exterior::AirTemperature: 20.0, OIL: 90.0 }),
            json!({ "speedUnit": "mph", "temperatureUnit": "fahrenheit" }),
        );
        let r = readings(&s, Screen::Main);
        assert_eq!(r.speed_text, "62");
        assert_eq!(r.speed_label, "MPH");
        assert_eq!(r.ambient.as_deref(), Some("68°F"));
        assert_eq!(r.oil_text, "194°");
        assert!(!r.oil_hot);
    }

    #[test]
    fn range_follows_the_speed_unit_and_rpm_reads_whole() {
        let s = |unit: &str| {
            state(
                json!({ p::Powertrain::Range: 100_000, RPM: 2412.6 }),
                json!({ "speedUnit": unit }),
            )
        };
        let r = readings(&s("kmh"), Screen::Main);
        assert_eq!(r.range.as_deref(), Some("100 km"));
        assert_eq!(r.rpm_text, "2413");
        assert_eq!(
            readings(&s("mph"), Screen::Main).range.as_deref(),
            Some("62 mi")
        );
        let none = state(json!({ p::Powertrain::Range: -5 }), json!({}));
        assert_eq!(readings(&none, Screen::Main).range, None);
    }

    #[test]
    fn indicators_read_their_side() {
        let s = state(
            json!({ signals::TURN[0]: false, signals::TURN[1]: true }),
            json!({}),
        );
        assert_eq!(readings(&s, Screen::Main).turn, Turn::Right);
    }

    #[test]
    fn low_fuel_and_hot_oil_warn() {
        let s = state(json!({ FUEL: 10.4, OIL: 130.0 }), json!({}));
        let r = readings(&s, Screen::Main);
        assert_eq!(r.fuel, 10);
        assert!(r.fuel_low && r.oil_hot);
        assert_eq!(r.gear, "P");
    }
}
