// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use jiff::Timestamp;
use livi_core_proto::config::{
    AppearanceMode, AppearanceSetting, Config, EvConnectorType, NIGHT_MODE_KEYS, SpeedUnit,
    TemperatureUnit,
};
use livi_core_proto::signals::{self, Read, Snapshot};
use livi_core_proto::state::{DeviceStatus, Front, Player, Protocol, State};
use livi_core_proto::vss::{self, paths as p};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};

use super::mirror::Mirror;
use super::viss::auth::Keys;
use super::viss::board::Board;
use super::viss::{self, Viss};
use crate::files::state_files::Saved;
use crate::media::Activity;
use crate::projection::places;
use crate::server::Core;

const VOLUME_STEP: f64 = 0.005;
const CALIBRATION: (f64, f64) = (0.5, 1.5);

const HMI_NIGHT: &str = p::Cabin::Infotainment::HMI::DayNightMode;
const NIGHT_MODES: [&str; 4] = [
    p::Cabin::Infotainment::HMI::Main::Ui::DayNightMode,
    p::Cabin::Infotainment::HMI::Main::Map::DayNightMode,
    p::Cabin::Infotainment::HMI::Cluster::Ui::DayNightMode,
    p::Cabin::Infotainment::HMI::Cluster::Map::DayNightMode,
];
const LOCATION: &str = "Vehicle.CurrentLocation.";
const PAGE: &str = p::Cabin::Infotainment::HMI::CurrentPage;
const KEY: &str = p::Cabin::Infotainment::HMI::Key;
const VOLUME: &str = p::Cabin::Infotainment::Media::Volume;
const EQ_PROFILE: &str = p::Cabin::Infotainment::Media::EqProfile;
const DARK_MODE: &str = p::Cabin::Infotainment::HMI::IsDarkMode;
const APPEARANCE_SETTING: &str = p::Cabin::Infotainment::HMI::AppearanceSetting;
const INLETS: &str =
    p::Powertrain::TractionBattery::Charging::ChargingPort::AnyPosition::SupportedInletTypes;
const MAX_POWER: [(&str, &str); 2] = [
    (
        p::Powertrain::TractionBattery::Charging::MaxPowerAC,
        "evMaxAcPowerKw",
    ),
    (
        p::Powertrain::TractionBattery::Charging::MaxPowerDC,
        "evMaxDcPowerKw",
    ),
];
const BRIGHTNESS: &str = p::Cabin::Infotainment::HMI::Brightness;
const SPEED_UNIT: &str = p::Cabin::Infotainment::HMI::SpeedUnit;
const DISTANCE_UNIT: &str = p::Cabin::Infotainment::HMI::DistanceUnit;
const TEMPERATURE_UNIT: &str = p::Cabin::Infotainment::HMI::TemperatureUnit;
const DISPLAY: [(&str, &str); 5] = [
    (p::Cabin::Infotainment::HMI::Display::Gamma, "displayGamma"),
    (
        p::Cabin::Infotainment::HMI::Display::Contrast,
        "displayContrast",
    ),
    (
        p::Cabin::Infotainment::HMI::Display::ColorR,
        "displayColorR",
    ),
    (
        p::Cabin::Infotainment::HMI::Display::ColorG,
        "displayColorG",
    ),
    (
        p::Cabin::Infotainment::HMI::Display::ColorB,
        "displayColorB",
    ),
];

pub struct Merged {
    pub changed: Snapshot,
    pub refused: Vec<vss::Refused>,
}

pub fn merge(snap: &mut Snapshot, patch: &Value) -> Merged {
    let mut merged = Merged {
        changed: Snapshot::new(),
        refused: Vec::new(),
    };
    let Some(patch) = patch.as_object() else {
        merged.refused.push(vss::Refused {
            path: String::new(),
            why: "a publish is an object of VSS paths".into(),
        });
        return merged;
    };
    for (path, value) in patch {
        if let Err(refused) = vss::check(path, value) {
            merged.refused.push(refused);
            continue;
        }
        let before = if value.is_null() {
            snap.remove(path)
        } else {
            snap.insert(path.clone(), value.clone())
        };
        if before.as_ref() != Some(value) && !(before.is_none() && value.is_null()) {
            merged.changed.insert(path.clone(), value.clone());
        }
    }
    merged
}

fn projection_app(page: &str) -> Option<&str> {
    let rest = page.trim_start_matches('/').strip_prefix("projection")?;
    if rest.is_empty() {
        Some(rest)
    } else {
        rest.strip_prefix('/')
    }
}

fn percent(level: f64) -> Value {
    Value::from((level.clamp(0.0, 1.0) * 100.0).round() as u8)
}

fn night_modes_patch(modes: [bool; 4]) -> Value {
    Value::Object(
        NIGHT_MODE_KEYS
            .iter()
            .zip(modes)
            .map(|(k, v)| (k.to_string(), v.into()))
            .collect(),
    )
}

fn source(s: &State) -> Option<&'static str> {
    Some(match s.now_playing.player? {
        Player::Dab => "DAB",
        Player::Fm => "FM",
        Player::Cd => "CD",
        Player::Files if !s.files.removable => "DISK",
        Player::Line => "AUX",
        Player::Files => "USB",
        Player::Phone => "UNKNOWN",
    })
}

fn language(setting: &str) -> Option<String> {
    let code = setting.split(['-', '_']).next()?;
    (code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic()))
        .then(|| code.to_ascii_lowercase())
}

fn link(s: &State) -> &'static str {
    let wired = s.devices.iter().any(|d| {
        d.status == DeviceStatus::Active
            && d.protocol == s.sessions.active
            && d.last_transport.as_deref() == Some("usb")
    });
    if wired { "USB" } else { "WIFI" }
}

fn active(on: bool) -> &'static str {
    if on { "ACTIVE" } else { "NONE" }
}

