// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use p::Cabin::Infotainment::Navigation::Route as At;
use serde_json::Value as Json;

use super::*;

pub type Route = serde_json::Map<String, Json>;

const LEGS: i64 = 260;
const DESTINATION: i64 = 266;
const ORIGIN: i64 = 268;

pub(super) const ROUTE: [(&str, i64); 9] = [
    (At::CurrentLeg, 259),
    (At::Legs, LEGS),
    (At::SharingState, 261),
    (At::IsSharingEnabled, 262),
    (At::Destination::Latitude, DESTINATION),
    (At::GeodeticSystem, 267),
    (At::Origin::Latitude, ORIGIN),
    (At::RerouteReason, 269),
    (At::State, 270),
];

const ORIGIN_AT: [(&str, &str); 3] = [
    (At::Origin::Altitude, "altitude"),
    (At::Origin::Latitude, "latitude"),
    (At::Origin::Longitude, "longitude"),
];

const DESTINATION_AT: [(&str, &str); 3] = [
    (At::Destination::Altitude, "altitude"),
    (At::Destination::Latitude, "latitude"),
    (At::Destination::Longitude, "longitude"),
];

fn to_json(v: &Value) -> Json {
    match v {
        Value::Null => Json::Null,
        Value::Bool(b) => (*b).into(),
        Value::Int(n) => (*n).into(),
        Value::Real(f) => (*f).into(),
        Value::String(s) => s.as_str().into(),
        Value::Data(d) => hex(d).into(),
        Value::Uuid(u) => hex(u).into(),
        Value::Array(items) => items.iter().map(to_json).collect(),
        Value::Dict(entries) => entries
            .iter()
            .map(|(k, v)| (shown(k), to_json(v)))
            .collect(),
    }
}

fn hex(bytes: &[u8]) -> std::string::String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn place(table: &[(&str, &str)], name: &str, v: &Value, out: &mut Route) {
    for (path, key) in table {
        let number = match v.get(key) {
            Some(Value::Real(f)) => Some(*f),
            Some(Value::Int(n)) => Some(*n as f64),
            _ => None,
        };
        out.insert((*path).into(), number.into());
    }
    if let Some(entries) = v.as_dict()
        && (v.get("latitude").is_none() || v.get("longitude").is_none())
    {
        let keys: Vec<_> = entries.iter().map(|(k, _)| shown(k)).collect();
        println!("[cpVehicle] route {name} without a position, it has {keys:?}");
    }
}

impl VehicleState {
    pub fn take_route(&mut self) -> Option<Route> {
        if !std::mem::take(&mut self.route_written) {
            return None;
        }
        let mut out = Route::new();
        for (path, iid) in ROUTE {
            let v = self.values.get(&iid).unwrap_or(&Value::Null);
            match iid {
                ORIGIN => place(&ORIGIN_AT, "origin", v, &mut out),
                DESTINATION => place(&DESTINATION_AT, "destination", v, &mut out),
                LEGS => {
                    let legs = v.as_array().filter(|legs| !legs.is_empty());
                    let legs = legs.map(|legs| {
                        legs.iter()
                            .map(|leg| to_json(leg).to_string())
                            .collect::<Vec<_>>()
                    });
                    out.insert(path.into(), legs.into());
                }
                _ => {
                    out.insert(path.into(), to_json(v));
                }
            }
        }
        Some(out)
    }
}

pub(super) fn navigation() -> Accessory {
    use Format::*;
    Accessory {
        name: "navigation",
        iid: 256,
        kind: 0x0E00_0002,
        services: vec![
            Service {
                iid: 257,
                kind: 0x1E00_0104,
                characteristics: vec![
                    phone(258, 0x4500_0103, "applicationEnabled", Bool),
                    phone(259, 0x4500_0112, "currentLegIndex", Uint32),
                    phone(260, 0x4500_0109, "legs", Array),
                    phone(261, 0x4500_010D, "sharingState", Uint8).up_to(4),
                    phone(262, 0x4500_0104, "userEnabled", Bool),
                    car(
                        263,
                        0x4500_010E,
                        "userVisibleReason",
                        String,
                        Value::str("LIVI"),
                    )
                    .fixed(),
                    car(264, 0x4500_0105, "vehicleEnabled", Bool, Value::Bool(true)),
                ],
            },
            Service {
                iid: 265,
                kind: 0x1E00_0102,
                characteristics: vec![
                    phone(266, 0x4500_0108, "destination", Dict),
                    phone(267, 0x4500_0106, "geodeticSystem", Uint8).up_to(2),
                    phone(268, 0x4500_0107, "origin", Dict),
                    phone(269, 0x4500_0110, "rerouteReason", Uint8).up_to(6),
                    phone(270, 0x4500_0101, "routeState", Uint8).up_to(255),
                    phone(271, 0x4500_0102, "userVisibleApplicationName", String),
                ],
            },
            Service {
                iid: 272,
                kind: 0x1E00_0103,
                characteristics: vec![
                    car(273, 0x4500_010C, "routeSource", Uint8, Value::Int(0)).up_to(5),
                    car(
                        274,
                        0x4500_010A,
                        "userVisibleNavigationSystemName",
                        String,
                        Value::str("LIVI"),
                    )
                    .fixed(),
                    car(
                        275,
                        0x4500_0111,
                        "userVisibleVehicleBrand",
                        String,
                        Value::str("LIVI"),
                    )
                    .fixed(),
                ],
            },
        ],
    }
}
