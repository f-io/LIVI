// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Instant;

use livi_core_client::Client;
use livi_core_proto::input::Input;
use livi_core_proto::message::{Action, MediaControl};
use livi_ui_model::keys::{
    Context, Focused, HELD_GAP, MirrorKey, Outcome, Zone, bound_to, code_for, decide, held_factor,
    released, resolve, steers,
};
use livi_ui_model::media::{Pressed, pressed};
use livi_ui_model::settings::view::row_step;
#[cfg(winit)]
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, Model};

use crate::{
    AppWindow, DabState, DashState, Focus, FocusZone, InteractionState, MediaSource, Page,
    PhoneState, RowKind, ScreenKind, SettingsState,
};

pub(crate) const SEEK_STEP_MS: f32 = 15_000.0;
const LEVEL_STEP: f32 = 0.01;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Target {
    Back,
    Apply,
    Row(usize, RowKind),
    Tool(usize, usize),
    Pick(usize),
    NumberMinus,
    Number,
    NumberPlus,
    Text,
    ColorHex,
    ColorReset,
    ColorSlider(i32),
    PageSlider,
    CalSlider(i32),
    Wheel(usize),
    Artwork,
    Prev,
    PlayPause,
    Next,
    Progress,
    Tile(usize),
    SourceBack,
    Eject,
    Browse,
    StationList,
    FolderUp,
    File(usize),
    Shuffle,
    Repeat,
    Favorite,
    Station(usize),
    Choose(usize),
}

thread_local! {
    static TRAIL: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
    static HELD: Cell<Option<(Instant, Instant, f32)>> = const { Cell::new(None) };
    static KEY_REPEAT: Cell<bool> = const { Cell::new(false) };
}

fn settings_targets(s: &SettingsState) -> Vec<Target> {
    let mut out = Vec::new();
    if s.get_can_back() {
        out.push(Target::Back);
    }
    if s.get_show_apply() {
        out.push(Target::Apply);
    }
    match s.get_kind() {
        ScreenKind::List => {
            let rows = s.get_rows();
            let stops = s.get_focus_rows();
            out.extend(stops.iter().enumerate().filter_map(|(at, i)| {
                let r = rows.row_data(i as usize)?;
                let stop = at as i32 - r.focus_at;
                Some(if r.tool_offset >= 0 && stop >= r.tool_offset {
                    Target::Tool(i as usize, (stop - r.tool_offset) as usize)
                } else {
                    Target::Row(i as usize, r.kind)
                })
            }));
        }
        ScreenKind::Select => out.extend((0..s.get_picks().row_count()).map(Target::Pick)),
        ScreenKind::Number => out.extend([Target::NumberMinus, Target::Number, Target::NumberPlus]),
        ScreenKind::Text => out.push(Target::Text),
        ScreenKind::Color => out.extend([
            Target::ColorHex,
            Target::ColorReset,
            Target::ColorSlider(0),
            Target::ColorSlider(1),
            Target::ColorSlider(2),
        ]),
        ScreenKind::Slider => out.push(Target::PageSlider),
        ScreenKind::Calibration => {
            out.extend((0..s.get_cal_knobs().row_count() as i32).map(Target::CalSlider))
        }
        ScreenKind::Wheels => out.extend((0..s.get_wheels().row_count()).map(Target::Wheel)),
        ScreenKind::Pending => {}
    }
    out
}

fn targets(ui: &AppWindow) -> Vec<Target> {
    match ui.get_page() {
        Page::Settings => settings_targets(&ui.global::<SettingsState>()),
        Page::Media => {
            let d = ui.global::<DabState>();
            if d.get_picking() {
                return (0..d.get_sources().row_count()).map(Target::Tile).collect();
            }
            let mut out = Vec::new();
            if d.get_can_pick() {
                out.push(Target::SourceBack);
            }
            let view = d.get_view();
            let track = matches!(view, MediaSource::Cd | MediaSource::Files);
            if view == MediaSource::Cd {
                out.push(Target::Eject);
            }
            if view == MediaSource::Files {
                out.push(Target::Browse);
                if d.get_files_browsing() {
                    if d.get_folder_up() {
                        out.push(Target::FolderUp);
                    }
                    out.extend((0..d.get_entries().row_count()).map(Target::File));
                    return out;
                }
            }
            if d.get_receiver() && matches!(view, MediaSource::Dab | MediaSource::Fm) {
                out.push(Target::StationList);
                if d.get_art_shown() {
                    out.extend([Target::Artwork, Target::Favorite]);
                }
                if d.get_band_shown() {
                    out.extend((0..d.get_stations().row_count()).map(Target::Station));
                }
                return out;
            }
            if ui.global::<Focus>().get_media_art() {
                out.push(Target::Artwork);
            }
            if track {
                out.extend([
                    Target::Shuffle,
                    Target::Prev,
                    Target::PlayPause,
                    Target::Next,
                    Target::Repeat,
                ]);
            } else {
                out.extend([Target::Prev, Target::PlayPause, Target::Next]);
            }
            let seek = if track {
                d.get_track_active() && d.get_track_total_ms() > 0.0
            } else {
                ui.get_can_seek()
            };
            if seek {
                out.push(Target::Progress);
            }
            out
        }
        Page::Interaction => crate::interaction_ui::targets(ui)
            .into_iter()
            .map(Target::Choose)
            .collect(),
        _ => Vec::new(),
    }
}

