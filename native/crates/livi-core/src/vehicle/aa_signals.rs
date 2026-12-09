// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_aa_stack::manager::{AaCmd, AaHandle};
use livi_aa_stack::sensors::{GpsFix, Sensor};
use livi_base::num::round_half_up;
use livi_core_proto::signals::{self, Gear, Read, Side, Snapshot};
use livi_core_proto::vss::paths as p;
use tokio::time::Instant;

const ENERGY_MODEL_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

pub const LOW_FUEL_PCT: f64 = 10.0;

pub const NEUTRAL: i64 = 0;
pub const DRIVE: i64 = 100;
pub const PARK: i64 = 101;
pub const REVERSE: i64 = 102;

const HIGH_BEAM: &str = p::Body::Lights::Beam::High::IsOn;
const LOW_BEAM: &str = p::Body::Lights::Beam::Low::IsOn;
const HAZARDS: &str = p::Body::Lights::Hazard::IsSignaling;
const LEVEL: &str = p::Powertrain::FuelSystem::RelativeLevel;
const CHARGE: &str = p::Powertrain::TractionBattery::StateOfCharge::Displayed;
const RANGE: &str = p::Powertrain::Range;
const CAPACITY: &str = p::Powertrain::TractionBattery::NetCapacity;
const ENERGY: &str = p::Powertrain::TractionBattery::StateOfCharge::CurrentEnergy;
const HOOD: &str = p::Body::Hood::IsOpen;
const TRUNK: &str = p::Body::Trunk::Rear::IsOpen;
const GPS: [&str; 6] = [
    p::CurrentLocation::Latitude,
    p::CurrentLocation::Longitude,
    p::CurrentLocation::HorizontalAccuracy,
    p::CurrentLocation::Altitude,
    p::CurrentLocation::Speed,
    p::CurrentLocation::Heading,
];

pub fn code(gear: Gear) -> i64 {
    match gear {
        Gear::Park => PARK,
        Gear::Reverse(_) => REVERSE,
        Gear::Neutral => NEUTRAL,
        Gear::Forward(n @ 1..=10) | Gear::Manual(n @ 1..=10) => i64::from(n),
        Gear::Drive(_) | Gear::Sport(_) | Gear::Winter(_) | Gear::Forward(_) | Gear::Manual(_) => {
            DRIVE
        }
    }
}

pub fn fuel_pct(s: &Snapshot) -> Option<f64> {
    s.num(LEVEL).or_else(|| s.num(CHARGE))
}

fn round(v: f64) -> i64 {
    round_half_up(v) as i64
}

#[derive(Default)]
struct Sent {
    speed_mm_s: Option<i32>,
    rpm_e3: Option<i32>,
    gear: Option<i64>,
    night_mode: Option<bool>,
    parking_brake: Option<bool>,
    driving_status: Option<i64>,
    lights: Option<(Option<i32>, Option<i32>, Option<bool>)>,
    fuel: Option<(i32, Option<i32>, Option<bool>)>,
    odometer: Option<(i32, Option<i32>)>,
    environment: Option<(Option<i32>, Option<i32>)>,
    tire_pressure: Option<[i32; 4]>,
    doors: Option<Sensor>,
    gps: Option<GpsFix>,
    energy_model_at: Option<Instant>,
}

pub struct AaSignals {
    pub left_hand_drive: bool,
    sent: Sent,
}

impl Default for AaSignals {
    fn default() -> Self {
        Self {
            left_hand_drive: true,
            sent: Sent::default(),
        }
    }
}

impl AaSignals {
    pub fn hydrate(&mut self, snap: &Snapshot, aa: &AaHandle) {
        self.sent = Sent::default();
        if !snap.is_empty() {
            self.follow(&Snapshot::new(), snap, aa);
        }
    }

    pub fn follow(&mut self, prev: &Snapshot, next: &Snapshot, aa: &AaHandle) {
        for sensor in self.sensors(prev, next, Instant::now()) {
            aa.send(AaCmd::Sensor(sensor));
        }
    }

