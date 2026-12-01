// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_base::eq::{log_freqs, response};
use livi_core_proto::config::{EqFilter, EqKind, EqProfile};
use livi_core_proto::message::Action;
use serde_json::{Map, Value, json};

use crate::i18n::Strings;
use crate::icons::settings_icon;
use crate::interaction::Confirm;
use crate::settings::view::{Badge, Change, Local, Point, Row, RowKind, unsigned_zero};

pub const NAME: &str = "eqEdit";
const ACTIVE: &str = "eqProfile";
const EDITOR: &[&str] = &["audio", "eq", "edit"];
const FILTER: &[&str] = &["audio", "eq", "edit", "filters", "filter"];

const RATE: f64 = 48_000.0;
const LOWEST_HZ: f64 = 20.0;
const HIGHEST_HZ: f64 = 20_000.0;
const TOP_DB: f64 = 12.0;
const BOTTOM_DB: f64 = -24.0;
const POINTS: usize = 240;
const NUMBER_TINT: [u8; 3] = [0x00, 0x85, 0x85];
pub const WIDTH: f64 = 1000.0;
pub const HEIGHT: f64 = 360.0;

fn names(state: &Value) -> Vec<String> {
    state["config"]["eqProfiles"]
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

fn edited_profile(state: &Value) -> Option<(String, EqProfile)> {
    let cfg = &state["config"];
    let name = cfg[NAME].as_str().filter(|n| !n.is_empty())?;
    let profile = serde_json::from_value(cfg["eqProfiles"][name].clone()).ok()?;
    Some((name.to_string(), profile))
}

fn button(label: String, text: String, change: Value, local: Local) -> Row {
    Row {
        kind: RowKind::Button,
        label,
        button: text,
        outlined: true,
        enabled: true,
        change: Some(Change::Config(change)),
        local: Some(local),
        ..Row::default()
    }
}

pub fn profiles(state: &Value, t: &Strings) -> Vec<Row> {
    let names = names(state);
    let on = state["config"][ACTIVE].as_str().unwrap_or("");
    let fresh = (1..)
        .map(|n| format!("EQ {n}"))
        .find(|n| !names.contains(n))
        .unwrap_or_default();
    let mut rows = vec![button(
        t.t("settings.eqNew", "New EQ"),
        t.t("settings.add", "Add"),
        json!({ "eqProfiles": { &fresh: EqProfile::default() }, NAME: fresh }),
        Local::Open(EDITOR),
    )];
    rows.extend(names.iter().map(|name| Row {
        kind: RowKind::Pick,
        label: name.clone(),
        icon: settings_icon("eqProfile"),
        value: if name == on {
            t.t("settings.eqActive", "Active")
        } else {
            String::new()
        },
        enabled: true,
        change: Some(Change::Config(json!({ NAME: name }))),
        local: Some(Local::Open(EDITOR)),
        ..Row::default()
    }));
    rows
}

fn y(db: f64) -> f64 {
    ((TOP_DB - db) / (TOP_DB - BOTTOM_DB) * HEIGHT).clamp(0.0, HEIGHT)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dots {
    Off,
    All,
    Picked,
}

fn ys(profile: &EqProfile) -> Vec<f64> {
    response(
        &profile.dsp(),
        RATE,
        &log_freqs(LOWEST_HZ, HIGHEST_HZ, POINTS),
    )
    .into_iter()
    .map(y)
    .collect()
}

pub fn curve_path(profile: &EqProfile) -> String {
    let last = (POINTS - 1) as f64;
    ys(profile)
        .iter()
        .enumerate()
        .map(|(i, y)| {
            let x = WIDTH * i as f64 / last;
            format!("{} {x:.1} {y:.1}", if i == 0 { 'M' } else { 'L' })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn on_line(ys: &[f64], freq: f64) -> (f64, f64) {
    let freq = freq.clamp(LOWEST_HZ, HIGHEST_HZ);
    let at = (freq / LOWEST_HZ).ln() / (HIGHEST_HZ / LOWEST_HZ).ln();
    let i = at * (ys.len() - 1) as f64;
    let lo = (i.floor() as usize).min(ys.len() - 1);
    let hi = (lo + 1).min(ys.len() - 1);
    let y = ys[lo] + (ys[hi] - ys[lo]) * (i - lo as f64);
    (at, y / HEIGHT)
}

pub fn curve(state: &Value, dots: Dots) -> Vec<Row> {
    edited_profile(state)
        .map(|(_, p)| {
            let ys = ys(&p);
            let picked = state["config"]["eqFilter"].as_str();
            let points = if dots == Dots::Off {
                Vec::new()
            } else {
                ordered(&p)
                    .into_iter()
                    .enumerate()
                    .map(|(n, (id, f))| {
                        let (x, y) = on_line(&ys, f.freq);
                        Point {
                            x: x as f32,
                            y: y as f32,
                            label: (n + 1).to_string(),
                            on: f.on,
                            picked: dots == Dots::Picked && picked == Some(id.as_str()),
                        }
                    })
                    .collect()
            };
            Row {
                kind: RowKind::Curve,
                value: curve_path(&p),
                points,
                enabled: true,
                ..Row::default()
            }
        })
        .into_iter()
        .collect()
}

pub fn profile(state: &Value, t: &Strings) -> Vec<Row> {
    let Some((name, _)) = edited_profile(state) else {
        return Vec::new();
    };
    let mut gone = json!({ "eqProfiles": { &name: null }, NAME: "" });
    if state["config"][ACTIVE] == name.as_str() {
        gone[ACTIVE] = json!("");
    }
    let label = t.t("settings.eqDelete", "Delete EQ");
    vec![Row {
        kind: RowKind::Button,
        label: label.clone(),
        button: t.t("settings.remove", "Remove"),
        outlined: true,
        enabled: true,
        local: Some(Local::Confirm(Confirm {
            title: label,
            message: t.with(
                "settings.eqDeleteConfirm",
                "Do you really want to delete “{{name}}”?",
                &[("name", &name)],
            ),
            yes: t.t("settings.remove", "Remove"),
            action: Action::SetConfig { patch: gone },
            then_open: "audio/eq",
        })),
        ..Row::default()
    }]
}

pub fn rename(state: &Value, text: &str) -> Option<Change> {
    let new = text.trim();
    let (old, profile) = edited_profile(state)?;
    (!new.is_empty() && !new.contains('.') && new != old && !names(state).iter().any(|n| n == new))
        .then(|| {
            let mut patch = json!({
                "eqProfiles": { &old: null, new: profile },
                NAME: new,
            });
            if state["config"][ACTIVE] == old.as_str() {
                patch[ACTIVE] = json!(new);
            }
            Change::Config(patch)
        })
}

fn hz(freq: f64) -> String {
    if freq >= 1000.0 {
        let k = format!("{:.1}", freq / 1000.0);
        format!("{} kHz", k.trim_end_matches(".0"))
    } else {
        format!("{freq:.0} Hz")
    }
}

fn kind(t: &Strings, k: EqKind) -> String {
    match k {
        EqKind::Bell => t.t("settings.eqBell", "Bell"),
        EqKind::LowShelf => t.t("settings.eqLowShelf", "Low Shelf"),
        EqKind::HighShelf => t.t("settings.eqHighShelf", "High Shelf"),
        EqKind::Notch => t.t("settings.eqNotch", "Notch"),
    }
}

fn ordered(p: &EqProfile) -> Vec<(&String, &EqFilter)> {
    let mut filters: Vec<_> = p.filters.iter().collect();
    filters.sort_by(|a, b| a.1.freq.total_cmp(&b.1.freq).then(a.0.cmp(b.0)));
    filters
}

pub fn filters(state: &Value, t: &Strings) -> Vec<Row> {
    let Some((name, p)) = edited_profile(state) else {
        return Vec::new();
    };
    let next = p
        .filters
        .keys()
        .filter_map(|k| k.parse::<u32>().ok())
        .max()
        .map_or(1, |n| n + 1)
        .to_string();
    let mut rows: Vec<Row> = ordered(&p)
        .into_iter()
        .enumerate()
        .map(|(n, (id, f))| Row {
            kind: RowKind::Pick,
            badge: Some(Badge {
                initials: (n + 1).to_string(),
                color: NUMBER_TINT,
                logo: None,
            }),
            label: format!("{} · {}", hz(f.freq), kind(t, f.kind)),
            value: match f.kind {
                EqKind::Notch => format!("Q {:.2}", f.q),
                EqKind::LowShelf | EqKind::HighShelf if f.slope_db <= 6 => {
                    format!("{:+.2} dB · 6 dB/oct", unsigned_zero(f.gain_db))
                }
                _ => format!("{:+.2} dB · Q {:.2}", unsigned_zero(f.gain_db), f.q),
            },
            dimmed: !f.on,
            enabled: true,
            change: Some(Change::Config(json!({ "eqFilter": id }))),
            local: Some(Local::Open(FILTER)),
            ..Row::default()
        })
        .collect();
    rows.push(button(
        t.t("settings.eqNewFilter", "New Filter"),
        t.t("settings.add", "Add"),
        json!({
            "eqProfiles": { name: { "filters": { &next: EqFilter::default() } } },
            "eqFilter": next,
        }),
        Local::Open(FILTER),
    ));
    rows
}

pub fn filter(state: &Value, t: &Strings) -> Vec<Row> {
    let Some((name, p)) = edited_profile(state) else {
        return Vec::new();
    };
    let Some(id) = state["config"]["eqFilter"]
        .as_str()
        .filter(|id| p.filters.contains_key(*id))
    else {
        return Vec::new();
    };
    let mut gone = Map::new();
    gone.insert(id.to_string(), Value::Null);
    vec![button(
        t.t("settings.eqDeleteFilter", "Delete Filter"),
        t.t("settings.remove", "Remove"),
        json!({ "eqProfiles": { name: { "filters": gone } } }),
        Local::Back,
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(cfg: Value) -> Value {
        json!({ "config": cfg })
    }

    #[test]
    fn a_new_eq_gets_a_free_name_and_opens_without_playing() {
        let s = state(json!({ "eqProfiles": { "EQ 1": {} }, ACTIVE: "EQ 1" }));
        let rows = profiles(&s, &Strings::default());
        let Some(Change::Config(patch)) = &rows[0].change else {
            panic!("the add row changes the config");
        };
        assert_eq!(patch[NAME], "EQ 2");
        assert_eq!(patch[ACTIVE], Value::Null);
        assert!(patch["eqProfiles"]["EQ 2"]["highPass"].is_object());
        assert_eq!(rows[0].local, Some(Local::Open(EDITOR)));
        assert_eq!(rows[1].label, "EQ 1");
        assert_eq!(rows[1].icon, Some("EqualizerOutlined"));
        assert_eq!(rows[1].value, "Active");
        assert_eq!(
            rows[1].change,
            Some(Change::Config(json!({ NAME: "EQ 1" })))
        );
    }

    #[test]
    fn deleting_an_eq_asks_first() {
        let s = state(json!({ "eqProfiles": { "Car": {} }, NAME: "Car", ACTIVE: "Car" }));
        let rows = profile(&s, &Strings::default());
        assert_eq!(rows[0].change, None);
        let Some(Local::Confirm(ask)) = &rows[0].local else {
            panic!("delete asks first");
        };
        assert!(ask.message.contains("Car"));
        assert_eq!(
            ask.action,
            Action::SetConfig {
                patch: json!({ "eqProfiles": { "Car": null }, NAME: "", ACTIVE: "" })
            }
        );
    }

    #[test]
    fn renaming_moves_the_profile() {
        let s = state(json!({
            "eqProfiles": { "EQ 1": { "gainDb": -2 }, "Car": {} },
            NAME: "EQ 1",
        }));
        assert_eq!(rename(&s, "Car"), None);
        assert_eq!(rename(&s, "  "), None);
        assert_eq!(rename(&s, "a.b"), None);
        let Some(Change::Config(patch)) = rename(&s, "Bass") else {
            panic!("a free name renames");
        };
        assert_eq!(patch["eqProfiles"]["EQ 1"], Value::Null);
        assert_eq!(patch["eqProfiles"]["Bass"]["gainDb"], -2.0);
        assert_eq!(patch[NAME], "Bass");
        assert_eq!(patch[ACTIVE], Value::Null);
        let playing = state(json!({ "eqProfiles": { "EQ 1": {} }, NAME: "EQ 1", ACTIVE: "EQ 1" }));
        let Some(Change::Config(patch)) = rename(&playing, "Bass") else {
            panic!("a free name renames");
        };
        assert_eq!(patch[ACTIVE], "Bass");
    }

    #[test]
    fn filters_list_by_frequency_and_add_the_next_id() {
        let s = state(json!({
            "eqProfiles": { "Car": { "filters": {
                "1": { "freq": 5616, "gainDb": -3.5, "q": 2 },
                "7": { "kind": "lowShelf", "freq": 51, "gainDb": -8, "q": 1.18 },
                "9": { "kind": "highShelf", "freq": 8000, "gainDb": 2, "slopeDb": 6 },
            } } },
            NAME: "Car",
        }));
        let rows = filters(&s, &Strings::default());
        assert_eq!(rows[0].label, "51 Hz · Low Shelf");
        assert_eq!(
            rows[0].badge.as_ref().map(|b| b.initials.as_str()),
            Some("1")
        );
        assert_eq!(rows[0].value, "-8.00 dB · Q 1.18");
        assert_eq!(rows[1].label, "5.6 kHz · Bell");
        assert_eq!(rows[2].value, "+2.00 dB · 6 dB/oct");
        let Some(Change::Config(patch)) = &rows[3].change else {
            panic!("the add row changes the config");
        };
        assert_eq!(patch["eqFilter"], "10");
        assert!(patch["eqProfiles"]["Car"]["filters"]["10"].is_object());
    }

    #[test]
    fn the_filters_sit_numbered_on_the_curve() {
        let s = state(json!({
            "eqProfiles": { "Car": { "filters": { "3": { "freq": 1000, "gainDb": 6, "q": 1 } } } },
            NAME: "Car",
            "eqFilter": "3",
        }));
        assert!(curve(&s, Dots::Off)[0].points.is_empty());
        let all = &curve(&s, Dots::All)[0].points;
        assert_eq!((all[0].label.as_str(), all[0].picked), ("1", false));
        let dot = &curve(&s, Dots::Picked)[0].points[0];
        assert!(dot.picked);
        assert!((dot.x - 0.5663).abs() < 1e-3);
        assert!((dot.y - 60.0 / 360.0).abs() < 1e-3);
    }

    #[test]
    fn a_flat_curve_sits_on_the_zero_line() {
        let path = curve_path(&EqProfile::default());
        let zero = format!("{:.1}", TOP_DB / (TOP_DB - BOTTOM_DB) * HEIGHT);
        assert!(path.starts_with(&format!("M 0.0 {zero}")));
        assert!(path.ends_with(&format!("L 1000.0 {zero}")));
    }
}
