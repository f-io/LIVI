// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::config::{Config, defaults};
use livi_core_proto::helper::{LINK, kernel_bluetooth};
use livi_i18n::Strings;
use serde_json::Value;

use crate::settings::node::{Condition, OptionSource, Radio, Screen, UnitSource};
use crate::settings::value::{at, get};
use crate::shell::{TABS, Tab};
use crate::sources::{KINDS, Kind, PICKER, Source};

pub const KM_PER_MILE: f64 = 1.609344;
const SPEED_MAX_SECTIONS: f64 = 15.0;
const DEFAULT_SPEED_SCALE_STEP: f64 = 40.0;
pub const DONGLE_LINK: &str = LINK;

#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub label: String,
    pub value: Value,
    pub offline: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Unit {
    pub factor: f64,
    pub suffix: &'static str,
    pub step: Option<f64>,
    pub max: Option<f64>,
}

pub fn holds(when: Condition, state: &Value) -> bool {
    let system = &state["system"];
    match when {
        Condition::Matches(all) => {
            let config = &state["config"];
            all.iter().all(|(path, any)| {
                let now = match get(config, &at(path, config)) {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Null => String::new(),
                    _ => return false,
                };
                any.contains(&now.as_str())
            })
        }
        Condition::NotLinux => cfg!(not(target_os = "linux")),
        Condition::HasShell => cfg!(not(any(target_os = "android", target_os = "ios"))),
        Condition::Never => true,
        Condition::DisplaysSettable => system["displaysSettable"].as_bool() == Some(true),
        Condition::DisplaysNotSettable => system["displaysSettable"].as_bool() != Some(true),
        Condition::NoColorProfiles => system["colorProfiles"].as_bool() != Some(true),
        Condition::MfiOnBoard => system["mfiOnBoard"].as_bool() == Some(true),
        Condition::NoHostBluetooth => {
            !kernel_bluetooth(state["config"]["btAdapter"].as_str().unwrap_or_default())
        }
    }
}

pub fn unit(source: UnitSource, config: &Value) -> Unit {
    match source {
        UnitSource::Speed => {
            let step = config["speedScaleStep"]
                .as_f64()
                .unwrap_or(DEFAULT_SPEED_SCALE_STEP);
            let mph = config["speedUnit"].as_str() == Some("mph");
            Unit {
                factor: if mph { 1.0 / KM_PER_MILE } else { 1.0 },
                suffix: if mph { "mph" } else { "km/h" },
                step: Some(step),
                max: Some(SPEED_MAX_SECTIONS * step),
            }
        }
    }
}

fn screen_key(screen: Screen) -> &'static str {
    match screen {
        Screen::Main => "main",
        Screen::Cluster => "cluster",
        Screen::Aux => "aux",
    }
}

pub(crate) fn display_for(state: &Value, screen: Screen) -> Option<&Value> {
    let displays = state["system"]["displays"].as_array()?;
    let key = screen_key(screen);
    let chosen = state["config"]["displayConnector"][key]
        .as_str()
        .unwrap_or("");
    displays
        .iter()
        .find(|d| {
            if chosen.is_empty() {
                d["screen"].as_str() == Some(key)
            } else {
                d["connector"].as_str() == Some(chosen)
            }
        })
        .or_else(|| (screen == Screen::Main && chosen.is_empty()).then(|| displays.first())?)
}

fn plain(label: impl Into<String>, value: Value) -> Offer {
    Offer {
        label: label.into(),
        value,
        offline: false,
    }
}

