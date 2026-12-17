// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

#[cfg(not(in_process))]
mod app;
#[cfg(not(in_process))]
#[path = "../../livi-ui/src/bundle.rs"]
mod bundle;
pub mod canbox;
pub mod clock;
#[cfg(not(in_process))]
mod core_process;
#[cfg(winit)]
#[path = "../../livi-ui/src/cursor_ui.rs"]
mod cursor_ui;
#[cfg(target_os = "macos")]
#[path = "../../livi-ui/src/dock_ui.rs"]
mod dock_ui;
#[cfg(kms)]
#[path = "../../livi-ui/src/evdev.rs"]
mod evdev;
#[path = "../../livi-ui/src/files_ui.rs"]
mod files_ui;
mod follow;
#[path = "../../livi-ui/src/fonts.rs"]
mod fonts;
#[path = "../../livi-ui/src/fullscreen.rs"]
mod fullscreen;
#[path = "../../livi-ui/src/icon_ui.rs"]
mod icon_ui;
#[path = "../../livi-ui/src/icons.rs"]
mod icons;
#[path = "../../livi-ui/src/interaction_ui.rs"]
mod interaction_ui;
#[path = "../../livi-ui/src/keyboard_ui.rs"]
mod keyboard_ui;
mod keys_ui;
#[cfg(not(in_process))]
#[path = "../../livi-ui/src/log.rs"]
mod log;
pub mod map_renderer;
#[path = "../../livi-ui/src/media.rs"]
mod media;
#[path = "../../livi-ui/src/media_ui.rs"]
mod media_ui;
#[path = "../../livi-ui/src/overlay_ui.rs"]
mod overlay_ui;
pub mod runtime_ui;
mod settings_ui;
#[cfg(target_os = "macos")]
#[path = "../../livi-ui/src/shape_ui.rs"]
mod shape_ui;
#[path = "../../livi-ui/src/spectrum_ui.rs"]
mod spectrum_ui;
mod touch_ui;
#[path = "../../livi-ui/src/video_ui.rs"]
mod video_ui;

#[cfg(not(in_process))]
pub use app::main;

use std::cell::{Cell, RefCell};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use livi_core_client::{Client, Event, Mirror};
use livi_core_proto::input::{Input, Phase, Point};
pub use livi_core_proto::state::Protocol;
use livi_core_proto::state::{Front, Screen, State};
use serde_json::Value;
use slint::platform::WindowEvent;
use slint::{Color, ModelRc, Timer, TimerMode, VecModel, Weak};

use crate::follow::{Follow, Update};
use livi_ui_model::shell::{Look, Tab, dpi_scale, ui_scale, whole_scale};

slint::include_modules!();

type Kiosk = Box<dyn Fn(bool)>;
type Pick = Box<dyn Fn()>;
type MediaSink = Box<dyn Fn(bool, bool)>;
type NowSink = Box<dyn Fn(&NowPlaying)>;
type ProjectionSink = Box<dyn Fn(Option<Protocol>)>;

thread_local! {
    static CLIENT: RefCell<Option<Client>> = const { RefCell::new(None) };
    static MAIN: RefCell<Option<Weak<AppWindow>>> = const { RefCell::new(None) };
    static KIOSK: RefCell<Option<Kiosk>> = const { RefCell::new(None) };
    static MEDIA_SINK: RefCell<Option<MediaSink>> = const { RefCell::new(None) };
    static NOW_SINK: RefCell<Option<NowSink>> = const { RefCell::new(None) };
    static PROJECTION_SINK: RefCell<Option<ProjectionSink>> = const { RefCell::new(None) };
    static PICK: RefCell<Option<Pick>> = const { RefCell::new(None) };
    static BASE_SCALE: Cell<Option<f32>> = const { Cell::new(None) };
    static ZOOM: Cell<f32> = const { Cell::new(1.0) };
    static SCREEN_MM: Cell<Option<(u32, u32)>> = const { Cell::new(None) };
    static SYNCED_BOTTOM: Cell<Option<u32>> = const { Cell::new(None) };
    static PREVIEW_MODE: Cell<bool> = const { Cell::new(false) };
    static LAST_MAIN_MASK: Cell<Option<livi_ui_model::mask::Mask>> = const { Cell::new(None) };
}

pub(crate) const DOCK_OPEN_LOGICAL: f32 = 190.0;
pub(crate) const DOCK_COLLAPSED_LOGICAL: f32 = 74.0;

