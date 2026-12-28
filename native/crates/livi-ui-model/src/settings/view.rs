// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::message::Action;
use livi_core_proto::picture::Picture;
use serde_json::Value;

use crate::i18n::Strings;
use crate::icons::settings_icon;
use crate::settings::calibration;
use crate::settings::custom::{self, rows as custom_rows};
use crate::settings::mask;
use crate::settings::node::{
    Choice, CustomPage, Kind, Label, Node, OnPick, OptionSource, OptionValue, Radio,
    Screen as Display, Shown,
};
use crate::settings::sources::{Offer, display_for, is_dongle, offers, unit};
use crate::settings::value::{as_f64, at, get, patch, same};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RowKind {
    Route,
    #[default]
    Value,
    Switch,
    Slider,
    KeyBinding,
    Custom,
    Devices,
    Info,
    Button,
    Progress,
    Item,
    Device,
    Picture,
    Pick,
    Curve,
    Gauge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Health {
    #[default]
    Good,
    Low,
    Critical,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Badge {
    pub initials: String,
    pub color: [u8; 3],
    pub logo: Option<Picture>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub icon: &'static str,
    pub label: String,
    pub on: bool,
    pub tint: Option<[u8; 3]>,
    pub enabled: bool,
    pub action: Action,
    pub switch: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Row {
    pub kind: RowKind,
    pub node: usize,
    pub label: String,
    pub icon: Option<&'static str>,
    pub value: String,
    pub checked: bool,
    pub level: f32,
    pub health: Health,
    pub enabled: bool,
    pub swatch: Option<String>,
    pub custom: Option<CustomPage>,
    pub button: String,
    pub outlined: bool,
    pub action: Option<Action>,
    pub badge: Option<Badge>,
    pub dimmed: bool,
    pub tools: Vec<Tool>,
    pub change: Option<Change>,
    pub local: Option<Local>,
    pub mono: bool,
    pub alert: bool,
    pub device: Option<Device>,
    pub binding: Option<&'static str>,
    pub points: Vec<Point>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
    pub label: String,
    pub on: bool,
    pub picked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Active,
    Available,
    Offline,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub protocol_icon: &'static str,
    pub transport_icon: Option<&'static str>,
    pub battery: Option<(u8, bool)>,
    pub signal: Option<u8>,
    pub presence: Presence,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Local {
    ToProjection,
    Back,
    Confirm(crate::interaction::Confirm),
    Open(&'static [&'static str]),
    Browse(crate::settings::custom::files::Wanted),
    PickEntry(usize),
    CalibrateTouch(usize),
    Copy(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Facts {
    pub name: String,
    pub homepage: String,
    pub source: String,
    pub copyright: String,
    pub license: String,
    pub version: String,
    pub sha: String,
    pub run: String,
}

impl Row {
    pub fn focusable(&self) -> bool {
        match self.kind {
            RowKind::Progress | RowKind::Curve => false,
            RowKind::Item => self.tools.is_empty(),
            _ => true,
        }
    }

    pub fn stops(&self) -> usize {
        usize::from(self.focusable()) + self.tools.len()
    }
}

pub fn row_step(stops: &[(i32, bool)], at: usize, by: i32) -> Option<usize> {
    let row = stops.get(at)?.0;
    let start = |row: i32| stops.iter().position(|s| s.0 == row);
    let column = at - start(row)?;
    let beyond = |r: i32| if by < 0 { r < row } else { r > row };
    let usable = || {
        (0..stops.len())
            .filter(|&i| stops[i].1)
            .map(|i| (stops[i].0, i))
            .filter(|&(r, _)| beyond(r))
    };
    let next = usable().map(|(r, _)| r).min_by_key(|r| r.abs_diff(row))?;
    let first = start(next)?;
    usable()
        .filter(|&(r, _)| r == next)
        .map(|(_, i)| i)
        .min_by_key(|i| (i - first).abs_diff(column))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub label: String,
    pub selected: bool,
    pub offline: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Screen {
    List {
        title: String,
        rows: Vec<Row>,
    },
    Select {
        title: String,
        options: Vec<Pick>,
    },
    Number {
        title: String,
        value: f64,
        min: Option<f64>,
        max: Option<f64>,
        step: f64,
        text: String,
    },
    Text {
        title: String,
        value: String,
        min_len: Option<usize>,
        max_len: Option<usize>,
        url: bool,
    },
    Color {
        title: String,
        value: String,
        custom: bool,
    },
    Slider {
        title: String,
        level: f32,
        text: String,
    },
    Calibration {
        title: String,
        pattern: calibration::Pattern,
        knobs: Vec<calibration::Knob>,
    },
    Custom {
        title: String,
        page: CustomPage,
    },
    Wheels {
        title: String,
        wheels: Vec<custom::clock::Wheel>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Config(Value),
    DongleOn(Radio),
    Act(Action),
}

pub fn label(t: &Strings, l: &Label) -> String {
    if let Some((script, latin)) = l.unreadable
        && !t.shows(script)
    {
        return latin.to_string();
    }
    match l.key {
        Some(key) => t.t(key, l.text),
        None => l.text.to_string(),
    }
}

fn calibration_page(node: &Node) -> Option<CustomPage> {
    let page = match &node.kind {
        Kind::Custom(page) => *page,
        Kind::Route { children, .. } if children.len() == 1 => match children[0].kind {
            Kind::Custom(page) => page,
            _ => return None,
        },
        _ => return None,
    };
    calibration::page(page, &Value::Null).map(|_| page)
}

fn number_value(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        Value::from(n as i64)
    } else {
        Value::from(n)
    }
}

fn option_value(v: &OptionValue) -> Value {
    match v {
        OptionValue::Text(s) => Value::from(*s),
        OptionValue::Number(n) => number_value(*n),
    }
}

fn offline_label(t: &Strings, o: &Offer) -> String {
    if o.offline {
        t.with(
            "settings.audioDeviceOffline",
            "{{name}} (offline)",
            &[("name", &o.label)],
        )
    } else {
        o.label.clone()
    }
}

pub fn default_color(path: &str) -> &'static str {
    match path {
        "primaryColorDark" => "#00adad",
        "primaryColorLight" => "#008585",
        "highlightColorLight" => "#007575",
        "backgroundColorDark" => "#000000",
        "backgroundColorLight" => "#f5f5f5",
        "textColorDark" => "#ffffff",
        "textColorLight" => "#000000",
        _ => "#009494",
    }
}

fn resolved(node: &Node, source: OptionSource, state: &Value) -> Option<String> {
    let (screen, field) = match source {
        OptionSource::DisplayModes(screen) => (screen, "panelDefault"),
        OptionSource::Connectors => {
            let screen = match node.path.rsplit('.').next()? {
                "main" => Display::Main,
                "cluster" => Display::Cluster,
                "aux" => Display::Aux,
                _ => return None,
            };
            (screen, "connector")
        }
        _ => return None,
    };
    display_for(state, screen)?[field]
        .as_str()
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn choices(node: &Node, state: &Value, t: &Strings) -> Vec<Offer> {
    let Kind::Select {
        options, source, ..
    } = &node.kind
    else {
        return Vec::new();
    };
    let automatic = source.and_then(|src| resolved(node, src, state));
    let offered = options
        .iter()
        .filter(|c| c.label.unreadable.is_none_or(|(s, _)| t.offers(s)));
    let fixed = offered.map(|c: &Choice| {
        let name = label(t, &c.label);
        Offer {
            label: match (&c.value, &automatic) {
                (OptionValue::Text(""), Some(now)) => format!("{now} ({name})"),
                _ => name,
            },
            value: option_value(&c.value),
            offline: false,
        }
    });
    let mut out: Vec<Offer> = fixed.collect();
    if let Some(src) = source {
        for o in offers(*src, state, t) {
            if !out.iter().any(|x| same(&x.value, &o.value)) {
                out.push(o);
            }
        }
    }
    out
}

pub fn number_text(v: f64) -> String {
    if v.fract().abs() < 1e-9 {
        format!("{}", v as i64)
    } else {
        format!("{v:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

pub fn typed_number(text: &str) -> Option<f64> {
    text.trim()
        .replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

pub fn unsigned_zero(v: f64) -> f64 {
    if v.abs() < 0.005 { 0.0 } else { v }
}

fn shown_text(shown: Shown, v: f64) -> String {
    match shown {
        Shown::Plain => number_text(v),
        Shown::Percent => format!("{} %", (v * 100.0).round() as i64),
        Shown::Suffix(s) => format!("{}{s}", number_text(v)),
        Shown::Fixed(s) => format!("{:.2}{s}", unsigned_zero(v)),
        Shown::DashIfNegative => {
            if v < 0.0 {
                "-".into()
            } else {
                number_text(v)
            }
        }
    }
}

fn display(node: &Node, state: &Value, t: &Strings) -> String {
    let config = &state["config"];
    let raw = get(config, &at(node.path, config));
    match &node.kind {
        Kind::Select { label_path, .. } => choices(node, state, t)
            .into_iter()
            .find(|o| same(&o.value, raw))
            .map(|o| offline_label(t, &o))
            .or_else(|| label_path.and_then(|p| get(config, p).as_str().map(str::to_string)))
            .unwrap_or_else(|| raw.as_str().map(str::to_string).unwrap_or_default()),
        Kind::Number { unit: Some(u), .. } => {
            let u = unit(*u, config);
            let step = u.step.unwrap_or(1.0);
            as_f64(raw).map_or_else(String::new, |v| {
                let shown =
                    ((v * u.factor / step).round() * step).min(u.max.unwrap_or(f64::INFINITY));
                format!("{} {}", number_text(shown), u.suffix)
            })
        }
        Kind::Number { default, .. } => as_f64(raw)
            .or(*default)
            .map_or_else(String::new, |v| shown_text(node.shown, v)),
        Kind::Slider => as_f64(raw).map_or_else(String::new, |v| shown_text(node.shown, v)),
        Kind::Route { .. } => match custom::wifi::route_value(node.path, state, t) {
            Some(value) => value,
            None => match raw.as_bool() {
                Some(true) => t.t("settings.eqOn", "On"),
                Some(false) => t.t("settings.eqOff", "Off"),
                None => String::new(),
            },
        },
        Kind::Text { .. } | Kind::Color | Kind::KeyBinding { .. } => {
            raw.as_str().unwrap_or("").to_string()
        }
        Kind::Clock(part) => custom::clock::shown(*part, custom::clock::now()),
        _ => String::new(),
    }
}

fn row(node: &Node, state: &Value, t: &Strings) -> Row {
    let config = &state["config"];
    if let Kind::KeyBinding { binding } = node.kind {
        return custom::binding_row(
            label(t, &node.label),
            node.icon.and_then(settings_icon),
            binding,
            config,
        );
    }
    let raw = get(config, &at(node.path, config));
    let enabled = !matches!(
        node.kind,
        Kind::Select {
            source: Some(_),
            ..
        }
    ) || !choices(node, state, t).is_empty();
    let kind = match &node.kind {
        Kind::Route { .. } => RowKind::Route,
        Kind::Checkbox | Kind::Toggle => RowKind::Switch,
        Kind::Slider if node.page_title.is_none() => RowKind::Slider,
        Kind::KeyBinding { .. } => RowKind::KeyBinding,
        Kind::Custom(_) => RowKind::Custom,
        Kind::BtDeviceList => RowKind::Devices,
        _ => RowKind::Value,
    };
    Row {
        kind,
        label: label(t, &node.label),
        icon: node.icon.and_then(settings_icon),
        value: if node.display_value || kind == RowKind::KeyBinding {
            display(node, state, t)
        } else {
            String::new()
        },
        checked: raw.as_bool().unwrap_or(false),
        level: as_f64(raw).unwrap_or(1.0).clamp(0.0, 1.0) as f32,
        enabled,
        swatch: matches!(node.kind, Kind::Color).then(|| {
            raw.as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(default_color(node.path))
                .to_string()
        }),
        custom: match node.kind {
            Kind::Custom(p) => Some(p),
            _ => None,
        },
        ..Row::default()
    }
}

pub struct Settings {
    pub facts: Facts,
    root: Node,
}

impl Settings {
    pub fn new(root: Node) -> Self {
        Self {
            root,
            facts: Facts::default(),
        }
    }

    pub fn with_facts(mut self, facts: Facts) -> Self {
        self.facts = facts;
        self
    }

    pub fn watches(&self, stack: &[usize]) -> Vec<custom::Watch> {
        self.node(stack)
            .map(|n| {
                n.children()
                    .iter()
                    .filter_map(|c| match c.kind {
                        Kind::Custom(page) => custom::watch(page),
                        Kind::Route { .. } if custom::wifi::watched(c.path) => {
                            Some(custom::Watch::LinkSpeed)
                        }
                        Kind::Clock(_) => Some(custom::Watch::Clock),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn chain(&self, stack: &[usize]) -> Vec<&'static str> {
        let mut node = &self.root;
        let mut chain = Vec::new();
        for &i in stack {
            let Some(next) = node.children().get(i) else {
                break;
            };
            chain.extend(next.route_key());
            node = next;
        }
        chain
    }

    pub fn node(&self, stack: &[usize]) -> Option<&Node> {
        stack
            .iter()
            .try_fold(&self.root, |n, &i| n.children().get(i))
    }

    pub fn screen(&self, stack: &[usize], state: &Value, t: &Strings) -> Option<Screen> {
        let node = self.node(stack)?;
        let title = label(t, node.page_title.as_ref().unwrap_or(&node.label));
        let config = &state["config"];
        let raw = get(config, &at(node.path, config));
        if let Some((pattern, knobs)) =
            calibration_page(node).and_then(|p| calibration::page(p, state))
        {
            return Some(Screen::Calibration {
                title,
                pattern,
                knobs,
            });
        }
        Some(match &node.kind {
            Kind::Route { children, .. } => {
                let chain = self.chain(stack);
                Screen::List {
                    title,
                    rows: children
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| mask::shows(c, &chain, state))
                        .flat_map(|(i, c)| {
                            let inline = match c.kind {
                                Kind::Custom(page) => custom_rows(page, state, t, &self.facts),
                                Kind::BtDeviceList => Some(custom::devices(state, t)),
                                _ => None,
                            };
                            inline
                                .unwrap_or_else(|| vec![row(c, state, t)])
                                .into_iter()
                                .map(move |r| Row { node: i, ..r })
                        })
                        .collect(),
                }
            }
            Kind::Select { .. } => Screen::Select {
                title,
                options: choices(node, state, t)
                    .into_iter()
                    .map(|o| Pick {
                        selected: same(&o.value, raw),
                        label: offline_label(t, &o),
                        offline: o.offline,
                    })
                    .collect(),
            },
            Kind::Number {
                min,
                max,
                step,
                default,
                unit: u,
            } => {
                let u = u.map(|u| unit(u, config));
                let factor = u.map_or(1.0, |u| u.factor);
                let value = as_f64(raw).or(*default).unwrap_or(0.0) * factor;
                Screen::Number {
                    text: display(node, state, t),
                    title,
                    value,
                    min: min.map(|m| m * factor),
                    max: u.and_then(|u| u.max).or(max.map(|m| m * factor)),
                    step: u.and_then(|u| u.step).or(*step).unwrap_or(1.0),
                }
            }
            Kind::Text {
                min_len,
                max_len,
                url,
            } => Screen::Text {
                title,
                value: raw.as_str().unwrap_or("").to_string(),
                min_len: *min_len,
                max_len: *max_len,
                url: *url,
            },
            Kind::Color => {
                let set = raw.as_str().filter(|s| !s.trim().is_empty());
                Screen::Color {
                    title,
                    value: set.unwrap_or(default_color(node.path)).to_string(),
                    custom: set.is_some(),
                }
            }
            Kind::Slider => Screen::Slider {
                title,
                level: as_f64(raw).unwrap_or(1.0).clamp(0.0, 1.0) as f32,
                text: display(node, state, t),
            },
            Kind::Custom(page) => Screen::Custom { title, page: *page },
            Kind::Clock(part) => Screen::Wheels {
                title,
                wheels: custom::clock::wheels(*part, custom::clock::now()),
            },
            _ => return None,
        })
    }

    pub fn find(&self, keys: &[&str]) -> Option<Vec<usize>> {
        let mut stack = Vec::new();
        for key in keys {
            let i = self
                .node(&stack)?
                .children()
                .iter()
                .position(|c| c.route_key() == Some(*key) || c.path == *key)?;
            stack.push(i);
        }
        Some(stack)
    }

    pub fn opens(&self, stack: &[usize], index: usize) -> bool {
        self.node(stack)
            .and_then(|n| n.children().get(index))
            .is_some_and(|c| match &c.kind {
                Kind::Route { .. } => true,
                Kind::Checkbox | Kind::Toggle | Kind::KeyBinding { .. } | Kind::BtDeviceList => {
                    false
                }
                Kind::Slider => c.page_title.is_some(),
                _ => true,
            })
    }

    pub fn calibration_key(&self, stack: &[usize], index: usize) -> Option<&'static str> {
        let page = calibration_page(self.node(stack)?)?;
        let (_, knobs) = calibration::page(page, &Value::Null)?;
        knobs.get(index).map(|k| k.key)
    }

    pub fn toggle(&self, stack: &[usize], index: usize, state: &Value) -> Option<Change> {
        let node = self.node(stack)?.children().get(index)?;
        matches!(node.kind, Kind::Checkbox | Kind::Toggle).then(|| {
            let path = at(node.path, &state["config"]);
            let now = get(&state["config"], &path).as_bool().unwrap_or(false);
            Change::Config(patch(&path, Value::from(!now)))
        })
    }

    pub fn level(&self, stack: &[usize], index: Option<usize>, level: f32) -> Option<Change> {
        let node = match index {
            Some(i) => self.node(stack)?.children().get(i)?,
            None => self.node(stack)?,
        };
        matches!(node.kind, Kind::Slider).then(|| {
            let v = (f64::from(level.clamp(0.0, 1.0)) * 100.0).round() / 100.0;
            Change::Config(patch(node.path, Value::from(v)))
        })
    }

    pub fn pick(&self, stack: &[usize], option: usize, state: &Value, t: &Strings) -> Vec<Change> {
        let Some(node) = self.node(stack) else {
            return Vec::new();
        };
        let Kind::Select {
            label_path,
            on_pick,
            ..
        } = &node.kind
        else {
            return Vec::new();
        };
        let Some(o) = choices(node, state, t).into_iter().nth(option) else {
            return Vec::new();
        };
        let mut out = vec![Change::Config(patch(
            &at(node.path, &state["config"]),
            o.value.clone(),
        ))];
        if let Some(p) = label_path {
            out.push(Change::Config(patch(p, Value::from(o.label))));
        }
        if let Some(OnPick::EvenSlope(slope)) = on_pick
            && o.value == "linkwitzRiley"
        {
            let slope = at(slope, &state["config"]);
            let now = as_f64(get(&state["config"], &slope)).unwrap_or(24.0);
            if (now / 6.0).round() as i64 % 2 == 1 {
                out.push(Change::Config(patch(
                    &slope,
                    number_value((now + 6.0).min(48.0)),
                )));
            }
        }
        if let Some(OnPick::SwitchDongleOn(radio)) = on_pick
            && is_dongle(&o.value)
        {
            out.push(Change::DongleOn(*radio));
        }
        out
    }

    pub fn number(&self, stack: &[usize], shown: f64, state: &Value) -> Option<Change> {
        let node = self.node(stack)?;
        let Kind::Number {
            min, max, unit: u, ..
        } = &node.kind
        else {
            return None;
        };
        let factor = u.map_or(1.0, |u| unit(u, &state["config"]).factor);
        let mut stored = shown / factor;
        if u.is_some() {
            stored = stored.round();
        }
        if let Some(m) = min {
            stored = stored.max(*m);
        }
        if let Some(m) = max {
            stored = stored.min(*m);
        }
        stored = (stored * 1e6).round() / 1e6 + 0.0;
        Some(Change::Config(patch(
            &at(node.path, &state["config"]),
            number_value(stored),
        )))
    }

    pub fn clock(&self, stack: &[usize], at: &[usize]) -> Option<Change> {
        let Kind::Clock(part) = self.node(stack)?.kind else {
            return None;
        };
        custom::clock::action(part, at).map(Change::Act)
    }

    pub fn color_reset(&self, stack: &[usize]) -> Option<Change> {
        let node = self.node(stack)?;
        matches!(node.kind, Kind::Color).then(|| Change::Config(patch(node.path, Value::Null)))
    }

    pub fn text(&self, stack: &[usize], text: &str, state: &Value) -> Option<Change> {
        let node = self.node(stack)?;
        if node.path == custom::eq::NAME {
            return custom::eq::rename(state, text);
        }
        if node.path == custom::wifi::PASSWORD {
            return custom::wifi::join(state, text);
        }
        if node.path == custom::bluetooth::PIN {
            return custom::bluetooth::enter(text);
        }
        match &node.kind {
            Kind::Text {
                min_len,
                max_len,
                url,
            } => {
                let v = if *url { text.trim() } else { text };
                let n = v.chars().count();
                let ok = min_len.is_none_or(|m| n >= m)
                    && max_len.is_none_or(|m| n <= m)
                    && (!*url || v.starts_with("http://") || v.starts_with("https://"));
                ok.then(|| Change::Config(patch(&at(node.path, &state["config"]), Value::from(v))))
            }
            Kind::Color => {
                let hex = text.trim();
                let hex = hex.strip_prefix('#').unwrap_or(hex);
                let ok = hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit());
                ok.then(|| {
                    Change::Config(patch(
                        node.path,
                        Value::from(format!("#{}", hex.to_lowercase())),
                    ))
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::settings::schema;

    #[test]
    fn a_row_without_a_control_still_takes_the_focus() {
        for kind in [RowKind::Info, RowKind::Gauge, RowKind::Item] {
            let row = Row {
                kind,
                ..Row::default()
            };
            assert_eq!(row.stops(), 1, "{kind:?}");
        }
    }

    #[test]
    fn every_tool_of_a_row_is_a_focus_stop() {
        let state = json!({ "config": livi_core_proto::config::defaults() });
        for row in list(&["general", "keyBindings"], &state) {
            assert_eq!(row.stops(), 3, "{}", row.label);
        }
    }

    #[test]
    fn the_custom_app_url_shows_only_for_a_custom_app() {
        let mut state = json!({ "config": livi_core_proto::config::defaults() });
        let rows = |state: &Value| list(&["car", "destinations"], state).len();
        let usual = rows(&state);
        state["config"]["navApp"] = json!("custom");
        assert_eq!(rows(&state), usual + 1);
    }

    #[test]
    fn up_and_down_keep_the_column_between_rows() {
        let rows = [0, 0, 0, 2, 2, 2, 3].map(|r| (r, true));
        assert_eq!(row_step(&rows, 1, 1), Some(4));
        assert_eq!(row_step(&rows, 5, -1), Some(2));
        assert_eq!(row_step(&rows, 5, 1), Some(6));
        assert_eq!(row_step(&rows, 6, 1), None);
        assert_eq!(row_step(&rows, 2, -1), None);
        assert_eq!(row_step(&[], 0, 1), None);
    }

    #[test]
    fn up_and_down_pass_what_is_disabled() {
        let on = |on: [bool; 3], row| on.map(|o| (row, o));
        let rows = [
            on([true, true, true], 0),
            on([false, false, false], 1),
            on([true, true, false], 2),
            on([true, false, false], 3),
        ]
        .concat();
        assert_eq!(row_step(&rows, 2, 1), Some(7));
        assert_eq!(row_step(&rows, 7, 1), Some(9));
        assert_eq!(row_step(&rows, 8, -1), Some(2));
        assert_eq!(row_step(&rows, 9, 1), None);
    }

    fn list(keys: &[&str], state: &Value) -> Vec<Row> {
        let s = Settings::new(schema());
        let stack = s.find(keys).unwrap();
        let Some(Screen::List { rows, .. }) = s.screen(&stack, state, &Strings::default()) else {
            panic!("{keys:?} is a list");
        };
        rows
    }

    #[test]
    fn the_eq_editor_reads_and_writes_the_picked_filter() {
        let state = json!({ "config": {
            "eqEdit": "Car",
            "eqFilter": "2",
            "eqProfiles": { "Car": { "filters": { "2": { "freq": 51, "gainDb": -8 } } } },
        } });
        let rows = list(&["audio", "eq", "edit", "filters", "filter"], &state);
        assert_eq!(rows[0].kind, RowKind::Curve);
        assert!(rows.iter().any(|r| r.value == "-8.00 dB"));
        let s = Settings::new(schema());
        let stack = s
            .find(&[
                "audio",
                "eq",
                "edit",
                "filters",
                "filter",
                "eqProfiles.{eq}.filters.{filter}.gainDb",
            ])
            .unwrap();
        let Some(Change::Config(patch)) = s.number(&stack, -3.5, &state) else {
            panic!("gain is a number");
        };
        assert_eq!(patch["eqProfiles"]["Car"]["filters"]["2"]["gainDb"], -3.5);
    }

    #[test]
    fn the_wifi_row_shows_the_joined_network_and_watches_it() {
        let state = json!({ "config": {}, "system": { "apSsid": "Car", "wifiClient": { "link": { "ssid": "Home" } } } });
        let s = Settings::new(schema());
        let wifi = s.find(&["general", "connections", "wifi"]).unwrap();
        assert!(s.watches(&wifi).contains(&custom::Watch::LinkSpeed));
        if cfg!(target_os = "linux") {
            let rows = list(&["general", "connections", "wifi"], &state);
            let value = |label: &str| {
                rows.iter()
                    .find(|r| r.label == label)
                    .map(|r| r.value.as_str())
            };
            assert_eq!(value("Wi-Fi"), Some("Home"));
            assert_eq!(value("Access Point"), Some("Car"));
            assert_eq!(value("Ethernet"), Some("Not connected"));
        }
    }

    #[test]
    fn stepping_back_to_zero_shows_no_sign() {
        let state = json!({ "config": {
            "eqEdit": "Car",
            "eqFilter": "1",
            "eqProfiles": { "Car": { "filters": { "1": { "gainDb": -1.0e-17 } } } },
        } });
        let rows = list(&["audio", "eq", "edit", "filters", "filter"], &state);
        assert!(
            rows.iter()
                .any(|r| r.label == "Gain" && r.value == "0.00 dB")
        );
        let s = Settings::new(schema());
        let stack = s
            .find(&[
                "audio",
                "eq",
                "edit",
                "filters",
                "filter",
                "eqProfiles.{eq}.filters.{filter}.gainDb",
            ])
            .unwrap();
        let Some(Change::Config(patch)) = s.number(&stack, -0.1 + 0.1 - 1.0e-17, &state) else {
            panic!("gain is a number");
        };
        assert_eq!(
            patch["eqProfiles"]["Car"]["filters"]["1"]["gainDb"],
            json!(0)
        );
    }

    #[test]
    fn shelves_offer_a_slope_and_lose_q_at_first_order() {
        let shown = |filter: Value| {
            let state = json!({ "config": {
                "eqEdit": "Car",
                "eqFilter": "1",
                "eqProfiles": { "Car": { "filters": { "1": filter } } },
            } });
            list(&["audio", "eq", "edit", "filters", "filter"], &state)
                .into_iter()
                .filter(|r| r.label == "Slope" || r.label == "Q")
                .map(|r| (r.label, r.value))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            shown(json!({ "kind": "bell", "q": 1, "slopeDb": 12 })),
            [("Q".into(), "1.00".into())]
        );
        assert_eq!(
            shown(json!({ "kind": "lowShelf", "q": 1, "slopeDb": 12 })),
            [
                ("Slope".to_string(), "12 dB/oct".to_string()),
                ("Q".into(), "1.00".into())
            ]
        );
        assert_eq!(
            shown(json!({ "kind": "highShelf", "q": 1, "slopeDb": 6 })),
            [("Slope".to_string(), "6 dB/oct".to_string())]
        );
    }

    #[test]
    fn a_notch_has_no_gain() {
        let state = |kind: &str| {
            json!({ "config": {
                "eqEdit": "Car",
                "eqFilter": "1",
                "eqProfiles": { "Car": { "filters": { "1": { "kind": kind } } } },
            } })
        };
        let gain = |kind: &str| {
            list(&["audio", "eq", "edit", "filters", "filter"], &state(kind))
                .iter()
                .any(|r| r.label == "Gain")
        };
        assert!(gain("bell"));
        assert!(!gain("notch"));
    }

    #[test]
    fn the_passes_show_whether_they_are_on() {
        let state = json!({ "config": {
            "eqEdit": "Car",
            "eqProfiles": { "Car": { "highPass": { "on": true }, "lowPass": { "on": false } } },
        } });
        let rows = list(&["audio", "eq", "edit"], &state);
        let value = |name: &str| rows.iter().find(|r| r.label == name).unwrap().value.clone();
        assert_eq!(value("High Pass"), "On");
        assert_eq!(value("Low Pass"), "Off");
    }

    #[test]
    fn linkwitz_riley_offers_only_even_orders() {
        let state = json!({ "config": {
            "eqEdit": "Car",
            "eqProfiles": { "Car": { "highPass": { "shape": "butterworth", "slopeDb": 18 } } },
        } });
        let s = Settings::new(schema());
        let pass = s.find(&["audio", "eq", "edit", "highPass"]).unwrap();
        let at = |key: &str| {
            let mut stack = pass.clone();
            stack.extend(
                s.find(&["audio", "eq", "edit", "highPass", key])
                    .unwrap()
                    .last(),
            );
            stack
        };
        let slope = at("eqProfiles.{eq}.highPass.slopeDb");
        let shape = at("eqProfiles.{eq}.highPass.shape");
        let Some(Screen::Select { options, .. }) = s.screen(&slope, &state, &Strings::default())
        else {
            panic!("slope is a select");
        };
        assert_eq!(options.len(), 8);
        let changes = s.pick(&shape, 1, &state, &Strings::default());
        assert_eq!(
            changes[1],
            Change::Config(json!({ "eqProfiles": { "Car": { "highPass": { "slopeDb": 24 } } } }))
        );
        let lr = json!({ "config": {
            "eqEdit": "Car",
            "eqProfiles": { "Car": { "highPass": { "shape": "linkwitzRiley", "slopeDb": 24 } } },
        } });
        let Some(Screen::Select { options, .. }) = s.screen(&slope, &lr, &Strings::default())
        else {
            panic!("slope is a select");
        };
        let labels: Vec<_> = options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(labels, ["12 dB/oct", "24 dB/oct", "36 dB/oct", "48 dB/oct"]);
        assert!(options[1].selected);
    }

    #[test]
    fn hidden_settings_leave_rows_out_and_keep_their_nodes() {
        let state = json!({ "config": { "hiddenSettings": ["dashboard.cluster"] } });
        let rows = list(&["general", "tabSettings", "dashboard"], &state);
        let labels: Vec<_> = rows.iter().map(|r| (r.label.as_str(), r.node)).collect();
        assert_eq!(
            &labels[..3],
            [("Main Screen", 0), ("Aux Screen", 2), ("Dashboards", 3)]
        );
    }

    #[test]
    fn a_choice_with_nothing_to_choose_is_greyed_out() {
        let rows = list(&["general", "tabSettings", "camera"], &json!({}));
        let camera = rows.iter().find(|r| r.label == "Camera").unwrap();
        assert!(!camera.enabled);
        let state = json!({ "cameras": [{ "id": "/dev/video0", "label": "Cam" }] });
        let rows = list(&["general", "tabSettings", "camera"], &state);
        assert!(rows.iter().find(|r| r.label == "Camera").unwrap().enabled);
    }

    #[test]
    fn the_display_defaults_name_what_they_resolve_to() {
        let state = json!({
            "system": {
                "displaysSettable": true,
                "displays": [{ "connector": "HDMI-A-1", "screen": "main", "current": "1920x1080@60", "panelDefault": "3840x2160", "modes": ["3840x2160", "1920x1080"] }]
            },
            "config": { "displayConnector": { "main": "" }, "displayMode": { "main": "" } }
        });
        let rows = list(&["general", "screenSettings", "mainScreen"], &state);
        let value = |l: &str| rows.iter().find(|r| r.label == l).unwrap().value.clone();
        assert_eq!(value("Connector"), "HDMI-A-1 (Automatic)");
        assert_eq!(value("Display Mode"), "3840x2160 (Panel default)");
    }

    #[test]
    fn whole_numbers_go_out_as_integers() {
        assert_eq!(option_value(&OptionValue::Number(90.0)), json!(90));
        assert!(option_value(&OptionValue::Number(90.0)).is_u64());
        assert_eq!(option_value(&OptionValue::Number(0.5)), json!(0.5));
        assert_eq!(option_value(&OptionValue::Number(-3.0)), json!(-3));
    }

    #[test]
    fn typed_numbers_take_a_comma_or_a_point() {
        assert_eq!(typed_number(" 1080 "), Some(1080.0));
        assert_eq!(typed_number("2,5"), Some(2.5));
        assert_eq!(typed_number("2.5"), Some(2.5));
        assert_eq!(typed_number("abc"), None);
        assert_eq!(typed_number("inf"), None);
        assert_eq!(number_text(1080.0), "1080");
    }

    #[test]
    fn a_whole_number_entry_is_saved_as_an_integer() {
        let s = Settings::new(schema());
        let Some(stack) = s.find(&["general", "uiZoomPercent"]) else {
            panic!("ui zoom is in general");
        };
        let Some(Change::Config(patch)) = s.number(&stack, 110.0, &state()) else {
            panic!("ui zoom is a number");
        };
        assert!(patch["uiZoomPercent"].is_u64());
        assert_eq!(patch["uiZoomPercent"], json!(110));
    }

    #[test]
    fn a_hex_colour_is_taken_with_or_without_the_hash() {
        let s = Settings::new(schema());
        let Some(stack) = s.find(&["appearance", "ui-colors", "highlightColorLight"]) else {
            panic!("highlight colour is in appearance");
        };
        let saved = |text: &str| match s.text(&stack, text, &Value::Null) {
            Some(Change::Config(patch)) => {
                patch["highlightColorLight"].as_str().map(str::to_string)
            }
            _ => None,
        };
        assert_eq!(saved("#ff7e00").as_deref(), Some("#ff7e00"));
        assert_eq!(saved(" FF7E00 ").as_deref(), Some("#ff7e00"));
        assert_eq!(saved("#ff7e0"), None);
        assert_eq!(saved("#ff7e00a"), None);
        assert_eq!(saved("gg7e00"), None);
    }

    fn state() -> Value {
        json!({
            "config": {
                "huVolume": 0.42,
                "darkMode": true,
                "audioOutputDevice": "",
                "samplingFrequency": 1
            },
            "system": { "audioSinks": [{ "id": "hdmi", "name": "HDMI", "offline": false }] }
        })
    }

    fn audio(s: &Settings) -> Vec<usize> {
        let i = s
            .node(&[])
            .unwrap()
            .children()
            .iter()
            .position(|c| c.route_key() == Some("audio"))
            .unwrap();
        vec![i]
    }

    #[test]
    fn the_root_lists_the_sections() {
        let s = Settings::new(schema());
        let Some(Screen::List { rows, .. }) = s.screen(&[], &state(), &Strings::default()) else {
            panic!("root is a list");
        };
        assert!(rows.iter().all(|r| r.kind == RowKind::Route));
        assert!(
            rows.iter()
                .any(|r| r.label == "Audio" && r.icon == Some("VolumeUpOutlined"))
        );
    }

    #[test]
    fn audio_rows_show_values() {
        let s = Settings::new(schema());
        let Some(Screen::List { rows, .. }) = s.screen(&audio(&s), &state(), &Strings::default())
        else {
            panic!("audio is a list");
        };
        assert_eq!(rows[0].value, "42 %");
        assert_eq!(rows[0].kind, RowKind::Value);
        let freq = rows
            .iter()
            .find(|r| r.label == "Sampling Frequency")
            .unwrap();
        assert_eq!(freq.value, "48 kHz");
        let out = rows.iter().find(|r| r.label == "Audio Output").unwrap();
        assert_eq!(out.value, "System default");
    }

    #[test]
    fn picking_writes_value_and_label() {
        let s = Settings::new(schema());
        let mut stack = audio(&s);
        let out = s
            .node(&stack)
            .unwrap()
            .children()
            .iter()
            .position(|c| c.path == "audioOutputDevice")
            .unwrap();
        stack.push(out);
        let changes = s.pick(&stack, 1, &state(), &Strings::default());
        assert_eq!(
            changes,
            vec![
                Change::Config(json!({ "audioOutputDevice": "hdmi" })),
                Change::Config(json!({ "audioOutputDeviceLabel": "HDMI" })),
            ]
        );
    }

    #[test]
    fn switches_flip() {
        let s = Settings::new(schema());
        let i = s
            .node(&[])
            .unwrap()
            .children()
            .iter()
            .position(|c| c.route_key() == Some("appearance"))
            .unwrap();
        let dark = s
            .node(&[i])
            .unwrap()
            .children()
            .iter()
            .position(|c| c.path == "darkMode")
            .unwrap();
        assert_eq!(
            s.toggle(&[i], dark, &state()),
            Some(Change::Config(json!({ "darkMode": false })))
        );
    }
}
