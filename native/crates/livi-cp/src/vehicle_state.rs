// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::{BTreeMap, BTreeSet};

use livi_core_proto::signals::{self, Gear, Read, Side, Snapshot};
use livi_core_proto::vss::paths as p;

use crate::bplist;
use crate::image_archive;
use crate::opack::{self, Value, dict};

mod body;
mod climate;
mod cluster;
mod driving;
mod engines;
mod media;
mod navigation;
mod resources;
mod rules;
mod settings;
mod units;
mod volume;
mod wire;

use body::*;
use climate::*;
pub use cluster::*;
use driving::*;
pub use engines::*;
pub use media::*;
pub use navigation::*;
use resources::*;
use settings::*;
use units::*;
pub use volume::*;
use wire::*;
pub const FEATURE: &str = "vehicleStateProtocol";
pub const HIGH_PRIORITY_DATASTREAM_UUID: &str = "FF4A6720-F2BE-4F56-A3E1-DB3B4E37D634";
pub const DATASTREAM_UUID: &str = "3E2F3C61-AAD0-42CB-A8AA-BF22186DA62E";

const PROTOCOL_VERSION: &str = "1.0";
const PLUGIN: &str = "LIVI";
const PLUGIN_ID: i64 = 0;
const ACCESSORY_VERSION: &str = "1.0";
const HIGH_PRIORITY: i64 = 1;
const MAX_LENGTH: i64 = 65535;
const CELSIUS: i64 = 1082;
const KILOMETERS: i64 = 151;
const MILES: i64 = 164;
const KILOPASCALS: i64 = 932;
const PERCENT: i64 = 1205;
const MILLILITERS_PER_100_KM: i64 = 674;
const REVOLUTIONS_PER_MINUTE: i64 = 981;
const KILOWATTS: i64 = 884;
const KILOMETERS_PER_HOUR: i64 = 1032;
const MILES_PER_HOUR: i64 = 1033;
const FAHRENHEIT: i64 = 1081;
const LITERS_PER_100_KM: i64 = 671;
const MILES_PER_GALLON: i64 = 672;
const SECONDS: i64 = 251;
const NO_VALUE: i64 = -6727;
const WRITTEN: i64 = 0;
const NO_SUCH_COMMAND: i64 = -6735;
const SENT_BY_PHONE: i64 = 0;
const LARGE_LENGTH: i64 = 2_147_483_647;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    High,
    Normal,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Bool = 0,
    Uint8 = 1,
    Uint16 = 2,
    Uint32 = 3,
    Uint64 = 4,
    Int8 = 5,
    Int32 = 7,
    Float = 9,
    String = 10,
    Data = 11,
    Dict = 12,
    Array = 13,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Phone,
    Car,
    Shared,
}

struct Characteristic {
    iid: i64,
    kind: i64,
    name: &'static str,
    format: Format,
    owner: Owner,
    mutable: bool,
    range: Option<(f64, f64, f64)>,
    units: Option<i64>,
    enabled: bool,
    large: bool,
    notifier: Option<i64>,
    invalidable: bool,
    initial: Option<Value>,
}

fn characteristic(
    iid: i64,
    kind: i64,
    name: &'static str,
    format: Format,
    owner: Owner,
    initial: Option<Value>,
) -> Characteristic {
    let counts = matches!(format, Format::Uint32 | Format::Uint64);
    let range = counts.then_some((0.0, f64::from(u32::MAX), 1.0));
    Characteristic {
        iid,
        kind,
        name,
        format,
        owner,
        mutable: true,
        range,
        units: None,
        enabled: false,
        large: false,
        notifier: None,
        invalidable: owner == Owner::Phone && format != Format::Uint8,
        initial,
    }
}

fn phone(iid: i64, kind: i64, name: &'static str, format: Format) -> Characteristic {
    characteristic(iid, kind, name, format, Owner::Phone, None)
}

fn car(iid: i64, kind: i64, name: &'static str, format: Format, initial: Value) -> Characteristic {
    characteristic(iid, kind, name, format, Owner::Car, Some(initial))
}

fn shared(
    iid: i64,
    kind: i64,
    name: &'static str,
    format: Format,
    initial: Value,
) -> Characteristic {
    characteristic(iid, kind, name, format, Owner::Shared, Some(initial))
}

impl Characteristic {
    fn up_to(self, max: u32) -> Self {
        self.between(0.0, f64::from(max), 1.0)
    }

    fn between(self, min: f64, max: f64, step: f64) -> Self {
        Self {
            range: Some((min, max, step)),
            ..self
        }
    }

    fn enabled(self) -> Self {
        Self {
            enabled: true,
            ..self
        }
    }

    fn in_units(self, units: i64) -> Self {
        Self {
            units: Some(units),
            ..self
        }
    }

    fn fixed(self) -> Self {
        Self {
            mutable: false,
            ..self
        }
    }

    fn large(self, notifier: i64) -> Self {
        Self {
            large: true,
            notifier: Some(notifier),
            ..self
        }
    }

    fn invalidable(self) -> Self {
        Self {
            invalidable: true,
            ..self
        }
    }

    fn take(&self, v: &serde_json::Value) -> Option<Value> {
        if self.format == Format::Bool {
            return v.as_bool().map(Value::Bool);
        }
        let mut n = v.as_f64().filter(|n| n.is_finite())?;
        if let Some((min, max, step)) = self.range {
            n = (min + ((n - min) / step).round() * step).clamp(min, max);
        }
        match self.format {
            Format::Float => Some(Value::Real(n)),
            Format::Uint8
            | Format::Uint16
            | Format::Uint32
            | Format::Uint64
            | Format::Int8
            | Format::Int32 => Some(Value::Int(n.round() as i64)),
            _ => None,
        }
    }

    fn describe(&self) -> Value {
        let mut d = vec![
            ("iid", Value::Int(self.iid)),
            ("type", Value::Int(self.kind)),
            ("format", Value::Int(self.format as i64)),
            ("mutable", Value::Bool(self.mutable)),
            ("writable", Value::Bool(self.owner != Owner::Car)),
            ("oemWritable", Value::Bool(self.owner != Owner::Phone)),
            ("priority", Value::Int(HIGH_PRIORITY)),
        ];
        let number = |n: f64| match self.format {
            Format::Float => Value::Real(n),
            _ => Value::Int(n as i64),
        };
        if let Some((min, max, step)) = self.range {
            d.extend([
                ("minimumValue", number(min)),
                ("maximumValue", number(max)),
                ("stepValue", number(step)),
            ]);
        }
        if matches!(
            self.format,
            Format::String | Format::Data | Format::Dict | Format::Array
        ) {
            let length = if self.large { LARGE_LENGTH } else { MAX_LENGTH };
            d.push(("maximumLength", Value::Int(length)));
        }
        if self.large {
            d.push(("largePayload", Value::Bool(true)));
        }
        if let Some(notifier) = self.notifier {
            d.push(("iidNotifier", Value::Int(notifier)));
        }
        if self.enabled {
            d.push(("disabled", Value::Bool(false)));
        }
        if let Some(units) = self.units {
            d.push(("units", Value::Int(units)));
        }
        if self.invalidable {
            d.push(("supportsInvalid", Value::Bool(true)));
        }
        if let Some(v) = &self.initial {
            d.push(("initialValue", v.clone()));
        }
        Value::Dict(d.into_iter().map(|(k, v)| (Value::str(k), v)).collect())
    }
}

struct Service {
    iid: i64,
    kind: i64,
    characteristics: Vec<Characteristic>,
}

struct Accessory {
    name: &'static str,
    iid: i64,
    kind: i64,
    services: Vec<Service>,
}