fn kind(t: Target) -> Focused {
    match t {
        Target::Row(_, RowKind::Slider)
        | Target::ColorSlider(_)
        | Target::PageSlider
        | Target::CalSlider(_)
        | Target::Progress => Focused::Slider,
        Target::Wheel(_) => Focused::Wheel,
        Target::Number => Focused::Number,
        Target::Text | Target::ColorHex => Focused::Text,
        _ => Focused::Plain,
    }
}

fn usable(ui: &AppWindow, t: Target) -> bool {
    let row = |i: usize| ui.global::<SettingsState>().get_rows().row_data(i);
    match t {
        Target::Row(i, _) => row(i).is_some_and(|r| r.enabled),
        Target::Tool(i, j) => row(i)
            .and_then(|r| r.tools.row_data(j))
            .is_some_and(|t| t.enabled),
        _ => true,
    }
}

fn along(ui: &AppWindow, list: &[Target], at: i32, by: i32) -> i32 {
    let mut next = at + by;
    while let Some(t) = usize::try_from(next).ok().and_then(|i| list.get(i)) {
        if usable(ui, *t) {
            return next;
        }
        next += by;
    }
    at
}

fn beside(ui: &AppWindow, at: i32, by: i32) -> i32 {
    let s = ui.global::<SettingsState>();
    let base = s.get_focus_base();
    if ui.get_page() != Page::Settings || s.get_kind() != ScreenKind::List || at < base {
        return along(ui, &targets(ui), at, by);
    }
    let stops: Vec<(i32, bool)> = settings_targets(&s)
        .into_iter()
        .skip(base as usize)
        .map(|t| match t {
            Target::Row(i, _) | Target::Tool(i, _) => (i as i32, usable(ui, t)),
            _ => (-1, false),
        })
        .collect();
    match row_step(&stops, (at - base) as usize, by) {
        Some(next) => base + next as i32,
        None if by < 0 && base > 0 => base - 1,
        None => at,
    }
}

fn first_index(ui: &AppWindow, list: &[Target]) -> i32 {
    list.iter()
        .position(|t| {
            !matches!(t, Target::Back | Target::Apply | Target::NumberMinus) && usable(ui, *t)
        })
        .or(if list.is_empty() { None } else { Some(0) })
        .map_or(0, |i| i as i32)
}

fn zone(f: &Focus) -> Zone {
    match f.get_zone() {
        FocusZone::None => Zone::None,
        FocusZone::Nav => Zone::Nav,
        FocusZone::Main => Zone::Main,
    }
}

fn enter_main(ui: &AppWindow) {
    let f = ui.global::<Focus>();
    let list = targets(ui);
    if list.is_empty() {
        f.set_zone(FocusZone::None);
        return;
    }
    f.set_editing(false);
    f.set_main_index(first_index(ui, &list));
    f.set_zone(FocusZone::Main);
}

fn to_nav(ui: &AppWindow) {
    let f = ui.global::<Focus>();
    let tabs = ui.get_tabs();
    let at = (0..tabs.row_count())
        .find(|&i| tabs.row_data(i).is_some_and(|t| t.page == ui.get_page()))
        .unwrap_or(0);
    f.set_editing(false);
    f.set_nav_index(at as i32);
    f.set_zone(FocusZone::Nav);
}

