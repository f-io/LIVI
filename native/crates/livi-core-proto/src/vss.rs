// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::fmt;

use serde_json::Value;

pub const VERSION: &str = "6.1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sensor,
    Actuator,
    Attribute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Datatype {
    Boolean,
    String,
    Float,
    Double,
    Int8,
    Int16,
    Int32,
    Int64,
    Uint8,
    Uint16,
    Uint32,
    Uint64,
}

impl Datatype {
    pub fn bounds(self) -> Option<(f64, f64)> {
        Some(match self {
            Self::Int8 => (i8::MIN.into(), i8::MAX.into()),
            Self::Int16 => (i16::MIN.into(), i16::MAX.into()),
            Self::Int32 => (i32::MIN.into(), i32::MAX.into()),
            Self::Int64 => (-9.007_199_254_740_991e15, 9.007_199_254_740_991e15),
            Self::Uint8 => (0.0, u8::MAX.into()),
            Self::Uint16 => (0.0, u16::MAX.into()),
            Self::Uint32 => (0.0, u32::MAX.into()),
            Self::Uint64 => (0.0, 9.007_199_254_740_991e15),
            _ => return None,
        })
    }
}

#[derive(Debug, PartialEq)]
pub struct Signal {
    pub path: &'static str,
    pub kind: Kind,
    pub datatype: Datatype,
    pub array: bool,
    pub unit: Option<&'static str>,
    pub allowed: &'static [&'static str],
    pub enums: &'static [(&'static str, i64)],
    pub min: Option<f64>,
    pub max: Option<f64>,
}

include!(concat!(env!("OUT_DIR"), "/vss_table.rs"));

#[allow(non_snake_case, non_upper_case_globals)]
pub mod paths {
    include!(concat!(env!("OUT_DIR"), "/vss_paths.rs"));
}

pub fn signal(path: &str) -> Option<&'static Signal> {
    SIGNALS
        .binary_search_by(|s| s.path.cmp(path))
        .ok()
        .map(|i| &SIGNALS[i])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub path: String,
    pub why: String,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.why)
    }
}

impl Signal {
    fn one(&self, value: &Value) -> Result<(), String> {
        match self.datatype {
            Datatype::Boolean if value.is_boolean() => Ok(()),
            Datatype::Boolean => Err("takes true or false".into()),
            Datatype::String => {
                let text = value.as_str().ok_or("takes a string")?;
                if self.allowed.is_empty() || self.allowed.contains(&text) {
                    Ok(())
                } else {
                    Err(format!("takes one of {}", self.allowed.join(", ")))
                }
            }
            whole => {
                let n = value
                    .as_f64()
                    .filter(|n| n.is_finite())
                    .ok_or("takes a number")?;
                if let Some((lo, hi)) = whole.bounds() {
                    if n.fract() != 0.0 {
                        return Err("takes a whole number".into());
                    }
                    if n < lo || n > hi {
                        return Err(format!("takes {lo} to {hi}"));
                    }
                    if !self.enums.is_empty() && !self.enums.iter().any(|(_, v)| *v as f64 == n) {
                        let named: Vec<String> = self
                            .enums
                            .iter()
                            .map(|(name, v)| format!("{v} {name}"))
                            .collect();
                        return Err(format!("takes one of {}", named.join(", ")));
                    }
                }
                let below = self.min.is_some_and(|min| n < min);
                let above = self.max.is_some_and(|max| n > max);
                match (below || above, self.min, self.max) {
                    (false, ..) => Ok(()),
                    (true, Some(min), Some(max)) => Err(format!("takes {min} to {max}")),
                    (true, Some(min), None) => Err(format!("takes {min} or more")),
                    (true, _, _) => Err(format!("takes {} or less", self.max.unwrap_or(0.0))),
                }
            }
        }
    }

