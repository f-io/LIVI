// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::config::HandDriveType;
use livi_core_proto::signals::{self, Read};
use livi_core_proto::state::State;
use livi_core_proto::vss::paths as p;
use livi_core_proto::vss::paths::Cabin::Telltale as T;

use super::readings::Readings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tint {
    Red,
    Amber,
    Green,
    Blue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lamp {
    pub icon: &'static str,
    pub glyph: &'static str,
    pub tint: Tint,
    pub blink: bool,
}

#[derive(Clone, Copy)]
enum On {
    Tell(&'static str),
    SeatBelt,
    BrakeWear,
    OilPressure,
    PassengerAirbagOff,
    Hazards,
    ParkingBrake,
    OilHot,
    FuelLow,
    Lights,
    HighBeam,
}

const LAMPS: [(On, &str, &str, Tint); 28] = [
    (On::Tell(T::Brake::IsOn), "TelltaleBrake", "", Tint::Red),
    (On::ParkingBrake, "TelltaleParkingRing", "P", Tint::Red),
    (On::SeatBelt, "TelltaleSeatBelt", "", Tint::Red),
    (On::Tell(T::Airbag::IsOn), "TelltaleAirbag", "", Tint::Red),
    (
        On::Tell(T::SideAirbag::IsOn),
        "TelltaleSideAirbag",
        "",
        Tint::Red,
    ),
    (On::OilPressure, "TelltaleOilPressure", "", Tint::Red),
    (On::Tell(T::Coolant::IsOn), "TelltaleCoolant", "", Tint::Red),
    (On::OilHot, "DeviceThermostat", "", Tint::Red),
    (
        On::Tell(T::Charging::IsOn),
        "TelltaleCharging",
        "",
        Tint::Red,
    ),
    (On::Hazards, "TelltaleHazard", "", Tint::Red),
    (
        On::Tell(p::ADAS::ABS::IsError),
        "TelltaleParkingRing",
        "ABS",
        Tint::Amber,
    ),
    (
        On::Tell(p::ADAS::ESC::IsError),
        "TelltaleEsc",
        "",
        Tint::Amber,
    ),
    (
        On::Tell(T::TirePressure::IsOn),
        "TelltaleTyrePressure",
        "",
        Tint::Amber,
    ),
    (On::Tell(T::Engine::IsOn), "TelltaleEngine", "", Tint::Amber),
    (On::BrakeWear, "TelltaleBrakeWear", "", Tint::Amber),
    (
        On::Tell(T::Preheat::IsOn),
        "TelltalePreheat",
        "",
        Tint::Amber,
    ),
    (On::Tell(T::Choke::IsOn), "TelltaleChoke", "", Tint::Amber),
    (On::FuelLow, "LocalGasStationOutlined", "", Tint::Amber),
    (
        On::Tell(p::Body::Lights::Fog::Rear::IsOn),
        "TelltaleRearFog",
        "",
        Tint::Amber,
    ),
    (
        On::PassengerAirbagOff,
        "TelltalePassengerAirbagOff",
        "",
        Tint::Amber,
    ),
    (
        On::Tell(p::Cabin::HVAC::IsFrontDefrosterActive),
        "TelltaleWindscreenDefrost",
        "",
        Tint::Amber,
    ),
    (
        On::Tell(p::Cabin::HVAC::IsRearDefrosterActive),
        "TelltaleRearDefrost",
        "",
        Tint::Amber,
    ),
    (
        On::Tell(T::Position::IsOn),
        "TelltalePosition",
        "",
        Tint::Green,
    ),
    (
        On::Tell(p::Body::Lights::Parking::IsOn),
        "TelltaleParkingLamps",
        "",
        Tint::Green,
    ),
    (On::Lights, "TelltaleLowBeam", "", Tint::Green),
    (
        On::Tell(p::Body::Lights::Fog::Front::IsOn),
        "TelltaleFrontFog",
        "",
        Tint::Green,
    ),
    (
        On::Tell(T::AutoHighBeam::IsOn),
        "TelltaleAutoHighBeam",
        "",
        Tint::Green,
    ),
    (On::HighBeam, "TelltaleHighBeam", "", Tint::Blue),
];

pub fn lamps(state: &State, r: &Readings) -> Vec<Lamp> {
    let s = &state.signals;
    let lhd = state.config.hand == HandDriveType::Lhd;
    LAMPS
        .iter()
        .filter(|(on, ..)| {
            r.test
                || match on {
                    On::Tell(path) => s.flag(path) == Some(true),
                    On::SeatBelt => signals::belt_warning(s, lhd) == Some(true),
                    On::BrakeWear => signals::brakes_worn(s) == Some(true),
                    On::OilPressure => signals::oil_pressure_warning(s) == Some(true),
                    On::PassengerAirbagOff => signals::passenger_airbag_off(s) == Some(true),
                    On::Hazards => r.hazards,
                    On::ParkingBrake => r.parking_brake,
                    On::OilHot => r.oil_hot,
                    On::FuelLow => r.fuel_low,
                    On::Lights => r.lights,
                    On::HighBeam => r.high_beam,
                }
        })
        .map(|(on, icon, glyph, tint)| Lamp {
            icon,
            glyph,
            tint: *tint,
            blink: matches!(on, On::Hazards),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use livi_core_proto::state::Screen;
    use livi_core_proto::vss;
    use serde_json::{Value, json};

    use super::*;
    use crate::dashboard::readings::readings;

    fn shown(signals: Value) -> Vec<Lamp> {
        let s = crate::testing::state(json!({ "signals": signals }));
        lamps(&s, &readings(&s, Screen::Main))
    }

    #[test]
    fn every_overlay_telltale_has_a_lamp() {
        let tells: Vec<&str> = LAMPS
            .iter()
            .filter_map(|(on, ..)| match on {
                On::Tell(path) => Some(*path),
                _ => None,
            })
            .collect();
        assert!(tells.iter().all(|path| vss::signal(path).is_some()));
        let missing: Vec<&str> = vss::SIGNALS
            .iter()
            .map(|s| s.path)
            .filter(|path| path.starts_with("Vehicle.Cabin.Telltale.") && !tells.contains(path))
            .collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn a_dash_test_lights_every_lamp() {
        let test = p::Cabin::Infotainment::HMI::Cluster::IsTestActive;
        assert_eq!(shown(json!({ test: true })).len(), LAMPS.len());
    }

    #[test]
    fn nothing_lights_without_data() {
        assert!(shown(json!({})).is_empty());
    }

    #[test]
    fn derived_lamps_read_their_signals() {
        let lit = shown(json!({
            signals::BRAKES[2]: true,
            p::Cabin::Seat::Row1::PassengerSide::Airbag::IsEnabled: false,
        }));
        let icons: Vec<_> = lit.iter().map(|l| l.icon).collect();
        assert_eq!(icons, ["TelltaleBrakeWear", "TelltalePassengerAirbagOff"]);
    }

    #[test]
    fn lamps_light_red_first_and_blue_last() {
        let lit = shown(json!({
            p::Body::Lights::Beam::High::IsOn: true,
            p::Body::Lights::Hazard::IsSignaling: true,
            p::Powertrain::FuelSystem::RelativeLevel: 5,
            "Vehicle.Cabin.Seat.Row1.DriverSide.IsBelted": false,
            p::ADAS::ABS::IsError: true,
            T::Position::IsOn: true,
            p::ADAS::ESC::IsError: false,
        }));
        let icons: Vec<_> = lit.iter().map(|l| (l.icon, l.glyph)).collect();
        assert_eq!(
            icons,
            [
                ("TelltaleSeatBelt", ""),
                ("TelltaleHazard", ""),
                ("TelltaleParkingRing", "ABS"),
                ("LocalGasStationOutlined", ""),
                ("TelltalePosition", ""),
                ("TelltaleHighBeam", "")
            ]
        );
        assert!(lit[1].blink && !lit[0].blink);
        assert_eq!(lit.last().map(|l| l.tint), Some(Tint::Blue));
    }
}
