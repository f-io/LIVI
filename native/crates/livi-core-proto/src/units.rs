// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub struct Unit {
    pub name: &'static str,
    pub quantity: &'static str,
    pub scale: f64,
    pub offset: f64,
}

const fn unit(name: &'static str, quantity: &'static str, scale: f64) -> Unit {
    Unit {
        name,
        quantity,
        scale,
        offset: 0.0,
    }
}

pub const UNITS: [Unit; 67] = [
    unit("mm", "length", 0.001),
    unit("cm", "length", 0.01),
    unit("m", "length", 1.0),
    unit("km", "length", 1000.0),
    unit("inch", "length", 0.0254),
    unit("km/h", "velocity", 1.0 / 3.6),
    unit("m/s", "velocity", 1.0),
    unit("m/s^2", "acceleration", 1.0),
    unit("cm/s^2", "acceleration", 0.01),
    unit("ml", "volume", 0.001),
    unit("l", "volume", 1.0),
    unit("cm^3", "volume", 0.001),
    unit("Celsius", "temperature", 1.0),
    Unit {
        name: "Fahrenheit",
        quantity: "temperature",
        scale: 5.0 / 9.0,
        offset: -160.0 / 9.0,
    },
    unit("degrees", "angle", 1.0),
    unit("degrees/s", "angular-speed", std::f64::consts::PI / 180.0),
    unit("rad/s", "angular-speed", 1.0),
    unit("W", "power", 1.0),
    unit("kW", "power", 1000.0),
    unit("PS", "power", 735.498_75),
    unit("kWh", "work", 1.0),
    unit("g", "mass", 0.001),
    unit("kg", "mass", 1.0),
    unit("lbs", "mass", 0.453_592_37),
    unit("V", "voltage", 1.0),
    unit("A", "electric-current", 1.0),
    unit("Ah", "electric-charge", 1.0),
    unit("ns", "duration", 1e-9),
    unit("us", "duration", 1e-6),
    unit("ms", "duration", 0.001),
    unit("s", "duration", 1.0),
    unit("min", "duration", 60.0),
    unit("h", "duration", 3600.0),
    unit("day", "duration", 86_400.0),
    unit("weeks", "duration", 604_800.0),
    unit("mbar", "pressure", 100.0),
    unit("Pa", "pressure", 1.0),
    unit("kPa", "pressure", 1000.0),
    unit("psi", "pressure", 6_894.757_293_168),
    unit("hPa", "pressure", 100.0),
    unit("g/s", "mass-per-time", 1.0),
    unit("g/km", "mass-per-distance", 1.0),
    unit("kWh/100km", "energy-consumption-per-distance", 10.0),
    unit("Wh/km", "energy-consumption-per-distance", 1.0),
    unit("ml/100km", "volume-per-distance", 0.001),
    unit("l/100km", "volume-per-distance", 1.0),
    unit("l/h", "volume-flow-rate", 1.0),
    unit("km/l", "distance-per-volume", 1.0),
    unit("mpg-us", "distance-per-volume", 1.609_344 / 3.785_411_784),
    unit("mpg", "distance-per-volume", 1.609_344 / 3.785_411_784),
    unit("mpg-uk", "distance-per-volume", 1.609_344 / 4.546_09),
    unit("mm/h", "precipitation-rate", 1.0),
    unit("N", "force", 1.0),
    unit("kN", "force", 1000.0),
    unit("Nm", "torque", 1.0),
    unit("rpm", "rotational-speed", 1.0),
    unit("Hz", "frequency", 1.0),
    unit("cpm", "frequency", 1.0 / 60.0),
    unit("bpm", "frequency", 1.0 / 60.0),
    unit("ratio", "relation", 1.0),
    unit("percent", "relation", 0.01),
    unit("ppm", "relation", 1e-6),
    unit("ppb", "relation", 1e-9),
    unit("Ohm", "resistance", 1.0),
    unit("lx", "illuminance", 1.0),
    unit("ug/m^3", "mass-per-volume", 1.0),
    unit("stars", "rating", 1.0),
];

pub const NOT_CONVERTED: [&str; 8] = [
    "dB",
    "dBm",
    "nm/km",
    "months",
    "years",
    "unix-time",
    "iso8601",
    "mpge",
];

pub fn unit_of(name: &str) -> Option<&'static Unit> {
    UNITS.iter().find(|u| u.name.eq_ignore_ascii_case(name))
}

pub fn convert(value: f64, from: &str, to: &str) -> Option<f64> {
    if from.eq_ignore_ascii_case(to) {
        return Some(value);
    }
    let (from, to) = (unit_of(from)?, unit_of(to)?);
    (from.quantity == to.quantity)
        .then_some((value * from.scale + from.offset - to.offset) / to.scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vss::SIGNALS;

    #[test]
    fn every_unit_of_a_signal_is_known() {
        for s in &SIGNALS {
            if let Some(unit) = s.unit {
                assert!(
                    unit_of(unit).is_some() || NOT_CONVERTED.contains(&unit),
                    "{}: {unit}",
                    s.path
                );
            }
        }
    }

    #[test]
    fn units_of_one_quantity_convert() {
        let close = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-9);
        assert!(close(convert(36.0, "km/h", "m/s"), 10.0));
        assert!(close(convert(1.5, "km", "m"), 1500.0));
        assert!(close(convert(212.0, "Fahrenheit", "Celsius"), 100.0));
        assert!(close(convert(-40.0, "Celsius", "Fahrenheit"), -40.0));
        assert!(close(convert(1013.25, "hPa", "kPa"), 101.325));
        assert!(close(convert(50.0, "percent", "ratio"), 0.5));
        assert!(close(convert(1.0, "mpg", "mpg-us"), 1.0));
        assert_eq!(convert(1.0, "km", "kg"), None);
        assert_eq!(convert(1.0, "furlong", "m"), None);
        assert_eq!(convert(1.0, "iso8601", "iso8601"), Some(1.0));
    }
}