fn reflected(s: &State, activity: Activity, ui_path: &str) -> Snapshot {
    let c = &s.config;
    let brightness = c
        .display_brightness_auto
        .then(|| s.signals.num(p::Cabin::Infotainment::HMI::Dimmer))
        .flatten()
        .map_or(c.display_brightness, |pct| pct / 100.0);
    let (speed, distance) = match c.speed_unit {
        SpeedUnit::Kmh => ("KILOMETERS_PER_HOUR", "KILOMETERS"),
        SpeedUnit::Mph => ("MILES_PER_HOUR", "MILES"),
    };
    let temperature = match c.temperature_unit {
        TemperatureUnit::Celsius => "C",
        TemperatureUnit::Fahrenheit => "F",
    };
    let page = match s.front.main {
        Front::Projection => Some("/projection"),
        _ => Some(ui_path).filter(|p| !p.is_empty()),
    };
    let projection = matches!(
        s.sessions.active,
        Some(Protocol::Carplay | Protocol::Androidauto)
    );
    let mirroring = s.sessions.active == Some(Protocol::Airplay);
    let calibration = [
        c.display_gamma,
        c.display_contrast,
        c.display_color_r,
        c.display_color_g,
        c.display_color_b,
    ];
    let mut out = Map::new();
    for ((path, _), v) in DISPLAY.iter().zip(calibration) {
        out.insert(path.to_string(), v.into());
    }
    for (path, night) in NIGHT_MODES.iter().zip(c.night_modes()) {
        out.insert(path.to_string(), signals::day_night(night).into());
    }
    let setting = serde_json::to_value(c.appearance_setting)
        .ok()
        .and_then(|v| v.as_str().map(str::to_uppercase));
    for (path, v) in [
        (BRIGHTNESS, percent(brightness)),
        (SPEED_UNIT, speed.into()),
        (DISTANCE_UNIT, distance.into()),
        (TEMPERATURE_UNIT, temperature.into()),
        (
            p::Cabin::Infotainment::HMI::CurrentLanguage,
            language(&c.language).into(),
        ),
        (DARK_MODE, c.dark_mode.into()),
        (APPEARANCE_SETTING, setting.into()),
        (PAGE, page.into()),
        (EQ_PROFILE, c.eq_profile.clone().into()),
        (
            p::Cabin::Infotainment::Media::Played::Source,
            source(s).into(),
        ),
        (
            p::Cabin::Infotainment::SmartphoneProjection::Active,
            active(projection).into(),
        ),
        (
            p::Cabin::Infotainment::SmartphoneProjection::Source,
            projection.then(|| link(s)).into(),
        ),
        (
            p::Cabin::Infotainment::SmartphoneProjection::ActiveMode,
            match s.sessions.active {
                Some(Protocol::Carplay) => "APPLE_CARPLAY".into(),
                Some(Protocol::Androidauto) => "ANDROID_AUTO".into(),
                _ => Value::Null,
            },
        ),
        (
            p::Cabin::Infotainment::SmartphoneProjection::IsMediaPlaying,
            activity.media.into(),
        ),
        (
            p::Cabin::Infotainment::SmartphoneProjection::IsCallActive,
            activity.phone.into(),
        ),
        (
            p::Cabin::Infotainment::SmartphoneProjection::IsVoiceAssistantActive,
            activity.voice_assistant.into(),
        ),
        (
            p::Cabin::Infotainment::Navigation::Guidance::IsAnnouncing,
            activity.nav_announcing.into(),
        ),
        (
            p::Cabin::Infotainment::SmartphoneProjection::SupportedMode,
            json!(["APPLE_CARPLAY", "ANDROID_AUTO"]),
        ),
        (
            p::Cabin::Infotainment::SmartphoneScreenMirroring::Active,
            active(mirroring).into(),
        ),
        (
            p::Cabin::Infotainment::SmartphoneScreenMirroring::Source,
            mirroring.then(|| link(s)).into(),
        ),
    ] {
        out.insert(path.to_string(), v);
    }
    out
}

struct Api {
    core: Arc<Core>,
    board: Board,
    snap: Snapshot,
    appearance: AppearanceMode,
    volume: Option<f64>,
    mirror: Mirror,
    warned: HashSet<String>,
}

impl Api {
    fn new(core: Arc<Core>, board: Board, saved: &Saved) -> Self {
        let cfg = core.hub.config();
        let mut api = Self {
            core,
            board,
            snap: Snapshot::new(),
            appearance: cfg.appearance_mode,
            volume: None,
            mirror: Mirror::default(),
            warned: HashSet::new(),
        };
        api.seed(&cfg, saved);
        api
    }

    fn seed(&mut self, cfg: &Config, saved: &Saved) {
        let mut patch = Snapshot::new();
        if let Some(night) = cfg.appearance_mode.night_mode() {
            patch.insert(HMI_NIGHT.into(), signals::day_night(night).into());
        }
        for part in [&saved.gps, &saved.vehicle].into_iter().flatten() {
            patch.extend(part.clone());
        }
        if cfg.hu_volume.is_finite() {
            let level = cfg.hu_volume.clamp(0.0, 1.0);
            patch.insert(VOLUME.into(), percent(level));
            self.volume = Some(level);
        }
        patch.extend(livi_cp::vehicle_state::default_climate());
        if let Some(last) = &saved.climate {
            patch.extend(last.clone());
        }
        let merged = merge(&mut self.snap, &Value::Object(patch));
        for refused in merged.refused {
            eprintln!("[api] last run's {refused}, dropped");
        }
    }

    async fn publish(&self, changed: &Snapshot) {
        let snap = self.snap.clone();
        self.core.hub.update(|s| s.signals = snap);
        self.board.apply(changed, Timestamp::now());
    }

    fn warn(&mut self, refused: &[vss::Refused]) {
        for r in refused {
            if self.warned.insert(r.path.clone()) {
                eprintln!("[api] refused {r}");
            }
        }
    }