pub(crate) fn dock_view_area_bottom(
    win_logical: (f32, f32),
    stream: (u32, u32),
    dock_open_logical: f32,
) -> u32 {
    let (win_w, win_h) = win_logical;
    if win_w <= 1.0 || win_h <= 1.0 || stream.0 == 0 || stream.1 == 0 {
        return 0;
    }
    let sw = f64::from(stream.0);
    let sh = f64::from(stream.1);
    let video_h = f64::from(win_h).min(f64::from(win_w) * sh / sw);
    let bottom_letterbox = (f64::from(win_h) - video_h) / 2.0;
    let overlap = (f64::from(dock_open_logical) - bottom_letterbox).max(0.0);
    if overlap <= 0.0 || video_h <= 0.0 {
        return 0;
    }
    let px = ((overlap / video_h) * sh).ceil() as u32;
    let even = (px + 1) & !1;
    even.min(stream.1 / 2)
}

fn active_dock_bottom(ui: &AppWindow, open: bool) -> u32 {
    let window = ui.window();
    let physical = window.size();
    let scale = window.scale_factor().max(0.1);
    let logical = physical.to_logical(scale);
    let sw = u32::try_from(ui.get_stream_width()).unwrap_or(0);
    let sh = u32::try_from(ui.get_stream_height()).unwrap_or(0);
    dock_view_area_bottom(
        (logical.width, logical.height),
        (sw, sh),
        if open {
            DOCK_OPEN_LOGICAL
        } else {
            DOCK_COLLAPSED_LOGICAL
        },
    )
}

fn mask_data(mask: Option<livi_ui_model::mask::Mask>) -> MaskData {
    let m = mask.unwrap_or_default();
    let int = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    MaskData {
        shown: mask.is_some(),
        width: int(m.width),
        height: int(m.height),
        top: int(m.top),
        bottom: int(m.bottom),
        left: int(m.left),
        right: int(m.right),
    }
}

fn apply_main_mask(ui: &AppWindow, mask: Option<livi_ui_model::mask::Mask>) {
    LAST_MAIN_MASK.set(mask);
    let adjusted = mask.map(|mut m| {
        if !ui.global::<Gx470State>().get_dock_open() {
            m.bottom = active_dock_bottom(ui, false);
        }
        m
    });
    ui.set_main_mask(mask_data(adjusted));
}

fn sync_dock_view_area(ui: &AppWindow) {
    if PREVIEW_MODE.get() {
        return;
    }
    let window = ui.window();
    let physical = window.size();
    let scale = window.scale_factor().max(0.1);
    let logical = physical.to_logical(scale);
    let sw = u32::try_from(ui.get_stream_width()).unwrap_or(0);
    let sh = u32::try_from(ui.get_stream_height()).unwrap_or(0);
    let needed = dock_view_area_bottom(
        (logical.width, logical.height),
        (sw, sh),
        DOCK_OPEN_LOGICAL,
    );
    if needed == 0 || SYNCED_BOTTOM.get() == Some(needed) {
        return;
    }
    CLIENT.with_borrow(|c| {
        let Some(client) = c else { return };
        let (cur_view, cur_safe) = {
            let m = client.mirror();
            (
                m.state.config.projection_view_area_bottom,
                m.state.config.projection_safe_area_bottom,
            )
        };
        if cur_view != needed || cur_safe != 0 {
            SYNCED_BOTTOM.set(Some(needed));
            client.act(livi_core_proto::message::Action::SetConfig {
                patch: serde_json::json!({
                    "projectionViewAreaBottom": needed,
                    "projectionSafeAreaBottom": 0,
                }),
            });
        }
    });
}

pub(crate) fn system_pick() -> bool {
    PICK.with_borrow(|p| p.as_ref().map(|pick| pick()).is_some())
}

pub fn file_picked(path: &std::path::Path) {
    let Some(weak) = MAIN.with_borrow(Clone::clone) else {
        return;
    };
    let Some(client) = CLIENT.with_borrow(Clone::clone) else {
        return;
    };
    settings_ui::file_picked(&weak, &client, path);
}

fn apply_zoom(ui: &AppWindow) {
    let Some(base) = BASE_SCALE.get() else { return };
    let window = ui.window();
    let physical = window.size();
    let base = if (base - 1.0).abs() < 0.01 {
        dpi_scale(
            (physical.width as f32, physical.height as f32),
            SCREEN_MM.get(),
        )
    } else {
        base
    };
    let scale = whole_scale(
        ui_scale(base, ZOOM.get(), physical.height as f32),
        (physical.width, physical.height),
    );
    if (window.scale_factor() - scale).abs() < 0.001 {
        return;
    }
    window.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    window.dispatch_event(WindowEvent::Resized {
        size: physical.to_logical(scale),
    });
    sync_dock_view_area(ui);
}