fn settle_after_settings_move(ui: &AppWindow, opened: bool, from: i32) {
    let f = ui.global::<Focus>();
    f.set_editing(false);
    let list = targets(ui);
    let index = if opened {
        TRAIL.with_borrow_mut(|t| t.push(from));
        first_index(ui, &list)
    } else {
        TRAIL
            .with_borrow_mut(|t| t.pop())
            .unwrap_or_else(|| first_index(ui, &list))
    };
    f.set_main_index(index.clamp(0, list.len().saturating_sub(1) as i32));
}

fn activate(ui: &AppWindow, target: Target) {
    let s = ui.global::<SettingsState>();
    let d = ui.global::<DabState>();
    let from = ui.global::<Focus>().get_main_index();
    match target {
        Target::Back => {
            s.invoke_back();
            settle_after_settings_move(ui, false, from);
        }
        Target::Apply => s.invoke_apply(),
        Target::Row(i, kind) => {
            let node = s.get_rows().row_data(i).map_or(0, |r| r.node);
            match kind {
                RowKind::Toggle => s.invoke_toggle(i as i32),
                RowKind::Button | RowKind::Device | RowKind::Pick | RowKind::Picture => {
                    let depth = crate::settings_ui::depth();
                    s.invoke_press(i as i32);
                    let now = crate::settings_ui::depth();
                    if now > depth {
                        settle_after_settings_move(ui, true, from);
                    } else if now < depth {
                        TRAIL.with_borrow_mut(|t| {
                            t.truncate(t.len().saturating_sub(depth - now - 1))
                        });
                        settle_after_settings_move(ui, false, from);
                    }
                }
                RowKind::KeyBinding => s.invoke_capture(i as i32),
                RowKind::Slider
                | RowKind::Devices
                | RowKind::Info
                | RowKind::Item
                | RowKind::Gauge => {}
                _ => {
                    let depth = crate::settings_ui::depth();
                    s.invoke_open(node);
                    if crate::settings_ui::depth() > depth {
                        settle_after_settings_move(ui, true, from);
                    }
                }
            }
        }
        Target::Tool(i, j) => s.invoke_tool(i as i32, j as i32),
        Target::Pick(i) => {
            let depth = crate::settings_ui::depth();
            s.invoke_pick(i as i32);
            if crate::settings_ui::depth() < depth {
                settle_after_settings_move(ui, false, from);
            }
        }
        Target::ColorReset => s.invoke_color_reset(),
        Target::NumberMinus => adjust(ui, Target::Number, -1),
        Target::NumberPlus => adjust(ui, Target::Number, 1),
        Target::Artwork => {
            let on = !ui.get_show_spectrum();
            ui.set_show_spectrum(on);
            ui.invoke_spectrum_changed(on);
        }
        Target::Prev => ui.invoke_prev(),
        Target::PlayPause => ui.invoke_play_pause(),
        Target::Next => ui.invoke_next(),
        Target::Tile(i) => d.invoke_pick_source(i as i32),
        Target::SourceBack => d.invoke_to_picker(),
        Target::Eject => d.invoke_cd_eject(),
        Target::Browse => d.invoke_files_browse(),
        Target::StationList => {
            d.invoke_station_list();
            TRAIL.with_borrow_mut(Vec::clear);
            enter_main(ui);
        }
        Target::FolderUp => d.invoke_files_up(),
        Target::File(i) => d.invoke_files_open(i as i32),
        Target::Shuffle => d.invoke_track_shuffle_toggle(),
        Target::Repeat => d.invoke_track_repeat_cycle(),
        Target::Favorite => d.invoke_toggle_favorite(),
        Target::Station(i) => {
            if let Some(st) = d.get_stations().row_data(i) {
                d.invoke_pick(st.id);
            }
        }
        Target::Choose(i) => ui.global::<InteractionState>().invoke_choose(i as i32),
        _ => {}
    }
}