    pub fn check(&self, value: &Value) -> Result<(), String> {
        match (self.array, value) {
            (_, Value::Null) => Ok(()),
            (true, Value::Array(items)) => items.iter().try_for_each(|v| self.one(v)),
            (true, _) => Err("takes a list".into()),
            (false, v) => self.one(v),
        }
    }
}

pub fn check(path: &str, value: &Value) -> Result<&'static Signal, Refused> {
    let refuse = |why: String| Refused {
        path: path.to_string(),
        why,
    };
    let signal = signal(path).ok_or_else(|| refuse(format!("no VSS {VERSION} or LIVI signal")))?;
    signal.check(value).map_err(refuse)?;
    Ok(signal)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_table_holds_vss_and_the_overlay_in_order() {
        assert!(SIGNALS.windows(2).all(|w| w[0].path < w[1].path));
        assert!(SIGNALS.len() > 1300);
        let speed = signal(paths::Speed).unwrap();
        assert_eq!(
            (speed.path, speed.kind, speed.datatype, speed.unit),
            ("Vehicle.Speed", Kind::Sensor, Datatype::Float, Some("km/h"))
        );
        assert_eq!(
            paths::Cabin::Infotainment::HMI::Key,
            "Vehicle.Cabin.Infotainment.HMI.Key"
        );
        assert!(signal("Vehicle.Cabin").is_none(), "a branch is no signal");
        assert!(signal("speedKph").is_none());
    }

    #[test]
    fn a_value_must_fit_its_signal() {
        let ok = |path, v| check(path, &v).is_ok();
        assert!(ok(paths::Speed, json!(73.5)));
        assert!(!ok(paths::Speed, json!("73")));
        assert!(ok(paths::TraveledDistance, json!(123_456_700)));
        assert!(!ok(paths::TraveledDistance, json!(1.5)));
        assert!(!ok(paths::TraveledDistance, json!(-1)));
        assert!(ok(
            paths::Powertrain::Transmission::SelectedGear,
            json!(127)
        ));
        assert!(!ok(
            paths::Powertrain::Transmission::SelectedGear,
            json!(128)
        ));
        assert!(ok(
            paths::Cabin::Infotainment::HMI::DayNightMode,
            json!("NIGHT")
        ));
        assert!(!ok(
            paths::Cabin::Infotainment::HMI::DayNightMode,
            json!("night")
        ));
        assert!(ok(paths::Exterior::RoadSurfaceCondition, json!(4)));
        assert!(!ok(paths::Exterior::RoadSurfaceCondition, json!(9)));
        assert!(!ok(paths::Exterior::RoadSurfaceCondition, json!("ICE")));
        assert_eq!(
            check(paths::Exterior::RoadSurfaceCondition, &json!(9))
                .unwrap_err()
                .why,
            "takes one of 0 UNKNOWN, 1 DRY, 2 WET, 3 SNOW, 4 ICE, 5 SLUSH, 6 WET_ICE, 7 LOOSE_GRAVEL"
        );
        assert!(ok(paths::Cabin::Infotainment::Media::Volume, json!(100)));
        assert!(!ok(paths::Cabin::Infotainment::Media::Volume, json!(101)));
        let inlets = paths::Powertrain::TractionBattery::Charging::ChargingPort::AnyPosition::SupportedInletTypes;
        assert!(ok(inlets, json!(["IEC_TYPE_2_AC", "IEC_TYPE_2_CCS_DC"])));
        assert!(!ok(inlets, json!(["Mennekes"])));
        assert!(!ok(inlets, json!("IEC_TYPE_2_AC")));
        assert!(ok(paths::Speed, Value::Null));
        assert_eq!(
            check("Vehicle.Nope", &json!(1)).unwrap_err().to_string(),
            "Vehicle.Nope: no VSS 6.1 or LIVI signal"
        );
        assert_eq!(
            check(paths::Cabin::Infotainment::HMI::Display::Gamma, &json!(2))
                .unwrap_err()
                .why,
            "takes 0.5 to 1.5"
        );
    }
}