    async fn push(&mut self, patch: &Value) -> Snapshot {
        if let Some(page) = patch.get(PAGE).and_then(Value::as_str)
            && let Some(app) = projection_app(page)
        {
            if let Some(key) = places::key_of(app) {
                self.core.press_key(key.to_string());
            } else {
                let _ = self.core.open_page.send(page.to_string());
                if !app.is_empty() {
                    self.core.open_app(app.to_string());
                }
            }
        }
        if let Some(name) = patch.get(KEY).and_then(Value::as_str) {
            self.core.press_key(name.to_string());
        }
        self.night_modes_from(patch).await;
        self.appearance_setting_from(patch).await;
        self.units_from(patch).await;
        let merged = merge(&mut self.snap, patch);
        self.warn(&merged.refused);
        let changed = merged.changed;
        if changed.is_empty() {
            return changed;
        }
        self.publish(&changed).await;
        if let Some(page) = changed.get(PAGE).and_then(Value::as_str)
            && projection_app(page).is_none()
        {
            let _ = self.core.open_page.send(page.to_string());
        }
        if let Some(pct) = changed.get(VOLUME).and_then(Value::as_f64) {
            self.volume_from(pct / 100.0).await;
        }
        if let Some(name) = changed.get(EQ_PROFILE).and_then(Value::as_str) {
            self.eq_profile_from(name).await;
        }
        if let Some(dark) = changed.get(DARK_MODE).and_then(Value::as_bool) {
            self.dark_from(dark).await;
        }
        if signals::CAR_TYPE.iter().any(|k| changed.contains_key(*k)) {
            self.car_type_from().await;
        }
        if let Some(inlets) = changed.get(INLETS).and_then(Value::as_array) {
            self.connectors_from(inlets).await;
        }
        self.display_from(&changed).await;
        let cfg = self.core.hub.config();
        for (path, key) in MAX_POWER {
            let now = if key == MAX_POWER[0].1 {
                cfg.ev_max_ac_power_kw
            } else {
                cfg.ev_max_dc_power_kw
            };
            if let Some(kw) = changed
                .get(path)
                .and_then(Value::as_f64)
                .filter(|kw| *kw > 0.0)
                && now != Some(kw)
            {
                self.save(json!({ key: kw })).await;
            }
        }
        changed
    }

    #[cfg(not(feature = "kuksa"))]
    async fn wish(&mut self, patch: &Value) {
        self.push(patch).await;
    }