struct Control {
    iid: i64,
    kind: i64,
    name: &'static str,
    parameters: Vec<(&'static str, Format)>,
    response: Vec<(&'static str, Format)>,
    urgent: bool,
}

impl Control {
    fn describe(&self) -> Value {
        let mut d = vec![
            ("iid", Value::Int(self.iid)),
            ("type", Value::Int(self.kind)),
            ("sender", Value::Int(SENT_BY_PHONE)),
            ("hasResponse", Value::Bool(true)),
        ];
        if self.urgent {
            d.push(("priority", Value::Int(HIGH_PRIORITY)));
        }
        let described = |values: &[(&'static str, Format)]| {
            let values = values.iter().map(|(name, format)| {
                dict([
                    ("name", Value::str(name)),
                    ("format", Value::Int(*format as i64)),
                ])
            });
            Value::Array(values.collect())
        };
        if !self.parameters.is_empty() {
            d.push(("requestParameters", described(&self.parameters)));
        }
        if !self.response.is_empty() {
            d.push(("responseParameters", described(&self.response)));
        }
        Value::Dict(d.into_iter().map(|(k, v)| (Value::str(k), v)).collect())
    }
}

pub type Gauges = serde_json::Map<String, serde_json::Value>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamLevels {
    pub music: f64,
    pub nav: f64,
    pub call: f64,
    pub voice: f64,
}

const HAZARDS: &str = p::Body::Lights::Hazard::IsSignaling;
const PROXIMITY_LEFT: [&str; 2] = [
    p::ADAS::ObstacleDetection::Rear::Left::IsWarning,
    p::ADAS::ObstacleDetection::Rear::Left::IsCritical,
];
const PROXIMITY_RIGHT: [&str; 2] = [
    p::ADAS::ObstacleDetection::Rear::Right::IsWarning,
    p::ADAS::ObstacleDetection::Rear::Right::IsCritical,
];
const CURRENT_POWER: &str = p::Powertrain::TractionBattery::CurrentPower;
const CHARGING: &str = p::Powertrain::TractionBattery::Charging::IsCharging;
const TIRE_WARNING: &str = p::Cabin::Telltale::TirePressure::IsOn;
const MEDIA_VOLUME: &str = p::Cabin::Infotainment::Media::Volume;
const CLOSURE_PATHS: [&str; 6] = [
    p::Cabin::Door::Row1::DriverSide::IsOpen,
    p::Cabin::Door::Row1::PassengerSide::IsOpen,
    p::Cabin::Door::Row2::DriverSide::IsOpen,
    p::Cabin::Door::Row2::PassengerSide::IsOpen,
    p::Body::Hood::IsOpen,
    p::Body::Trunk::Rear::IsOpen,
];
const SEAT_PATHS: [&str; 9] = [
    p::Cabin::Seat::Row1::DriverSide::IsBelted,
    p::Cabin::Seat::Row1::PassengerSide::IsBelted,
    p::Cabin::Seat::Row2::DriverSide::IsBelted,
    p::Cabin::Seat::Row2::Middle::IsBelted,
    p::Cabin::Seat::Row2::PassengerSide::IsBelted,
    p::Cabin::Seat::Row1::PassengerSide::OccupancyStatus,
    p::Cabin::Seat::Row2::DriverSide::OccupancyStatus,
    p::Cabin::Seat::Row2::Middle::OccupancyStatus,
    p::Cabin::Seat::Row2::PassengerSide::OccupancyStatus,
];

pub const GAUGE_PATHS: &[&str] = &[
    p::Speed,
    p::Cabin::Infotainment::HMI::Cluster::IsSecondarySpeedShown,
    p::Powertrain::CombustionEngine::Speed,
    p::Powertrain::Transmission::SelectedGear,
    p::Powertrain::Transmission::CurrentGear,
    p::Powertrain::Transmission::GearChangeMode,
    p::Powertrain::Transmission::PerformanceMode,
    p::Powertrain::Transmission::ShiftRecommendation,
    p::Body::Lights::DirectionIndicator::Left::IsSignaling,
    p::Body::Lights::DirectionIndicator::Right::IsSignaling,
    HAZARDS,
    p::ADAS::CruiseControl::IsEnabled,
    p::ADAS::CruiseControl::IsActive,
    p::ADAS::CruiseControl::IsError,
    p::ADAS::CruiseControl::SpeedSet,
    p::ADAS::SpeedLimiter::IsActive,
    p::ADAS::LaneDepartureDetection::IsWarning,
    p::ADAS::LaneDepartureDetection::WarningSide,
    PROXIMITY_LEFT[0],
    PROXIMITY_LEFT[1],
    PROXIMITY_RIGHT[0],
    PROXIMITY_RIGHT[1],
    p::Powertrain::CombustionEngine::EngineCoolant::Temperature,
    p::Exterior::AirTemperature,
    p::Safety::RoadIcingState,
    p::Powertrain::FuelSystem::RelativeLevel,
    p::Powertrain::Range,
    p::Powertrain::FuelSystem::InstantConsumption,
    p::Powertrain::FuelSystem::AverageConsumption,
    p::Powertrain::TractionBattery::StateOfCharge::Displayed,
    p::Powertrain::TractionBattery::Temperature::Average,
    p::Powertrain::TractionBattery::Range,
    CHARGING,
    p::Powertrain::TractionBattery::Charging::PortSide,
    CURRENT_POWER,
    p::Powertrain::TractionBattery::PowerMin,
    p::Powertrain::TractionBattery::PowerMax,
    p::Powertrain::TractionBattery::PowerAvailableMin,
    p::Powertrain::TractionBattery::PowerAvailableMax,
    p::Powertrain::TractionBattery::PowerState,
    p::TraveledDistance,
    CLOSURE_PATHS[0],
    CLOSURE_PATHS[1],
    CLOSURE_PATHS[2],
    CLOSURE_PATHS[3],
    CLOSURE_PATHS[4],
    CLOSURE_PATHS[5],
    SEAT_PATHS[0],
    SEAT_PATHS[1],
    SEAT_PATHS[2],
    SEAT_PATHS[3],
    SEAT_PATHS[4],
    SEAT_PATHS[5],
    SEAT_PATHS[6],
    SEAT_PATHS[7],
    SEAT_PATHS[8],
    TIRE_WARNING,
    signals::TIRES[0],
    signals::TIRES[1],
    signals::TIRES[2],
    signals::TIRES[3],
    MEDIA_VOLUME,
    p::Cabin::Infotainment::HMI::DistanceUnit,
    p::Cabin::Infotainment::HMI::SpeedUnit,
    p::Cabin::Infotainment::HMI::TemperatureUnit,
    p::Cabin::Infotainment::HMI::CurrentLanguage,
];

const DRIVER_TARGET_TEMPERATURE: i64 = 520;
const PASSENGER_TARGET_TEMPERATURE: i64 = 534;
const ZONES_SYNCED: i64 = 538;
const SEAT_HEATING: [(i64, i64); 2] = [(1026, 1027), (1030, 1031)];
const FAN: (i64, i64) = (525, 524);
const LEVELLED: [(i64, i64); 3] = [SEAT_HEATING[0], SEAT_HEATING[1], FAN];

#[derive(Clone, Copy)]
enum Scale {
    Same,
    Fan,
    SeatHeating,
    Switch,
}

impl Scale {
    fn to_vss(self, v: &Value) -> Option<serde_json::Value> {
        let level = || v.as_int().map(|n| n.clamp(0, u8::MAX.into()) as u8);
        match self {
            Self::Same => to_json(v),
            Self::Fan => level().map(|n| signals::fan_percent(n).into()),
            Self::SeatHeating => level().map(|n| signals::seat_heating_percent(n).into()),
            Self::Switch => v.as_int().map(|n| (n > 0).into()),
        }
    }

    fn of_vss(self, v: &serde_json::Value) -> Option<serde_json::Value> {
        match self {
            Self::Same => Some(v.clone()),
            Self::Fan => v.as_f64().map(|pct| signals::fan_level(pct).into()),
            Self::SeatHeating => v
                .as_f64()
                .map(|pct| signals::seat_heating_level(pct).into()),
            Self::Switch => v.as_bool().map(|on| i64::from(on).into()),
        }
    }
}

pub type Climate = serde_json::Map<String, serde_json::Value>;
const CLIMATE_PATHS: [(&str, i64, Scale); 20] = [
    (p::Cabin::HVAC::IsOn, HVAC_ON, Scale::Same),
    (p::Cabin::HVAC::IsAuto, AUTO_CLIMATE, Scale::Same),
    (
        p::Cabin::HVAC::IsAirConditioningActive,
        COMPRESSOR,
        Scale::Same,
    ),
    (
        p::Cabin::HVAC::IsMaxAirConditioningActive,
        MAX_AC,
        Scale::Same,
    ),
    (p::Cabin::HVAC::IsMaxDefrostActive, MAX_DEFROST, Scale::Same),
    (
        p::Cabin::HVAC::IsRecirculationActive,
        RECIRCULATION,
        Scale::Same,
    ),
    (p::Cabin::HVAC::IsZoneSyncActive, ZONES_SYNCED, Scale::Same),
    (
        p::Cabin::HVAC::Station::Row1::Driver::Temperature,
        DRIVER_TARGET_TEMPERATURE,
        Scale::Same,
    ),
    (
        p::Cabin::HVAC::Station::Row1::Passenger::Temperature,
        PASSENGER_TARGET_TEMPERATURE,
        Scale::Same,
    ),
    (
        p::Cabin::HVAC::Station::Row1::Driver::CabinTemperature,
        DRIVER_TARGET_TEMPERATURE + 1,
        Scale::Same,
    ),
    (
        p::Cabin::HVAC::Station::Row1::Passenger::CabinTemperature,
        PASSENGER_TARGET_TEMPERATURE + 1,
        Scale::Same,
    ),
    (
        p::Cabin::HVAC::Station::Row1::Driver::FanSpeed,
        FAN.0,
        Scale::Fan,
    ),
    (p::Cabin::HVAC::IsFanAuto, FAN_AUTO, Scale::Same),
    (
        p::Cabin::HVAC::IsFrontDefrosterActive,
        WINDOWS[0] + 1,
        Scale::Switch,
    ),
    (
        p::Cabin::HVAC::IsRearDefrosterActive,
        WINDOWS[1] + 1,
        Scale::Switch,
    ),
    (p::Cabin::HVAC::IsUpperVentOpen, VENTS[0] + 1, Scale::Same),
    (p::Cabin::HVAC::IsMiddleVentOpen, VENTS[1] + 1, Scale::Same),
    (p::Cabin::HVAC::IsLowerVentOpen, VENTS[2] + 1, Scale::Same),
    (
        p::Cabin::Seat::Row1::DriverSide::HeatingCooling,
        SEAT_HEATING[0].0,
        Scale::SeatHeating,
    ),
    (
        p::Cabin::Seat::Row1::PassengerSide::HeatingCooling,
        SEAT_HEATING[1].0,
        Scale::SeatHeating,
    ),
];
const VENTS_AUTO: &str = p::Cabin::HVAC::IsAirDistributionAuto;

pub fn default_climate() -> Climate {
    VehicleState::new(false, "", "")
        .with_climate(true)
        .climate()
        .unwrap_or_default()
}

fn to_json(v: &Value) -> Option<serde_json::Value> {
    match v {
        Value::Bool(b) => Some((*b).into()),
        Value::Int(n) => Some((*n).into()),
        Value::Real(f) => serde_json::Number::from_f64(*f).map(serde_json::Value::Number),
        _ => None,
    }
}

pub struct VehicleState {
    accessories: Vec<Accessory>,
    values: BTreeMap<i64, Value>,
    followed: BTreeSet<i64>,
    resume: BTreeMap<i64, Value>,
    before_max_ac: Option<Vec<(i64, Value)>>,
    controls: Vec<(i64, Control)>,
    radio_commands: Vec<RadioCommand>,
    last_source: Source,
    image_archive: Option<Vec<u8>>,
    images: BTreeSet<String>,
    history: Vec<HistoryEntry>,
    hidden_by_phone: Vec<u64>,
    route_written: bool,
    zone_ready: bool,
    gauges: Snapshot,
    left_hand_drive: bool,
    popover: Option<&'static str>,
    zone_content: String,
    phone: String,
    debug: bool,
}

impl VehicleState {
    pub fn new(debug: bool, app_version: &str, build_date: &str) -> Self {
        let accessories = vec![
            navigation(),
            automaker_settings(app_version, build_date),
            seats(false),
            vehicle_resources(),
            fuel(),
            trip_computer(),
            vehicle_motion(),
            tires(),
            closures(),
            indicators(),
            driver_assistance(),
            drive_state(),
            environmental_conditions(),
            vehicle_units(),
            audio(),
            media(),
            now_playing(),
            notification_history(),
        ];
        Self {
            values: initial_values(&accessories).collect(),
            accessories,
            followed: BTreeSet::new(),
            resume: BTreeMap::new(),
            before_max_ac: None,
            controls: radio_controls(),
            radio_commands: Vec::new(),
            last_source: Source::default(),
            image_archive: None,
            images: BTreeSet::new(),
            history: Vec::new(),
            hidden_by_phone: Vec::new(),
            route_written: false,
            zone_ready: false,
            gauges: Snapshot::new(),
            left_hand_drive: true,
            popover: None,
            zone_content: String::new(),
            phone: String::new(),
            debug,
        }
    }

    pub fn with_climate(mut self, controls: bool) -> Self {
        if !controls {
            return self;
        }
        let Some(at) = self.accessories.iter().position(|a| a.iid == SEATS) else {
            return self;
        };
        let climate = vec![climate(), seats(true)];
        self.values.extend(initial_values(&climate));
        self.accessories.splice(at..=at, climate);
        self
    }

    pub fn with_right_hand_drive(mut self, right_hand_drive: bool) -> Self {
        self.left_hand_drive = !right_hand_drive;
        self
    }

    pub fn with_images(mut self, images: &[(String, Vec<u8>)]) -> Self {
        if images.is_empty() {
            return self;
        }
        let archive = image_archive::build(images);
        let version = Value::String(format!(
            "{:08x}{:08x}",
            image_archive::crc32(&archive),
            archive_started()
        ));
        let version_iid = IMAGE_ARCHIVE_SERVICE + 1;
        if let Some(resources) = self
            .accessories
            .iter_mut()
            .find(|a| a.iid == VEHICLE_RESOURCES)
        {
            let identifier = car(
                version_iid,
                0x3000_0019,
                "imageArchiveVersion",
                Format::String,
                version.clone(),
            );
            resources.services.push(Service {
                iid: IMAGE_ARCHIVE_SERVICE,
                kind: 0x2000_0002,
                characteristics: vec![identifier.fixed()],
            });
        }
        self.controls.push((
            IMAGE_ARCHIVE_SERVICE,
            Control {
                iid: GET_IMAGE_ARCHIVE,
                kind: 0x4800_0008,
                name: "getImageArchive",
                parameters: Vec::new(),
                response: vec![("imageArchive", Format::Data)],
                urgent: false,
            },
        ));
        self.values.insert(version_iid, version);
        self.images = images.iter().map(|(name, _)| name.clone()).collect();
        self.image_archive = Some(archive);
        if !self.images.contains(LOGO) {
            return self;
        }
        let line = self
            .accessories
            .iter_mut()
            .flat_map(|a| &mut a.services)
            .flat_map(|s| &mut s.characteristics)
            .find(|c| c.iid == VERSION_LINE + 5);
        if let Some(line) = line {
            line.mutable = true;
        }
        self
    }

    fn archive_version(&self) -> Option<&str> {
        self.image_archive.as_ref()?;
        self.values
            .get(&(IMAGE_ARCHIVE_SERVICE + 1))
            .and_then(Value::as_str)
    }

    pub fn set_phone(&mut self, controller_id: &str) {
        self.phone = controller_id.to_string();
    }

    fn archive_key(&self) -> Option<(String, String)> {
        self.archive_version()
            .map(|v| (self.phone.clone(), v.to_string()))
    }

    fn archive_fetched(&self) -> bool {
        self.archive_key()
            .is_some_and(|k| fetched_archives().contains(&k))
    }

    fn symbol_name(&self, name: &str) -> String {
        if self.archive_fetched() && self.images.contains(name) {
            format!("imageArchive://?identifier={name}")
        } else {
            name.to_string()
        }
    }

    fn logo_symbol_update(&mut self) -> Vec<(Lane, Vec<u8>)> {
        if !self.archive_fetched() || !self.images.contains(LOGO) {
            return Vec::new();
        }
        println!("[cpVehicle] car sets the version line's logo");
        let symbol = Value::String(self.symbol_name(LOGO));
        self.group(vec![(VERSION_LINE + 5, symbol)])
            .into_iter()
            .collect()
    }

    pub fn set_history(&mut self, entries: Vec<HistoryEntry>) -> Vec<(Lane, Vec<u8>)> {
        self.history = entries;
        self.history.truncate(HISTORY_SLOTS);
        if self.followed.contains(&(history_slot(0) + 1)) {
            self.history_update()
        } else {
            Vec::new()
        }
    }

    pub fn take_hidden_by_phone(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.hidden_by_phone)
    }

    fn history_update(&mut self) -> Vec<(Lane, Vec<u8>)> {
        let mut out = Vec::new();
        for n in 0..HISTORY_SLOTS {
            let iid = history_slot(n);
            let entry = self.history.get(n).cloned().unwrap_or_default();
            let filled = n < self.history.len();
            let symbol = Value::String(self.symbol_name(&entry.notice.symbol));
            out.extend(self.group(vec![
                (iid + 1, Value::String(entry.notice.title)),
                (iid + 2, Value::String(entry.notice.text)),
                (iid + 3, Value::Int(entry.at_secs as i64)),
                (iid + 4, symbol),
                (iid + 5, Value::Int(0)),
                (iid + 6, Value::Bool(true)),
                (iid + 7, Value::Bool(!filled || entry.hidden)),
            ]));
        }
        out
    }

    pub fn notice_open(&self) -> bool {
        self.values.get(&(TEMPORARY_ZONE + 2)) == Some(&Value::Bool(true))
    }

    pub fn take_zone_ready(&mut self) -> bool {
        std::mem::take(&mut self.zone_ready)
    }

    pub fn show_notice(&mut self, notice: &Notice) -> Vec<(Lane, Vec<u8>)> {
        if self.characteristic(NOTICE + 1).is_none()
            || self.characteristic(TEMPORARY_ZONE + 1).is_none()
        {
            return Vec::new();
        }
        println!("[cpVehicle] car shows the notification {:?}", notice.title);
        let name = self.symbol_name(&notice.symbol);
        let symbol = dict([("name", Value::String(name)), ("color", Value::Int(0))]);
        let button = dict([
            ("contentURLAction", Value::str("")),
            ("type", Value::Int(1)),
        ]);
        let identifier = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let fields = self.group(vec![
            (NOTICE + 1, Value::String(notice.title.clone())),
            (NOTICE + 2, Value::String(notice.text.clone())),
            (NOTICE + 3, Value::String(format!("livi-{identifier}"))),
            (NOTICE + 4, symbol),
            (NOTICE + 7, button),
            (NOTICE + 8, Value::Int(0)),
        ]);
        let zone = self.group(vec![
            (TEMPORARY_ZONE + 1, Value::str(NOTICE_URL)),
            (TEMPORARY_ZONE + 2, Value::Bool(true)),
        ]);
        [fields, zone].into_iter().flatten().collect()
    }

    pub fn hide_notice(&mut self) -> Vec<(Lane, Vec<u8>)> {
        if !self.notice_open() {
            return Vec::new();
        }
        println!("[cpVehicle] car closes the notification");
        self.group(vec![
            (TEMPORARY_ZONE + 1, Value::str(NOTICE_URL)),
            (TEMPORARY_ZONE + 2, Value::Bool(false)),
        ])
        .into_iter()
        .collect()
    }

    fn group(&mut self, values: Vec<(i64, Value)>) -> Option<(Lane, Vec<u8>)> {
        let pairs = values
            .into_iter()
            .map(|(iid, v)| {
                self.values.insert(iid, v.clone());
                (Value::Int(iid), v)
            })
            .collect();
        update_notify(pairs)
    }

    pub fn with_variant(mut self, model: &str) -> Self {
        if model.is_empty() {
            return self;
        }
        let named = Value::str(model);
        let variant = self
            .accessories
            .iter_mut()
            .flat_map(|a| &mut a.services)
            .find(|s| s.characteristics.iter().any(|c| c.iid == INTERIOR_STYLE));
        if let Some(service) = variant {
            let style =
                |iid, kind, name| car(iid, kind, name, Format::String, named.clone()).fixed();
            service.characteristics = vec![
                style(EXTERIOR_STYLE, 0x4800_0003, "exteriorStyle"),
                style(INTERIOR_STYLE, 0x4800_0004, "interiorStyle"),
                style(VEHICLE_LAYOUT, 0x4800_0005, "vehicleLayout"),
            ];
        }
        for iid in [EXTERIOR_STYLE, INTERIOR_STYLE, VEHICLE_LAYOUT] {
            self.values.insert(iid, named.clone());
        }
        self
    }

    pub fn with_cluster_content(mut self, content: Option<&ClusterContent>) -> Self {
        let Some(content) = content else { return self };
        let added = cluster_content(content);
        self.zone_content = content.zones[POPOVER_ZONE].clone();
        self.values.extend(initial_values(&added));
        self.accessories.extend(added);
        self
    }

    pub fn show_in_zone(&mut self, zone: usize, url: &str) -> Vec<(Lane, Vec<u8>)> {
        if self.characteristic(request_iid(zone)).is_none() {
            return Vec::new();
        }
        let mut changed = Vec::new();
        self.request_in_zone(zone, url, &mut changed);
        update_notify(changed).into_iter().collect()
    }

    fn request_in_zone(&mut self, zone: usize, url: &str, changed: &mut Vec<(Value, Value)>) {
        let iid = request_iid(zone);
        self.car_sets(iid, Value::str(url), changed);
        self.car_sets(iid + 1, Value::Bool(!url.is_empty()), changed);
    }

    pub fn with_engines(mut self, engines: Engines) -> Self {
        let electric = engines
            .electric
            .then(|| [electric_engine(), high_voltage_battery(), charging()]);
        let any = engines.combustion.is_some() || engines.electric;
        let added: Vec<Accessory> = engines
            .combustion
            .map(combustion_engine)
            .into_iter()
            .chain(electric.into_iter().flatten())
            .chain(any.then(|| ui_control(engines)))
            .collect();
        self.values.extend(initial_values(&added));
        self.accessories.extend(added);
        self
    }

    fn characteristic(&self, iid: i64) -> Option<&Characteristic> {
        self.accessories
            .iter()
            .flat_map(|a| &a.services)
            .flat_map(|s| &s.characteristics)
            .find(|c| c.iid == iid)
    }

    fn accessory_list(&self) -> Value {
        Value::Array(
            self.accessories
                .iter()
                .map(|a| {
                    let services = a.services.iter().map(|s| {
                        let characteristics =
                            s.characteristics.iter().map(Characteristic::describe);
                        let mut d = vec![
                            (Value::str("iid"), Value::Int(s.iid)),
                            (Value::str("type"), Value::Int(s.kind)),
                            (
                                Value::str("characteristics"),
                                Value::Array(characteristics.collect()),
                            ),
                        ];
                        let controls: Vec<Value> = self
                            .controls
                            .iter()
                            .filter(|(service, _)| *service == s.iid)
                            .map(|(_, c)| c.describe())
                            .collect();
                        if !controls.is_empty() {
                            d.push((Value::str("controls"), Value::Array(controls)));
                        }
                        Value::Dict(d)
                    });
                    dict([
                        ("iid", Value::Int(a.iid)),
                        ("type", Value::Int(a.kind)),
                        ("version", Value::str(ACCESSORY_VERSION)),
                        ("services", Value::Array(services.collect())),
                    ])
                })
                .collect(),
        )
    }

    pub fn info_entry(&self) -> (String, bplist::Value) {
        let plugin = dict([
            ("name", Value::str(PLUGIN)),
            ("pluginID", Value::Int(PLUGIN_ID)),
            ("accessories", self.accessory_list()),
        ]);
        let info = dict([
            ("protocolVersion", Value::str(PROTOCOL_VERSION)),
            ("pluginCount", Value::Int(1)),
            (
                "pluginMapping",
                Value::Dict(vec![(Value::str(PLUGIN), Value::Int(PLUGIN_ID))]),
            ),
            ("pluginConfigs", Value::Array(vec![plugin])),
        ]);
        ("vehicleStateProtocolInfo".into(), to_plist(&info))
    }

    pub fn handle(&mut self, lane: Lane, message: &[u8]) -> Vec<(Lane, Vec<u8>)> {
        let Some(outer) = opack::decode(message) else {
            println!("[cpVehicle] a {} B message is not OPACK", message.len());
            return Vec::new();
        };
        let plugin = outer.get("pluginID").and_then(Value::as_int);
        let request = outer
            .get("pluginData")
            .and_then(Value::as_data)
            .and_then(opack::decode);
        let Some(request) = request.filter(|_| plugin == Some(PLUGIN_ID)) else {
            println!("[cpVehicle] message for plugin {plugin:?} without readable data, dropped");
            return Vec::new();
        };
        let transaction = request.get("transactionID").cloned().unwrap_or(Value::Null);
        let values = request.get("values");
        match request.get("command").and_then(Value::as_str).unwrap_or("") {
            "configRequest" => {
                println!("[cpVehicle] phone reads the vehicle description");
                let answer = dict([
                    ("command", Value::str("configResponse")),
                    ("transactionID", transaction),
                    ("values", dict([("accessories", self.accessory_list())])),
                ]);
                vec![(lane, wrap(&answer))]
            }
            "registerRequest" => {
                let iids = values.and_then(Value::as_array).unwrap_or(&[]);
                let zone = iids.iter().any(|v| v.as_int() == Some(TEMPORARY_ZONE + 1));
                let symbol = iids.iter().any(|v| v.as_int() == Some(VERSION_LINE + 5));
                let history = iids.iter().any(|v| v.as_int() == Some(history_slot(0) + 1));
                let mut out = vec![(lane, wrap(&self.follow(iids, transaction)))];
                if symbol {
                    out.extend(self.logo_symbol_update());
                }
                if history {
                    out.extend(self.history_update());
                }
                if zone {
                    self.zone_ready = true;
                }
                out
            }
            "readRequest" => {
                let iids = values.and_then(Value::as_array).unwrap_or(&[]);
                vec![(lane, wrap(&self.read(iids, transaction)))]
            }
            "writeRequest" => {
                let written = values.and_then(Value::as_dict).unwrap_or(&[]);
                self.write(lane, written, transaction)
            }
            "controlRequest" => {
                let commands = values.and_then(Value::as_dict).unwrap_or(&[]);
                let fetched = commands
                    .iter()
                    .any(|(k, _)| k.as_int() == Some(GET_IMAGE_ARCHIVE));
                let mut out = vec![(lane, wrap(&self.control(commands, transaction)))];
                if fetched && self.image_archive.is_some() {
                    if let Some(key) = self.archive_key() {
                        fetched_archives().insert(key);
                    }
                    out.extend(self.logo_symbol_update());
                    if self.followed.contains(&(history_slot(0) + 1)) {
                        out.extend(self.history_update());
                    }
                }
                out
            }
            other => {
                println!("[cpVehicle] phone sent {other:?}, not handled");
                Vec::new()
            }
        }
    }

    fn control(&mut self, commands: &[(Value, Value)], transaction: Value) -> Value {
        let heard = self
            .values
            .get(&NOW_PLAYING_SOURCE)
            .and_then(Value::as_str)
            .and_then(Source::named)
            .unwrap_or(self.last_source);
        let mut answered = Vec::new();
        let mut refused = Vec::new();
        for (key, parameters) in commands {
            let name = key
                .as_int()
                .and_then(|iid| self.controls.iter().find(|(_, c)| c.iid == iid))
                .map(|(_, c)| c.name);
            let Some(name) = name else {
                println!(
                    "[cpVehicle] phone sent command {}, the car has none such",
                    shown(key)
                );
                refused.push((key.clone(), Value::Int(NO_SUCH_COMMAND)));
                continue;
            };
            if name == "getImageArchive" {
                let zip = self.image_archive.clone().unwrap_or_default();
                println!(
                    "[cpVehicle] phone fetched the image archive, {} B",
                    zip.len()
                );
                answered.push((key.clone(), dict([("imageArchive", Value::Data(zip))])));
                continue;
            }
            println!("[cpVehicle] phone pressed {name} {}", shown(parameters));
            let text = |k| parameters.get(k).and_then(Value::as_str);
            let source = text("sourceIdentifier").map_or(Some(heard), Source::named);
            let band = source.and_then(Source::band);
            let khz = parameters
                .get("frequency")
                .and_then(Value::as_int)
                .and_then(|n| u32::try_from(n).ok());
            let command = match name {
                "play" => source.map(RadioCommand::Play),
                "pause" => source.map(RadioCommand::Pause),
                "nextItem" => source.map(RadioCommand::Next),
                "previousItem" => source.map(RadioCommand::Previous),
                "tuneToIdentifier" => band
                    .zip(text("identifier"))
                    .map(|(b, id)| RadioCommand::Tune(b, id.to_string())),
                "tuneToFrequency" if text("sourceIdentifier").is_none_or(|s| s == FM_SOURCE) => {
                    khz.map(RadioCommand::TuneFrequency)
                }
                "changeMediaSource" => text("identifier")
                    .and_then(Source::named)
                    .map(RadioCommand::Source),
                _ => None,
            };
            self.radio_commands.extend(command);
            answered.push((key.clone(), Value::Null));
        }
        let mut answer = vec![
            (Value::str("command"), Value::str("controlResponse")),
            (Value::str("transactionID"), transaction),
        ];
        if !answered.is_empty() {
            answer.push((Value::str("values"), Value::Dict(answered)));
        }
        if !refused.is_empty() {
            answer.push((Value::str("errors"), Value::Dict(refused)));
        }
        Value::Dict(answer)
    }

    pub fn take_radio_commands(&mut self) -> Vec<RadioCommand> {
        std::mem::take(&mut self.radio_commands)
    }

    pub fn set_radio(&mut self, radio: &Radio) -> Vec<(Lane, Vec<u8>)> {
        let items = |source: &RadioSource, band| {
            Value::Array(
                source
                    .stations
                    .iter()
                    .map(|s| radio_item(s, band))
                    .collect(),
            )
        };
        let images = Value::Array(
            radio
                .dab
                .stations
                .iter()
                .filter_map(|s| {
                    let image = s.image.clone()?;
                    Some(dict([
                        ("identifier", Value::str(&s.id)),
                        ("imageData", Value::Data(image)),
                    ]))
                })
                .collect(),
        );
        let current =
            |source: &RadioSource| Value::String(source.current.clone().unwrap_or_default());
        let dab_off = !radio.dab.available || radio.dab.stations.is_empty();
        let state = if radio.selected && radio.playing {
            PLAYING
        } else {
            PAUSED
        };
        self.last_source = radio.source;
        let mut changed = Vec::new();
        self.car_sets(RADIO_DISABLED, Value::Bool(dab_off), &mut changed);
        self.car_sets(RADIO_ITEMS, items(&radio.dab, RadioBand::Dab), &mut changed);
        self.car_sets(RADIO_ITEM_IMAGES, images, &mut changed);
        self.car_sets(RADIO_CURRENT_ITEM, current(&radio.dab), &mut changed);
        self.car_sets(FM_DISABLED, Value::Bool(!radio.fm.available), &mut changed);
        self.car_sets(FM_ITEMS, items(&radio.fm, RadioBand::Fm), &mut changed);
        self.car_sets(FM_CURRENT_ITEM, current(&radio.fm), &mut changed);
        if let Some(khz) = radio.frequency {
            self.car_sets(FM_FREQUENCY, Value::Int(i64::from(khz)), &mut changed);
        }
        for (source, service, _, _) in PLAYER_SOURCES {
            let on = match source {
                Source::Cd => radio.cd,
                Source::Aux => radio.aux,
                Source::Usb => radio.usb,
                _ => radio.media,
            };
            self.car_sets(service + SOURCE_DISABLED, Value::Bool(!on), &mut changed);
        }
        let shown = |text: &str| Value::str(if radio.selected { text } else { "" });
        self.car_sets(NOW_PLAYING_SOURCE, shown(radio.source.id()), &mut changed);
        self.car_sets(NOW_PLAYING_TITLE, shown(&radio.title), &mut changed);
        self.car_sets(NOW_PLAYING_ARTIST, shown(&radio.artist), &mut changed);
        self.car_sets(NOW_PLAYING_ALBUM, shown(&radio.album), &mut changed);
        let artwork = if radio.selected {
            radio.artwork.clone()
        } else {
            Vec::new()
        };
        self.car_sets(NOW_PLAYING_ARTWORK, Value::Data(artwork), &mut changed);
        self.car_sets(PLAYBACK_STATE, Value::Int(state), &mut changed);
        update_notify(changed).into_iter().collect()
    }

    fn follow(&mut self, iids: &[Value], transaction: Value) -> Value {
        let mut held = Vec::new();
        let mut missing = Vec::new();
        for iid in iids.iter().filter_map(Value::as_int) {
            self.followed.insert(iid);
            match self.values.get(&iid) {
                Some(v) => held.push((Value::Int(iid), v.clone())),
                None => missing.push((Value::Int(iid), Value::Int(NO_VALUE))),
            }
        }
        let by_accessory: Vec<String> = self
            .accessories
            .iter()
            .filter_map(|a| {
                let names: Vec<&str> = a
                    .services
                    .iter()
                    .flat_map(|s| &s.characteristics)
                    .filter(|c| iids.iter().any(|i| i.as_int() == Some(c.iid)))
                    .map(|c| c.name)
                    .collect();
                (!names.is_empty()).then(|| format!("{}: {}", a.name, names.join(" ")))
            })
            .collect();
        println!(
            "[cpVehicle] phone follows {} values ({}), {} of them set",
            iids.len(),
            by_accessory.join(", "),
            held.len()
        );
        let mut answer = vec![
            (Value::str("command"), Value::str("registerResponse")),
            (Value::str("transactionID"), transaction),
            (Value::str("values"), Value::Dict(held)),
        ];
        if !missing.is_empty() {
            answer.push((Value::str("errors"), Value::Dict(missing)));
        }
        Value::Dict(answer)
    }

    fn read(&self, iids: &[Value], transaction: Value) -> Value {
        let mut held = Vec::new();
        let mut missing = Vec::new();
        let mut names = Vec::new();
        for iid in iids.iter().filter_map(Value::as_int) {
            names.extend(self.characteristic(iid).map(|c| c.name));
            match self.values.get(&iid) {
                Some(v) => held.push((Value::Int(iid), v.clone())),
                None => missing.push((Value::Int(iid), Value::Int(NO_VALUE))),
            }
        }
        println!("[cpVehicle] phone reads {}", names.join(" "));
        let mut answer = vec![
            (Value::str("command"), Value::str("readResponse")),
            (Value::str("transactionID"), transaction),
        ];
        if !held.is_empty() {
            answer.push((Value::str("values"), Value::Dict(held)));
        }
        if !missing.is_empty() {
            answer.push((Value::str("errors"), Value::Dict(missing)));
        }
        Value::Dict(answer)
    }

    fn write(
        &mut self,
        lane: Lane,
        written: &[(Value, Value)],
        transaction: Value,
    ) -> Vec<(Lane, Vec<u8>)> {
        let mut results = Vec::new();
        let mut changed = Vec::new();
        for (key, v) in written {
            let Some(iid) = key.as_int() else { continue };
            let (name, owner) = match self.characteristic(iid) {
                Some(c) if c.owner != Owner::Car => (c.name, c.owner),
                _ => {
                    println!("[cpVehicle] phone may not write value {iid}");
                    results.push((Value::Int(iid), Value::Int(NO_VALUE)));
                    continue;
                }
            };
            if self.debug || owner == Owner::Shared {
                println!("[cpVehicle] phone set {name} to {}", shown(v));
            } else {
                println!("[cpVehicle] phone wrote {name}");
            }
            results.push((Value::Int(iid), Value::Int(WRITTEN)));
            if *v == Value::Bool(true)
                && let Some(n) = (0..HISTORY_SLOTS).find(|n| history_slot(*n) + 7 == iid)
                && let Some(entry) = self.history.get_mut(n)
            {
                entry.hidden = true;
                self.hidden_by_phone.push(entry.id);
            }
            self.route_written |= ROUTE.iter().any(|(_, at)| *at == iid);
            self.values.insert(iid, v.clone());
            if self.followed.contains(&iid) {
                changed.push((Value::Int(iid), v.clone()));
            }
        }
        self.settle(written, &mut changed);
        let answer = dict([
            ("command", Value::str("writeResponse")),
            ("transactionID", transaction),
            ("errors", Value::Dict(results)),
        ]);
        let mut out = vec![(lane, wrap(&answer))];
        out.extend(update_notify(changed));
        out
    }

    pub fn volume(&self) -> Option<f64> {
        self.level(VOLUME)
    }

    pub fn volumes(&self) -> Vec<(&'static str, f64)> {
        VOLUMES
            .iter()
            .filter_map(|(name, iid)| Some((*name, self.level(*iid)?)))
            .collect()
    }

    fn level(&self, iid: i64) -> Option<f64> {
        Some(self.values.get(&iid)?.as_int()? as f64 / 100.0)
    }

    pub fn climate(&self) -> Option<Climate> {
        self.characteristic(AUTO_CLIMATE)?;
        let mut block: Climate = CLIMATE_PATHS
            .iter()
            .filter_map(|(path, iid, scale)| {
                Some(((*path).to_string(), scale.to_vss(self.values.get(iid)?)?))
            })
            .collect();
        let auto = VENTS
            .iter()
            .all(|vent| self.values.get(&(vent + 2)) == Some(&Value::Bool(true)));
        block.insert(VENTS_AUTO.into(), auto.into());
        Some(block)
    }

    pub fn set_climate(&mut self, climate: &Climate) -> Vec<(Lane, Vec<u8>)> {
        if self.characteristic(AUTO_CLIMATE).is_none() {
            return Vec::new();
        }
        let mut given = Vec::new();
        for (path, v) in climate {
            if path == VENTS_AUTO {
                given.extend(
                    v.as_bool()
                        .into_iter()
                        .flat_map(|auto| VENTS.map(|vent| (vent + 2, Value::Bool(auto)))),
                );
            } else if let Some((_, iid, scale)) = CLIMATE_PATHS.iter().find(|(p, ..)| p == path)
                && let Some(v) = scale.of_vss(v)
                && let Some(v) = self.characteristic(*iid).and_then(|c| c.take(&v))
            {
                given.push((*iid, v));
            }
        }
        let new: Vec<_> = given
            .iter()
            .filter(|(iid, v)| self.values.get(iid) != Some(v))
            .collect();
        if new.is_empty() {
            return Vec::new();
        }
        let before = self.values.clone();
        for (iid, v) in new {
            if let Some(c) = self.characteristic(*iid) {
                println!("[cpVehicle] LIVI set {} to {}", c.name, shown(v));
            }
            self.values.insert(*iid, v.clone());
        }
        let changed = self
            .followed
            .iter()
            .filter_map(|iid| Some((*iid, self.values.get(iid)?)))
            .filter(|(iid, v)| before.get(iid) != Some(*v))
            .map(|(iid, v)| (Value::Int(iid), v.clone()))
            .collect();
        update_notify(changed).into_iter().collect()
    }

    pub fn set_gauges(&mut self, gauges: &Gauges) -> Vec<(Lane, Vec<u8>)> {
        for (path, v) in gauges {
            if v.is_null() {
                self.gauges.remove(path);
            } else {
                self.gauges.insert(path.clone(), v.clone());
            }
        }
        let given = self.gauge_values(gauges);
        let mut changed = Vec::new();
        for (iid, v) in given {
            if let Some(v) = self.characteristic(iid).and_then(|c| c.take(&v)) {
                self.car_sets(iid, v, &mut changed);
            }
        }
        if let Some(language) = gauges.text(p::Cabin::Infotainment::HMI::CurrentLanguage)
            && !language.is_empty()
        {
            self.car_sets(LANGUAGE, Value::str(language), &mut changed);
        }
        if self
            .values
            .get(&VOLUME)
            .and_then(Value::as_int)
            .is_some_and(|v| v > 0)
        {
            self.car_sets(MUTE, Value::Bool(false), &mut changed);
        }
        self.follow_popover(&mut changed);
        update_notify(changed).into_iter().collect()
    }

    pub fn set_stream_levels(&mut self, levels: StreamLevels) -> Vec<(Lane, Vec<u8>)> {
        let mut changed = Vec::new();
        for (iid, level) in [
            (NAV_VOLUME, levels.nav),
            (CALL_VOLUME, levels.call),
            (MUSIC_VOLUME, levels.music),
            (SIRI_VOLUME, levels.voice),
        ] {
            let v = serde_json::Value::from(level.clamp(0.0, 1.0) * 100.0);
            if let Some(v) = self.characteristic(iid).and_then(|c| c.take(&v)) {
                self.car_sets(iid, v, &mut changed);
            }
        }
        update_notify(changed).into_iter().collect()
    }

    fn gauge_values(&self, gauges: &Gauges) -> Vec<(i64, serde_json::Value)> {
        let s = &self.gauges;
        let lhd = self.left_hand_drive;
        let num = |path| gauges.num(path);
        let named = |path: &str| gauges.contains_key(path);
        let any = |paths: &[&str]| paths.iter().any(|path| named(path));
        let mut given: Vec<(i64, serde_json::Value)> = Vec::new();
        if let Some(pct) = num(MEDIA_VOLUME) {
            given.push((VOLUME, pct.clamp(0.0, 100.0).into()));
        }
        let fuel = num(p::Powertrain::FuelSystem::RelativeLevel);
        if let Some(pct) = fuel {
            given.push((FUEL_LEVEL, pct.into()));
        }
        let rpm = num(p::Powertrain::CombustionEngine::Speed);
        if let Some(rpm) = rpm {
            given.push((ENGINE_RPM, rpm.into()));
        }
        if let Some(kph) = num(p::Speed).map(|k| k.max(0.0)) {
            given.push((SPEED, kph.into()));
            given.push((SPEED + 1, (kph / KM_PER_MILE).into()));
        }
        if let Some(c) = num(p::Powertrain::CombustionEngine::EngineCoolant::Temperature) {
            given.push((COOLANT, c.into()));
            given.push((COOLANT + 5, temperature_state(c, COOLANT_MARKERS).into()));
        }
        if let Some(rpm) = rpm {
            let redline = self.values.get(&RPM_REDLINE_IID).and_then(Value::as_int);
            let past = redline.is_some_and(|r| rpm >= r as f64);
            let state = if past { RPM_REDLINE } else { NORMAL };
            given.push((RPM_STATE, state.into()));
        }
        if let Some(pct) = fuel {
            given.push((FUEL_STATE, level_state(pct).into()));
        }
        if let Some(pct) = num(p::Powertrain::TractionBattery::StateOfCharge::Displayed) {
            given.push((BATTERY_LEVEL, pct.into()));
            given.push((BATTERY_LEVEL + 2, level_state(pct).into()));
        }
        if let Some(c) = num(p::Powertrain::TractionBattery::Temperature::Average) {
            given.push((BATTERY_TEMPERATURE, c.into()));
            given.push((
                BATTERY_TEMPERATURE + 5,
                temperature_state(c, BATTERY_MARKERS).into(),
            ));
        }
        if let Some(km) = num(p::Powertrain::TractionBattery::Range).map(|m| m.max(0.0) / 1000.0) {
            given.push((BATTERY_RANGE.km, km.into()));
            given.push((BATTERY_RANGE.km + 1, (km / KM_PER_MILE).into()));
            given.push((BATTERY_RANGE.km + 2, false.into()));
        }
        let power = s.num(CURRENT_POWER).map(|w| w / 1000.0);
        if named(CURRENT_POWER)
            && let Some(kw) = power
        {
            given.push((ENGINE_POWER, (0.0 - kw).into()));
        }
        let limits = [
            (p::Powertrain::TractionBattery::PowerMin, ENGINE_POWER + 1),
            (p::Powertrain::TractionBattery::PowerMax, ENGINE_POWER + 2),
            (
                p::Powertrain::TractionBattery::PowerAvailableMin,
                ENGINE_POWER + 3,
            ),
            (
                p::Powertrain::TractionBattery::PowerAvailableMax,
                ENGINE_POWER + 4,
            ),
        ];
        for (path, iid) in limits {
            if let Some(kw) = num(path) {
                given.push((iid, kw.into()));
            }
        }
        if any(&[CURRENT_POWER, CHARGING]) {
            let charging = s.flag(CHARGING) == Some(true);
            if let Some(kw) = if charging { power } else { Some(0.0) } {
                given.push((CHARGE_POWER, kw.into()));
            }
        }
        let position = |path, names: &[&str]| {
            let name = gauges.text(path)?;
            names.iter().position(|n| *n == name)
        };
        if let Some(n) = position(p::Powertrain::TractionBattery::PowerState, &POWER_STATES) {
            given.push((ENGINE_POWER + 5, n.into()));
        }
        if any(&signals::CRUISE)
            && let Some(state) = signals::cruise_state(s)
            && let Some(n) = CRUISE.iter().position(|c| *c == state)
        {
            given.push((TARGET_SPEED + 2, n.into()));
        }
        if let Some(kph) = num(p::ADAS::CruiseControl::SpeedSet).map(|k| k.max(0.0)) {
            given.push((TARGET_SPEED, kph.into()));
            given.push((TARGET_SPEED + 1, (kph / KM_PER_MILE).into()));
        }
        if named(p::Powertrain::Transmission::PerformanceMode)
            && let Some(mode) = signals::drive_mode(s)
            && let Some(n) = DRIVE_MODES.iter().position(|m| *m == mode)
        {
            given.push((DRIVE_MODE, n.into()));
            given.push((DRIVE_MODE + 2, false.into()));
        }
        if let Some(n) = position(
            p::Powertrain::Transmission::ShiftRecommendation,
            &["DOWN", "NONE", "UP"],
        ) {
            given.push((GEAR_SHIFT, (n as i64 - 1).into()));
        }
        if any(&signals::LANE)
            && let Some(side) = signals::lane_alert(s)
        {
            given.push((LANE_KEEP, i64::from(side == Side::Left).into()));
            given.push((LANE_KEEP + 1, i64::from(side == Side::Right).into()));
        }
        if let Some(port) = gauges.get(p::Powertrain::TractionBattery::Charging::PortSide) {
            let side = match port.as_str() {
                Some(name) => PORT_SIDES.iter().find(|(n, _)| *n == name).map(|(_, s)| *s),
                None => Some(PORT_NONE),
            };
            if let Some(side) = side {
                given.push((CHARGE_PORT, side.into()));
            }
        }
        for (paths, left, iid) in [
            (PROXIMITY_LEFT, true, PROXIMITY),
            (PROXIMITY_RIGHT, false, PROXIMITY + 1),
        ] {
            if any(&paths)
                && let Some(level) = signals::proximity(s, left)
            {
                given.push((iid, level.into()));
            }
        }
        if let Some(c) = num(p::Exterior::AirTemperature) {
            given.push((EXTERIOR, c.into()));
        }
        if let Some(icy) = signals::icy(gauges) {
            given.push((EXTERIOR + 1, i64::from(icy).into()));
        }
        for (path, iid) in [
            (p::ADAS::SpeedLimiter::IsActive, TARGET_SPEED + 3),
            (
                p::Cabin::Infotainment::HMI::Cluster::IsSecondarySpeedShown,
                SECONDARY_SPEED,
            ),
        ] {
            if let Some(on) = gauges.flag(path) {
                given.push((iid, on.into()));
            }
        }
        if any(&signals::GEAR)
            && let Some(gear) = signals::gear(s)
        {
            let (mode, position) = transmission(gear);
            given.push((TRANSMISSION, mode.into()));
            given.push((TRANSMISSION + 1, position.into()));
        }
        let distance = match gauges.text(p::Cabin::Infotainment::HMI::DistanceUnit) {
            Some("KILOMETERS") => Some(METRIC),
            Some("MILES") => Some(IMPERIAL),
            _ => None,
        };
        let speed = match gauges.text(p::Cabin::Infotainment::HMI::SpeedUnit) {
            Some("KILOMETERS_PER_HOUR") => Some(METRIC[1]),
            Some("MILES_PER_HOUR") => Some(IMPERIAL[1]),
            _ => None,
        };
        if let Some(units) = distance {
            given.push((DISPLAY_UNITS, units[0].into()));
        }
        if let Some(unit) = speed {
            given.push((DISPLAY_UNITS + 1, unit.into()));
        }
        if let Some(units) = distance {
            given.push((DISPLAY_UNITS + 2, units[2].into()));
        }
        match gauges.text(p::Cabin::Infotainment::HMI::TemperatureUnit) {
            Some("C") => given.push((TEMPERATURE_UNIT, CELSIUS.into())),
            Some("F") => given.push((TEMPERATURE_UNIT, FAHRENHEIT.into())),
            _ => {}
        }
        if any(&signals::TURN) || named(HAZARDS) {
            let turn = signals::turn_signal(s);
            let hazards = s.flag(HAZARDS) == Some(true);
            let signal = |on: bool| if on { SIGNAL_ON } else { SIGNAL_OFF };
            given.push((
                TURN_SIGNALS,
                signal(hazards || turn == Some(Side::Left)).into(),
            ));
            given.push((
                TURN_SIGNALS + 1,
                signal(hazards || turn == Some(Side::Right)).into(),
            ));
        }
        if any(&CLOSURE_PATHS) {
            let doors = signals::DOORS
                .iter()
                .map(|&(row, seat)| signals::door(row, seat, lhd));
            let paths = doors.chain([CLOSURE_PATHS[4].into(), CLOSURE_PATHS[5].into()]);
            for (n, path) in paths.enumerate() {
                if let Some(open) = s.flag(&path) {
                    given.push((latch_iid(n), (open != LATCHED).into()));
                }
            }
        }
        if any(&SEAT_PATHS) {
            for (n, &(row, seat)) in signals::SEATS.iter().enumerate() {
                let (lock, belt) = match signals::buckled(s, row, seat, lhd) {
                    Some(true) => (LOCKED, BELT_OK),
                    Some(false) => (UNLOCKED, BELT_WARNING),
                    None => (LOCK_UNDEFINED, BELT_NONE),
                };
                given.push((buckle_iid(n), lock.into()));
                given.push((buckle_iid(n) + 1, belt.into()));
            }
        }
        let ranges: [(&str, &[Distance]); 2] = [
            (p::Powertrain::Range, &[FUEL_RANGE, REMAINING_RANGE]),
            (p::TraveledDistance, &[ODOMETER]),
        ];
        for (path, distances) in ranges {
            let Some(km) = num(path).map(|m| m.max(0.0) / 1000.0) else {
                continue;
            };
            for d in distances {
                given.push((d.km, km.into()));
                given.push((d.km + 1, (km / KM_PER_MILE).into()));
                if let Some(hidden) = d.hidden {
                    given.push((hidden, false.into()));
                }
            }
        }
        for (n, path) in signals::TIRES.iter().enumerate() {
            if let Some(kpa) = num(path) {
                let iid = tire_pressure_iid(n);
                given.push((iid, kpa.max(0.0).into()));
                given.push((iid + 3, SENSOR_ACTIVE.into()));
            }
        }
        let efficiencies = [
            (
                p::Powertrain::FuelSystem::InstantConsumption,
                FUEL_EFFICIENCY,
            ),
            (
                p::Powertrain::FuelSystem::AverageConsumption,
                AVERAGE_FUEL_EFFICIENCY,
            ),
        ];
        for (path, iid) in efficiencies {
            if let Some(l) = num(path) {
                given.push((iid, (l.max(0.0) * 1000.0).into()));
            }
        }
        given
    }

    fn follow_popover(&mut self, changed: &mut Vec<(Value, Value)>) {
        if self.characteristic(POPOVER_ELEMENT + 1).is_none() {
            return;
        }
        let open_closure = (0..CLOSURES.len())
            .any(|n| self.values.get(&latch_iid(n)) == Some(&Value::Bool(!LATCHED)));
        let wanted = [
            (open_closure, BODY_POPOVER),
            (self.gauges.flag(TIRE_WARNING) == Some(true), TIRES_POPOVER),
            (self.gauges.flag(CHARGING) == Some(true), CHARGING_POPOVER),
        ]
        .into_iter()
        .find_map(|(on, url)| on.then_some(url));
        if wanted == self.popover {
            return;
        }
        self.popover = wanted;
        let url = match wanted {
            Some(url) => {
                println!("[cpVehicle] car opens the popover {url}");
                self.car_sets(POPOVER_ELEMENT + 1, Value::str(url), changed);
                url.to_string()
            }
            None => {
                println!("[cpVehicle] car releases the popover");
                self.zone_content.clone()
            }
        };
        self.request_in_zone(POPOVER_ZONE, &url, changed);
    }
}

#[cfg(test)]
mod tests;
