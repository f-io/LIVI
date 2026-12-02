// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use super::*;

pub(super) const DISPLAY_UNITS: i64 = 5890;
pub(super) const LANGUAGE: i64 = 5895;
pub(super) const METRIC: [i64; 3] = [KILOMETERS, KILOMETERS_PER_HOUR, LITERS_PER_100_KM];
pub(super) const IMPERIAL: [i64; 3] = [MILES, MILES_PER_HOUR, MILES_PER_GALLON];
pub(super) const TEMPERATURE_UNIT: i64 = DISPLAY_UNITS + 3;

pub(super) fn vehicle_units() -> Accessory {
    use Format::*;
    let unit = |iid, kind, name, initial: i64| {
        car(iid, kind, name, Uint16, Value::Int(initial)).up_to(u16::MAX.into())
    };
    let [distance, speed, efficiency] = IMPERIAL;
    Accessory {
        name: "vehicle units",
        iid: 5888,
        kind: 0x0170_0001,
        services: vec![
            Service {
                iid: DISPLAY_UNITS - 1,
                kind: 0x1F00_0008,
                characteristics: vec![
                    unit(DISPLAY_UNITS, 0x4600_0004, "distanceUnit", distance),
                    unit(DISPLAY_UNITS + 1, 0x4600_0001, "speedUnit", speed),
                    unit(
                        DISPLAY_UNITS + 2,
                        0x4600_0011,
                        "fuelEfficiencyUnit",
                        efficiency,
                    ),
                    unit(TEMPERATURE_UNIT, 0x4600_0005, "temperatureUnit", FAHRENHEIT),
                ],
            },
            Service {
                iid: LANGUAGE - 1,
                kind: 0x1F00_0009,
                characteristics: vec![car(
                    LANGUAGE,
                    0x4600_0008,
                    "languageIdentifier",
                    String,
                    Value::str("en"),
                )],
            },
        ],
    }
}