    #[cfg(feature = "kuksa")]
    async fn wish(&mut self, patch: &Value) {
        let before: Snapshot = patch
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(path, _)| Some((path.clone(), self.snap.get(path)?.clone())))
            .collect();
        let changed = self.push(patch).await;
        self.to_car(&changed, before);
    }

    #[cfg(feature = "kuksa")]
    fn to_car(&self, changed: &Snapshot, before: Snapshot) {
        let wished: Map<String, Value> = changed
            .iter()
            .filter(|(path, v)| {
                let owned = signals::WRITABLE.contains(&path.as_str())
                    || signals::REPORTED.contains(&path.as_str());
                !v.is_null()
                    && !owned
                    && vss::signal(path).is_some_and(|s| s.kind == vss::Kind::Actuator)
            })
            .map(|(path, v)| (path.clone(), v.clone()))
            .collect();
        if !wished.is_empty() {
            let before = before
                .into_iter()
                .filter(|(path, _)| wished.contains_key(path))
                .collect();
            let _ = self.core.to_car.send(livi_kuksa::Wish {
                values: wished,
                before,
            });
        }
    }

    async fn appearance(&mut self, mode: AppearanceMode) {
        if mode == self.appearance {
            return;
        }
        self.appearance = mode;
        if let Some(night) = mode.night_mode() {
            let merged = merge(
                &mut self.snap,
                &json!({ HMI_NIGHT: signals::day_night(night) }),
            );
            self.publish(&merged.changed).await;
        }
    }

    async fn night_modes_from(&self, patch: &Value) {
        let flag = |path: &str| {
            patch
                .get(path)
                .and_then(Value::as_str)
                .and_then(signals::night)
        };
        let mut cfg = self.core.hub.config();
        let saved = cfg.night_modes();
        let night = flag(HMI_NIGHT);
        let asked_at = |i: usize| night.is_some() || flag(NIGHT_MODES[i]).is_some();
        if !(0..4).any(asked_at) {
            return;
        }
        let mut modes = night.map_or(saved, |night| [night; 4]);
        for (mode, path) in modes.iter_mut().zip(NIGHT_MODES) {
            if let Some(night) = flag(path) {
                *mode = night;
            }
        }
        cfg.set_night_modes(modes);
        cfg.couple_night_modes(|key| {
            NIGHT_MODE_KEYS
                .iter()
                .position(|k| *k == key)
                .is_some_and(asked_at)
        });
        if cfg.night_modes() != saved || cfg.appearance_mode != AppearanceMode::Auto {
            self.save(night_modes_patch(cfg.night_modes())).await;
        }
    }

    async fn appearance_setting_from(&self, patch: &Value) {
        let Some(setting) = patch
            .get(APPEARANCE_SETTING)
            .and_then(Value::as_str)
            .and_then(|s| {
                serde_json::from_value::<AppearanceSetting>(s.to_lowercase().into()).ok()
            })
        else {
            return;
        };
        if setting != self.core.hub.config().appearance_setting {
            self.save(json!({ "appearanceSetting": setting })).await;
        }
    }

    async fn reflect(&mut self) {
        let now = {
            let state = self.core.hub.watch();
            let state = state.borrow();
            let activity = *self.core.activity().borrow();
            let mut now = reflected(&state, activity, &self.core.ui_path.borrow());
            self.mirror.changed(&state, &mut now);
            Value::Object(now)
        };
        let merged = merge(&mut self.snap, &now);
        if !merged.changed.is_empty() {
            self.publish(&merged.changed).await;
        }
    }

    async fn units_from(&self, patch: &Value) {
        let speed =
            [SPEED_UNIT, DISTANCE_UNIT]
                .iter()
                .find_map(|k| match patch.get(*k)?.as_str()? {
                    "KILOMETERS_PER_HOUR" | "KILOMETERS" => Some("kmh"),
                    "MILES_PER_HOUR" | "MILES" => Some("mph"),
                    _ => None,
                });
        let temperature = match patch.get(TEMPERATURE_UNIT).and_then(Value::as_str) {
            Some("C") => Some("celsius"),
            Some("F") => Some("fahrenheit"),
            _ => None,
        };
        let mut units = Map::new();
        if let Some(unit) = speed {
            units.insert("speedUnit".into(), unit.into());
        }
        if let Some(unit) = temperature {
            units.insert("temperatureUnit".into(), unit.into());
        }
        if !units.is_empty() {
            self.save(Value::Object(units)).await;
        }
    }

    async fn dark_from(&self, dark: bool) {
        if self.core.hub.config().dark_mode != dark {
            self.save(json!({ "darkMode": dark })).await;
        }
    }

    fn new_volume(&self, raw: f64) -> Option<f64> {
        let level = raw.is_finite().then(|| raw.clamp(0.0, 1.0))?;
        let same = self
            .volume
            .is_some_and(|last| (level - last).abs() < VOLUME_STEP);
        (!same).then_some(level)
    }

    async fn hu_volume(&mut self, raw: f64) {
        let Some(level) = self.new_volume(raw) else {
            return;
        };
        let shown = percent(level);
        self.volume = Some(level);
        if self.snap.get(VOLUME) != Some(&shown) {
            let merged = merge(&mut self.snap, &json!({ VOLUME: shown }));
            self.publish(&merged.changed).await;
        }
    }

    async fn volume_from(&mut self, raw: f64) {
        let Some(level) = self.new_volume(raw) else {
            return;
        };
        self.volume = Some(level);
        println!(
            "[volume] head unit set to {} % from the api",
            (level * 100.0).round()
        );
        self.save(json!({ "huVolume": level })).await;
    }

    async fn eq_profile_from(&self, name: &str) {
        let cfg = self.core.hub.config();
        if cfg.eq_profile == name || !(name.is_empty() || cfg.eq_profiles.contains_key(name)) {
            return;
        }
        println!("[api] eq profile {name:?} from the car");
        self.save(json!({ "eqProfile": name })).await;
    }

    async fn car_type_from(&self) {
        let Some(car) = signals::car_type(&self.snap) else {
            return;
        };
        if self.core.hub.config().car_type == Some(car) {
            return;
        }
        println!("[api] car type {car:?} from the car");
        self.save(json!({ "carType": car })).await;
    }

    async fn connectors_from(&self, inlets: &[Value]) {
        let mut connectors: Vec<EvConnectorType> = Vec::new();
        for c in inlets
            .iter()
            .filter_map(Value::as_str)
            .filter_map(signals::connector)
        {
            if !connectors.contains(&c) {
                connectors.push(c);
            }
        }
        if connectors.is_empty()
            || self.core.hub.config().ev_connector_types == Some(connectors.clone())
        {
            return;
        }
        self.save(json!({ "evConnectorTypes": connectors })).await;
    }

    async fn display_from(&self, changed: &Snapshot) {
        let cfg = self.core.hub.config();
        let mut patch = Map::new();
        let brightness = changed.num(BRIGHTNESS).map(|pct| pct / 100.0);
        let calibrations = DISPLAY.iter().map(|(path, key)| (changed.num(path), *key));
        for (v, key) in std::iter::once((brightness, "displayBrightness")).chain(calibrations) {
            let (now, (lo, hi)) = match key {
                "displayBrightness" => (cfg.display_brightness, (0.0, 1.0)),
                "displayGamma" => (cfg.display_gamma, CALIBRATION),
                "displayContrast" => (cfg.display_contrast, CALIBRATION),
                "displayColorR" => (cfg.display_color_r, CALIBRATION),
                "displayColorG" => (cfg.display_color_g, CALIBRATION),
                _ => (cfg.display_color_b, CALIBRATION),
            };
            if let Some(v) = v.map(|v| v.clamp(lo, hi))
                && v != now
            {
                patch.insert(key.into(), v.into());
            }
        }
        if !patch.is_empty() {
            self.save(Value::Object(patch)).await;
        }
    }

    async fn save(&self, patch: Value) {
        if let Err(e) = self.core.set_config(&patch).await {
            eprintln!("[api] config not saved: {e}");
        }
    }
}

fn checked(patch: &Value) -> Vec<vss::Refused> {
    merge(&mut Snapshot::new(), patch).refused
}

fn livis_own(path: &str, own_gps: bool) -> Option<&'static str> {
    if own_gps && path.starts_with(LOCATION) {
        Some("LIVI's own GPS is on")
    } else if signals::REPORTED.contains(&path) && !signals::WRITABLE.contains(&path) {
        Some("LIVI provides it")
    } else {
        None
    }
}

fn foreign(patch: &Value, own_gps: bool) -> (Value, Vec<vss::Refused>) {
    let Some(map) = patch.as_object() else {
        return (patch.clone(), Vec::new());
    };
    let mut kept = Map::new();
    let mut refused = Vec::new();
    for (path, value) in map {
        match livis_own(path, own_gps) {
            Some(why) => refused.push(vss::Refused {
                path: path.clone(),
                why: why.into(),
            }),
            None => {
                kept.insert(path.clone(), value.clone());
            }
        }
    }
    (Value::Object(kept), refused)
}

pub(crate) fn screened(patch: Value, state: &watch::Receiver<State>) -> (Value, Vec<vss::Refused>) {
    let (patch, mut refused) = foreign(&patch, state.borrow().config.gps_enabled);
    let mut invalid = checked(&patch);
    invalid.append(&mut refused);
    (patch, invalid)
}

#[cfg(in_process)]
type HostPatches = (
    mpsc::UnboundedSender<Value>,
    std::sync::Mutex<Option<mpsc::UnboundedReceiver<Value>>>,
);