fn rendering_set_up(ui: &AppWindow) {
    if !attach_video(ui.window(), "main") {
        eprintln!("[gx470-ui] the window has no native handle for the video");
    }
    #[cfg(winit)]
    cursor_ui::start(ui);
    if BASE_SCALE.get().is_none() {
        BASE_SCALE.set(Some(ui.window().scale_factor()));
        let weak = ui.as_weak();
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade() {
                apply_zoom(&ui);
                sync_dock_view_area(&ui);
            }
        });
    } else {
        sync_dock_view_area(ui);
    }
}

#[cfg(winit)]
pub(crate) fn system_scale_changed(ui: &AppWindow, scale: f32) {
    BASE_SCALE.set(Some(scale));
    let weak = ui.as_weak();
    Timer::single_shot(Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            apply_zoom(&ui);
        }
    });
}

static TOKIO_RT: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();

fn shared_tokio_handle() -> Option<tokio::runtime::Handle> {
    TOKIO_RT
        .get_or_init(|| tokio::runtime::Runtime::new().ok())
        .as_ref()
        .map(tokio::runtime::Runtime::handle)
        .cloned()
}

pub(crate) fn sync_livi_theme(ui: &AppWindow, dark: bool) {
    let theme = ui.global::<Theme>();
    theme.set_dark(dark);
    if dark {
        theme.set_primary_override(Color::from_rgb_u8(0xc8, 0xa9, 0x7e));
        theme.set_highlight_override(Color::from_rgb_u8(0xc8, 0xa9, 0x7e));
        theme.set_background_override(Color::from_rgb_u8(0x08, 0x08, 0x0b));
        theme.set_text_override(Color::from_rgb_u8(0xf4, 0xf4, 0xf6));
    } else {
        theme.set_primary_override(Color::from_rgb_u8(0x9e, 0x7a, 0x48));
        theme.set_highlight_override(Color::from_rgb_u8(0x9e, 0x7a, 0x48));
        theme.set_background_override(Color::from_rgb_u8(0xea, 0xed, 0xf2));
        theme.set_text_override(Color::from_rgb_u8(0x10, 0x13, 0x1a));
    }
}

pub(crate) fn apply_gx_theme(ui: &AppWindow, dark: bool) {
    ui.global::<GxTheme>().set_dark(dark);
    sync_livi_theme(ui, dark);
    runtime_ui::notify_theme(dark);
}

fn rgb_or(c: Option<[u8; 3]>, fallback: [u8; 3]) -> Color {
    let [r, g, b] = c.unwrap_or(fallback);
    Color::from_rgb_u8(r, g, b)
}

fn tab(t: Tab) -> TabData {
    let (page, name) = match t {
        Tab::Projection => (Page::Projection, "CropPortraitOutlined"),
        Tab::Telemetry => (Page::Telemetry, "SpeedOutlined"),
        Tab::Media => (Page::Media, "PlayCircleOutlined"),
        Tab::Camera => (Page::Camera, "CameraOutlined"),
        Tab::Settings => (Page::Settings, "SettingsOutlined"),
    };
    TabData {
        page,
        icon: icons::icon(name).unwrap_or_default(),
    }
}

fn apply_look(ui: &AppWindow, look: Look) {
    let gx_dark = ui.global::<GxTheme>().get_dark();
    sync_livi_theme(ui, gx_dark);
    if gx_dark && ui.global::<Gx470State>().get_theme_mode() == "auto" {
        let theme = ui.global::<Theme>();
        theme.set_primary_override(rgb_or(look.primary, [0xc8, 0xa9, 0x7e]));
        theme.set_highlight_override(rgb_or(look.highlight, [0xc8, 0xa9, 0x7e]));
        theme.set_background_override(rgb_or(look.background, [0x08, 0x08, 0x0b]));
        theme.set_text_override(rgb_or(look.text, [0xf4, 0xf4, 0xf6]));
    }
    ui.set_right_hand(look.right_hand);
    ui.set_stream_width(look.stream.0);
    ui.set_stream_height(look.stream.1);
    let tabs: Vec<TabData> = look
        .tabs
        .iter()
        .copied()
        .filter(|t| *t != Tab::Telemetry)
        .map(tab)
        .collect();
    if ui.get_page() != Page::Interaction && !tabs.iter().any(|t| t.page == ui.get_page()) {
        choose(ui, Page::Media);
    }
    ui.set_tabs(ModelRc::from(Rc::new(VecModel::from(tabs))));
    ui.set_projection_icon(tab(Tab::Projection).icon);
    apply_language(ui, &look.language);
    if ZOOM.get() != look.zoom {
        ZOOM.set(look.zoom);
        ui.global::<Ui>().set_zoom(look.zoom);
        apply_zoom(ui);
    }
    if BASE_SCALE.get().is_some() {
        sync_dock_view_area(ui);
    }
}