    fn sensors(&mut self, prev: &Snapshot, next: &Snapshot, now: Instant) -> Vec<Sensor> {
        let changed = |paths: &[&str]| next.changed(prev, paths);
        let lhd = self.left_hand_drive;
        let sent = &mut self.sent;
        let mut out = Vec::new();

        if changed(&[p::Speed])
            && let Some(kph) = next.num(p::Speed)
        {
            let v = round(kph * 1000.0 / 3.6).max(0) as i32;
            if sent.speed_mm_s != Some(v) {
                sent.speed_mm_s = Some(v);
                out.push(Sensor::Speed(v));
            }
        }
        if changed(&[p::Powertrain::CombustionEngine::Speed])
            && let Some(rpm) = next.num(p::Powertrain::CombustionEngine::Speed)
        {
            let v = round(rpm * 1000.0).max(0) as i32;
            if sent.rpm_e3 != Some(v) {
                sent.rpm_e3 = Some(v);
                out.push(Sensor::Rpm(v));
            }
        }
        if changed(&signals::GEAR)
            && let Some(g) = signals::gear(next).map(code)
            && sent.gear != Some(g)
        {
            sent.gear = Some(g);
            out.push(Sensor::Gear(g as i32));
        }
        if changed(&[p::Cabin::Infotainment::HMI::DayNightMode])
            && let Some(night) = next
                .text(p::Cabin::Infotainment::HMI::DayNightMode)
                .and_then(signals::night)
            && sent.night_mode != Some(night)
        {
            sent.night_mode = Some(night);
            out.push(Sensor::NightMode(night));
        }
        if changed(&[p::Chassis::ParkingBrake::IsEngaged])
            && let Some(on) = next.flag(p::Chassis::ParkingBrake::IsEngaged)
            && sent.parking_brake != Some(on)
        {
            sent.parking_brake = Some(on);
            out.push(Sensor::ParkingBrake(on));
        }
        let restrictions = p::Cabin::Infotainment::SmartphoneProjection::DrivingRestrictions;
        if changed(&[restrictions])
            && let Some(status) = next.num(restrictions)
            && sent.driving_status != Some(status as i64)
        {
            sent.driving_status = Some(status as i64);
            out.push(Sensor::DrivingStatus(status as i32));
        }

        if changed(&[
            HIGH_BEAM,
            LOW_BEAM,
            HAZARDS,
            signals::TURN[0],
            signals::TURN[1],
        ]) {
            let head = if next.flag(HIGH_BEAM) == Some(true) {
                Some(3)
            } else {
                next.flag(LOW_BEAM).map(|on| if on { 2 } else { 1 })
            };
            let turn = signals::turn_signal(next).map(|side| match side {
                Side::Left => 2,
                Side::Right => 3,
                Side::None => 1,
            });
            let hazards = next.flag(HAZARDS);
            let lights = (head, turn, hazards);
            if sent.lights.unwrap_or_default() != lights {
                sent.lights = Some(lights);
                out.push(Sensor::Light {
                    head_light: head,
                    hazard_lights: hazards,
                    turn_indicator: turn,
                });
            }
        }

        if changed(&[LEVEL, CHARGE, RANGE])
            && let Some(pct) = fuel_pct(next)
        {
            let level = round(pct).clamp(0, 100) as i32;
            let range = next.num(RANGE).map(|m| round(m / 1000.0).max(0) as i32);
            let low = Some(pct < LOW_FUEL_PCT);
            if sent.fuel != Some((level, range, low)) {
                sent.fuel = Some((level, range, low));
                out.push(Sensor::Fuel {
                    level_percent: level,
                    range_km: range,
                    low_fuel_warning: low,
                });
            }
        }

        if changed(&[p::TraveledDistance, p::TripMeterReading])
            && let Some(m) = next.num(p::TraveledDistance)
        {
            let total = round(m / 100.0) as i32;
            let trip = next
                .num(p::TripMeterReading)
                .map(|t| round(t / 100.0) as i32);
            if sent.odometer != Some((total, trip)) {
                sent.odometer = Some((total, trip));
                out.push(Sensor::Odometer {
                    total_km_e1: total,
                    trip_km_e1: trip,
                });
            }
        }

        if changed(&[p::Exterior::AirTemperature, p::Exterior::AirPressure]) {
            let temp = next
                .num(p::Exterior::AirTemperature)
                .map(|c| round(c * 1000.0) as i32);
            let pressure = next
                .num(p::Exterior::AirPressure)
                .map(|h| round(h * 100.0) as i32);
            if sent.environment.unwrap_or_default() != (temp, pressure) {
                sent.environment = Some((temp, pressure));
                out.push(Sensor::Environment {
                    temperature_e3: temp,
                    pressure_e3: pressure,
                });
            }
        }

        if changed(&signals::TIRES)
            && let [Some(fl), Some(fr), Some(rl), Some(rr)] =
                signals::TIRES.map(|w| next.num(w).map(|kpa| round(kpa.max(0.0) * 100.0) as i32))
        {
            let pressures = [fl, fr, rl, rr];
            if sent.tire_pressure != Some(pressures) {
                sent.tire_pressure = Some(pressures);
                out.push(Sensor::TirePressure(pressures));
            }
        }

        let doors = signals::DOORS.map(|(row, seat)| signals::door(row, seat, lhd));
        let door_paths: Vec<&str> = doors.iter().map(String::as_str).collect();
        if changed(&door_paths) || changed(&[HOOD, TRUNK]) {
            let sensor = Sensor::Doors {
                hood: next.flag(HOOD),
                trunk: next.flag(TRUNK),
                doors: doors.each_ref().map(|d| next.flag(d)),
            };
            if !matches!(
                sensor,
                Sensor::Doors {
                    hood: None,
                    trunk: None,
                    doors: [None, None, None, None]
                }
            ) && sent.doors != Some(sensor)
            {
                sent.doors = Some(sensor);
                out.push(sensor);
            }
        }

        if changed(&GPS)
            && let (Some(lat), Some(lng)) = (next.num(GPS[0]), next.num(GPS[1]))
        {
            let fix = GpsFix {
                lat_deg: lat,
                lng_deg: lng,
                accuracy_m: next.num(GPS[2]),
                altitude_m: next.num(GPS[3]),
                speed_ms: next.num(GPS[4]),
                bearing_deg: next.num(GPS[5]),
            };
            if sent.gps != Some(fix) {
                sent.gps = Some(fix);
                out.push(Sensor::Gps(fix));
            }
        }

        if let (Some(capacity_kwh), Some(range_m)) = (next.num(CAPACITY), next.num(RANGE))
            && range_m > 0.0
            && sent
                .energy_model_at
                .is_none_or(|at| now.duration_since(at) >= ENERGY_MODEL_EVERY)
        {
            let capacity_wh = round(capacity_kwh * 1000.0);
            let current_wh = match (next.num(ENERGY), fuel_pct(next)) {
                (Some(kwh), _) => round(kwh * 1000.0),
                (None, Some(pct)) => round(pct / 100.0 * capacity_wh as f64),
                (None, None) => 0,
            };
            if capacity_wh > 0 && current_wh > 0 {
                out.push(Sensor::VehicleEnergyModel {
                    capacity_wh,
                    current_wh,
                    range_m: round(range_m),
                    max_charge_power_w: None,
                    max_discharge_power_w: None,
                    auxiliary_wh_per_km: None,
                });
                sent.energy_model_at = Some(now);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn map(v: Value) -> Snapshot {
        v.as_object().cloned().unwrap()
    }

    const GEAR: &str = p::Powertrain::Transmission::SelectedGear;

    #[test]
    fn gears_read_as_the_phone_counts_them() {
        assert_eq!(code(Gear::Reverse(3)), 102);
        assert_eq!(code(Gear::Neutral), 0);
        assert_eq!(code(Gear::Forward(4)), 4);
        assert_eq!(code(Gear::Park), 101);
        assert_eq!(code(Gear::Drive(Some(4))), 100);
        assert_eq!(code(Gear::Sport(None)), 100);
        assert_eq!(code(Gear::Forward(12)), 100, "android auto knows ten gears");
        assert_eq!(code(Gear::Manual(3)), 3);
    }

    #[test]
    fn only_what_the_phone_would_see_differently_goes_out() {
        let mut t = AaSignals::default();
        let now = Instant::now();
        let first = map(json!({
            p::Speed: 73.4, p::Powertrain::CombustionEngine::Speed: 2.5, GEAR: 127,
            p::Cabin::Infotainment::HMI::DayNightMode: "NIGHT"
        }));
        let sent = t.sensors(&Snapshot::new(), &first, now);
        assert_eq!(
            sent,
            [
                Sensor::Speed(20_389),
                Sensor::Rpm(2500),
                Sensor::Gear(100),
                Sensor::NightMode(true),
            ]
        );
        let mut tick = first.clone();
        tick.insert(p::Speed.into(), json!(73.40001));
        assert!(t.sensors(&first, &tick, now).is_empty());
    }

    #[test]
    fn tire_pressures_wait_for_all_four_wheels() {
        let mut t = AaSignals::default();
        let now = Instant::now();
        let [fl, fr, rl, rr] = signals::TIRES;
        let three = map(json!({ fl: 240, fr: 245, rl: 230 }));
        assert!(
            t.sensors(&Snapshot::new(), &three, now).is_empty(),
            "no wheel may shift its place"
        );
        let four = map(json!({ fl: 240, fr: 245.004, rl: 230, rr: 0 }));
        assert_eq!(
            t.sensors(&three, &four, now),
            [Sensor::TirePressure([24_000, 24_500, 23_000, 0])]
        );
        let same = map(json!({ fl: 240, fr: 245, rl: 230, rr: 0 }));
        assert!(t.sensors(&four, &same, now).is_empty());
    }

    #[test]
    fn doors_go_out_by_the_hand_of_drive() {
        let mut t = AaSignals::default();
        let now = Instant::now();
        let first = map(json!({
            "Vehicle.Cabin.Door.Row1.DriverSide.IsOpen": true, TRUNK: false
        }));
        let left = Sensor::Doors {
            hood: None,
            trunk: Some(false),
            doors: [Some(true), None, None, None],
        };
        assert_eq!(t.sensors(&Snapshot::new(), &first, now), [left]);
        assert!(t.sensors(&first, &first.clone(), now).is_empty());

        let mut rhd = AaSignals {
            left_hand_drive: false,
            ..AaSignals::default()
        };
        let right = Sensor::Doors {
            hood: None,
            trunk: Some(false),
            doors: [None, Some(true), None, None],
        };
        assert_eq!(rhd.sensors(&Snapshot::new(), &first, now), [right]);
    }

    #[test]
    fn bundles_carry_their_fields_together() {
        let mut t = AaSignals::default();
        let now = Instant::now();
        let snap = map(json!({
            HIGH_BEAM: true, signals::TURN[0]: true, signals::TURN[1]: false, HAZARDS: false,
            LEVEL: 8.4, RANGE: 120_500,
            p::TraveledDistance: 12_345_670, p::TripMeterReading: 12_340,
            p::Exterior::AirTemperature: -2.5, p::Exterior::AirPressure: 1013.0,
            GPS[0]: 52.5, GPS[1]: 13.4, GPS[3]: 34.0, GPS[4]: 3.0, GPS[5]: 90.0,
            CAPACITY: 77
        }));
        let sent = t.sensors(&Snapshot::new(), &snap, now);
        assert!(sent.contains(&Sensor::Light {
            head_light: Some(3),
            hazard_lights: Some(false),
            turn_indicator: Some(2)
        }));
        assert!(sent.contains(&Sensor::Fuel {
            level_percent: 8,
            range_km: Some(121),
            low_fuel_warning: Some(true)
        }));
        assert!(sent.contains(&Sensor::Odometer {
            total_km_e1: 123_457,
            trip_km_e1: Some(123)
        }));
        assert!(sent.contains(&Sensor::Environment {
            temperature_e3: Some(-2500),
            pressure_e3: Some(101_300)
        }));
        assert!(
            sent.iter()
                .any(|s| matches!(s, Sensor::Gps(f) if f.lat_deg == 52.5))
        );
        assert!(sent.contains(&Sensor::VehicleEnergyModel {
            capacity_wh: 77_000,
            current_wh: 6468,
            range_m: 120_500,
            max_charge_power_w: None,
            max_discharge_power_w: None,
            auxiliary_wh_per_km: None
        }));
        let later = map(json!({ CAPACITY: 77, RANGE: 119_000 }));
        assert!(
            !t.sensors(&snap, &later, now)
                .iter()
                .any(|s| matches!(s, Sensor::VehicleEnergyModel { .. }))
        );
        let much_later = now + ENERGY_MODEL_EVERY;
        let with_level = map(json!({ CAPACITY: 77, RANGE: 119_000, ENERGY: 30.0 }));
        assert!(
            t.sensors(&later, &with_level, much_later)
                .iter()
                .any(|s| matches!(
                    s,
                    Sensor::VehicleEnergyModel {
                        current_wh: 30_000,
                        ..
                    }
                ))
        );
    }

    #[test]
    fn plain_lights_and_an_electric_cars_charge() {
        let mut t = AaSignals::default();
        let now = Instant::now();
        let off = t.sensors(
            &Snapshot::new(),
            &map(json!({ LOW_BEAM: false, signals::TURN[0]: false, signals::TURN[1]: false })),
            now,
        );
        assert_eq!(
            off,
            [Sensor::Light {
                head_light: Some(1),
                hazard_lights: None,
                turn_indicator: Some(1)
            }]
        );
        let ev = t.sensors(&Snapshot::new(), &map(json!({ CHARGE: 55 })), now);
        assert_eq!(
            ev,
            [Sensor::Fuel {
                level_percent: 55,
                range_km: None,
                low_fuel_warning: Some(false)
            }]
        );
    }
}