#[cfg(in_process)]
static HOST: std::sync::LazyLock<HostPatches> = std::sync::LazyLock::new(|| {
    let (tx, rx) = mpsc::unbounded_channel();
    (tx, std::sync::Mutex::new(Some(rx)))
});

#[cfg(in_process)]
pub fn publish_from_host(json: &str) {
    match serde_json::from_str::<Value>(json) {
        Ok(patch @ Value::Object(_)) => {
            let _ = HOST.0.send(patch);
        }
        _ => eprintln!("[api] host sent no object: {json}"),
    }
}

#[cfg(in_process)]
pub async fn forward_host(inside: mpsc::UnboundedSender<Value>) {
    let taken = HOST.1.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(mut patches) = taken else {
        return;
    };
    while let Some(patch) = patches.recv().await {
        if inside.send(patch).is_err() {
            return;
        }
    }
}

pub struct Sources {
    pub inside: mpsc::UnboundedReceiver<Value>,
    pub outside: mpsc::UnboundedReceiver<Value>,
    pub phone: mpsc::UnboundedReceiver<Value>,
}

async fn viss_server(core: &Arc<Core>, dir: &Path, board: Board) -> Option<viss::Inputs> {
    let tls = match viss::tls::load(&dir.join("tls")) {
        Ok(tls) => tls,
        Err(e) => {
            eprintln!("[api] no certificate, VISS stays off: {e}");
            return None;
        }
    };
    if tls.own {
        println!("[api] LIVI's own certificate, pin {}", tls.pin);
    }
    let keys = Keys::load(&dir.join("jwt"), true);
    let (viss, inputs) = Viss::new(board, keys, core.hub.watch());
    tokio::spawn(viss::serve(viss::router(viss), tls.config));
    Some(inputs)
}

pub async fn run(core: Arc<Core>, mut from: Sources, saved: Saved, dir: std::path::PathBuf) {
    let board = Board::default();
    let mut api = Api::new(core.clone(), board.clone(), &saved);
    let (mut wishes, mut feeds) = match viss_server(&core, &dir, board).await {
        Some(inputs) => (inputs.wishes, inputs.feeds),
        None => (mpsc::unbounded_channel().1, mpsc::unbounded_channel().1),
    };
    api.reflect().await;
    let mut ui_path = core.ui_path.subscribe();
    let all = api.snap.clone();
    api.publish(&all).await;
    let mut state = core.hub.watch();
    let mut activity = core.activity();
    loop {
        tokio::select! {
            Some(patch) = wishes.recv() => api.wish(&patch).await,
            Some(patch) = from.phone.recv() => api.wish(&patch).await,
            Some(patch) = from.inside.recv() => {
                api.push(&patch).await;
            }
            Some(patch) = feeds.recv() => {
                api.push(&patch).await;
            }
            Some(patch) = from.outside.recv() => {
                let (patch, refused) = foreign(&patch, core.hub.config().gps_enabled);
                api.warn(&refused);
                api.push(&patch).await;
            }
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
                let (mode, volume) = {
                    let cfg = &state.borrow_and_update().config;
                    (cfg.appearance_mode, cfg.hu_volume)
                };
                api.appearance(mode).await;
                api.hu_volume(volume).await;
                api.reflect().await;
            }
            Ok(()) = activity.changed() => {
                activity.mark_unchanged();
                api.reflect().await;
            }
            Ok(()) = ui_path.changed() => {
                ui_path.mark_unchanged();
                api.reflect().await;
            }
        }
    }
}

pub(crate) fn full(path: &str) -> String {
    if path.starts_with("Vehicle.") {
        path.to_string()
    } else {
        format!("Vehicle.{path}")
    }
}

pub(crate) fn list_of(raw: &str) -> Value {
    if raw.contains(',') {
        Value::Array(raw.split(',').map(value_of).collect())
    } else {
        value_of(raw)
    }
}

fn value_of(raw: &str) -> Value {
    match raw {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "null" => Value::Null,
        _ => raw
            .parse::<i64>()
            .map(Value::from)
            .ok()
            .or_else(|| {
                raw.parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .map(Value::from)
            })
            .unwrap_or_else(|| Value::String(raw.to_string())),
    }
}

#[cfg(test)]
pub(crate) mod tests {

    use livi_core_proto::config::CarType;
    use livi_core_proto::state::{Front, PerScreen};

    use tokio::sync::Notify;

    use super::*;
    use crate::files::config_file::tests::TempDir;
    use crate::files::config_file::{ConfigFile, defaults};
    use crate::hub::Hub;
    use livi_core_proto::state::{Maneuver, MediaCaps, Navigation, NowPlaying, Repeat};

    pub(crate) fn state(config: Config, signals: Snapshot) -> State {
        State {
            front: PerScreen {
                main: Front::Livi,
                cluster: Front::Livi,
                aux: Front::Livi,
            },
            sessions: Default::default(),
            now_playing: Default::default(),
            audio: None,
            video_playback: None,
            signals,
            gnss: Value::Null,
            navigation: Default::default(),
            system: Default::default(),
            devices: Default::default(),
            update: Default::default(),
            cluster: Default::default(),
            dab: Default::default(),
            fm: Default::default(),
            line: Default::default(),
            cd: Default::default(),
            files: Default::default(),
            library: Default::default(),
            interaction: None,
            cameras: Vec::new(),
            api_token: None,
            mfi: Default::default(),
            config,
        }
    }

    pub(crate) fn core(dir: &TempDir, config: Config) -> Arc<Core> {
        let livi = PerScreen {
            main: Front::Livi,
            cluster: Front::Livi,
            aux: Front::Livi,
        };
        let hub = Hub::new(state(config, Snapshot::new()));
        let file = ConfigFile::new(dir.0.join("config.json"), dir.0.join("backup.json"));
        let (senders, ..) = crate::projection::ui_channels(livi);
        Arc::new(Core::new(hub, file, 0, Arc::new(Notify::new()), senders))
    }

    fn obj(v: Value) -> Snapshot {
        v.as_object().cloned().unwrap_or_default()
    }