fn apply_language(ui: &AppWindow, lang: &str) {
    settings_ui::set_language(lang);
    media_ui::set_texts(ui, settings_ui::tr);
    ui.set_no_camera(settings_ui::tr("camera.noCamera", "No camera found").into());
}

fn render_settings(ui: &AppWindow) {
    if ui.get_page() == Page::Settings {
        CLIENT.with_borrow(|c| {
            if let Some(c) = c {
                settings_ui::render(ui, c);
            }
        });
    }
}

fn apply(ui: &AppWindow, update: Update) {
    match update {
        Update::Media(m) => CLIENT.with_borrow(|c| media_ui::apply_media(ui, c.as_ref(), m)),
        Update::Radio(r) => media_ui::apply_radio(ui, *r),
        Update::Line(l) => media_ui::apply_line(ui, l),
        Update::Cd(c) => media_ui::apply_cd(ui, c),
        Update::Files(f) => media_ui::apply_files(ui, *f),
        Update::Sources(list) => media_ui::apply_sources(ui, list),
        Update::Front(front) => match (front, ui.get_page()) {
            (Front::Projection, Page::Interaction) => {
                ui.global::<Gx470State>().set_show_home(false);
                ui.global::<Gx470State>().set_show_map(false);
                interaction_ui::return_to(Page::Projection);
            }
            (_, Page::Interaction) => {}
            (Front::Projection, Page::Projection) => {
                ui.global::<Gx470State>().set_show_home(false);
                ui.global::<Gx470State>().set_show_map(false);
            }
            (Front::Projection, _) => {
                ui.global::<Gx470State>().set_show_home(false);
                ui.global::<Gx470State>().set_show_map(false);
                choose(ui, Page::Projection);
            }
            (Front::Livi, Page::Projection) if ui.get_phone() == PhoneState::Connected => {}
            (_, Page::Projection) => choose(ui, Page::Media),
            _ => {}
        },
        Update::Phone(phone) => {
            ui.set_phone(phone);
            settle_projection_focus(ui);
        }
        Update::Look(look) => apply_look(ui, look),
        Update::ScreenMm(mm) => {
            SCREEN_MM.set(mm);
            apply_zoom(ui);
        }
        #[cfg(target_os = "macos")]
        Update::Shape(w, h) => shape_ui::follow(ui, w, h),
        Update::Silent(on) => media_ui::silent(ui, on),
        Update::Kiosk(on) => {
            fullscreen::follow_main(ui.window(), on);
            KIOSK.with_borrow(|k| {
                if let Some(k) = k {
                    k(on);
                }
            });
        }
        Update::Settings => render_settings(ui),
        Update::Spectrum(bands) => spectrum_ui::draw(ui, &bands),
        Update::Open(path) if interaction_ui::open() && ui.get_page() == Page::Interaction => {
            println!("[gx470-ui] {path} waits for the open question")
        }
        Update::Open(path) => open_path(ui, &path),
        Update::Ask(interaction, update) => {
            if interaction.is_some() {
                ui.global::<Gx470State>().set_show_home(false);
                ui.global::<Gx470State>().set_show_map(false);
            }
            interaction_ui::follow(ui, interaction, *update);
        }
        Update::Key(name) => CLIENT.with_borrow(|c| {
            if let Some(c) = c {
                keys_ui::from_core(ui, c, &name);
            }
        }),
        Update::Volume(level) => overlay_ui::volume(ui, level),
        Update::PhoneName(name) => overlay_ui::phone(ui, &name),
        Update::Camera(found) => ui.set_camera_found(found),
        Update::MainMask(mask) => apply_main_mask(ui, mask),
        Update::ViewArea(area) => ui.set_view_area(view_area(area)),
        Update::Video(video) => video_ui::show(ui, video),
        Update::Mirrored(mirrored) => video_ui::mirrored(ui, mirrored),
        Update::Projection(projection) => PROJECTION_SINK.with_borrow(|s| {
            if let Some(s) = s {
                s(projection);
            }
        }),
        Update::Held(held) => ui.set_held(held),
        Update::Fonts(paths) => {
            if fonts::register(&paths) {
                let lang = settings_ui::language();
                if !lang.is_empty() {
                    apply_language(ui, &lang);
                    render_settings(ui);
                }
                fonts::relayout(ui.window());
            }
        }
    }
}