fn adapter(name: &str, model: Option<&str>) -> Offer {
    let label = match (name, model) {
        (DONGLE_LINK, _) => "LIVI Link".to_string(),
        (_, Some(m)) => format!("{name} ({m})"),
        (_, None) => name.to_string(),
    };
    plain(label, Value::from(name))
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub fn offers(source: OptionSource, state: &Value, t: &Strings) -> Vec<Offer> {
    let system = &state["system"];
    match source {
        OptionSource::EqProfiles => state["config"]["eqProfiles"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, _)| Offer {
                label: name.clone(),
                value: Value::from(name.as_str()),
                offline: false,
            })
            .collect(),
        OptionSource::EqSlopes(shape) => {
            let config = &state["config"];
            let step = match get(config, &at(shape, config)).as_str() {
                Some("linkwitzRiley") => 12,
                _ => 6,
            };
            (step..=48)
                .step_by(step)
                .map(|db| Offer {
                    label: format!("{db} dB/oct"),
                    value: Value::from(db),
                    offline: false,
                })
                .collect()
        }
        OptionSource::AudioSinks | OptionSource::AudioSources => {
            let key = if source == OptionSource::AudioSinks {
                "audioSinks"
            } else {
                "audioSources"
            };
            system[key]
                .as_array()
                .into_iter()
                .flatten()
                .map(|d| Offer {
                    label: d["name"].as_str().unwrap_or("").to_string(),
                    value: d["id"].clone(),
                    offline: d["offline"].as_bool().unwrap_or(false),
                })
                .collect()
        }
        OptionSource::Connectors => system["displays"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| {
                let connector = d["connector"].as_str().unwrap_or("");
                let panel = d["panel"].as_str().unwrap_or("");
                let label = if panel.is_empty() {
                    connector.to_string()
                } else {
                    format!("{connector} · {panel}")
                };
                plain(label, Value::from(connector))
            })
            .collect(),
        OptionSource::DisplayModes(screen) => display_for(state, screen)
            .map(|d| strings(&d["modes"]))
            .unwrap_or_default()
            .into_iter()
            .map(|m| plain(m.clone(), Value::from(m)))
            .collect(),
        OptionSource::WifiBands => {
            let mut bands = strings(&system["wifiBands"]);
            if bands.is_empty() {
                bands = vec!["2.4ghz".into(), "5ghz".into()];
            }
            bands
                .into_iter()
                .map(|b| {
                    let label = match b.as_str() {
                        "2.4ghz" => "2.4 GHz",
                        "5ghz" => "5 GHz",
                        "6ghz" => "6 GHz",
                        other => other,
                    }
                    .to_string();
                    plain(label, Value::from(b))
                })
                .collect()
        }
        OptionSource::WifiChannels => system["wifiChannels"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| plain(c.to_string(), c.clone()))
            .collect(),
        OptionSource::WifiCountries => strings(&system["wifiCountries"])
            .into_iter()
            .map(|c| plain(c.clone(), Value::from(c)))
            .collect(),
        OptionSource::WifiInterfaces
        | OptionSource::WifiClientInterfaces
        | OptionSource::BtAdapters => {
            let (list, chosen) = match source {
                OptionSource::WifiInterfaces => ("wifiInterfaces", "wifiInterface"),
                OptionSource::WifiClientInterfaces => ("wifiInterfaces", "wifiClientInterface"),
                _ => ("btAdapters", "btAdapter"),
            };
            let mut present = strings(&system[list]);
            if source == OptionSource::WifiClientInterfaces {
                present.retain(|i| i != DONGLE_LINK);
            }
            let mut out: Vec<Offer> = present
                .iter()
                .map(|i| adapter(i, system["interfaceModels"][i.as_str()].as_str()))
                .collect();
            if let Some(chosen) = state["config"][chosen].as_str()
                && !chosen.is_empty()
                && !present.iter().any(|i| i == chosen)
            {
                out.push(Offer {
                    offline: true,
                    ..adapter(chosen, None)
                });
            }
            out
        }
        OptionSource::Cameras => state["cameras"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                plain(
                    c["name"].as_str().unwrap_or("").to_string(),
                    c["id"].clone(),
                )
            })
            .collect(),
        OptionSource::DabGains => state["dab"]["gainsDb"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| g.as_f64())
            .map(|db| plain(format!("{db:.1} dB"), Value::from(db)))
            .collect(),
        OptionSource::StartPages => start_pages(state, t),
    }
}

fn start_pages(state: &Value, t: &Strings) -> Vec<Offer> {
    let config =
        serde_json::from_value::<Config>(state["config"].clone()).unwrap_or_else(|_| defaults());
    let mut out = Vec::new();
    let mut add = |label: String, path: String, shown: bool| {
        if shown || path == config.start_page {
            out.push(Offer {
                label,
                value: Value::from(path),
                offline: !shown,
            });
        }
    };
    for tab in TABS {
        let (key, text) = match tab {
            Tab::Projection => ("settings.startPageHome", "Home"),
            Tab::Media => ("settings.startPageMedia", "Media"),
            Tab::Dashboard => ("settings.startPageDashboard", "Dashboard"),
            Tab::Camera => ("settings.startPageCamera", "Camera"),
            Tab::Settings => ("settings.startPageSettings", "Settings"),
        };
        let name = t.t(key, text);
        let shown = tab.shown(&config, livi_core_proto::state::Screen::Main);
        add(name.clone(), tab.path().to_string(), shown);
        if tab == Tab::Media {
            let below = |source: &str| format!("{name} \u{b7} {source}");
            add(
                below(&t.t("settings.mediaSources", "Sources")),
                PICKER.to_string(),
                shown,
            );
            for kind in KINDS {
                let on = shown && kind.enabled(&config);
                if kind == Kind::Usb {
                    for (stick, present) in sticks(state, &config.start_page) {
                        let path = Source {
                            name: stick.clone(),
                            ..Source::of(kind)
                        }
                        .path();
                        add(below(&stick), path, on && present);
                    }
                } else {
                    let (key, text) = kind.name();
                    add(below(&t.t(key, text)), Source::of(kind).path(), on);
                }
            }
        }
    }
    out
}