fn adjust(ui: &AppWindow, target: Target, delta: i32) {
    let s = ui.global::<SettingsState>();
    let d = delta as f32;
    match target {
        Target::Row(i, RowKind::Slider) => {
            if let Some(r) = s.get_rows().row_data(i) {
                s.invoke_slide_done(r.node, (r.level + d * LEVEL_STEP).clamp(0.0, 1.0));
            }
        }
        Target::PageSlider => s.invoke_level_done((s.get_level() + d * LEVEL_STEP).clamp(0.0, 1.0)),
        Target::Wheel(i) => {
            if let Some(w) = s.get_wheels().row_data(i) {
                s.invoke_wheel_moved(i as i32, w.at + delta);
            }
        }
        Target::CalSlider(i) => {
            if let Some(k) = s.get_cal_knobs().row_data(i as usize) {
                s.invoke_cal_done(i, (k.level + d * LEVEL_STEP).clamp(0.0, 1.0));
            }
        }
        Target::ColorSlider(w) => {
            let (now, max) = match w {
                0 => (s.get_color_hue(), 359.0),
                1 => (s.get_color_saturation(), 100.0),
                _ => (s.get_color_lightness(), 100.0),
            };
            s.invoke_color_slide_done(w, (now + d).clamp(0.0, max));
        }
        Target::Number => {
            let now = Instant::now();
            let (started, from) = match HELD.get() {
                Some((started, last, v)) if now - last < HELD_GAP => {
                    (if KEY_REPEAT.get() { started } else { now }, v)
                }
                _ => (now, s.get_number_value()),
            };
            let mut v = from + d * s.get_number_step() * held_factor(now - started);
            if s.get_number_has_min() {
                v = v.max(s.get_number_min());
            }
            if s.get_number_has_max() {
                v = v.min(s.get_number_max());
            }
            HELD.set(Some((started, now, v)));
            s.invoke_number_set(v);
        }
        Target::Progress => seek_step(ui, d),
        _ => {}
    }
}

pub(crate) fn seek_step(ui: &AppWindow, d: f32) {
    let m = ui.global::<DabState>();
    let (total, elapsed) = if matches!(m.get_view(), MediaSource::Cd | MediaSource::Files) {
        (m.get_track_total_ms(), m.get_track_elapsed_ms())
    } else {
        (ui.get_total_ms(), ui.get_elapsed_ms())
    };
    if total > 0.0 {
        let at = (elapsed + d * SEEK_STEP_MS).clamp(0.0, total);
        ui.invoke_seek(at / total);
    }
}

fn open_tab(ui: &AppWindow, enter: bool) {
    let f = ui.global::<Focus>();
    let Some(tab) = ui.get_tabs().row_data(f.get_nav_index().max(0) as usize) else {
        return;
    };
    ui.set_page(tab.page);
    ui.invoke_page_chosen(tab.page);
    TRAIL.with_borrow_mut(Vec::clear);
    if enter && tab.page != Page::Projection {
        enter_main(ui);
    }
}

fn apply(ui: &AppWindow, client: &Client, code: &str, outcome: Outcome) -> bool {
    let f = ui.global::<Focus>();
    let list = targets(ui);
    let current = list.get(f.get_main_index().max(0) as usize).copied();
    match outcome {
        Outcome::Pass => return false,
        Outcome::Ignore => {}
        Outcome::ToCore(code) => {
            let name = bound_to(&client.mirror().json["config"], &code);
            if let Some(p) = name.as_deref().and_then(pressed) {
                crate::media_ui::pressed_feedback(ui, p);
            }
            client.input(Input::Key { code, down: true });
        }
        Outcome::ToProjection => {
            ui.set_page(Page::Projection);
            ui.invoke_page_chosen(Page::Projection);
            TRAIL.with_borrow_mut(Vec::clear);
        }
        Outcome::CycleSession => {
            client.act(Action::NextDevice);
            let name = livi_ui_model::overlay::cycled(&client.mirror().state);
            if let Some(name) = name {
                crate::overlay_ui::phone(ui, &name);
            }
        }
        Outcome::NavStep(d) => {
            let n = ui.get_tabs().row_count() as i32;
            if f.get_zone() != FocusZone::Nav {
                to_nav(ui);
            } else if n > 0 {
                f.set_nav_index((f.get_nav_index() + d).clamp(0, n - 1));
            }
        }
        Outcome::NavOpen { enter_main } => open_tab(ui, enter_main),
        Outcome::EnterMain => enter_main(ui),
        Outcome::ToNav => to_nav(ui),
        Outcome::MainStep(d) | Outcome::RowStep(d) => {
            if !list.is_empty() {
                f.set_editing(false);
                let at = f.get_main_index();
                let next = match outcome {
                    Outcome::RowStep(_) => beside(ui, at, d),
                    _ => along(ui, &list, at, d),
                };
                f.set_main_index(next.clamp(0, list.len() as i32 - 1));
            }
        }
        Outcome::Activate => {
            if let Some(t) = current {
                activate(ui, t);
            }
        }
        Outcome::StartEditing => f.set_editing(true),
        Outcome::StopEditing => {
            let enter = code == "Enter" || code == "NumpadEnter";
            if enter && current.is_some_and(|t| matches!(kind(t), Focused::Text | Focused::Number))
            {
                return false;
            }
            f.set_editing(false);
        }
        Outcome::Adjust(d) => {
            if let Some(t) = current {
                adjust(ui, t, d);
            }
        }
        Outcome::SettingsBack => {
            let from = f.get_main_index();
            ui.global::<SettingsState>().invoke_back();
            settle_after_settings_move(ui, false, from);
        }
        Outcome::Pager(by) => client.act(Action::StepClusterLayout { by }),
        Outcome::KeyStep(dx, dy) => crate::keyboard_ui::step(ui, dx, dy),
        Outcome::KeyPress => crate::keyboard_ui::press(ui),
    }
    true
}

