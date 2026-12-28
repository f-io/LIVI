// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::config::{CarType, EvConnectorType};
use livi_core_proto::message::Action;
use livi_core_proto::signals::{Read, Snapshot};
use livi_core_proto::vss::paths as p;
use serde_json::Value;

use super::{DASH, info};
use crate::i18n::Strings;
use crate::icons::settings_icon;
use crate::interaction::Confirm;
use crate::settings::sources::KM_PER_MILE;
use crate::settings::view::{Health, Local, Row, RowKind, Tool};

const SECS_PER_DAY: f64 = 86_400.0;

pub fn readings(state: &Value, t: &Strings) -> Vec<Row> {
    let empty = Snapshot::new();
    let s = state["signals"].as_object().unwrap_or(&empty);
    let config = &state["config"];
    let capacity = s.num(p::Powertrain::TractionBattery::NetCapacity);
    let level = s.num(p::Powertrain::TractionBattery::StateOfCharge::CurrentEnergy);
    let electric = serde_json::from_value::<CarType>(config["carType"].clone())
        .is_ok_and(|c| c == CarType::Electric);
    let charge = match (level, capacity) {
        (Some(l), Some(c)) if c != 0.0 => Some(l / c * 100.0),
        _ if electric => s.num(p::Powertrain::FuelSystem::RelativeLevel),
        _ => None,
    };
    let connectors: Vec<String> =
        serde_json::from_value::<Vec<EvConnectorType>>(config["evConnectorTypes"].clone())
            .unwrap_or_default()
            .iter()
            .map(|c| format!("{c:?}"))
            .collect();
    let mut out = Vec::new();
    if let Some(c) = capacity {
        out.push(info(
            t.t("settings.batteryCapacity", "Battery Capacity"),
            None,
            format!("{c:.1} kWh"),
        ));
    }
    if let Some(c) = charge {
        out.push(info(
            t.t("settings.stateOfCharge", "State of Charge"),
            None,
            format!("{} %", c.round()),
        ));
    }
    if !connectors.is_empty() {
        out.push(info(
            t.t("settings.evConnectors", "Charging Connectors"),
            None,
            connectors.join(", "),
        ));
    }
    out
}

#[derive(Clone, Copy)]
enum Shows {
    Due,
    Distance,
    Days,
    Wear,
    Fill,
    Capacity,
    OilLevel,
}

type Item = (
    &'static [&'static str],
    Shows,
    &'static str,
    &'static str,
    &'static str,
);

