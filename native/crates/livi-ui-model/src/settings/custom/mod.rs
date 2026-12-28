// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

mod api;
mod bindings;
pub mod bluetooth;
mod car;
pub mod clock;
mod color_profile;
mod devices;
pub mod eq;
pub mod files;
mod gps;
pub mod icon;
mod mfi;
mod radio;
mod system;
pub mod touch;
pub mod wifi;

use livi_core_proto::message::Action;
use serde_json::Value;

use crate::i18n::Strings;
use crate::icons::settings_icon;
use crate::settings::node::CustomPage;
use crate::settings::view::{Facts, Row, RowKind};

pub use bindings::{binding_row, key_label, set_binding};
pub use devices::devices;

pub(crate) const FAVORITE_TINT: [u8; 3] = [0xff, 0xa7, 0x26];
pub(crate) const DASH: &str = "—";

#[derive(Debug, Clone, PartialEq)]
pub enum Watch {
    LinkSpeed,
    Clock,
    Act(Action),
}

pub fn rows(page: CustomPage, state: &Value, t: &Strings, facts: &Facts) -> Option<Vec<Row>> {
    Some(match page {
        CustomPage::DabReceiver => radio::receiver(&radio::dab(state), t),
        CustomPage::DabStations => radio::stations(&radio::dab(state), t),
        CustomPage::FmReceiver => radio::fm_receiver(&radio::fm(state), t),
        CustomPage::FmStations => radio::fm_stations(&radio::fm(state), t),
        CustomPage::ApiToken => api::rows(state, t),
        CustomPage::About => system::about(t, facts),
        CustomPage::AudioInfo => system::audio(state, t),
        CustomPage::BtDevices => bluetooth::devices(state, t),
        CustomPage::SoftwareUpdate => system::update(state, t, facts),
        CustomPage::Restart | CustomPage::PowerOff => Vec::new(),
        CustomPage::WifiLinkInfo => system::link_speed(state, t),
        CustomPage::WifiApPeers => wifi::peers(state, t),
        CustomPage::WifiClientInfo => wifi::client_info(state, t),
        CustomPage::WifiNetworks => wifi::networks(state, t),
        CustomPage::Ethernet => wifi::ethernet(state, t),
        CustomPage::CarReadings => car::readings(state, t),
        CustomPage::CarService => car::service(state, t),
        CustomPage::DashboardLayouts => car::layouts(state, t),
        CustomPage::GpsInfo => gps::data(state, t),
        CustomPage::GpsHwInfo => gps::hardware(state, t),
        CustomPage::IconUploader => icon::rows(state, t),
        CustomPage::MfiCertificate => mfi::rows(state, t),
        CustomPage::ColorProfile(screen) => color_profile::rows(screen, state, t),
        CustomPage::Touch(screen) => touch::rows(screen, state, t),
        CustomPage::EqCurve => eq::curve(state, eq::Dots::Off),
        CustomPage::EqFilterCurve => eq::curve(state, eq::Dots::Picked),
        CustomPage::EqFiltersCurve => eq::curve(state, eq::Dots::All),
        CustomPage::EqFilter => eq::filter(state, t),
        CustomPage::EqFilters => eq::filters(state, t),
        CustomPage::EqProfile => eq::profile(state, t),
        CustomPage::EqProfiles => eq::profiles(state, t),
        _ => return None,
    })
}

pub fn watch(page: CustomPage) -> Option<Watch> {
    match page {
        CustomPage::WifiLinkInfo
        | CustomPage::WifiApPeers
        | CustomPage::BtDevices
        | CustomPage::WifiClientInfo
        | CustomPage::Ethernet => Some(Watch::LinkSpeed),
        CustomPage::SoftwareUpdate => Some(Watch::Act(Action::CheckUpdate)),
        CustomPage::Restart => Some(Watch::Act(Action::Restart)),
        CustomPage::PowerOff => Some(Watch::Act(Action::Quit)),
        _ => None,
    }
}

pub(crate) fn info(label: String, icon: Option<&'static str>, value: String) -> Row {
    Row {
        kind: RowKind::Info,
        label,
        icon: icon.and_then(settings_icon),
        value,
        enabled: true,
        ..Row::default()
    }
}

pub(crate) fn mono(label: String, value: String) -> Row {
    Row {
        mono: true,
        ..info(label, None, value)
    }
}