fn context(ui: &AppWindow, repeat: bool) -> Context {
    let f = ui.global::<Focus>();
    let list = targets(ui);
    let mut z = zone(&f);
    if z == Zone::Main && list.is_empty() {
        z = Zone::None;
    }
    let focused = list
        .get(f.get_main_index().max(0) as usize)
        .copied()
        .map_or(Focused::Plain, kind);
    let page = ui.get_page();
    Context {
        zone: z,
        focused,
        editing: f.get_editing(),
        projection: page == Page::Projection,
        streaming: ui.get_phone() == PhoneState::Streaming,
        dashboard: page == Page::Dashboard,
        settings_depth: if page == Page::Settings {
            crate::settings_ui::depth()
        } else {
            0
        },
        first: if page == Page::Dashboard {
            ui.global::<DashState>().get_page_index() <= 0
        } else {
            let at = f.get_main_index();
            along(ui, &list, at, -1) == at
        },
        repeat,
        keyboard: crate::keyboard_ui::open(),
    }
}

pub fn key(
    ui: &AppWindow,
    client: &Client,
    code: &str,
    printed: Option<&str>,
    down: bool,
    repeat: bool,
) -> bool {
    ui.invoke_wake_nav();
    if crate::settings_ui::capturing() {
        if down && !repeat {
            crate::settings_ui::captured(ui, client, code, printed);
        }
        return true;
    }
    let config = client.mirror().json["config"].clone();
    let name = pressed_as(code, printed, down, &config);
    let code = name.as_str();
    if down
        && !repeat
        && bound_to(&config, code).is_none()
        && let Some((which, control)) = unbound_media(code)
    {
        crate::media_ui::act(ui, client, which, control);
        return true;
    }
    if down && video_steered(ui, code, &config, repeat) {
        return true;
    }
    if down && crate::video_ui::mirror_on_screen(ui) {
        match livi_ui_model::keys::mirror_key(code, &config, ui.get_mirror_shown()) {
            MirrorKey::Leave => {
                crate::video_ui::leave_mirror(ui);
                return true;
            }
            MirrorKey::Show => {
                crate::video_ui::wake_mirror(ui);
                return true;
            }
            MirrorKey::Pass => {}
        }
    }
    if !down {
        if let Some(code) = released(code, &config) {
            client.input(Input::Key { code, down: false });
        }
        return false;
    }
    KEY_REPEAT.set(repeat);
    let ctx = context(ui, repeat);
    let outcome = decide(code, ctx, &config);
    apply(ui, client, code, outcome)
}

pub fn from_core(ui: &AppWindow, client: &Client, name: &str) {
    let config = client.mirror().json["config"].clone();
    let Some(code) = code_for(name, &config) else {
        return;
    };
    ui.invoke_wake_nav();
    if crate::settings_ui::capturing() {
        return;
    }
    if video_steered(ui, &code, &config, false) {
        return;
    }
    KEY_REPEAT.set(false);
    let outcome = decide(&code, context(ui, false), &config);
    if matches!(outcome, Outcome::ToCore(_)) {
        return;
    }
    if !apply(ui, client, &code, outcome) {
        type_key(ui, &code);
    }
}

fn video_steered(ui: &AppWindow, code: &str, config: &serde_json::Value, repeat: bool) -> bool {
    let shown = crate::video_ui::controls_on_screen(ui);
    if shown
        && livi_ui_model::keys::mirror_key(code, config, true) == MirrorKey::Leave
        && crate::video_ui::close_tracks(ui)
    {
        return true;
    }
    let steered = shown && steers(code, config);
    if steered {
        crate::video_ui::steer(ui, code, config, repeat);
    }
    steered
}