const SERVICE: [Item; 17] = [
    (
        &[p::Service::IsServiceDue],
        Shows::Due,
        "maintenance",
        "settings.serviceStatus",
        "Status",
    ),
    (
        &[p::Service::DistanceToService],
        Shows::Distance,
        "serviceDistance",
        "settings.serviceDistance",
        "Distance to Service",
    ),
    (
        &[p::Service::TimeToService],
        Shows::Days,
        "serviceTime",
        "settings.serviceTime",
        "Time to Service",
    ),
    (
        &[p::Powertrain::CombustionEngine::EngineOil::LifeRemaining],
        Shows::Days,
        "engineOil",
        "settings.oilLife",
        "Oil Change In",
    ),
    (
        &[p::Powertrain::CombustionEngine::EngineOil::Level],
        Shows::OilLevel,
        "engineOil",
        "settings.oilLevel",
        "Oil Level",
    ),
    (
        &[p::Powertrain::CombustionEngine::EngineCoolant::LifeRemaining],
        Shows::Days,
        "coolant",
        "settings.coolantLife",
        "Coolant Change In",
    ),
    (
        &[p::Chassis::Axle::Row1::Wheel::Left::Brake::PadWear],
        Shows::Wear,
        "brakePads",
        "settings.brakePadFrontLeft",
        "Brake Pads Front Left",
    ),
    (
        &[p::Chassis::Axle::Row1::Wheel::Right::Brake::PadWear],
        Shows::Wear,
        "brakePads",
        "settings.brakePadFrontRight",
        "Brake Pads Front Right",
    ),
    (
        &[p::Chassis::Axle::Row2::Wheel::Left::Brake::PadWear],
        Shows::Wear,
        "brakePads",
        "settings.brakePadRearLeft",
        "Brake Pads Rear Left",
    ),
    (
        &[p::Chassis::Axle::Row2::Wheel::Right::Brake::PadWear],
        Shows::Wear,
        "brakePads",
        "settings.brakePadRearRight",
        "Brake Pads Rear Right",
    ),
    (
        &[p::Powertrain::TractionBattery::StateOfHealth],
        Shows::Capacity,
        "tractionBattery",
        "settings.batteryHealth",
        "Battery Health",
    ),
    (
        &[
            p::Chassis::Axle::Row1::Wheel::Left::Brake::FluidLevel,
            p::Chassis::Axle::Row1::Wheel::Right::Brake::FluidLevel,
            p::Chassis::Axle::Row2::Wheel::Left::Brake::FluidLevel,
            p::Chassis::Axle::Row2::Wheel::Right::Brake::FluidLevel,
        ],
        Shows::Fill,
        "brakeFluid",
        "settings.brakeFluid",
        "Brake Fluid Level",
    ),
    (
        &[p::Powertrain::Transmission::ClutchWear],
        Shows::Wear,
        "clutch",
        "settings.clutch",
        "Clutch",
    ),
    (
        &[p::Body::Windshield::Front::Wiping::WiperWear],
        Shows::Wear,
        "wiper",
        "settings.wiperFront",
        "Wipers Front",
    ),
    (
        &[p::Body::Windshield::Rear::Wiping::WiperWear],
        Shows::Wear,
        "wiper",
        "settings.wiperRear",
        "Wiper Rear",
    ),
    (
        &[p::Body::Windshield::Front::WasherFluid::Level],
        Shows::Fill,
        "washerFluid",
        "settings.washerFluidFront",
        "Washer Fluid Front",
    ),
    (
        &[p::Body::Windshield::Rear::WasherFluid::Level],
        Shows::Fill,
        "washerFluid",
        "settings.washerFluidRear",
        "Washer Fluid Rear",
    ),
];

fn remaining(t: &Strings, amount: f64, text: String) -> String {
    if amount < 0.0 {
        t.with(
            "settings.serviceOverdue",
            "{{amount}} overdue",
            &[("amount", &text)],
        )
    } else {
        text
    }
}

fn distance(state: &Value, km: f64) -> String {
    if state["config"]["speedUnit"].as_str() == Some("mph") {
        format!("{:.0} mi", km / KM_PER_MILE)
    } else {
        format!("{km:.0} km")
    }
}

fn day_count(t: &Strings, days: f64) -> String {
    if days == 1.0 {
        t.t("settings.serviceDay", "1 day")
    } else {
        t.with(
            "settings.serviceDays",
            "{{days}} days",
            &[("days", &days.to_string())],
        )
    }
}

fn days(t: &Strings, secs: f64) -> String {
    let days = (secs.abs() / SECS_PER_DAY).round();
    remaining(t, secs, day_count(t, days))
}

