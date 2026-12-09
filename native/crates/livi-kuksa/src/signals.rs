// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::{BTreeMap, HashMap};

use livi_core_proto::units::convert;
use livi_core_proto::vss::{SIGNALS, Signal};
use serde_json::{Map, Value};

pub struct Signals {
    routes: BTreeMap<String, Vec<&'static Signal>>,
    provided: BTreeMap<String, &'static Signal>,
    actuated: BTreeMap<String, &'static Signal>,
    units: HashMap<String, String>,
    sent: HashMap<&'static str, Value>,
}

impl Signals {
    pub fn new(chosen: &BTreeMap<String, String>, reported: &[&str], writable: &[&str]) -> Self {
        let mut s = Self {
            routes: BTreeMap::new(),
            provided: BTreeMap::new(),
            actuated: BTreeMap::new(),
            units: HashMap::new(),
            sent: HashMap::new(),
        };
        for signal in &SIGNALS {
            let from = chosen.get(signal.path).map_or(signal.path, |p| p.trim());
            if from.is_empty() {
                continue;
            }
            let reports = reported.contains(&signal.path);
            let takes = writable.contains(&signal.path);
            if reports {
                s.provided.insert(from.into(), signal);
            }
            if takes {
                s.actuated.insert(from.into(), signal);
            }
            if !reports && !takes {
                s.routes.entry(from.into()).or_default().push(signal);
            }
        }
        s
    }

    pub fn paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = (self.routes.keys())
            .chain(self.provided.keys())
            .chain(self.actuated.keys())
            .cloned()
            .collect();
        paths.sort();
        paths.dedup();
        paths
    }

    pub fn consumed(&self) -> Vec<String> {
        self.routes.keys().cloned().collect()
    }

    pub fn provided(&self) -> &BTreeMap<String, &'static Signal> {
        &self.provided
    }

    pub fn actuated(&self) -> &BTreeMap<String, &'static Signal> {
        &self.actuated
    }

    pub fn route_of(&self, path: &str) -> Option<&str> {
        self.routes
            .iter()
            .find(|(_, signals)| signals.iter().any(|s| s.path == path))
            .map(|(from, _)| from.as_str())
    }

    pub fn last(&self, path: &str) -> Option<&Value> {
        self.sent.get(path)
    }

    pub fn unit(&self, from: &str) -> &str {
        self.units.get(from).map_or("", String::as_str)
    }

    pub fn set_units(&mut self, units: HashMap<String, String>) {
        self.units = units;
    }

    pub fn odd_units(&self) -> Vec<String> {
        let routed = (self.routes.iter())
            .flat_map(|(from, signals)| signals.iter().map(move |s| (from, *s)));
        let owned = (self.provided.iter())
            .chain(&self.actuated)
            .map(|(from, s)| (from, *s));
        let mut odd = Vec::new();
        for (from, signal) in routed.chain(owned) {
            let unit = self.unit(from);
            if let Some(want) = signal.unit
                && !unit.is_empty()
                && convert(1.0, unit, want).is_none()
            {
                odd.push(format!("{from} in {unit}, {} wants {want}", signal.path));
            }
        }
        odd.sort();
        odd.dedup();
        odd
    }

    pub fn forget(&mut self) {
        self.sent.clear();
    }

    pub fn value(&self, from: &str, signal: &Signal, value: &Value) -> Option<Value> {
        converted(signal, value, self.unit(from), signal.unit.unwrap_or(""))
    }

    pub fn update(
        &mut self,
        entries: impl IntoIterator<Item = (String, Option<Value>)>,
    ) -> Map<String, Value> {
        let mut patch = Map::new();
        for (from, value) in entries {
            let (Some(value), Some(signals)) = (value, self.routes.get(&from)) else {
                continue;
            };
            for signal in signals {
                let Some(value) = self.value(&from, signal, &value) else {
                    continue;
                };
                if self.sent.get(signal.path) == Some(&value) || signal.check(&value).is_err() {
                    continue;
                }
                self.sent.insert(signal.path, value.clone());
                patch.insert(signal.path.into(), value);
            }
        }
        patch
    }
}

pub(crate) fn converted(signal: &Signal, value: &Value, from: &str, to: &str) -> Option<Value> {
    let Some(n) = value.as_f64() else {
        return Some(value.clone());
    };
    if from.is_empty() || to.is_empty() || from.eq_ignore_ascii_case(to) {
        return Some(value.clone());
    }
    let n = convert(n, from, to)?;
    Some(if signal.datatype.bounds().is_some() {
        Value::from(n.round() as i64)
    } else {
        Value::from(n)
    })
}

#[cfg(test)]
mod tests {
    use livi_core_proto::signals::{GNSS, REPORTED, WRITABLE};
    use livi_core_proto::vss::paths as p;
    use serde_json::json;

    use super::*;

    fn owned(chosen: &BTreeMap<String, String>) -> Signals {
        Signals::new(chosen, &REPORTED, &WRITABLE)
    }