    fn api(core: &Arc<Core>, saved: &Saved) -> Api {
        Api::new(core.clone(), Board::default(), saved)
    }

    #[test]
    fn a_publish_takes_each_valid_path_and_names_the_rest() {
        let mut snap = obj(json!({ p::Speed: 10.0 }));
        let merged = merge(
            &mut snap,
            &json!({ p::Speed: 50, p::TraveledDistance: 1.5, "speedKph": 3, p::Body::Hood::IsOpen: true }),
        );
        assert_eq!(
            merged.changed,
            obj(json!({ p::Speed: 50, p::Body::Hood::IsOpen: true }))
        );
        let named: Vec<&str> = merged.refused.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(named, ["Vehicle.TraveledDistance", "speedKph"]);

        let again = merge(&mut snap, &json!({ p::Speed: 50 }));
        assert!(again.changed.is_empty(), "the same value is no change");
        let cleared = merge(
            &mut snap,
            &json!({ p::Speed: null, p::Safety::RoadIcingState: null }),
        );
        assert_eq!(cleared.changed, obj(json!({ p::Speed: null })));
        assert!(!snap.contains_key(p::Speed));
        assert_eq!(merge(&mut snap, &json!([1])).refused.len(), 1);
    }

    #[tokio::test]
    async fn the_config_and_the_last_run_seed_the_snapshot() {
        let dir = TempDir::new();
        let mut cfg = defaults();
        cfg.appearance_mode = AppearanceMode::Night;
        cfg.hu_volume = 0.5;
        let core = core(&dir, cfg);
        let saved = Saved {
            climate: obj(json!({ p::Cabin::HVAC::IsAuto: false, "climate": 1 })).into(),
            gps: obj(json!({
                p::CurrentLocation::Latitude: 48.1,
                p::CurrentLocation::Longitude: 11.5,
            }))
            .into(),
            vehicle: obj(json!({ p::Powertrain::FuelSystem::RelativeLevel: 42, p::TraveledDistance: 123_456_000 }))
                .into(),
            ..Saved::default()
        };
        let mut t = api(&core, &saved);
        assert_eq!(t.snap[HMI_NIGHT], "NIGHT");
        assert_eq!(t.snap[p::Powertrain::FuelSystem::RelativeLevel], 42);
        assert_eq!(t.snap[p::CurrentLocation::Latitude], 48.1);
        assert_eq!(t.snap[VOLUME], 50);
        assert_eq!(
            t.snap[p::Cabin::HVAC::IsAuto],
            false,
            "the last run's climate"
        );
        assert!(!t.snap.contains_key("climate"));

        t.push(&json!({ VOLUME: 50 })).await;
        assert_eq!(core.hub.config().hu_volume, 0.5);
        t.push(&json!({ VOLUME: 100 })).await;
        assert_eq!(core.hub.config().hu_volume, 1.0);
        t.push(&json!({ VOLUME: 101 })).await;
        assert_eq!(core.hub.watch().borrow().signals[VOLUME], 100);

        core.set_config(&json!({ "huVolume": 0.3 })).await.unwrap();
        t.hu_volume(core.hub.config().hu_volume).await;
        assert_eq!(core.hub.watch().borrow().signals[VOLUME], 30);

        t.appearance(AppearanceMode::Day).await;
        assert_eq!(core.hub.watch().borrow().signals[HMI_NIGHT], "DAY");
        assert_eq!(core.hub.config().appearance_mode, AppearanceMode::Night);
    }