fn unbound_media(code: &str) -> Option<(Pressed, MediaControl)> {
    Some(match code {
        "MediaPlayPause" => (Pressed::Play, MediaControl::PlayPause),
        "MediaPlay" => (Pressed::Play, MediaControl::Play),
        "MediaPause" => (Pressed::Play, MediaControl::Pause),
        "MediaTrackNext" => (Pressed::Next, MediaControl::Next),
        "MediaTrackPrevious" => (Pressed::Prev, MediaControl::Prev),
        _ => return None,
    })
}

fn type_key(ui: &AppWindow, code: &str) {
    use slint::platform::{Key, WindowEvent};
    let key = match code {
        "Enter" | "NumpadEnter" => Key::Return,
        "Escape" => Key::Escape,
        "ArrowLeft" => Key::LeftArrow,
        "ArrowRight" => Key::RightArrow,
        "ArrowUp" => Key::UpArrow,
        "ArrowDown" => Key::DownArrow,
        _ => return,
    };
    let text = slint::SharedString::from(key);
    let window = ui.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

thread_local! {
    static DOWN_AS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

fn pressed_as(code: &str, typed: Option<&str>, down: bool, config: &serde_json::Value) -> String {
    DOWN_AS.with_borrow_mut(|held| {
        if down {
            let name = resolve(code, typed, config);
            held.insert(code.to_string(), name.clone());
            name
        } else {
            held.remove(code)
                .unwrap_or_else(|| resolve(code, typed, config))
        }
    })
}

pub fn touched(ui: &AppWindow) {
    crate::video_ui::unfocus(ui);
    let f = ui.global::<Focus>();
    if !f.get_editing() {
        f.set_zone(FocusZone::None);
    }
    let later = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        if let Some(ui) = later.upgrade() {
            ui.invoke_wake_nav();
        }
    });
}

#[cfg(winit)]
pub(crate) fn printed(event: &winit::event::KeyEvent) -> Option<String> {
    match &event.logical_key {
        winit::keyboard::Key::Character(text) => Some(text.to_string()),
        winit::keyboard::Key::Named(named) => Some(format!("{named:?}")),
        _ => None,
    }
}

#[cfg(winit)]
pub fn wire(ui: &AppWindow, client: &Client) {
    let weak = ui.as_weak();
    let client = client.clone();
    ui.window().on_winit_window_event(move |_, event| {
        let Some(ui) = weak.upgrade() else {
            return EventResult::Propagate;
        };
        match event {
            winit::event::WindowEvent::KeyboardInput { event, .. } => {
                let winit::keyboard::PhysicalKey::Code(physical) = event.physical_key else {
                    return EventResult::Propagate;
                };
                let down = event.state == winit::event::ElementState::Pressed;
                let code = format!("{physical:?}");
                let printed = printed(event);
                if key(&ui, &client, &code, printed.as_deref(), down, event.repeat) {
                    EventResult::PreventDefault
                } else {
                    EventResult::Propagate
                }
            }
            winit::event::WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                crate::system_scale_changed(&ui, *scale_factor as f32);
                EventResult::Propagate
            }
            winit::event::WindowEvent::Resized(_) => {
                let later = weak.clone();
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    if let Some(ui) = later.upgrade() {
                        crate::apply_zoom(&ui);
                    }
                });
                EventResult::Propagate
            }
            winit::event::WindowEvent::MouseInput {
                state: winit::event::ElementState::Pressed,
                ..
            }
            | winit::event::WindowEvent::Touch(_) => {
                touched(&ui);
                if let winit::event::WindowEvent::Touch(touch) = event
                    && crate::touch_ui::winit(&ui, &client, touch)
                {
                    return EventResult::PreventDefault;
                }
                EventResult::Propagate
            }
            winit::event::WindowEvent::CursorMoved { position, .. } => {
                crate::cursor_ui::moved(&ui, *position);
                if crate::video_ui::mirror_on_screen(&ui) {
                    crate::video_ui::wake_mirror(&ui);
                }
                ui.invoke_wake_nav();
                EventResult::Propagate
            }
            winit::event::WindowEvent::MouseWheel { .. } => {
                ui.invoke_wake_nav();
                EventResult::Propagate
            }
            _ => EventResult::Propagate,
        }
    });
}

pub fn text_done(ui: &AppWindow) {
    ui.global::<Focus>().set_editing(false);
}
