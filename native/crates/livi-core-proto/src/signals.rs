// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_base::time::{civil_from_days, days_from_civil};
use serde_json::{Map, Value};

use crate::config::{CarType, EvConnectorType};
use crate::vss::paths as p;

pub type Snapshot = Map<String, Value>;

pub trait Read {
    fn value(&self, path: &str) -> Option<&Value>;

    fn num(&self, path: &str) -> Option<f64> {
        self.value(path)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
    }

    fn flag(&self, path: &str) -> Option<bool> {
        self.value(path).and_then(Value::as_bool)
    }

    fn text(&self, path: &str) -> Option<&str> {
        self.value(path).and_then(Value::as_str)
    }

    fn changed(&self, prev: &Self, paths: &[&str]) -> bool {
        paths
            .iter()
            .any(|path| self.value(path) != prev.value(path))
    }
}

impl Read for Snapshot {
    fn value(&self, path: &str) -> Option<&Value> {
        self.get(path).filter(|v| !v.is_null())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gear {
    Park,
    Reverse(u8),
    Neutral,
    Drive(Option<u8>),
    Sport(Option<u8>),
    Winter(Option<u8>),
    Forward(u8),
    Manual(u8),
}

impl Gear {
    pub fn label(self) -> String {
        let with = |letter: &str, n: Option<u8>| match n {
            Some(n) => format!("{letter}{n}"),
            None => letter.into(),
        };
        match self {
            Self::Park => "P".into(),
            Self::Reverse(1) => "R".into(),
            Self::Reverse(n) => format!("R{n}"),
            Self::Neutral => "N".into(),
            Self::Drive(n) => with("D", n),
            Self::Sport(n) => with("S", n),
            Self::Winter(n) => with("W", n),
            Self::Forward(n) => n.to_string(),
            Self::Manual(n) => format!("M{n}"),
        }
    }
}

pub const GEAR: [&str; 4] = [
    p::Powertrain::Transmission::SelectedGear,
    p::Powertrain::Transmission::CurrentGear,
    p::Powertrain::Transmission::GearChangeMode,
    p::Powertrain::Transmission::PerformanceMode,
];

pub fn gear(s: &impl Read) -> Option<Gear> {
    let current = s.num(GEAR[1]);
    let g = s.num(GEAR[0]).or(current)?;
    let running = current
        .filter(|n| (1.0..126.0).contains(n))
        .map(|n| n as u8);
    let manual = s.text(GEAR[2]) == Some("MANUAL");
    Some(match g as i64 {
        126 => Gear::Park,
        127 => match s.text(GEAR[3]) {
            Some("SPORT") => Gear::Sport(running),
            Some("SNOW") => Gear::Winter(running),
            _ => Gear::Drive(running),
        },
        0 => Gear::Neutral,
        n @ -126..=-1 => Gear::Reverse(n.unsigned_abs() as u8),
        n @ 1..=125 if manual => Gear::Manual(n as u8),
        n @ 1..=125 => Gear::Forward(n as u8),
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    None,
    Left,
    Right,
}

impl Side {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    fn of(left: Option<bool>, right: Option<bool>) -> Option<Self> {
        if left.is_none() && right.is_none() {
            return None;
        }
        Some(match (left == Some(true), right == Some(true)) {
            (true, false) => Self::Left,
            (false, true) => Self::Right,
            _ => Self::None,
        })
    }
}

pub const REPORTED: [&str; 104] = [
    p::Cabin::Infotainment::HMI::Brightness,
    p::Cabin::Infotainment::HMI::Display::Gamma,
    p::Cabin::Infotainment::HMI::Display::Contrast,
    p::Cabin::Infotainment::HMI::Display::ColorR,
    p::Cabin::Infotainment::HMI::Display::ColorG,
    p::Cabin::Infotainment::HMI::Display::ColorB,
    p::Cabin::Infotainment::HMI::Main::Ui::DayNightMode,
    p::Cabin::Infotainment::HMI::Main::Map::DayNightMode,
    p::Cabin::Infotainment::HMI::Cluster::Ui::DayNightMode,
    p::Cabin::Infotainment::HMI::Cluster::Map::DayNightMode,
    p::Cabin::Infotainment::HMI::SpeedUnit,
    p::Cabin::Infotainment::HMI::DistanceUnit,
    p::Cabin::Infotainment::HMI::TemperatureUnit,
    p::Cabin::Infotainment::HMI::CurrentLanguage,
    p::Cabin::Infotainment::HMI::IsDarkMode,
    p::Cabin::Infotainment::HMI::AppearanceSetting,
    p::Cabin::Infotainment::HMI::CurrentPage,
    p::Cabin::Infotainment::Media::EqProfile,
    p::Cabin::Infotainment::Media::Volume,
    p::Cabin::Infotainment::Media::Played::Track,
    p::Cabin::Infotainment::Media::Played::Artist,
    p::Cabin::Infotainment::Media::Played::Album,
    p::Cabin::Infotainment::Media::Played::Source,
    p::Cabin::Infotainment::Media::Played::PlaybackRate,
    p::Cabin::Infotainment::Media::Played::URI,
    p::Cabin::Infotainment::Media::Played::Actions,
    p::Cabin::Infotainment::Media::Played::App,
    p::Cabin::Infotainment::Media::Played::AppId,
    p::Cabin::Infotainment::Media::Played::ArtworkURI,
    p::Cabin::Infotainment::Media::Played::Duration,
    p::Cabin::Infotainment::Media::Played::IsShuffleOn,
    p::Cabin::Infotainment::Media::Played::Position,
    p::Cabin::Infotainment::Media::Played::RepeatMode,
    p::Cabin::Infotainment::Media::Played::TrackNumber,
    p::Cabin::Infotainment::Media::Radio::DabStation,
    p::Cabin::Infotainment::Media::Radio::DabStations,
    p::Cabin::Infotainment::Media::Radio::FmStation,
    p::Cabin::Infotainment::Media::Radio::FmStations,
    p::Cabin::Infotainment::Navigation::Guidance::App,
    p::Cabin::Infotainment::Navigation::Guidance::ArrivalTime,
    p::Cabin::Infotainment::Navigation::Guidance::ArrivalTimeText,
    p::Cabin::Infotainment::Navigation::Guidance::CurrentManeuvers,
    p::Cabin::Infotainment::Navigation::Guidance::CurrentRoad,
    p::Cabin::Infotainment::Navigation::Guidance::Destination,
    p::Cabin::Infotainment::Navigation::Guidance::DestinationTimeZoneOffset,
    p::Cabin::Infotainment::Navigation::Guidance::DistanceToDestination,
    p::Cabin::Infotainment::Navigation::Guidance::DistanceToDestinationDisplay,
    p::Cabin::Infotainment::Navigation::Guidance::DistanceToDestinationDisplayUnit,
    p::Cabin::Infotainment::Navigation::Guidance::DistanceToDestinationText,
    p::Cabin::Infotainment::Navigation::Guidance::DrivingSide,
    p::Cabin::Infotainment::Navigation::Guidance::ImageURI,
    p::Cabin::Infotainment::Navigation::Guidance::IsActive,
    p::Cabin::Infotainment::Navigation::Guidance::IsAnnouncing,
    p::Cabin::Infotainment::Navigation::Guidance::IsLaneGuidanceShown,
    p::Cabin::Infotainment::Navigation::Guidance::IsShownInApp,
    p::Cabin::Infotainment::Navigation::Guidance::IsSupported,
    p::Cabin::Infotainment::Navigation::Guidance::JunctionType,
    p::Cabin::Infotainment::Navigation::Guidance::LaneGuidance,
    p::Cabin::Infotainment::Navigation::Guidance::LaneGuidanceCount,
    p::Cabin::Infotainment::Navigation::Guidance::LaneGuidanceIndex,
    p::Cabin::Infotainment::Navigation::Guidance::Maneuver,
    p::Cabin::Infotainment::Navigation::Guidance::ManeuverAngle,
    p::Cabin::Infotainment::Navigation::Guidance::ManeuverCount,
    p::Cabin::Infotainment::Navigation::Guidance::ManeuverDistance,
    p::Cabin::Infotainment::Navigation::Guidance::ManeuverDistanceDisplay,
    p::Cabin::Infotainment::Navigation::Guidance::ManeuverDistanceDisplayUnit,
    p::Cabin::Infotainment::Navigation::Guidance::ManeuverDistanceText,
    p::Cabin::Infotainment::Navigation::Guidance::ManeuverRoad,
    p::Cabin::Infotainment::Navigation::Guidance::ManeuverState,
    p::Cabin::Infotainment::Navigation::Guidance::ManeuverText,
    p::Cabin::Infotainment::Navigation::Guidance::Maneuvers,
    p::Cabin::Infotainment::Navigation::Guidance::TimeToDestination,
    p::Cabin::Infotainment::Navigation::Guidance::TimeToDestinationText,
    p::Cabin::Infotainment::Navigation::Route::CurrentLeg,
    p::Cabin::Infotainment::Navigation::Route::Destination::Altitude,
    p::Cabin::Infotainment::Navigation::Route::Destination::Latitude,
    p::Cabin::Infotainment::Navigation::Route::Destination::Longitude,
    p::Cabin::Infotainment::Navigation::Route::GeodeticSystem,
    p::Cabin::Infotainment::Navigation::Route::IsSharingEnabled,
    p::Cabin::Infotainment::Navigation::Route::Legs,
    p::Cabin::Infotainment::Navigation::Route::Origin::Altitude,
    p::Cabin::Infotainment::Navigation::Route::Origin::Latitude,
    p::Cabin::Infotainment::Navigation::Route::Origin::Longitude,
    p::Cabin::Infotainment::Navigation::Route::RerouteReason,
    p::Cabin::Infotainment::Navigation::Route::SharingState,
    p::Cabin::Infotainment::Navigation::Route::State,
    p::Cabin::Infotainment::Navigation::SharedDestination::Address,
    p::Cabin::Infotainment::Navigation::SharedDestination::App,
    p::Cabin::Infotainment::Navigation::SharedDestination::EntryPoints,
    p::Cabin::Infotainment::Navigation::SharedDestination::Identifier,
    p::Cabin::Infotainment::Navigation::SharedDestination::Latitude,
    p::Cabin::Infotainment::Navigation::SharedDestination::Locale,
    p::Cabin::Infotainment::Navigation::SharedDestination::Longitude,
    p::Cabin::Infotainment::Navigation::SharedDestination::Name,
    p::Cabin::Infotainment::Navigation::SharedDestination::Radius,
    p::Cabin::Infotainment::SmartphoneProjection::ActiveMode,
    p::Cabin::Infotainment::SmartphoneProjection::IsCallActive,
    p::Cabin::Infotainment::SmartphoneProjection::IsMediaPlaying,
    p::Cabin::Infotainment::SmartphoneProjection::IsVoiceAssistantActive,
    p::Cabin::Infotainment::SmartphoneProjection::Active,
    p::Cabin::Infotainment::SmartphoneProjection::Source,
    p::Cabin::Infotainment::SmartphoneProjection::SupportedMode,
    p::Cabin::Infotainment::SmartphoneScreenMirroring::Active,
    p::Cabin::Infotainment::SmartphoneScreenMirroring::Source,
];

pub const WRITABLE: [&str; 19] = [
    p::Cabin::Infotainment::HMI::Brightness,
    p::Cabin::Infotainment::HMI::Display::Gamma,
    p::Cabin::Infotainment::HMI::Display::Contrast,
    p::Cabin::Infotainment::HMI::Display::ColorR,
    p::Cabin::Infotainment::HMI::Display::ColorG,
    p::Cabin::Infotainment::HMI::Display::ColorB,
    p::Cabin::Infotainment::HMI::Main::Ui::DayNightMode,
    p::Cabin::Infotainment::HMI::Main::Map::DayNightMode,
    p::Cabin::Infotainment::HMI::Cluster::Ui::DayNightMode,
    p::Cabin::Infotainment::HMI::Cluster::Map::DayNightMode,
    p::Cabin::Infotainment::HMI::SpeedUnit,
    p::Cabin::Infotainment::HMI::DistanceUnit,
    p::Cabin::Infotainment::HMI::TemperatureUnit,
    p::Cabin::Infotainment::HMI::IsDarkMode,
    p::Cabin::Infotainment::HMI::AppearanceSetting,
    p::Cabin::Infotainment::HMI::CurrentPage,
    p::Cabin::Infotainment::HMI::Key,
    p::Cabin::Infotainment::Media::EqProfile,
    p::Cabin::Infotainment::Media::Volume,
];

pub const GNSS: [&str; 34] = [
    p::CurrentLocation::Latitude,
    p::CurrentLocation::Longitude,
    p::CurrentLocation::Altitude,
    p::CurrentLocation::Heading,
    p::CurrentLocation::Speed,
    p::CurrentLocation::HorizontalAccuracy,
    p::CurrentLocation::Timestamp,
    p::CurrentLocation::GNSSReceiver::IsConnected,
    p::CurrentLocation::GNSSReceiver::FixType,
    p::CurrentLocation::GNSSReceiver::SatelliteCount,
    p::CurrentLocation::GNSSReceiver::Agc,
    p::CurrentLocation::GNSSReceiver::AntennaPower,
    p::CurrentLocation::GNSSReceiver::AntennaStatus,
    p::CurrentLocation::GNSSReceiver::BaudRate,
    p::CurrentLocation::GNSSReceiver::Constellations,
    p::CurrentLocation::GNSSReceiver::Device,
    p::CurrentLocation::GNSSReceiver::Error,
    p::CurrentLocation::GNSSReceiver::Firmware,
    p::CurrentLocation::GNSSReceiver::FixQuality,
    p::CurrentLocation::GNSSReceiver::HDOP,
    p::CurrentLocation::GNSSReceiver::Hardware,
    p::CurrentLocation::GNSSReceiver::Jamming,
    p::CurrentLocation::GNSSReceiver::JammingIndicator,
    p::CurrentLocation::GNSSReceiver::Model,
    p::CurrentLocation::GNSSReceiver::Noise,
    p::CurrentLocation::GNSSReceiver::PDOP,
    p::CurrentLocation::GNSSReceiver::Protocol,
    p::CurrentLocation::GNSSReceiver::ReceiverTime,
    p::CurrentLocation::GNSSReceiver::Satellites,
    p::CurrentLocation::GNSSReceiver::Software,
    p::CurrentLocation::GNSSReceiver::SupportedConstellations,
    p::CurrentLocation::GNSSReceiver::TimeZone,
    p::CurrentLocation::GNSSReceiver::VDOP,
    p::CurrentLocation::GNSSReceiver::VisibleSatelliteCount,
];

pub const TURN: [&str; 2] = [
    p::Body::Lights::DirectionIndicator::Left::IsSignaling,
    p::Body::Lights::DirectionIndicator::Right::IsSignaling,
];

pub fn turn_signal(s: &impl Read) -> Option<Side> {
    Side::of(s.flag(TURN[0]), s.flag(TURN[1]))
}

pub const LANE: [&str; 2] = [
    p::ADAS::LaneDepartureDetection::IsWarning,
    p::ADAS::LaneDepartureDetection::WarningSide,
];

pub fn lane_alert(s: &impl Read) -> Option<Side> {
    let warning = s.flag(LANE[0])?;
    let side = s.text(LANE[1]);
    Some(match (warning, side) {
        (true, Some("LEFT")) => Side::Left,
        (true, Some("RIGHT")) => Side::Right,
        _ => Side::None,
    })
}

pub fn proximity(s: &impl Read, left: bool) -> Option<u8> {
    let (warning, critical) = if left {
        (
            p::ADAS::ObstacleDetection::Rear::Left::IsWarning,
            p::ADAS::ObstacleDetection::Rear::Left::IsCritical,
        )
    } else {
        (
            p::ADAS::ObstacleDetection::Rear::Right::IsWarning,
            p::ADAS::ObstacleDetection::Rear::Right::IsCritical,
        )
    };
    let warning = s.flag(warning)?;
    Some(match (warning, s.flag(critical) == Some(true)) {
        (_, true) => 2,
        (true, false) => 1,
        (false, false) => 0,
    })
}

pub const CRUISE: [&str; 4] = [
    p::ADAS::CruiseControl::IsEnabled,
    p::ADAS::CruiseControl::IsActive,
    p::ADAS::CruiseControl::IsError,
    p::ADAS::CruiseControl::SpeedSet,
];

pub fn cruise_state(s: &impl Read) -> Option<&'static str> {
    if s.flag(CRUISE[2]) == Some(true) {
        return Some("unavailable");
    }
    let enabled = s.flag(CRUISE[0])?;
    let set = s.num(CRUISE[3]).is_some_and(|v| v > 0.0);
    Some(match (enabled, s.flag(CRUISE[1]) == Some(true), set) {
        (false, ..) => "off",
        (true, true, _) => "active",
        (true, false, true) => "ready",
        (true, false, false) => "unset",
    })
}

pub fn drive_mode(s: &impl Read) -> Option<&'static str> {
    Some(
        match s.text(p::Powertrain::Transmission::PerformanceMode)? {
            "ECONOMY" => "eco",
            "NORMAL" => "comfort",
            "SPORT" => "sport",
            _ => return None,
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seat {
    Left,
    Middle,
    Right,
}

fn side(seat: Seat, left_hand_drive: bool) -> &'static str {
    match seat {
        Seat::Middle => "Middle",
        Seat::Left if left_hand_drive => "DriverSide",
        Seat::Right if !left_hand_drive => "DriverSide",
        _ => "PassengerSide",
    }
}

pub fn door(row: u8, seat: Seat, left_hand_drive: bool) -> String {
    format!(
        "Vehicle.Cabin.Door.Row{row}.{}.IsOpen",
        side(seat, left_hand_drive)
    )
}

pub fn belt(row: u8, seat: Seat, left_hand_drive: bool) -> String {
    format!(
        "Vehicle.Cabin.Seat.Row{row}.{}.IsBelted",
        side(seat, left_hand_drive)
    )
}

pub fn occupancy(row: u8, seat: Seat, left_hand_drive: bool) -> String {
    format!(
        "Vehicle.Cabin.Seat.Row{row}.{}.OccupancyStatus",
        side(seat, left_hand_drive)
    )
}

pub fn seat_heating(seat: Seat, left_hand_drive: bool) -> String {
    format!(
        "Vehicle.Cabin.Seat.Row1.{}.HeatingCooling",
        side(seat, left_hand_drive)
    )
}

pub const SEATS: [(u8, Seat); 5] = [
    (1, Seat::Left),
    (1, Seat::Right),
    (2, Seat::Left),
    (2, Seat::Middle),
    (2, Seat::Right),
];

pub const DOORS: [(u8, Seat); 4] = [
    (1, Seat::Left),
    (1, Seat::Right),
    (2, Seat::Left),
    (2, Seat::Right),
];

pub fn driver(row: u8, seat: Seat, left_hand_drive: bool) -> bool {
    row == 1 && side(seat, left_hand_drive) == "DriverSide"
}

pub fn buckled(s: &impl Read, row: u8, seat: Seat, left_hand_drive: bool) -> Option<bool> {
    let belted = s.flag(&belt(row, seat, left_hand_drive));
    let occupied = driver(row, seat, left_hand_drive)
        || s.text(&occupancy(row, seat, left_hand_drive)) == Some("OCCUPIED");
    match belted? {
        true => Some(true),
        false if occupied => Some(false),
        false => None,
    }
}

pub fn belt_warning(s: &impl Read, left_hand_drive: bool) -> Option<bool> {
    let seats: Vec<Option<bool>> = SEATS
        .iter()
        .map(|&(row, seat)| buckled(s, row, seat, left_hand_drive))
        .collect();
    seats
        .iter()
        .any(Option::is_some)
        .then(|| seats.contains(&Some(false)))
}

pub const BRAKES: [&str; 4] = [
    p::Chassis::Axle::Row1::Wheel::Left::Brake::IsBrakesWorn,
    p::Chassis::Axle::Row1::Wheel::Right::Brake::IsBrakesWorn,
    p::Chassis::Axle::Row2::Wheel::Left::Brake::IsBrakesWorn,
    p::Chassis::Axle::Row2::Wheel::Right::Brake::IsBrakesWorn,
];

pub fn brakes_worn(s: &impl Read) -> Option<bool> {
    let worn: Vec<bool> = BRAKES.iter().filter_map(|b| s.flag(b)).collect();
    (!worn.is_empty()).then(|| worn.contains(&true))
}

pub fn icy(s: &impl Read) -> Option<bool> {
    match s.text(p::Safety::RoadIcingState)? {
        "RISK" | "DETECTED" => Some(true),
        "NONE" => Some(false),
        _ => None,
    }
}

pub fn oil_pressure_warning(s: &impl Read) -> Option<bool> {
    s.text(p::Powertrain::CombustionEngine::EngineOil::PressureStatus)
        .map(|status| status != "NORMAL")
}

pub fn passenger_airbag_off(s: &impl Read) -> Option<bool> {
    s.flag(p::Cabin::Seat::Row1::PassengerSide::Airbag::IsEnabled)
        .map(|on| !on)
}

pub const TIRES: [&str; 4] = [
    p::Chassis::Axle::Row1::Wheel::Left::Tire::Pressure,
    p::Chassis::Axle::Row1::Wheel::Right::Tire::Pressure,
    p::Chassis::Axle::Row2::Wheel::Left::Tire::Pressure,
    p::Chassis::Axle::Row2::Wheel::Right::Tire::Pressure,
];

pub const FAN_LEVELS: u8 = 7;

pub fn fan_level(percent: f64) -> u8 {
    (percent.clamp(0.0, 100.0) * f64::from(FAN_LEVELS) / 100.0).round() as u8
}

pub fn fan_percent(level: u8) -> u8 {
    (f64::from(level.min(FAN_LEVELS)) * 100.0 / f64::from(FAN_LEVELS)).round() as u8
}

pub const SEAT_HEATING_LEVELS: u8 = 2;

pub fn seat_heating_level(percent: f64) -> u8 {
    (percent.clamp(0.0, 100.0) / 50.0).round() as u8
}

pub fn seat_heating_percent(level: u8) -> i8 {
    (level.min(SEAT_HEATING_LEVELS) * 50) as i8
}

pub fn night(day_night: &str) -> Option<bool> {
    match day_night {
        "NIGHT" => Some(true),
        "DAY" => Some(false),
        _ => None,
    }
}

pub fn day_night(night: bool) -> &'static str {
    if night { "NIGHT" } else { "DAY" }
}

pub const INLETS: [(&str, EvConnectorType); 10] = [
    ("IEC_TYPE_1_AC", EvConnectorType::J1772),
    ("IEC_TYPE_2_AC", EvConnectorType::Mennekes),
    ("IEC_TYPE_4_DC", EvConnectorType::Chademo),
    ("IEC_TYPE_1_CCS_DC", EvConnectorType::Combo1),
    ("IEC_TYPE_2_CCS_DC", EvConnectorType::Combo2),
    ("TESLA_SUPERCHARGER", EvConnectorType::TeslaSupercharger),
    ("TESLA_HPWC", EvConnectorType::TeslaSupercharger),
    ("GBT_DC", EvConnectorType::Gbt),
    ("GBT_AC", EvConnectorType::Gbt),
    ("OTHER", EvConnectorType::Other),
];

pub fn connector(inlet: &str) -> Option<EvConnectorType> {
    INLETS.iter().find(|(i, _)| *i == inlet).map(|(_, c)| *c)
}

pub fn inlet(connector: EvConnectorType) -> Option<&'static str> {
    INLETS
        .iter()
        .find(|(_, c)| *c == connector)
        .map(|(i, _)| *i)
}

pub const CAR_TYPE: [&str; 2] = [
    p::Powertrain::Type,
    p::Powertrain::FuelSystem::SupportedFuelTypes,
];

pub fn car_type(s: &impl Read) -> Option<CarType> {
    let kind = s.text(CAR_TYPE[0])?;
    let fuel = s
        .value(CAR_TYPE[1])
        .and_then(Value::as_array)
        .and_then(|f| f.first())
        .and_then(Value::as_str);
    Some(match (kind, fuel) {
        ("ELECTRIC", _) => CarType::Electric,
        ("HYBRID", Some("DIESEL")) => CarType::HybridDiesel,
        ("HYBRID", _) => CarType::HybridGasoline,
        (_, Some("GASOLINE")) => CarType::Gasoline,
        (_, Some("DIESEL")) => CarType::Diesel,
        (_, Some("E85")) => CarType::E85,
        (_, Some("LPG")) => CarType::Lpg,
        (_, Some("CNG")) => CarType::Cng,
        (_, Some("LNG")) => CarType::Lng,
        (_, Some("H2")) => CarType::Hydrogen,
        (_, Some(_)) => CarType::Other,
        (_, None) => return None,
    })
}

pub fn car_type_signals(car: CarType) -> Option<[(&'static str, Value); 2]> {
    let (kind, fuel) = match car {
        CarType::Electric => ("ELECTRIC", None),
        CarType::HybridGasoline => ("HYBRID", Some("GASOLINE")),
        CarType::HybridDiesel => ("HYBRID", Some("DIESEL")),
        CarType::Gasoline => ("COMBUSTION", Some("GASOLINE")),
        CarType::Diesel | CarType::DieselWinter | CarType::Biodiesel => {
            ("COMBUSTION", Some("DIESEL"))
        }
        CarType::E85 => ("COMBUSTION", Some("E85")),
        CarType::Lpg => ("COMBUSTION", Some("LPG")),
        CarType::Cng => ("COMBUSTION", Some("CNG")),
        CarType::Lng => ("COMBUSTION", Some("LNG")),
        CarType::Hydrogen => ("COMBUSTION", Some("H2")),
        CarType::Other => ("COMBUSTION", Some("OTHER")),
        CarType::Unknown => return None,
    };
    Some([
        (CAR_TYPE[0], kind.into()),
        (
            CAR_TYPE[1],
            fuel.map_or(Value::Array(Vec::new()), |f| vec![f].into()),
        ),
    ])
}

pub fn iso8601(unix_ms: u64) -> String {
    let secs = (unix_ms / 1000) as i64;
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let rest = secs.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60,
        unix_ms % 1000
    )
}

pub fn unix_ms(iso8601: &str) -> Option<u64> {
    let s = iso8601.strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.splitn(3, '-').map(str::parse::<i64>);
    let (year, month, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let (clock, millis) = time.split_once('.').unwrap_or((time, "0"));
    let mut t = clock.splitn(3, ':').map(str::parse::<i64>);
    let (h, m, sec) = (t.next()?.ok()?, t.next()?.ok()?, t.next()?.ok()?);
    let ms: i64 = format!("{millis:0<3}").get(..3)?.parse().ok()?;
    let secs = days_from_civil(year, month, day) * 86_400 + h * 3600 + m * 60 + sec;
    u64::try_from(secs * 1000 + ms).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn snap(v: Value) -> Snapshot {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn what_livi_takes_writes_for_is_an_actuator() {
        for path in WRITABLE {
            let signal = crate::vss::signal(path).unwrap();
            assert_eq!(signal.kind, crate::vss::Kind::Actuator, "{path}");
        }
        for path in REPORTED.iter().chain(&GNSS) {
            assert!(crate::vss::signal(path).is_some(), "{path}");
        }
    }

    #[test]
    fn gears_read_from_the_selected_gear_and_its_mode() {
        let g = |v: Value| gear(&snap(v));
        assert_eq!(g(json!({ GEAR[0]: 126 })), Some(Gear::Park));
        assert_eq!(g(json!({ GEAR[0]: 127 })), Some(Gear::Drive(None)));
        assert_eq!(
            g(json!({ GEAR[0]: 127, GEAR[1]: 3 })),
            Some(Gear::Drive(Some(3)))
        );
        assert_eq!(
            g(json!({ GEAR[0]: 127, GEAR[3]: "SPORT" })),
            Some(Gear::Sport(None))
        );
        assert_eq!(
            g(json!({ GEAR[0]: 127, GEAR[1]: 2, GEAR[3]: "SNOW" })),
            Some(Gear::Winter(Some(2)))
        );
        assert_eq!(g(json!({ GEAR[0]: 0 })), Some(Gear::Neutral));
        assert_eq!(g(json!({ GEAR[0]: -1 })), Some(Gear::Reverse(1)));
        assert_eq!(g(json!({ GEAR[1]: -12 })), Some(Gear::Reverse(12)));
        assert_eq!(g(json!({ GEAR[1]: 3 })), Some(Gear::Forward(3)));
        assert_eq!(g(json!({ GEAR[0]: 16 })), Some(Gear::Forward(16)));
        assert_eq!(
            g(json!({ GEAR[0]: 3, GEAR[2]: "MANUAL" })),
            Some(Gear::Manual(3))
        );
        assert_eq!(g(json!({ GEAR[0]: 200 })), None);
        assert_eq!(g(json!({})), None);
        let labels = [
            Gear::Reverse(1),
            Gear::Reverse(4),
            Gear::Drive(None),
            Gear::Drive(Some(3)),
            Gear::Sport(Some(5)),
            Gear::Winter(None),
            Gear::Forward(12),
            Gear::Manual(3),
        ]
        .map(Gear::label);
        assert_eq!(labels, ["R", "R4", "D", "D3", "S5", "W", "12", "M3"]);
    }

    #[test]
    fn sides_follow_the_hand_of_drive() {
        assert_eq!(
            door(1, Seat::Left, true),
            "Vehicle.Cabin.Door.Row1.DriverSide.IsOpen"
        );
        assert_eq!(
            door(1, Seat::Left, false),
            "Vehicle.Cabin.Door.Row1.PassengerSide.IsOpen"
        );
        assert_eq!(
            belt(2, Seat::Middle, true),
            "Vehicle.Cabin.Seat.Row2.Middle.IsBelted"
        );
        let s = snap(json!({
            "Vehicle.Cabin.Seat.Row1.DriverSide.IsBelted": false,
            "Vehicle.Cabin.Seat.Row1.PassengerSide.IsBelted": false,
        }));
        assert_eq!(buckled(&s, 1, Seat::Left, true), Some(false));
        assert_eq!(buckled(&s, 1, Seat::Right, true), None, "an empty seat");
        assert_eq!(belt_warning(&s, true), Some(true));
        assert_eq!(belt_warning(&snap(json!({})), true), None);
        let s = snap(json!({ "Vehicle.Cabin.Seat.Row1.PassengerSide.Airbag.IsEnabled": false }));
        assert_eq!(passenger_airbag_off(&s), Some(true));
    }

    #[test]
    fn indicators_cruise_and_warnings() {
        let s = snap(json!({ TURN[0]: true, TURN[1]: false }));
        assert_eq!(turn_signal(&s), Some(Side::Left));
        assert_eq!(
            turn_signal(&snap(json!({ TURN[0]: true, TURN[1]: true }))),
            Some(Side::None)
        );
        assert_eq!(turn_signal(&snap(json!({}))), None);
        let s = snap(json!({ CRUISE[0]: true, CRUISE[3]: 120 }));
        assert_eq!(cruise_state(&s), Some("ready"));
        assert_eq!(
            cruise_state(&snap(json!({ CRUISE[0]: false }))),
            Some("off")
        );
        let s = snap(json!({ LANE[0]: true, LANE[1]: "RIGHT" }));
        assert_eq!(lane_alert(&s), Some(Side::Right));
        let s = snap(json!({
            "Vehicle.ADAS.ObstacleDetection.Rear.Left.IsWarning": true,
            "Vehicle.ADAS.ObstacleDetection.Rear.Left.IsCritical": true,
        }));
        assert_eq!(proximity(&s, true), Some(2));
        assert_eq!(proximity(&s, false), None);
    }

    #[test]
    fn levels_survive_the_round_trip() {
        for level in 0..=FAN_LEVELS {
            assert_eq!(fan_level(fan_percent(level).into()), level);
        }
        for level in 0..=SEAT_HEATING_LEVELS {
            assert_eq!(
                seat_heating_level(seat_heating_percent(level).into()),
                level
            );
        }
        assert_eq!(seat_heating_level(-50.0), 0, "cooling is no heating");
    }

    #[test]
    fn car_types_and_connectors_map_both_ways() {
        for car in [
            CarType::Electric,
            CarType::HybridDiesel,
            CarType::Gasoline,
            CarType::Lpg,
        ] {
            let signals = car_type_signals(car).unwrap();
            assert_eq!(
                car_type(&Snapshot::from_iter(
                    signals.map(|(k, v)| (k.to_string(), v))
                )),
                Some(car)
            );
        }
        assert_eq!(
            connector("IEC_TYPE_2_CCS_DC"),
            Some(EvConnectorType::Combo2)
        );
        assert_eq!(inlet(EvConnectorType::Mennekes), Some("IEC_TYPE_2_AC"));
        assert_eq!(connector("Mennekes"), None);
    }

    #[test]
    fn timestamps_are_iso_8601() {
        assert_eq!(iso8601(1_759_665_845_123), "2025-10-05T12:04:05.123Z");
        assert_eq!(unix_ms("2025-10-05T12:04:05.123Z"), Some(1_759_665_845_123));
        assert_eq!(unix_ms("2025-10-05T12:04:05Z"), Some(1_759_665_845_000));
        assert_eq!(unix_ms("2025-10-05T12:04:05.1Z"), Some(1_759_665_845_100));
        assert_eq!(unix_ms("2025-10-05 12:04:05"), None);
    }
}