fn since_service(state: &Value, s: &Snapshot, t: &Strings) -> Vec<Row> {
    let system = &state["system"];
    let days = system["serviceDays"].as_f64();
    let enabled = system["clockConfirmed"].as_bool() == Some(true);
    let reset = t.t("settings.reset", "Reset");
    let label = if enabled {
        t.t("settings.serviceReset", "Service Done")
    } else {
        t.t("settings.serviceNoDate", "Waiting for a valid date")
    };
    let mut out = vec![Row {
        kind: RowKind::Button,
        icon: settings_icon("serviceReset"),
        label,
        button: reset.clone(),
        outlined: true,
        enabled,
        local: enabled.then(|| {
            Local::Confirm(Confirm {
                title: t.t("settings.serviceReset", "Service Done"),
                message: t.t(
                    "settings.serviceResetConfirm",
                    "Days and distance since the last service start again at zero.",
                ),
                yes: reset,
                action: Action::ResetService,
                then_open: "car/maintenance",
            })
        }),
        ..Row::default()
    }];
    out.push(info(
        t.t("settings.sinceServiceDays", "Days since Last Service"),
        Some("serviceTime"),
        days.map_or(DASH.into(), |d| day_count(t, d)),
    ));
    let driven = system["serviceOdometerM"]
        .as_f64()
        .zip(s.num(p::TraveledDistance))
        .map(|(then, now)| (now - then) / 1000.0)
        .filter(|km| *km >= 0.0);
    if let Some(km) = driven {
        out.push(info(
            t.t(
                "settings.sinceServiceDistance",
                "Distance since Last Service",
            ),
            Some("serviceDistance"),
            distance(state, km),
        ));
    }
    out
}

fn health(left: f64, low: f64, critical: f64) -> Health {
    if left <= critical {
        Health::Critical
    } else if left <= low {
        Health::Low
    } else {
        Health::Good
    }
}

fn gauge(label: String, icon: &'static str, percent: f64, health: Health) -> Row {
    Row {
        kind: RowKind::Gauge,
        level: (percent / 100.0) as f32,
        health,
        ..info(label, Some(icon), format!("{percent:.0} %"))
    }
}

fn oil_level(t: &Strings, level: &str) -> Option<(String, Health)> {
    let (key, text, health) = match level {
        "CRITICALLY_LOW" => (
            "settings.oilCriticallyLow",
            "Critically low",
            Health::Critical,
        ),
        "LOW" => ("settings.oilLow", "Low", Health::Low),
        "NORMAL" => ("settings.oilNormal", "Normal", Health::Good),
        "HIGH" => ("settings.oilHigh", "High", Health::Low),
        "CRITICALLY_HIGH" => (
            "settings.oilCriticallyHigh",
            "Critically high",
            Health::Critical,
        ),
        _ => return None,
    };
    Some((t.t(key, text), health))
}

pub fn service(state: &Value, t: &Strings) -> Vec<Row> {
    let empty = Snapshot::new();
    let s = state["signals"].as_object().unwrap_or(&empty);
    let reported = SERVICE
        .iter()
        .filter_map(|&(paths, shows, icon, key, text)| {
            let lowest = || paths.iter().filter_map(|path| s.num(path)).reduce(f64::min);
            let value = match shows {
                Shows::Due if s.flag(paths[0])? => t.t("settings.serviceDue", "Service due"),
                Shows::Due => t.t("settings.serviceNotDue", "No service due"),
                Shows::Distance => {
                    let km = lowest()?;
                    remaining(t, km, distance(state, km.abs()))
                }
                Shows::Days => days(t, lowest()?),
                Shows::Wear => {
                    let left = 100.0 - lowest()?;
                    return Some(gauge(t.t(key, text), icon, left, health(left, 20.0, 10.0)));
                }
                Shows::Fill => {
                    let left = lowest()?;
                    return Some(gauge(t.t(key, text), icon, left, health(left, 20.0, 10.0)));
                }
                Shows::Capacity => {
                    let left = lowest()?;
                    return Some(gauge(t.t(key, text), icon, left, health(left, 80.0, 70.0)));
                }
                Shows::OilLevel => {
                    let (value, health) = oil_level(t, s.text(paths[0])?)?;
                    return Some(Row {
                        health,
                        ..info(t.t(key, text), Some(icon), value)
                    });
                }
            };
            Some(info(t.t(key, text), Some(icon), value))
        });
    since_service(state, s, t)
        .into_iter()
        .chain(reported)
        .collect()
}