pub(crate) fn view_area(area: livi_core_proto::config::ViewArea) -> ViewArea {
    let px = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    ViewArea {
        top: px(area.top),
        bottom: px(area.bottom),
        left: px(area.left),
        right: px(area.right),
    }
}

pub fn report_page(ui: &AppWindow) {
    CLIENT.with_borrow(|c| {
        if let Some(c) = c {
            reported(ui, c, ui.get_page());
        }
    });
}

fn open_path(ui: &AppWindow, path: &str) {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let page = match parts.first().copied() {
        None if ui.get_phone() == PhoneState::None => {
            ui.global::<Gx470State>().set_show_home(true);
            ui.global::<Gx470State>().set_show_map(false);
            choose(ui, Page::Media);
            return;
        }
        None | Some("projection") => Page::Projection,
        Some("map") => {
            ui.global::<Gx470State>().set_show_home(false);
            ui.global::<Gx470State>().set_show_map(true);
            choose(ui, Page::Media);
            return;
        }
        Some("telemetry") => {
            ui.global::<Gx470State>().set_show_home(true);
            ui.global::<Gx470State>().set_show_map(false);
            choose(ui, Page::Media);
            return;
        }
        Some("media") => Page::Media,
        Some("camera") => Page::Camera,
        Some("settings") => Page::Settings,
        Some(other) => {
            println!("[gx470-ui] no page for {other}");
            return;
        }
    };
    ui.global::<Gx470State>().set_show_home(false);
    ui.global::<Gx470State>().set_show_map(false);
    if page == Page::Media {
        media_ui::open_path(ui, &format!("/{}", parts.join("/")));
    }
    choose(ui, page);
    if page == Page::Settings {
        CLIENT.with_borrow(|c| {
            if let Some(c) = c {
                settings_ui::open_path(ui, c, &parts[1..].join("/"));
            }
        });
    }
}

pub(crate) fn choose(ui: &AppWindow, page: Page) {
    ui.set_page(page);
    CLIENT.with_borrow(|c| {
        if let Some(c) = c {
            reported(ui, c, page);
        }
    });
}

fn reported(ui: &AppWindow, client: &Client, page: Page) {
    let (front, path) = match page {
        Page::Projection => (Front::Projection, Some("/".into())),
        Page::Telemetry | Page::Media => (Front::Livi, Some(media_ui::path(ui))),
        Page::Camera => (Front::Camera, Some("/camera".into())),
        Page::Settings => (Front::Livi, Some("/settings".into())),
        Page::Interaction => (Front::Livi, None),
    };
    if page != Page::Interaction {
        interaction_ui::left();
    }
    client.show(Screen::Main, front);
    if let Some(path) = path {
        client.path(&path);
    }
    client.spectrum(page == Page::Media && ui.get_show_spectrum());
    media_ui::follow(ui);
    if page != Page::Settings {
        settings_ui::leave(ui, client);
    }
    settle_projection_focus(ui);
}

fn settle_projection_focus(ui: &AppWindow) {
    if ui.get_page() == Page::Projection && ui.get_phone() == PhoneState::Streaming {
        ui.global::<Focus>().set_zone(FocusZone::None);
    }
}

fn send_touch(client: &Client, phase: TouchPhase, x: f32, y: f32) {
    let phase = match phase {
        TouchPhase::Down => Phase::Down,
        TouchPhase::Move => Phase::Move,
        TouchPhase::Up => Phase::Up,
        TouchPhase::Cancel => Phase::Cancel,
    };
    client.input(Input::Pointer {
        screen: Screen::Main,
        points: vec![Point {
            id: 0,
            x: f64::from(x.clamp(0.0, 1.0)),
            y: f64::from(y.clamp(0.0, 1.0)),
            phase,
        }],
    });
}

pub(crate) fn attach_video(window: &slint::Window, screen: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(h) = window.window_handle().window_handle()
            && let RawWindowHandle::AppKit(h) = h.as_raw()
        {
            livi_video_view::set_window(screen, h.ns_view.as_ptr() as usize);
            return true;
        }
        false
    }
    #[cfg(kms)]
    {
        use std::os::fd::AsRawFd;
        let _ = window;
        let Some(fd) = i_slint_backend_linuxkms::drm_device() else {
            return false;
        };
        livi_video_view::set_window(screen, fd.as_raw_fd() as usize);
        true
    }
    #[cfg(not(ui_video))]
    {
        let _ = (window, screen);
        true
    }
}