fn sticks(state: &Value, chosen: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = state["library"]["volumes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["kind"] == "removable")
        .filter_map(|v| v["name"].as_str())
        .map(|name| (name.to_string(), true))
        .collect();
    if let Some(name) = chosen.strip_prefix("/media/usb/")
        && !out.iter().any(|(n, _)| n == name)
    {
        out.push((name.to_string(), false));
    }
    out
}

pub fn radio_key(radio: Radio) -> &'static str {
    match radio {
        Radio::Wifi => "wifi",
        Radio::Bt => "bt",
    }
}

pub fn is_dongle(value: &Value) -> bool {
    value.as_str() == Some(DONGLE_LINK)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn display_modes_follow_the_chosen_connector() {
        let state = json!({
            "config": { "displayConnector": { "main": "HDMI-A-2" } },
            "system": { "displays": [
                { "connector": "HDMI-A-1", "screen": "main", "modes": ["800x480@60"] },
                { "connector": "HDMI-A-2", "screen": null, "modes": ["1920x1080@60"] }
            ] }
        });
        let modes = offers(
            OptionSource::DisplayModes(Screen::Main),
            &state,
            &Strings::new("en"),
        );
        assert_eq!(modes.len(), 1);
        assert_eq!(modes[0].label, "1920x1080@60");
    }

    #[test]
    fn the_dongle_reads_as_livi_link() {
        let state = json!({ "system": { "wifiInterfaces": ["wlan0", "livi-link"], "dongle": { "wifi": false }, "interfaceModels": { "wlan0": "MT7925" } } });
        let list = offers(OptionSource::WifiInterfaces, &state, &Strings::new("en"));
        assert_eq!(list[0].label, "wlan0 (MT7925)");
        assert_eq!(list[1].label, "LIVI Link");
        assert!(!list[1].offline);
    }

    #[test]
    fn a_chosen_adapter_that_is_gone_stays_listed_offline() {
        let state =
            json!({ "config": { "btAdapter": "livi-link" }, "system": { "btAdapters": ["hci0"] } });
        let list = offers(OptionSource::BtAdapters, &state, &Strings::new("en"));
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].label, "LIVI Link");
        assert!(list[1].offline);
        let state =
            json!({ "config": { "btAdapter": "hci0" }, "system": { "btAdapters": ["hci0"] } });
        assert_eq!(
            offers(OptionSource::BtAdapters, &state, &Strings::new("en")).len(),
            1
        );
    }

    #[test]
    fn speed_scale_switches_with_the_unit() {
        let u = unit(
            UnitSource::Speed,
            &json!({ "speedUnit": "mph", "speedScaleStep": 20 }),
        );
        assert_eq!(u.suffix, "mph");
        assert_eq!(u.max, Some(300.0));
    }

    #[test]
    fn the_start_pages_follow_the_nav_and_the_sources() {
        let mut config = defaults();
        config.media.main = true;
        config.dashboard.main = false;
        config.source_fm = false;
        config.start_page = "/media/usb/OLD".into();
        let state = json!({
            "config": config,
            "library": { "volumes": [
                { "kind": "removable", "name": "STICK", "path": "/v/STICK" }
            ] }
        });
        let list = offers(OptionSource::StartPages, &state, &Strings::new("en"));
        let paths: Vec<_> = list
            .iter()
            .map(|o| (o.value.as_str().unwrap(), o.offline))
            .collect();
        assert_eq!(
            paths,
            [
                ("/", false),
                ("/media", false),
                ("/media/sources", false),
                ("/media/phone", false),
                ("/media/dabplus", false),
                ("/media/cd", false),
                ("/media/usb/STICK", false),
                ("/media/usb/OLD", true),
                ("/media/local", false),
                ("/settings", false),
            ]
        );
        assert_eq!(list[5].label, "Media \u{b7} CD");
    }
}