fn layout_name(cluster: &Value, id: &str) -> String {
    cluster["theme"]["displays"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|d| d["layouts"].as_array().into_iter().flatten())
        .find(|l| l["id"].as_str() == Some(id))
        .and_then(|l| l["name"].as_str())
        .unwrap_or(id)
        .to_string()
}

pub fn layouts(state: &Value, t: &Strings) -> Vec<Row> {
    let cluster = &state["cluster"];
    let arranged = cluster["arranged"].as_array().cloned().unwrap_or_default();
    let last = arranged.len().saturating_sub(1);
    arranged
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let id = l["id"].as_str().unwrap_or("").to_string();
            let on = l["on"].as_bool().unwrap_or(false);
            let name = layout_name(cluster, &id);
            let label = t.t(&format!("settings.layout_{}", id.replace('.', "_")), &name);
            let mv = |icon: &'static str, key: &str, text: &str, by: i32, enabled: bool| Tool {
                icon,
                label: t.t(key, text),
                on: false,
                tint: None,
                enabled,
                switch: false,
                action: Action::MoveClusterLayout {
                    layout: id.clone(),
                    by,
                },
            };
            Row {
                kind: RowKind::Item,
                label: label.clone(),
                enabled: true,
                tools: vec![
                    Tool {
                        icon: "",
                        label,
                        on,
                        tint: None,
                        enabled: true,
                        switch: true,
                        action: Action::ShowClusterLayout {
                            layout: id.clone(),
                            on: !on,
                        },
                    },
                    mv("ExpandLess", "settings.moveUp", "Move up", -1, i > 0),
                    mv("ExpandMore", "settings.moveDown", "Move down", 1, i < last),
                ],
                ..Row::default()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_electric_car_reads_its_charge_from_the_fuel_level() {
        let s = json!({ "signals": { p::Powertrain::FuelSystem::RelativeLevel: 63 }, "config": { "carType": 10, "evConnectorTypes": [2, 5] } });
        let rows = readings(&s, &Strings::new("en"));
        assert_eq!(rows[0].value, "63 %");
        assert_eq!(rows[1].value, "Mennekes, Combo2");
    }

    #[test]
    fn service_shows_what_the_car_reports() {
        let values = |signals: Value, unit: &str| -> Vec<String> {
            let s = json!({ "signals": signals, "config": { "speedUnit": unit } });
            service(&s, &Strings::new("en"))
                .into_iter()
                .skip(2)
                .map(|r| r.value)
                .collect()
        };
        assert!(values(json!({}), "kmh").is_empty());
        assert_eq!(
            values(
                json!({
                    p::Service::IsServiceDue: false,
                    p::Service::DistanceToService: 16093.44,
                    p::Service::TimeToService: 86_400 * 42,
                }),
                "mph"
            ),
            ["No service due", "10000 mi", "42 days"]
        );
        assert_eq!(
            values(
                json!({
                    p::Service::IsServiceDue: true,
                    p::Service::DistanceToService: -350.0,
                    p::Service::TimeToService: -86_400,
                }),
                "kmh"
            ),
            ["Service due", "350 km overdue", "1 day overdue"]
        );
    }

    #[test]
    fn service_lists_oil_brakes_and_wear() {
        let s = json!({ "signals": {
            p::Powertrain::CombustionEngine::EngineOil::LifeRemaining: 86_400 * 90,
            p::Powertrain::CombustionEngine::EngineOil::Level: "LOW",
            p::Chassis::Axle::Row1::Wheel::Left::Brake::PadWear: 35,
            p::Chassis::Axle::Row1::Wheel::Left::Brake::FluidLevel: 90,
            p::Chassis::Axle::Row2::Wheel::Right::Brake::FluidLevel: 80,
        } });
        let rows: Vec<_> = service(&s, &Strings::new("en"))
            .into_iter()
            .skip(2)
            .map(|r| (r.label, r.value))
            .collect();
        let row = |label: &str, value: &str| (label.to_string(), value.to_string());
        assert_eq!(
            rows,
            [
                row("Oil Change In", "90 days"),
                row("Oil Level", "Low"),
                row("Brake Pads Front Left", "65 %"),
                row("Brake Fluid Level", "80 %"),
            ]
        );
    }

    #[test]
    fn a_reset_asks_first_and_needs_a_valid_date() {
        let page = |system: Value| {
            let s = json!({ "system": system, "signals": { p::TraveledDistance: 88_200_000 } });
            service(&s, &Strings::new("en"))
        };
        let new = page(json!({ "clockConfirmed": false }));
        assert_eq!(new[1].value, DASH);
        assert!(new.len() == 2 && !new[0].enabled && new[0].local.is_none());
        let rows = page(
            json!({ "clockConfirmed": true, "serviceDays": 142, "serviceOdometerM": 80_000_000 }),
        );
        assert_eq!(rows[1].value, "142 days");
        assert_eq!(rows[2].value, "8200 km");
        let Some(Local::Confirm(ask)) = &rows[0].local else {
            panic!("a reset asks first");
        };
        assert_eq!(ask.action, Action::ResetService);
        assert!(rows[0].enabled && rows[0].action.is_none());
    }

    #[test]
    fn a_gauge_warns_before_it_turns_critical() {
        let health = |path: &str, percent: u8, left: u8| {
            let s = json!({ "signals": { path: percent } });
            let row = service(&s, &Strings::new("en")).pop().unwrap();
            assert_eq!(row.kind, RowKind::Gauge);
            assert_eq!(row.level, f32::from(left) / 100.0);
            row.health
        };
        let pads = p::Chassis::Axle::Row1::Wheel::Left::Brake::PadWear;
        assert_eq!(health(pads, 35, 65), Health::Good);
        assert_eq!(health(pads, 80, 20), Health::Low);
        assert_eq!(health(pads, 95, 5), Health::Critical);
        let washer = p::Body::Windshield::Front::WasherFluid::Level;
        assert_eq!(health(washer, 70, 70), Health::Good);
        assert_eq!(health(washer, 15, 15), Health::Low);
        assert_eq!(health(washer, 5, 5), Health::Critical);
        let battery = p::Powertrain::TractionBattery::StateOfHealth;
        assert_eq!(health(battery, 93, 93), Health::Good);
        assert_eq!(health(battery, 78, 78), Health::Low);
        assert_eq!(health(battery, 65, 65), Health::Critical);
    }

    #[test]
    fn an_oil_level_off_normal_is_coloured() {
        let health = |level: &str| {
            let s =
                json!({ "signals": { p::Powertrain::CombustionEngine::EngineOil::Level: level } });
            service(&s, &Strings::new("en")).pop().unwrap().health
        };
        assert_eq!(health("CRITICALLY_LOW"), Health::Critical);
        assert_eq!(health("LOW"), Health::Low);
        assert_eq!(health("NORMAL"), Health::Good);
        assert_eq!(health("HIGH"), Health::Low);
        assert_eq!(health("CRITICALLY_HIGH"), Health::Critical);
    }

    #[test]
    fn every_service_row_has_a_label_and_an_icon() {
        let en = Strings::new("en");
        for (_, _, icon, key, text) in SERVICE {
            assert!(settings_icon(icon).is_some(), "{icon}");
            assert_eq!(en.get(key), Some(text), "{key}");
        }
    }

    #[test]
    fn layouts_switch_and_move() {
        let s = json!({ "cluster": {
            "theme": { "displays": [ { "layouts": [ { "id": "x.one", "name": "One" } ] } ] },
            "arranged": [ { "id": "x.one", "on": true }, { "id": "x.two", "on": false } ] } });
        let rows = layouts(&s, &Strings::new("en"));
        assert_eq!(rows[0].label, "One");
        assert_eq!(rows[1].label, "x.two");
        assert!(rows[0].tools[0].switch && rows[0].tools[0].on);
        assert!(!rows[0].tools[1].enabled && !rows[1].tools[2].enabled);
    }
}