fn follow_core(weak: Weak<AppWindow>) -> impl FnMut(Event, &Mutex<Mirror>) + Send + 'static {
    let mut follow = Follow::default();
    move |ev, mirror| {
        let read = || mirror.lock().unwrap_or_else(|e| e.into_inner());
        let mut updates = match ev {
            Event::Welcome { version } => {
                println!("[gx470-ui] core {version}");
                follow.changed(None, &read().state)
            }
            Event::Changed(keys) => follow.changed(Some(&keys), &read().state),
            Event::Spectrum(bands) => vec![Update::Spectrum(bands)],
            Event::OpenPage(path) => vec![Update::Open(path)],
            Event::Key(name) => vec![Update::Key(name)],
            Event::Gone(why) => {
                eprintln!("[gx470-ui] core gone: {why}");
                return;
            }
        };
        if updates.is_empty() {
            return;
        }
        follow.decode(&mut updates);
        let weak = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            updates.into_iter().for_each(|u| apply(&ui, u));
        });
    }
}

fn snapshot_later(weak: Weak<AppWindow>, path: String) {
    let wait = std::env::var("GX470_UI_SNAPSHOT_MS")
        .or_else(|_| std::env::var("LIVI_UI_SNAPSHOT_MS"))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1000);
    let exit_after = std::env::var("GX470_UI_SNAPSHOT_EXIT").is_ok_and(|v| v == "1");
    Timer::single_shot(Duration::from_millis(wait), move || {
        if let Some(ui) = weak.upgrade() {
            let size = ui.window().size();
            println!(
                "[gx470-ui] window {}x{} at scale {}",
                size.width,
                size.height,
                ui.window().scale_factor()
            );
            if let Ok(buf) = ui.window().take_snapshot() {
                let saved = image::RgbaImage::from_raw(
                    buf.width(),
                    buf.height(),
                    buf.as_bytes().to_vec(),
                )
                .map(|img| img.save(&path));
                println!("[gx470-ui] snapshot {path}: {}", matches!(saved, Some(Ok(()))));
            }
        }
        if exit_after {
            let _ = slint::quit_event_loop();
        }
    });
}

fn wire(ui: &AppWindow, client: &Client) {
    let weak = ui.as_weak();
    ui.on_page_chosen({
        let weak = weak.clone();
        let c = client.clone();
        move |page| {
            if let Some(ui) = weak.upgrade() {
                if page == Page::Media {
                    media_ui::chosen(&ui);
                }
                reported(&ui, &c, page);
                if page == Page::Settings {
                    settings_ui::reset_to_root(&ui, &c);
                }
            }
        }
    });
    ui.on_touch({
        let c = client.clone();
        move |phase, x, y| send_touch(&c, phase, x, y)
    });
    media_ui::wire(ui, client);
    ui.on_spectrum_changed({
        let c = client.clone();
        move |on| c.spectrum(on)
    });
    interaction_ui::wire(ui, client);
    ui.global::<Gx470State>().on_open_settings_path({
        let weak = ui.as_weak();
        let c = client.clone();
        move |path| {
            if let Some(ui) = weak.upgrade() {
                ui.global::<Gx470State>().set_show_home(false);
                ui.global::<Gx470State>().set_show_map(false);
                choose(&ui, Page::Settings);
                settings_ui::open_path(&ui, &c, &path);
            }
        }
    });
    ui.global::<Gx470State>().on_dock_toggled({
        let weak = ui.as_weak();
        let c = client.clone();
        move |open| {
            let Some(ui) = weak.upgrade() else { return };
            let bottom = active_dock_bottom(&ui, open);
            apply_main_mask(&ui, LAST_MAIN_MASK.get());
            if !PREVIEW_MODE.get() {
                c.act(livi_core_proto::message::Action::SetProjectionBottom {
                    bottom,
                    collapsed: !open,
                });
            }
        }
    });
}

pub fn key(code: &str, printed: Option<&str>, down: bool, repeat: bool) {
    let Some(ui) = MAIN.with_borrow(|m| m.as_ref().and_then(Weak::upgrade)) else {
        return;
    };
    CLIENT.with_borrow(|c| {
        if let Some(c) = c {
            keys_ui::key(&ui, c, code, printed, down, repeat);
        }
    });
}

