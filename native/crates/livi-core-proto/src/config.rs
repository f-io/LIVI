// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use serde::{Deserialize, Serialize};
use serde_repr::{Deserialize_repr, Serialize_repr};

use crate::state::{PerScreen, Screen};

pub const WIFI_PASSWORD_MIN: usize = 8;
pub const WIFI_PASSWORD_MAX: usize = 63;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ColorProfile {
    pub name: String,
    pub table: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub debug_logging: bool,

    pub wireless_aa_enabled: bool,
    pub wireless_cp_enabled: bool,
    pub airplay_enabled: bool,

    pub wifi_password: String,
    pub bt_adapter: String,
    pub wifi_interface: String,
    pub wifi_dedicated_interface: bool,
    pub wifi_ap_enabled: bool,
    pub wifi_client_enabled: bool,
    pub wifi_client_interface: String,
    pub wifi_client_pick: String,
    pub wifi_client_shared: bool,
    pub ethernet_shared: bool,
    pub wifi_type: WifiBand,
    pub wifi_channel: u32,
    pub wifi_channel_width: u32,
    pub country: String,
    pub bind_shell: bool,
    pub pairing_enabled: bool,
    pub kuksa_uri: String,
    pub home_address: Address,
    pub destination_address: Address,
    pub nav_app: NavApp,
    pub nav_app_url: String,
    pub kuksa_signals: std::collections::BTreeMap<String, String>,

    pub car_play_source_version: String,
    pub car_play_mfi_power_gpio: i32,
    pub car_play_mfi_files: String,
    pub car_play_vehicle_climate: bool,
    pub car_play_dock_position: DockPosition,
    pub car_play_cluster_content: ClusterContent,
    pub car_play_cluster_compass: bool,
    pub car_play_cluster_eta: bool,
    pub car_play_cluster_speed_limit: bool,
    pub cluster_overlays: ClusterOverlays,
    pub car_play_theme: String,
    pub car_play_vehicle_model: String,
    pub cluster_layout: String,
    pub cluster_palettes: std::collections::BTreeMap<String, String>,

    pub gps_enabled: bool,
    pub gps_device: String,
    pub gps_baud_rate: u32,
    pub timezone: String,

    pub projection_width: u32,
    pub projection_height: u32,
    pub projection_fps: u32,
    pub projection_dpi: u32,
    pub projection_view_area_top: u32,
    pub projection_view_area_bottom: u32,
    pub projection_view_area_left: u32,
    pub projection_view_area_right: u32,
    pub projection_safe_area_top: u32,
    pub projection_safe_area_bottom: u32,
    pub projection_safe_area_left: u32,
    pub projection_safe_area_right: u32,
    pub projection_safe_area_draw_outside: bool,

    pub cluster_width: u32,
    pub cluster_height: u32,
    pub cluster_fps: u32,
    pub cluster_dpi: u32,
    pub cluster_view_area_top: u32,
    pub cluster_view_area_bottom: u32,
    pub cluster_view_area_left: u32,
    pub cluster_view_area_right: u32,
    pub cluster_safe_area_top: u32,
    pub cluster_safe_area_bottom: u32,
    pub cluster_safe_area_left: u32,
    pub cluster_safe_area_right: u32,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected_aa_bt_mac: Option<String>,

    pub dark_mode: bool,
    pub overlay_messages: bool,
    pub display_brightness: f64,
    pub display_brightness_auto: bool,
    pub car_name: String,
    pub oem_name: String,
    pub hand: HandDriveType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub car_type: Option<CarType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ev_connector_types: Option<Vec<EvConnectorType>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ev_max_ac_power_kw: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ev_max_dc_power_kw: Option<f64>,
    pub max_speed_kph: u32,
    pub speed_scale_step: u32,
    pub max_rpm: u32,
    pub redline_rpm: u32,
    pub speed_unit: SpeedUnit,
    pub temperature_unit: TemperatureUnit,

    pub sampling_frequency: u8,
    pub disable_audio_output: bool,
    pub hu_volume: f64,
    pub hu_volume_link_system: bool,
    pub eq_profile: String,
    pub eq_profiles: std::collections::BTreeMap<String, EqProfile>,
    pub eq_edit: String,
    pub eq_filter: String,
    pub audio_volume: f64,
    pub nav_volume: f64,
    pub voice_assistant_volume: f64,
    pub call_volume: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_sounds_volume: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_output_device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_output_device_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_input_device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_input_device_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_in_device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_in_device_label: Option<String>,
    pub line_in: bool,
    pub source_phone: bool,
    pub source_dab: bool,
    pub source_fm: bool,
    pub source_cd: bool,
    pub source_usb: bool,
    pub source_local: bool,
    pub cd_online: bool,
    pub visual_audio_delay_ms: u32,

    pub dab_gain_auto: bool,
    pub dab_gain_db: f64,
    pub dab_ppm: i32,
    pub dab_logos_online: bool,
    pub fm_deemphasis_us: u32,

    pub auto_conn: bool,
    pub auto_switch_on_reverse: bool,

    pub start_page: String,
    pub language: String,
    pub kiosk: PerScreen<bool>,
    pub ui_zoom_percent: u32,
    pub appearance_mode: AppearanceMode,
    pub appearance_setting: AppearanceSetting,
    pub main_ui_night_mode: bool,
    pub main_map_night_mode: bool,
    pub cluster_ui_night_mode: bool,
    pub cluster_map_night_mode: bool,

    pub display_mode: PerScreen<String>,
    pub display_connector: PerScreen<String>,
    pub display_rotation: PerScreen<u16>,

    pub screen_width_mm: PerScreen<u32>,
    pub screen_height_mm: PerScreen<u32>,
    pub view_area: PerScreen<ViewArea>,

    pub display_gamma: PerScreen<f64>,
    pub display_contrast: PerScreen<f64>,
    pub display_color_r: PerScreen<f64>,
    pub display_color_g: PerScreen<f64>,
    pub display_color_b: PerScreen<f64>,
    pub display_profile: PerScreen<ColorProfile>,
    pub touch_calibration: std::collections::BTreeMap<String, TouchCalibration>,

    pub camera_id: String,
    pub camera: PerScreen<bool>,
    pub camera_mirror: bool,
    pub camera_rotation: u16,
    pub media: PerScreen<bool>,
    pub dashboard: PerScreen<bool>,
    pub dashboard_layouts: std::collections::BTreeMap<String, crate::theme::LayoutSlot>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_screen_bounds: Option<WindowBounds>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_screen_bounds: Option<WindowBounds>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aux_screen_bounds: Option<WindowBounds>,
    pub main_screen_width: u32,
    pub main_screen_height: u32,
    pub cluster_screen_active: bool,
    pub cluster_screen_width: u32,
    pub cluster_screen_height: u32,
    pub aux_screen_active: bool,
    pub aux_screen_width: u32,
    pub aux_screen_height: u32,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_color_dark: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_color_light: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight_color_light: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight_color_dark: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_color_dark: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_color_light: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_color_dark: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_color_light: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carplay_icon120: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carplay_icon180: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carplay_icon256: Option<String>,

    pub update_nightly: bool,
    pub dismissed_packages: Vec<String>,
    pub hidden_settings: Vec<String>,

    pub bindings: KeyBindings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WifiBand {
    #[serde(rename = "2.4ghz")]
    Ghz24,
    #[serde(rename = "5ghz")]
    Ghz5,
    #[serde(rename = "6ghz")]
    Ghz6,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppearanceMode {
    Auto,
    Night,
    Day,
}

impl AppearanceMode {
    pub fn night_mode(self) -> Option<bool> {
        match self {
            AppearanceMode::Night => Some(true),
            AppearanceMode::Day => Some(false),
            AppearanceMode::Auto => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppearanceSetting {
    Auto,
    User,
    Always,
}

impl AppearanceSetting {
    pub fn code(self) -> u64 {
        match self {
            AppearanceSetting::Auto => 0,
            AppearanceSetting::User => 1,
            AppearanceSetting::Always => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpeedUnit {
    Kmh,
    Mph,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NavApp {
    AppleMaps,
    GoogleMaps,
    Waze,
    LastUsed,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DockPosition {
    Auto,
    Side,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClusterContent {
    Auto,
    Map,
    Maneuver,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClusterOverlays {
    Livi,
    Phone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TemperatureUnit {
    Celsius,
    Fahrenheit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
#[repr(u8)]
pub enum HandDriveType {
    Lhd = 0,
    Rhd = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
#[repr(u8)]
pub enum CarType {
    Unknown = 0,
    Gasoline = 1,
    DieselWinter = 3,
    Diesel = 4,
    Biodiesel = 5,
    E85 = 6,
    Lpg = 7,
    Cng = 8,
    Lng = 9,
    Electric = 10,
    Hydrogen = 11,
    Other = 12,
    HybridGasoline = 101,
    HybridDiesel = 102,
}

impl CarType {
    pub fn from_name(name: &str) -> Option<Self> {
        const ALL: [(&str, CarType); 13] = [
            ("Gasoline", CarType::Gasoline),
            ("DieselWinter", CarType::DieselWinter),
            ("Diesel", CarType::Diesel),
            ("Biodiesel", CarType::Biodiesel),
            ("E85", CarType::E85),
            ("LPG", CarType::Lpg),
            ("CNG", CarType::Cng),
            ("LNG", CarType::Lng),
            ("Electric", CarType::Electric),
            ("Hydrogen", CarType::Hydrogen),
            ("Other", CarType::Other),
            ("HybridGasoline", CarType::HybridGasoline),
            ("HybridDiesel", CarType::HybridDiesel),
        ];
        ALL.iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name.trim()))
            .map(|(_, t)| *t)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize_repr, Deserialize_repr)]
#[repr(u8)]
pub enum EvConnectorType {
    Unknown = 0,
    J1772 = 1,
    Mennekes = 2,
    Chademo = 3,
    Combo1 = 4,
    Combo2 = 5,
    TeslaSupercharger = 8,
    Gbt = 9,
    Other = 101,
}

impl EvConnectorType {
    pub fn from_name(name: &str) -> Option<Self> {
        const ALL: [(&str, EvConnectorType); 8] = [
            ("J1772", EvConnectorType::J1772),
            ("Mennekes", EvConnectorType::Mennekes),
            ("Chademo", EvConnectorType::Chademo),
            ("Combo1", EvConnectorType::Combo1),
            ("Combo2", EvConnectorType::Combo2),
            ("TeslaSupercharger", EvConnectorType::TeslaSupercharger),
            ("Gbt", EvConnectorType::Gbt),
            ("Other", EvConnectorType::Other),
        ];
        ALL.iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name.trim()))
            .map(|(_, t)| *t)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Address {
    pub street: String,
    pub postal_code: String,
    pub city: String,
    pub country: String,
}

impl Address {
    pub fn line(&self) -> String {
        let joined = |parts: &[&str], between: &str| {
            let parts = parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty());
            parts.collect::<Vec<_>>().join(between)
        };
        let town = joined(&[&self.postal_code, &self.city], " ");
        joined(&[&self.street, &town, &self.country], ", ")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ViewArea {
    pub top: u32,
    pub bottom: u32,
    pub left: u32,
    pub right: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EqKind {
    #[default]
    Bell,
    LowShelf,
    HighShelf,
    Notch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EqFilter {
    pub on: bool,
    pub kind: EqKind,
    pub freq: f64,
    pub q: f64,
    pub gain_db: f64,
    pub slope_db: u32,
}

impl Default for EqFilter {
    fn default() -> Self {
        Self {
            on: true,
            kind: EqKind::Bell,
            freq: 1000.0,
            q: 1.0,
            gain_db: 0.0,
            slope_db: 12,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EqShape {
    #[default]
    Butterworth,
    LinkwitzRiley,
    Bessel,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EqPass {
    pub on: bool,
    pub freq: f64,
    pub shape: EqShape,
    pub slope_db: u32,
}

impl EqPass {
    fn at(freq: f64) -> Self {
        Self {
            on: false,
            freq,
            shape: EqShape::Butterworth,
            slope_db: 24,
        }
    }
}

impl Default for EqPass {
    fn default() -> Self {
        Self::at(1000.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EqProfile {
    pub gain_db: f64,
    pub filters: std::collections::BTreeMap<String, EqFilter>,
    pub high_pass: EqPass,
    pub low_pass: EqPass,
    pub delay_left_ms: f64,
    pub delay_right_ms: f64,
}

impl EqPass {
    fn dsp(&self) -> livi_base::eq::Pass {
        livi_base::eq::Pass {
            on: self.on,
            freq: self.freq,
            shape: match self.shape {
                EqShape::Butterworth => livi_base::eq::Shape::Butterworth,
                EqShape::LinkwitzRiley => livi_base::eq::Shape::LinkwitzRiley,
                EqShape::Bessel => livi_base::eq::Shape::Bessel,
            },
            slope_db: self.slope_db,
        }
    }
}

impl EqProfile {
    pub fn dsp(&self) -> livi_base::eq::Profile {
        use livi_base::eq::{Band, BandKind};
        livi_base::eq::Profile {
            gain_db: self.gain_db,
            bands: self
                .filters
                .values()
                .map(|f| Band {
                    on: f.on,
                    kind: match (f.kind, f.slope_db <= 6) {
                        (EqKind::Bell, _) => BandKind::Bell,
                        (EqKind::LowShelf, false) => BandKind::LowShelf,
                        (EqKind::LowShelf, true) => BandKind::FirstOrderLowShelf,
                        (EqKind::HighShelf, false) => BandKind::HighShelf,
                        (EqKind::HighShelf, true) => BandKind::FirstOrderHighShelf,
                        (EqKind::Notch, _) => BandKind::Notch,
                    },
                    freq: f.freq,
                    q: f.q,
                    gain_db: f.gain_db,
                })
                .collect(),
            high_pass: self.high_pass.dsp(),
            low_pass: self.low_pass.dsp(),
            delay_ms: [self.delay_left_ms, self.delay_right_ms],
        }
    }
}

impl Default for EqProfile {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            filters: Default::default(),
            high_pass: EqPass::at(40.0),
            low_pass: EqPass::at(20_000.0),
            delay_left_ms: 0.0,
            delay_right_ms: 0.0,
        }
    }
}

pub const TOUCH_IDENTITY: [f64; 6] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TouchCalibration {
    pub display: String,
    pub enabled: bool,
    pub matrix: [f64; 6],
}

impl Default for TouchCalibration {
    fn default() -> Self {
        Self {
            display: String::new(),
            enabled: false,
            matrix: TOUCH_IDENTITY,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyBindings {
    pub up: String,
    pub down: String,
    pub left: String,
    pub right: String,
    pub select_up: String,
    pub select_down: String,
    pub back: String,

    pub knob_left: String,
    pub knob_right: String,
    pub knob_up: String,
    pub knob_down: String,

    pub home: String,
    pub navigate_home: String,
    pub navigate_destination: String,
    pub cycle_session: String,
    pub cluster_layout: String,
    pub cluster_content: String,
    pub zoom_in: String,
    pub zoom_out: String,
    pub play_pause: String,
    pub play: String,
    pub pause: String,
    pub next: String,
    pub prev: String,

    pub accept_phone: String,
    pub reject_phone: String,
    pub phone_key0: String,
    pub phone_key1: String,
    pub phone_key2: String,
    pub phone_key3: String,
    pub phone_key4: String,
    pub phone_key5: String,
    pub phone_key6: String,
    pub phone_key7: String,
    pub phone_key8: String,
    pub phone_key9: String,
    pub phone_key_star: String,
    pub phone_key_hash: String,
    pub phone_key_hook_switch: String,

    pub voice_assistant: String,
    pub voice_assistant_release: String,
}

pub const APPEARANCE_MODE: &str = "appearanceMode";

pub const NIGHT_MODE_KEYS: [&str; 4] = [
    "mainUiNightMode",
    "mainMapNightMode",
    "clusterUiNightMode",
    "clusterMapNightMode",
];

impl Config {
    pub fn correction(&self, screen: Screen) -> [f64; 5] {
        [
            &self.display_gamma,
            &self.display_contrast,
            &self.display_color_r,
            &self.display_color_g,
            &self.display_color_b,
        ]
        .map(|values| *values.get(screen))
    }

    pub fn night_modes(&self) -> [bool; 4] {
        [
            self.main_ui_night_mode,
            self.main_map_night_mode,
            self.cluster_ui_night_mode,
            self.cluster_map_night_mode,
        ]
    }

    pub fn set_night_modes(&mut self, [main_ui, main_map, cluster_ui, cluster_map]: [bool; 4]) {
        self.main_ui_night_mode = main_ui;
        self.main_map_night_mode = main_map;
        self.cluster_ui_night_mode = cluster_ui;
        self.cluster_map_night_mode = cluster_map;
    }

    /// iOS never shows a dark map under a light UI. An asked UI takes its map along,
    /// an asked dark map darkens its UI, and only a dark UI keeps a light map.
    pub fn couple_night_modes(&mut self, asked: impl Fn(&str) -> bool) {
        let [main_ui, main_map, cluster_ui, cluster_map] = NIGHT_MODE_KEYS;
        couple(
            &mut self.main_ui_night_mode,
            &mut self.main_map_night_mode,
            asked(main_ui),
            asked(main_map),
        );
        couple(
            &mut self.cluster_ui_night_mode,
            &mut self.cluster_map_night_mode,
            asked(cluster_ui),
            asked(cluster_map),
        );
    }

    pub fn settle_night_modes(&mut self, asked: impl Fn(&str) -> bool) {
        if !asked(APPEARANCE_MODE) && NIGHT_MODE_KEYS.iter().any(|k| asked(k)) {
            self.appearance_mode = AppearanceMode::Auto;
        }
        if let Some(night) = self.appearance_mode.night_mode() {
            self.set_night_modes([night; 4]);
        }
        self.couple_night_modes(asked);
    }

    pub fn client_takes_ap_interface(&self) -> bool {
        self.wifi_client_enabled
            && !self.wifi_client_interface.is_empty()
            && self.wifi_client_interface == self.wifi_interface
    }

    pub fn ap_on(&self) -> bool {
        self.wifi_ap_enabled && !self.client_takes_ap_interface()
    }

    pub fn settle_wifi_roles(&mut self, before: &Config, asked: impl Fn(&str) -> bool) {
        if before.client_takes_ap_interface()
            && !self.client_takes_ap_interface()
            && !asked("wifiApEnabled")
        {
            self.wifi_ap_enabled = true;
        }
        if self.client_takes_ap_interface() && self.wifi_ap_enabled {
            let ap_asked = asked("wifiApEnabled") || asked("wifiInterface");
            let client_asked = asked("wifiClientEnabled") || asked("wifiClientInterface");
            if ap_asked && !client_asked {
                self.wifi_client_enabled = false;
            } else {
                self.wifi_ap_enabled = false;
            }
        }
    }
}

fn couple(ui: &mut bool, map: &mut bool, ui_asked: bool, map_asked: bool) {
    if ui_asked && !map_asked {
        *map = *ui;
    } else if *map && !*ui {
        if map_asked && !ui_asked {
            *ui = true;
        } else {
            *map = false;
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        defaults()
    }
}

pub fn defaults() -> Config {
    let off = PerScreen {
        main: false,
        cluster: false,
        aux: false,
    };
    let neutral = PerScreen::all(1.0);
    let main_only = PerScreen {
        main: true,
        cluster: false,
        aux: false,
    };
    let no_bounds = Some(WindowBounds {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    });
    let empty = || Some(String::new());
    Config {
        debug_logging: false,
        wireless_aa_enabled: false,
        wireless_cp_enabled: false,
        airplay_enabled: false,
        wifi_password: String::new(),
        bt_adapter: "hci0".into(),
        wifi_interface: "wlan0".into(),
        wifi_dedicated_interface: false,
        wifi_ap_enabled: true,
        wifi_client_enabled: false,
        wifi_client_interface: String::new(),
        wifi_client_pick: String::new(),
        wifi_client_shared: false,
        ethernet_shared: false,
        wifi_type: WifiBand::Ghz5,
        wifi_channel: 36,
        wifi_channel_width: 40,
        country: "DE".into(),
        bind_shell: false,
        pairing_enabled: true,
        kuksa_uri: String::new(),
        home_address: Address::default(),
        destination_address: Address::default(),
        nav_app: NavApp::AppleMaps,
        nav_app_url: "maps://?daddr={address}".into(),
        kuksa_signals: Default::default(),
        car_play_source_version: "950.7.1".into(),
        car_play_mfi_power_gpio: -1,
        car_play_mfi_files: String::new(),
        car_play_vehicle_climate: false,
        car_play_dock_position: DockPosition::Bottom,
        car_play_cluster_content: ClusterContent::Map,
        car_play_cluster_compass: true,
        car_play_cluster_eta: true,
        car_play_cluster_speed_limit: true,
        cluster_overlays: ClusterOverlays::Livi,
        car_play_theme: String::new(),
        car_play_vehicle_model: String::new(),
        cluster_layout: String::new(),
        cluster_palettes: Default::default(),
        gps_enabled: false,
        gps_device: "/dev/ttyAMA0".into(),
        gps_baud_rate: 38400,
        timezone: String::new(),
        projection_width: 1280,
        projection_height: 720,
        projection_fps: 60,
        projection_dpi: 0,
        projection_view_area_top: 0,
        projection_view_area_bottom: 0,
        projection_view_area_left: 0,
        projection_view_area_right: 0,
        projection_safe_area_top: 0,
        projection_safe_area_bottom: 0,
        projection_safe_area_left: 0,
        projection_safe_area_right: 0,
        projection_safe_area_draw_outside: true,
        cluster_width: 1280,
        cluster_height: 720,
        cluster_fps: 60,
        cluster_dpi: 0,
        cluster_view_area_top: 0,
        cluster_view_area_bottom: 0,
        cluster_view_area_left: 0,
        cluster_view_area_right: 0,
        cluster_safe_area_top: 60,
        cluster_safe_area_bottom: 10,
        cluster_safe_area_left: 300,
        cluster_safe_area_right: 300,
        last_connected_aa_bt_mac: empty(),
        dark_mode: true,
        overlay_messages: true,
        display_brightness: 1.0,
        display_brightness_auto: true,
        car_name: "LIVI".into(),
        oem_name: "LIVI".into(),
        hand: HandDriveType::Lhd,
        car_type: Some(CarType::Gasoline),
        ev_connector_types: Some(Vec::new()),
        ev_max_ac_power_kw: None,
        ev_max_dc_power_kw: None,
        max_speed_kph: 200,
        speed_scale_step: 40,
        max_rpm: 5000,
        redline_rpm: 4500,
        speed_unit: SpeedUnit::Kmh,
        temperature_unit: TemperatureUnit::Celsius,
        sampling_frequency: 1,
        disable_audio_output: false,
        hu_volume: 0.95,
        hu_volume_link_system: true,
        eq_profile: String::new(),
        eq_profiles: Default::default(),
        eq_edit: String::new(),
        eq_filter: String::new(),
        audio_volume: 0.95,
        nav_volume: 0.95,
        voice_assistant_volume: 0.95,
        call_volume: 0.95,
        system_sounds_volume: Some(0.75),
        audio_output_device: empty(),
        audio_output_device_label: empty(),
        audio_input_device: empty(),
        audio_input_device_label: empty(),
        line_in_device: empty(),
        line_in_device_label: empty(),
        line_in: true,
        source_phone: true,
        source_dab: true,
        source_fm: true,
        source_cd: true,
        source_usb: true,
        source_local: true,
        cd_online: true,
        visual_audio_delay_ms: 0,
        dab_gain_auto: true,
        dab_gain_db: 19.7,
        dab_ppm: 0,
        dab_logos_online: true,
        fm_deemphasis_us: 50,
        auto_conn: true,
        auto_switch_on_reverse: true,
        start_page: "/".into(),
        language: "en".into(),
        kiosk: off,
        ui_zoom_percent: 100,
        appearance_mode: AppearanceMode::Night,
        appearance_setting: AppearanceSetting::User,
        main_ui_night_mode: true,
        main_map_night_mode: true,
        cluster_ui_night_mode: true,
        cluster_map_night_mode: true,
        display_mode: PerScreen::default(),
        display_connector: PerScreen::default(),
        display_rotation: PerScreen::default(),
        screen_width_mm: PerScreen::default(),
        screen_height_mm: PerScreen::default(),
        view_area: PerScreen::default(),
        display_gamma: neutral,
        display_contrast: neutral,
        display_color_r: neutral,
        display_color_g: neutral,
        display_color_b: neutral,
        display_profile: PerScreen::default(),
        touch_calibration: Default::default(),
        camera_id: String::new(),
        camera: main_only,
        camera_mirror: false,
        camera_rotation: 0,
        media: main_only,
        dashboard: main_only,
        dashboard_layouts: Default::default(),
        main_screen_bounds: no_bounds,
        cluster_screen_bounds: no_bounds,
        aux_screen_bounds: no_bounds,
        main_screen_width: 1280,
        main_screen_height: 720,
        cluster_screen_active: false,
        cluster_screen_width: 1280,
        cluster_screen_height: 720,
        aux_screen_active: false,
        aux_screen_width: 800,
        aux_screen_height: 480,
        primary_color_dark: empty(),
        primary_color_light: empty(),
        highlight_color_light: empty(),
        highlight_color_dark: empty(),
        background_color_dark: empty(),
        background_color_light: empty(),
        text_color_dark: empty(),
        text_color_light: empty(),
        carplay_icon120: empty(),
        carplay_icon180: empty(),
        carplay_icon256: empty(),
        update_nightly: false,
        dismissed_packages: Vec::new(),
        hidden_settings: Vec::new(),
        bindings: default_bindings(),
    }
}

fn default_bindings() -> KeyBindings {
    let key = |code: &str| code.to_string();
    KeyBindings {
        up: key("ArrowUp"),
        down: key("ArrowDown"),
        left: key("ArrowLeft"),
        right: key("ArrowRight"),
        select_up: key(""),
        select_down: key("Enter"),
        back: key("Backspace"),
        knob_left: key(""),
        knob_right: key(""),
        knob_up: key(""),
        knob_down: key(""),
        home: key("h"),
        navigate_home: key(""),
        navigate_destination: key(""),
        cycle_session: key("s"),
        cluster_layout: key("t"),
        cluster_content: key("z"),
        zoom_in: key("+"),
        zoom_out: key("-"),
        play_pause: key("p"),
        play: key(""),
        pause: key(""),
        next: key("n"),
        prev: key("b"),
        accept_phone: key("a"),
        reject_phone: key("r"),
        phone_key0: key("0"),
        phone_key1: key("1"),
        phone_key2: key("2"),
        phone_key3: key("3"),
        phone_key4: key("4"),
        phone_key5: key("5"),
        phone_key6: key("6"),
        phone_key7: key("7"),
        phone_key8: key("8"),
        phone_key9: key("9"),
        phone_key_star: key(""),
        phone_key_hash: key(""),
        phone_key_hook_switch: key(""),
        voice_assistant: key("v"),
        voice_assistant_release: key(""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coupled(stored: [bool; 4], asked: &[(&str, bool)]) -> [bool; 4] {
        let mut cfg = defaults();
        cfg.set_night_modes(stored);
        let mut modes = stored;
        for (key, night) in asked {
            let at = NIGHT_MODE_KEYS.iter().position(|k| k == key).unwrap();
            modes[at] = *night;
        }
        cfg.set_night_modes(modes);
        cfg.couple_night_modes(|k| asked.iter().any(|(key, _)| *key == k));
        cfg.night_modes()
    }

    #[test]
    fn a_map_is_never_darker_than_its_ui() {
        let dark = [true; 4];
        let light = [false; 4];
        assert_eq!(
            coupled(
                light,
                &[("mainUiNightMode", true), ("clusterUiNightMode", true)]
            ),
            dark,
            "a dark UI darkens its map"
        );
        assert_eq!(
            coupled(dark, &[("mainUiNightMode", false)]),
            [false, false, true, true],
            "a light UI lightens its map"
        );
        assert_eq!(
            coupled(dark, &[("mainMapNightMode", false)]),
            [true, false, true, true],
            "a light map under a dark UI stays"
        );
        assert_eq!(
            coupled(light, &[("clusterMapNightMode", true)]),
            [false, false, true, true],
            "a dark map darkens its UI"
        );
        assert_eq!(
            coupled(
                light,
                &[("mainUiNightMode", true), ("mainMapNightMode", false)]
            ),
            [true, false, false, false],
            "both asked, both kept"
        );
        assert_eq!(
            coupled(
                dark,
                &[("mainUiNightMode", false), ("mainMapNightMode", true)]
            ),
            [false, false, true, true],
            "both asked against iOS, the UI wins"
        );
        assert_eq!(
            coupled([false, true, false, false], &[]),
            light,
            "a stored dark map under a light UI turns light"
        );
    }

    #[test]
    fn the_client_and_the_access_point_take_turns_on_one_interface() {
        let before = defaults();
        let mut cfg = before.clone();
        cfg.wifi_client_interface = "wlan0".into();
        cfg.wifi_client_enabled = true;
        cfg.settle_wifi_roles(&before, |k| k == "wifiClientEnabled");
        assert!(cfg.wifi_client_enabled && !cfg.wifi_ap_enabled);

        let before = cfg.clone();
        cfg.wifi_ap_enabled = true;
        cfg.settle_wifi_roles(&before, |k| k == "wifiApEnabled");
        assert!(cfg.wifi_ap_enabled && !cfg.wifi_client_enabled);

        cfg.wifi_client_enabled = true;
        cfg.wifi_ap_enabled = false;
        let before = cfg.clone();
        cfg.wifi_client_enabled = false;
        cfg.settle_wifi_roles(&before, |k| k == "wifiClientEnabled");
        assert!(cfg.wifi_ap_enabled, "the access point returns");

        let before = cfg.clone();
        cfg.wifi_client_interface = "wlan1".into();
        cfg.wifi_client_enabled = true;
        cfg.settle_wifi_roles(&before, |k| k == "wifiClientEnabled");
        assert!(
            cfg.wifi_ap_enabled && cfg.wifi_client_enabled,
            "two radios run both"
        );
    }

    #[test]
    fn day_and_night_fix_the_night_modes_until_a_night_mode_arrives() {
        let mut cfg = defaults();
        assert_eq!(cfg.appearance_mode, AppearanceMode::Night);
        cfg.appearance_mode = AppearanceMode::Day;
        cfg.settle_night_modes(|k| k == APPEARANCE_MODE);
        assert_eq!(cfg.night_modes(), [false; 4]);

        cfg.main_ui_night_mode = true;
        cfg.settle_night_modes(|k| k == "mainUiNightMode");
        assert_eq!(cfg.appearance_mode, AppearanceMode::Auto);
        assert_eq!(cfg.night_modes(), [true, true, false, false]);

        cfg.appearance_mode = AppearanceMode::Auto;
        cfg.settle_night_modes(|k| k == APPEARANCE_MODE);
        assert_eq!(
            cfg.night_modes(),
            [true, true, false, false],
            "Auto keeps what the API set"
        );

        cfg.appearance_mode = AppearanceMode::Night;
        cfg.main_map_night_mode = false;
        cfg.settle_night_modes(|k| k == APPEARANCE_MODE || k == "mainMapNightMode");
        assert_eq!(cfg.appearance_mode, AppearanceMode::Night, "the mode wins");
        assert_eq!(cfg.night_modes(), [true; 4]);
    }

    #[test]
    fn names_from_the_api_match_in_any_case() {
        assert_eq!(
            CarType::from_name(" hybriddiesel "),
            Some(CarType::HybridDiesel)
        );
        assert_eq!(CarType::from_name("LPG"), Some(CarType::Lpg));
        assert_eq!(CarType::from_name("Unknown"), None);
        assert_eq!(
            EvConnectorType::from_name("combo2"),
            Some(EvConnectorType::Combo2)
        );
        assert_eq!(EvConnectorType::from_name("Type 2"), None);
    }
}