    fn feed(s: &mut Signals, pairs: &[(&str, Value)]) -> Value {
        Value::Object(s.update(pairs.iter().map(|(p, v)| (p.to_string(), Some(v.clone())))))
    }

    #[test]
    fn every_signal_comes_under_its_own_path() {
        let mut s = owned(&BTreeMap::new());
        assert!(
            s.paths()
                .contains(&p::Cabin::Door::Row1::DriverSide::IsOpen.to_string())
        );
        assert!(
            s.paths()
                .contains(&p::Cabin::Telltale::Engine::IsOn.to_string())
        );
        let patch = feed(
            &mut s,
            &[
                (p::Cabin::Door::Row1::DriverSide::IsOpen, json!(true)),
                (p::Powertrain::Transmission::SelectedGear, json!(126)),
                (p::Cabin::HVAC::Station::Row1::Driver::FanSpeed, json!(50)),
                ("Vehicle.Unknown.Thing", json!(1)),
            ],
        );
        assert_eq!(
            patch,
            json!({
                p::Cabin::Door::Row1::DriverSide::IsOpen: true,
                p::Powertrain::Transmission::SelectedGear: 126,
                p::Cabin::HVAC::Station::Row1::Driver::FanSpeed: 50
            })
        );
    }

    #[test]
    fn units_follow_the_brokers_metadata() {
        let mut s = owned(&BTreeMap::new());
        s.set_units(HashMap::from([
            (p::TraveledDistance.into(), "km".into()),
            (p::Exterior::AirTemperature.into(), "Celsius".into()),
            (p::Speed.into(), "furlong/fortnight".into()),
        ]));
        assert_eq!(s.odd_units().len(), 1);
        let patch = feed(
            &mut s,
            &[
                (p::TraveledDistance, json!(123.4567)),
                (p::Exterior::AirTemperature, json!(18.5)),
                (p::Speed, json!(3)),
            ],
        );
        assert_eq!(
            patch,
            json!({ p::TraveledDistance: 123_457, p::Exterior::AirTemperature: 18.5 })
        );
    }

    #[test]
    fn a_value_outside_its_signal_is_dropped() {
        let mut s = owned(&BTreeMap::new());
        assert_eq!(
            feed(
                &mut s,
                &[
                    (p::Powertrain::FuelSystem::RelativeLevel, json!(140)),
                    (p::Powertrain::Type, json!("STEAM")),
                ]
            ),
            json!({})
        );
    }

    #[test]
    fn a_chosen_path_replaces_or_drops_a_signal() {
        let chosen = BTreeMap::from([
            (
                p::Speed.to_string(),
                "Vehicle.Tachograph.VehicleSpeed".to_string(),
            ),
            (
                p::Powertrain::CombustionEngine::Speed.to_string(),
                " ".to_string(),
            ),
        ]);
        let mut s = owned(&chosen);
        let paths = s.paths();
        assert!(paths.contains(&"Vehicle.Tachograph.VehicleSpeed".to_string()));
        assert!(!paths.contains(&p::Powertrain::CombustionEngine::Speed.to_string()));
        s.set_units(HashMap::from([(
            "Vehicle.Tachograph.VehicleSpeed".into(),
            "m/s".into(),
        )]));
        assert_eq!(
            feed(&mut s, &[("Vehicle.Tachograph.VehicleSpeed", json!(10))]),
            json!({ p::Speed: 36.0 })
        );
    }

    #[test]
    fn what_livi_owns_is_provided_not_read() {
        let s = owned(&BTreeMap::new());
        let key = p::Cabin::Infotainment::HMI::Key.to_string();
        let brightness = p::Cabin::Infotainment::HMI::Brightness.to_string();
        let track = p::Cabin::Infotainment::Media::Played::Track.to_string();
        let consumed = s.consumed();
        assert!(
            ![&key, &brightness, &track]
                .iter()
                .any(|p| consumed.contains(p))
        );
        assert!(consumed.contains(&GNSS[0].to_string()));
        assert!(s.actuated().contains_key(&key) && !s.provided().contains_key(&key));
        assert!(s.actuated().contains_key(&brightness) && s.provided().contains_key(&brightness));
        assert!(s.provided().contains_key(&track) && !s.actuated().contains_key(&track));
        let with_gps = Signals::new(&BTreeMap::new(), &[GNSS[0]], &[]);
        assert!(!with_gps.consumed().contains(&GNSS[0].to_string()));
    }

    #[test]
    fn an_unchanged_value_is_sent_once_and_a_lost_one_is_kept() {
        let mut s = owned(&BTreeMap::new());
        assert_eq!(
            feed(&mut s, &[(p::Speed, json!(50))]),
            json!({ p::Speed: 50 })
        );
        assert_eq!(feed(&mut s, &[(p::Speed, json!(50))]), json!({}));
        assert!(s.update([(p::Speed.to_string(), None)]).is_empty());
        s.forget();
        assert_eq!(
            feed(&mut s, &[(p::Speed, json!(50))]),
            json!({ p::Speed: 50 })
        );
    }
}