pub fn set_media_sink(sink: impl Fn(bool, bool) + 'static) {
    MEDIA_SINK.with_borrow_mut(|s| *s = Some(Box::new(sink)));
}

pub(crate) fn media_state(playing: bool, audible: bool) {
    MEDIA_SINK.with_borrow(|s| {
        if let Some(s) = s {
            s(playing, audible);
        }
    });
}

pub fn set_projection_sink(sink: impl Fn(Option<Protocol>) + 'static) {
    PROJECTION_SINK.with_borrow_mut(|s| *s = Some(Box::new(sink)));
}

pub struct NowPlaying<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub duration_ms: f64,
    pub artwork: Option<(&'a [u8], u32, u32)>,
}

pub fn set_now_playing_sink(sink: impl Fn(&NowPlaying) + 'static) {
    NOW_SINK.with_borrow_mut(|s| *s = Some(Box::new(sink)));
}

pub(crate) fn now_playing(now: &NowPlaying) {
    NOW_SINK.with_borrow(|s| {
        if let Some(s) = s {
            s(now);
        }
    });
}

pub fn media(code: i32) {
    use livi_core_proto::message::MediaControl;
    use livi_ui_model::media::Pressed;
    let (which, control) = match code {
        0 => (Pressed::Play, MediaControl::PlayPause),
        1 => (Pressed::Play, MediaControl::Play),
        2 => (Pressed::Play, MediaControl::Pause),
        3 => (Pressed::Next, MediaControl::Next),
        4 => (Pressed::Prev, MediaControl::Prev),
        _ => return,
    };
    let Some(ui) = MAIN.with_borrow(|m| m.as_ref().and_then(Weak::upgrade)) else {
        return;
    };
    CLIENT.with_borrow(|c| {
        if let Some(c) = c {
            media_ui::act(&ui, c, which, control);
        }
    });
}

fn own_panel(ui: &AppWindow) {
    ui.set_keep_safe_area(false);
}