    #[tokio::test]
    async fn a_new_page_opens_once_and_a_projection_page_every_time() {
        let dir = TempDir::new();
        let core = core(&dir, defaults());
        let mut pages = core.open_page.subscribe();
        let mut t = api(&core, &Saved::default());
        t.push(&json!({ PAGE: "/media" })).await;
        t.push(&json!({ PAGE: "/media", p::Speed: 3 })).await;
        t.push(&json!({ PAGE: 5 })).await;
        t.push(&json!({ PAGE: "/settings" })).await;
        t.push(&json!({ PAGE: "/projection/maps" })).await;
        t.push(&json!({ PAGE: "/projection/maps" })).await;
        for page in [
            "/media",
            "/settings",
            "/projection/maps",
            "/projection/maps",
        ] {
            assert_eq!(pages.try_recv(), Ok(page.into()));
        }
        assert!(pages.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_published_key_is_pressed_every_time() {
        let dir = TempDir::new();
        let (senders, mut asks, ..) = crate::projection::ui_channels(PerScreen {
            main: Front::Livi,
            cluster: Front::Livi,
            aux: Front::Livi,
        });
        let hub = Hub::new(state(defaults(), Snapshot::new()));
        let file = ConfigFile::new(dir.0.join("config.json"), dir.0.join("backup.json"));
        let core = Arc::new(Core::new(hub, file, 0, Arc::new(Notify::new()), senders));
        let mut t = api(&core, &Saved::default());
        t.push(&json!({ KEY: "zoomIn" })).await;
        t.push(&json!({ KEY: "zoomIn" })).await;
        t.push(&json!({ KEY: 5 })).await;
        for _ in 0..2 {
            assert!(matches!(
                asks.commands.try_recv(),
                Ok(crate::projection::UiCommand::PressKey(k)) if k == "zoomIn"
            ));
        }
        assert!(asks.commands.try_recv().is_err());
    }

    #[test]
    fn the_app_follows_projection_in_the_page() {
        assert_eq!(projection_app("/projection/maps"), Some("maps"));
        assert_eq!(projection_app("/projection"), Some(""));
        assert_eq!(
            projection_app("/projection/comgooglemaps://?daddr=Hamburg"),
            Some("comgooglemaps://?daddr=Hamburg")
        );
        assert_eq!(projection_app("/projections"), None);
        assert_eq!(projection_app("/media"), None);
    }

    #[test]
    fn livis_climate_is_all_vss() {
        let climate = Value::Object(livi_cp::vehicle_state::default_climate());
        let refused = checked(&climate);
        assert!(refused.is_empty(), "{refused:?}");
    }

    #[tokio::test]
    async fn the_car_sets_display_car_type_connectors_and_eq() {
        let dir = TempDir::new();
        let mut cfg = defaults();
        cfg.eq_profiles
            .insert("Bass".into(), livi_core_proto::config::EqProfile::default());
        let core = core(&dir, cfg);
        let mut t = api(&core, &Saved::default());
        t.push(&json!({
            BRIGHTNESS: 40,
            DISPLAY[0].0: 1.2,
            DISPLAY[1].0: 3.0,
            DISPLAY[4].0: 0.5,
        }))
        .await;
        let cfg = core.hub.config();
        assert_eq!(
            (
                cfg.display_brightness,
                cfg.display_gamma,
                cfg.display_contrast,
                cfg.display_color_b
            ),
            (0.4, 1.2, 1.0, 0.5),
            "an out of range value is refused whole"
        );

        t.push(&json!({ signals::CAR_TYPE[0]: "HYBRID", signals::CAR_TYPE[1]: ["GASOLINE"] }))
            .await;
        assert_eq!(core.hub.config().car_type, Some(CarType::HybridGasoline));
        t.push(&json!({ INLETS: ["IEC_TYPE_2_CCS_DC", "IEC_TYPE_2_AC", "GBT_AC", "GBT_DC"] }))
            .await;
        assert_eq!(
            core.hub.config().ev_connector_types,
            Some(vec![
                EvConnectorType::Combo2,
                EvConnectorType::Mennekes,
                EvConnectorType::Gbt
            ])
        );
        t.push(&json!({ MAX_POWER[0].0: 11, MAX_POWER[1].0: 0 }))
            .await;
        assert_eq!(core.hub.config().ev_max_ac_power_kw, Some(11.0));
        assert_eq!(core.hub.config().ev_max_dc_power_kw, None);

        t.push(&json!({ EQ_PROFILE: "Nope" })).await;
        assert_eq!(core.hub.config().eq_profile, "");
        t.push(&json!({ EQ_PROFILE: "Bass" })).await;
        assert_eq!(core.hub.config().eq_profile, "Bass");
    }

    #[tokio::test]
    async fn dark_and_night_modes_from_the_car() {
        let dir = TempDir::new();
        let core = core(&dir, defaults());
        let mut t = api(&core, &Saved::default());
        let dark = core.hub.config().dark_mode;
        t.push(&json!({ DARK_MODE: !dark })).await;
        assert_eq!(core.hub.config().dark_mode, !dark);
        core.set_config(&json!({ "darkMode": dark })).await.unwrap();
        t.reflect().await;
        assert_eq!(t.snap[DARK_MODE], json!(dark));

        t.push(&json!({ HMI_NIGHT: "NIGHT", NIGHT_MODES[1]: "DAY" }))
            .await;
        assert_eq!(core.hub.config().night_modes(), [true, false, true, true]);
        assert_eq!(core.hub.config().appearance_mode, AppearanceMode::Auto);
        t.push(&json!({ NIGHT_MODES[2]: "DAY" })).await;
        assert_eq!(
            core.hub.config().night_modes(),
            [true, false, false, false],
            "a light UI takes its map along"
        );
        t.push(&json!({ NIGHT_MODES[3]: "NIGHT" })).await;
        assert_eq!(
            core.hub.config().night_modes(),
            [true, false, true, true],
            "a dark map darkens its UI"
        );
        t.push(&json!({ HMI_NIGHT: "DAY" })).await;
        assert_eq!(core.hub.config().night_modes(), [false; 4]);

        t.push(&json!({ APPEARANCE_SETTING: "ALWAYS" })).await;
        assert_eq!(
            core.hub.config().appearance_setting,
            AppearanceSetting::Always
        );
    }

    #[cfg(feature = "kuksa")]
    #[tokio::test]
    async fn a_wish_goes_to_the_car_only_when_it_changes_something() {
        let dir = TempDir::new();
        let core = core(&dir, defaults());
        let mut t = api(&core, &Saved::default());
        let mut car = core.to_car.subscribe();
        let fan = p::Cabin::HVAC::Station::Row1::Driver::FanSpeed;
        t.push(&json!({ fan: 30 })).await;
        t.wish(&json!({ fan: 40, p::Speed: 5, BRIGHTNESS: 40 }))
            .await;
        let wish = car.try_recv().unwrap();
        assert_eq!(Value::Object(wish.values), json!({ fan: 40 }));
        assert_eq!(
            Value::Object(wish.before),
            json!({ fan: 30 }),
            "a refused wish falls back to what was there"
        );
        t.wish(&json!({ fan: 40 })).await;
        assert!(
            car.try_recv().is_err(),
            "the echo of what the car has goes nowhere"
        );
    }

    #[test]
    fn livis_own_gps_keeps_other_positions_out() {
        let patch = json!({ signals::GNSS[0]: 53.5, p::Speed: 5 });
        let (kept, refused) = foreign(&patch, true);
        assert_eq!(kept, json!({ p::Speed: 5 }));
        assert_eq!(refused[0].path, signals::GNSS[0]);
        assert_eq!(foreign(&patch, false), (patch, Vec::new()));
        let track = p::Cabin::Infotainment::Media::Played::Track;
        let (kept, refused) = foreign(&json!({ track: "Mine", BRIGHTNESS: 40 }), false);
        assert_eq!(kept, json!({ BRIGHTNESS: 40 }));
        assert_eq!(refused[0].path, track);
    }

    #[tokio::test]
    async fn playback_and_guidance_are_reported() {
        use p::Cabin::Infotainment::Media::Played as m;
        use p::Cabin::Infotainment::Navigation::Guidance as g;
        let dir = TempDir::new();
        let core = core(&dir, defaults());
        let mut t = api(&core, &Saved::default());
        core.hub.update(|s| {
            s.sessions.active = Some(Protocol::Carplay);
            s.now_playing = NowPlaying {
                app: Some("Music".into()),
                duration_ms: Some(180_000.0),
                elapsed_ms: Some(42_000.5),
                playing: Some(true),
                artwork: Some("AAAA".into()),
                repeat: Some(Repeat::One),
                can: MediaCaps {
                    next: true,
                    ..Default::default()
                },
                ..Default::default()
            };
            s.navigation = Navigation {
                active: Some(true),
                road_name: Some("Ring".into()),
                after_road_name: Some("B1".into()),
                maneuver_type: Some(2),
                turn_angle: Some(-90),
                remain_distance: Some(350.0),
                eta: Some(1_800_000_000.0),
                image: Some("CCCC".into()),
                current_maneuvers: vec![3],
                maneuvers: vec![Maneuver {
                    index: 3,
                    ..Default::default()
                }],
                ..Default::default()
            };
        });
        t.reflect().await;
        assert_eq!(t.snap[m::App], "Music");
        assert_eq!(t.snap[m::PlaybackRate], 1.0);
        assert_eq!(t.snap[m::Position], 42_000);
        assert_eq!(t.snap[m::Duration], 180_000);
        assert_eq!(t.snap[m::RepeatMode], "ONE");
        assert_eq!(t.snap[m::Actions], json!(["NEXT"]));
        let artwork = t.snap[m::ArtworkURI].clone();
        assert_eq!(artwork, viss::image_path("AAAA"));
        assert_eq!(t.snap[g::IsActive], true);
        assert_eq!(t.snap[g::Maneuver], 2);
        assert_eq!(t.snap[g::ManeuverAngle], -90);
        assert_eq!(t.snap[g::ManeuverDistance], 350);
        assert_eq!(t.snap[g::ArrivalTime], "2027-01-15T08:00:00Z");
        assert_eq!(t.snap[g::ImageURI], viss::image_path("CCCC"));
        assert_eq!(t.snap[g::CurrentManeuvers], json!([3]));
        let listed = t.snap[g::Maneuvers][0].as_str().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(listed).unwrap()["index"],
            json!(3)
        );
        assert_eq!(t.snap[g::CurrentRoad], "Ring");
        assert_eq!(t.snap[g::ManeuverRoad], "B1");

        core.hub.update(|s| {
            s.sessions.active = Some(Protocol::Androidauto);
            s.now_playing.playing = Some(false);
            s.now_playing.artwork = Some("BBBB".into());
            s.navigation.after_road_name = None;
            s.navigation.maneuver_type = Some(200);
        });
        t.reflect().await;
        assert_eq!(t.snap[m::PlaybackRate], 0.0);
        assert_ne!(t.snap[m::ArtworkURI], artwork);
        assert_eq!(t.snap[g::ManeuverRoad], "Ring");
        assert!(!t.snap.contains_key(g::CurrentRoad));
        assert!(!t.snap.contains_key(g::Maneuver), "an unknown code");

        core.hub.update(|s| {
            s.now_playing = Default::default();
            s.navigation.active = Some(false);
        });
        t.reflect().await;
        assert!(!t.snap.contains_key(m::ArtworkURI));
        assert_eq!(t.snap[g::IsActive], false);
        assert!(!t.snap.contains_key(g::ManeuverDistance));
        assert!(!t.snap.contains_key(g::Maneuvers));
    }

    #[tokio::test]
    async fn what_livi_shows_and_sets_flows_back() {
        let dir = TempDir::new();
        let core = core(&dir, defaults());
        let mut t = api(&core, &Saved::default());
        core.set_config(&json!({ "displayBrightness": 0.4, "displayBrightnessAuto": false, "speedUnit": "mph" }))
            .await
            .unwrap();
        core.hub.update(|s| {
            s.sessions.active = Some(Protocol::Carplay);
            s.now_playing.player = Some(Player::Phone);
            s.now_playing.title = Some("Song".into());
        });
        core.ui_path.send_replace("/media/dabplus".into());
        t.reflect().await;
        assert_eq!(t.snap[BRIGHTNESS], 40);
        assert_eq!(t.snap[SPEED_UNIT], "MILES_PER_HOUR");
        assert_eq!(t.snap[DISTANCE_UNIT], "MILES");
        assert_eq!(t.snap[PAGE], "/media/dabplus");
        assert_eq!(t.snap[p::Cabin::Infotainment::Media::Played::Track], "Song");
        assert_eq!(
            t.snap[p::Cabin::Infotainment::Media::Played::Source],
            "UNKNOWN"
        );
        assert_eq!(
            t.snap[p::Cabin::Infotainment::SmartphoneProjection::Active],
            "ACTIVE"
        );
        assert_eq!(
            t.snap[p::Cabin::Infotainment::SmartphoneProjection::Source],
            "WIFI"
        );
        core.hub.update(|s| {
            s.devices = vec![livi_core_proto::state::DeviceView {
                protocol: Some(Protocol::Carplay),
                last_transport: Some("usb".into()),
                status: DeviceStatus::Active,
                ..Default::default()
            }];
        });
        t.reflect().await;
        assert_eq!(
            t.snap[p::Cabin::Infotainment::SmartphoneProjection::Source],
            "USB"
        );

        t.push(&json!({ TEMPERATURE_UNIT: "F", DISTANCE_UNIT: "KILOMETERS" }))
            .await;
        t.reflect().await;
        assert_eq!(t.snap[SPEED_UNIT], "KILOMETERS_PER_HOUR");
        assert_eq!(t.snap[TEMPERATURE_UNIT], "F");

        core.hub.update(|s| {
            s.sessions.active = None;
            s.now_playing = Default::default();
        });
        t.reflect().await;
        assert!(
            t.snap
                .get(p::Cabin::Infotainment::Media::Played::Track)
                .is_none()
        );
        assert_eq!(
            t.snap[p::Cabin::Infotainment::SmartphoneProjection::Active],
            "NONE"
        );
        assert!(
            t.snap
                .get(p::Cabin::Infotainment::SmartphoneProjection::Source)
                .is_none()
        );
    }
}