pub fn run(
    connect: impl FnOnce() -> std::io::Result<UnixStream>,
    fixture: Option<Value>,
    kiosk: impl Fn(bool) + 'static,
    pick: Option<Pick>,
    full_panel: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    KIOSK.with_borrow_mut(|k| *k = Some(Box::new(kiosk)));
    PICK.with_borrow_mut(|p| *p = pick);
    let ui = AppWindow::new()?;
    #[cfg(kms)]
    fonts::stand_in_generics();
    #[cfg(target_os = "android")]
    fonts::system_fallbacks();
    slint::set_xdg_app_id(
        std::env::var("LIVI_OUTPUT_APP_ID").unwrap_or_else(|_| "dev.f-io.livi".into()),
    )?;
    ui.set_clock(clock::now_text().into());
    ui.global::<Gx470State>()
        .set_date_text(clock::date_text().into());
    let preview = fixture.is_some();
    PREVIEW_MODE.set(preview);
    ui.global::<Gx470State>().set_preview_mode(preview);

    let mut _peer = None;
    let stream = if fixture.is_some() {
        let (ours, theirs) = UnixStream::pair()?;
        _peer = Some(theirs);
        ours
    } else {
        connect()?
    };
    let weak = ui.as_weak();
    let client = Client::start(stream, "GX470-UI", follow_core(weak.clone()))?;
    CLIENT.with_borrow_mut(|c| *c = Some(client.clone()));
    MAIN.with_borrow_mut(|m| *m = Some(weak.clone()));
    let lang = client.mirror().state.config.language.clone();
    settings_ui::wire(&ui, &client, &lang);
    keyboard_ui::wire(&ui);
    if full_panel {
        own_panel(&ui);
    }
    #[cfg(winit)]
    keys_ui::wire(&ui, &client);
    #[cfg(not(winit))]
    touch_ui::wire(&ui, &client);
    video_ui::wire(&ui, &client);
    if let Some(rt) = shared_tokio_handle() {
        let _ = runtime_ui::wire(&ui, &rt, preview);
        canbox::wire(&ui, &rt, preview);
    }
    wire(&ui, &client);
    if let Some(state) = fixture {
        let mut mirror = client.mirror();
        *mirror = Mirror::new(State::filled(state));
        let updates = Follow::default().changed(None, &mirror.state);
        drop(mirror);
        updates.into_iter().for_each(|u| apply(&ui, u));
    }

    let clock_timer = Timer::default();
    clock_timer.start(TimerMode::Repeated, Duration::from_secs(1), {
        let weak = weak.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_clock(clock::now_text().into());
                ui.global::<Gx470State>()
                    .set_date_text(clock::date_text().into());
            }
        }
    });

    let fullscreen_timer = Timer::default();
    fullscreen_timer.start(TimerMode::Repeated, Duration::from_millis(250), {
        let weak = weak.clone();
        let client = client.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                fullscreen::poll_main(ui.window(), &client);
            }
        }
    });

    let notified = ui.window().set_rendering_notifier({
        let weak = weak.clone();
        move |state, _| {
            if let (slint::RenderingState::RenderingSetup, Some(ui)) = (state, weak.upgrade()) {
                rendering_set_up(&ui);
            }
        }
    });
    if let Err(slint::SetRenderingNotifierError::Unsupported) = notified {
        let weak = weak.clone();
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade() {
                rendering_set_up(&ui);
            }
        });
    } else {
        notified?;
    }
    if let Some((w, h)) = std::env::var("LIVI_UI_SIZE")
        .ok()
        .and_then(|s| {
            s.split_once('x')
                .map(|(w, h)| (w.parse().ok(), h.parse().ok()))
        })
        .and_then(|(w, h)| Some((w?, h?)))
    {
        ui.window().set_size(slint::LogicalSize::new(w, h));
    }
    #[cfg(target_os = "macos")]
    dock_ui::keep(&ui);
    ui.show()?;
    #[cfg(target_os = "macos")]
    shape_ui::apply(&ui);
    reported(&ui, &client, ui.get_page());
    if std::env::var("GX470_UI_DOCK").is_ok_and(|v| v == "collapsed") {
        ui.global::<Gx470State>().set_dock_open(false);
    }
    if let Ok(theme) = std::env::var("GX470_UI_THEME") {
        match theme.as_str() {
            "light" => {
                ui.global::<Gx470State>().set_theme_mode("light".into());
                apply_gx_theme(&ui, false);
            }
            "dark" => {
                ui.global::<Gx470State>().set_theme_mode("dark".into());
                apply_gx_theme(&ui, true);
            }
            "auto" => {
                ui.global::<Gx470State>().set_theme_mode("auto".into());
                let dark = ui.global::<Gx470State>().get_headlights_on();
                apply_gx_theme(&ui, dark);
            }
            _ => {}
        }
    }
    if let Ok(page) = std::env::var("LIVI_UI_PAGE") {
        if page == "home" {
            ui.global::<Gx470State>().set_show_home(true);
            ui.global::<Gx470State>().set_show_map(false);
            choose(&ui, Page::Media);
        } else if page == "map" {
            ui.global::<Gx470State>().set_show_home(false);
            ui.global::<Gx470State>().set_show_map(true);
            choose(&ui, Page::Media);
        } else {
            if page == "ytm" {
                ui.global::<Gx470YtmState>().set_active(true);
                runtime_ui::set_ytm_active(true);
            } else if page == "livi-media" {
                ui.global::<Gx470YtmState>().set_active(false);
                runtime_ui::set_ytm_active(false);
            }
            let page = match page.as_str() {
                "projection" => Page::Projection,
                "settings" => Page::Settings,
                "camera" => Page::Camera,
                _ => Page::Media,
            };
            ui.global::<Gx470State>().set_show_home(false);
            ui.global::<Gx470State>().set_show_map(false);
            choose(&ui, page);
            if page == Page::Settings {
                settings_ui::open_path(
                    &ui,
                    &client,
                    &std::env::var("LIVI_UI_SETTINGS").unwrap_or_default(),
                );
            }
        }
    }
    if let Ok(path) = std::env::var("GX470_UI_SNAPSHOT").or_else(|_| std::env::var("LIVI_UI_SNAPSHOT")) {
        snapshot_later(weak.clone(), path);
    }
    slint::run_event_loop_until_quit()?;
    let _ = ui.hide();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_dock_view_area_bottom_for_portrait_and_landscape() {
        assert_eq!(
            dock_view_area_bottom((540.0, 960.0), (1080, 1920), DOCK_OPEN_LOGICAL),
            380
        );
        assert_eq!(
            dock_view_area_bottom((540.0, 960.0), (1080, 1920), DOCK_COLLAPSED_LOGICAL),
            148
        );
        assert_eq!(
            dock_view_area_bottom((450.0, 800.0), (1080, 1920), DOCK_OPEN_LOGICAL),
            456
        );
        assert_eq!(
            dock_view_area_bottom((540.0, 960.0), (1280, 720), DOCK_OPEN_LOGICAL),
            0
        );
    }
}
