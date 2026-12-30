// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#[cfg(not(in_process))]
mod app;
#[cfg(not(in_process))]
mod bundle;
pub mod clock;
#[cfg(not(in_process))]
mod core_process;
#[cfg(winit)]
mod cursor_ui;
mod dashboard_ui;
#[cfg(target_os = "macos")]
mod dock_ui;
#[cfg(kms)]
mod evdev;
mod files_ui;
mod follow;
mod fonts;
mod front;
mod fullscreen;
mod icon_ui;
mod icons;
mod interaction_ui;
mod keyboard_ui;
mod keys_ui;
#[cfg(not(in_process))]
mod log;
mod media;
mod media_ui;
mod overlay_ui;
mod secondary;
mod settings_ui;
#[cfg(target_os = "macos")]
mod shape_ui;
mod spectrum_ui;
mod touch_ui;
mod video_ui;

#[cfg(not(in_process))]
pub use app::main;

use std::cell::{Cell, RefCell};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

use livi_core_client::{Client, Event, Mirror};
use livi_core_proto::input::{Input, Phase, Point};
pub use livi_core_proto::state::Protocol;
use livi_core_proto::state::{Front, Screen, State};
use serde_json::Value;
use slint::platform::WindowEvent;
use slint::{Color, Model, ModelRc, Timer, TimerMode, VecModel, Weak};

use crate::follow::{Follow, Update};
use crate::front::Go;
use livi_ui_model::shell::{Look, Tab, dpi_scale, ui_scale, whole_scale};

slint::include_modules!();

type Kiosk = Box<dyn Fn(bool)>;
type Pick = Box<dyn Fn()>;
type Copier = Box<dyn Fn(&str)>;
type MediaSink = Box<dyn Fn(bool, bool)>;
type NowSink = Box<dyn Fn(&NowPlaying)>;
type ProjectionSink = Box<dyn Fn(Option<Protocol>)>;

thread_local! {
    static CLIENT: RefCell<Option<Client>> = const { RefCell::new(None) };
    static MAIN: RefCell<Option<Weak<AppWindow>>> = const { RefCell::new(None) };
    static BEFORE_CAMERA: Cell<Option<Page>> = const { Cell::new(None) };
    static KIOSK: RefCell<Option<Kiosk>> = const { RefCell::new(None) };
    static MEDIA_SINK: RefCell<Option<MediaSink>> = const { RefCell::new(None) };
    static NOW_SINK: RefCell<Option<NowSink>> = const { RefCell::new(None) };
    static PROJECTION_SINK: RefCell<Option<ProjectionSink>> = const { RefCell::new(None) };
    static PICK_STICK: RefCell<Option<Pick>> = const { RefCell::new(None) };
    static PICK: RefCell<Option<Pick>> = const { RefCell::new(None) };
    static COPIER: RefCell<Option<Copier>> = const { RefCell::new(None) };
    static BASE_SCALE: Cell<Option<f32>> = const { Cell::new(None) };
    static ZOOM: Cell<f32> = const { Cell::new(1.0) };
    static SCREEN_MM: Cell<Option<(u32, u32)>> = const { Cell::new(None) };
}

pub(crate) fn system_pick() -> bool {
    PICK.with_borrow(|p| p.as_ref().map(|pick| pick()).is_some())
}

pub fn set_stick_picker(pick: impl Fn() + 'static) {
    PICK_STICK.with_borrow_mut(|p| *p = Some(Box::new(pick)));
}

pub(crate) fn pick_stick() {
    PICK_STICK.with_borrow(|p| {
        if let Some(pick) = p {
            pick();
        }
    });
}

pub fn set_copier(copy: impl Fn(&str) + 'static) {
    COPIER.with_borrow_mut(|c| *c = Some(Box::new(copy)));
}

pub(crate) fn copy(text: &str) {
    COPIER.with_borrow(|c| {
        if let Some(copy) = c {
            copy(text);
        }
    });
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

pub(crate) fn apply_zoom(ui: &AppWindow) {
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
}

fn rendering_set_up(ui: &AppWindow) {
    if !attach_video(ui.window(), "main") {
        eprintln!("[ui] the window has no native handle for the video");
    }
    #[cfg(winit)]
    cursor_ui::start(ui);
    if BASE_SCALE.get().is_none() {
        BASE_SCALE.set(Some(ui.window().scale_factor()));
        let weak = ui.as_weak();
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade() {
                apply_zoom(&ui);
            }
        });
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

fn rgb(c: Option<[u8; 3]>) -> Color {
    c.map_or(Color::from_argb_u8(0, 0, 0, 0), |[r, g, b]| {
        Color::from_rgb_u8(r, g, b)
    })
}

fn tab(t: Tab) -> TabData {
    let (page, name) = match t {
        Tab::Projection => (Page::Projection, "CropPortraitOutlined"),
        Tab::Media => (Page::Media, "PlayCircleOutlined"),
        Tab::Dashboard => (Page::Dashboard, "SpeedOutlined"),
        Tab::Camera => (Page::Camera, "CameraOutlined"),
        Tab::Settings => (Page::Settings, "SettingsOutlined"),
    };
    TabData {
        page,
        icon: icons::icon(name).unwrap_or_default(),
    }
}

fn apply_look(ui: &AppWindow, look: Look) {
    let theme = ui.global::<Theme>();
    theme.set_dark(look.dark);
    theme.set_primary_override(rgb(look.primary));
    theme.set_highlight_override(rgb(look.highlight));
    theme.set_background_override(rgb(look.background));
    theme.set_text_override(rgb(look.text));
    ui.set_right_hand(look.right_hand);
    ui.set_stream_width(look.stream.0);
    ui.set_stream_height(look.stream.1);
    let page = ui.get_page();
    let shown_before = ui.get_tabs().row_count() == 0 || has_tab(ui, page);
    let tabs: Vec<TabData> = look.tabs.iter().copied().map(tab).collect();
    ui.set_tabs(ModelRc::from(Rc::new(VecModel::from(tabs))));
    if page != Page::Interaction && shown_before && !has_tab(ui, page) {
        open_landing(ui);
    }
    ui.set_projection_icon(tab(Tab::Projection).icon);
    secondary::theme(ui);
    apply_language(ui, &look.language);
    if ZOOM.get() != look.zoom {
        ZOOM.set(look.zoom);
        ui.global::<Ui>().set_zoom(look.zoom);
        apply_zoom(ui);
    }
}

fn apply_language(ui: &AppWindow, lang: &str) {
    settings_ui::set_language(lang);
    secondary::set_texts();
    media_ui::set_texts(ui, settings_ui::tr);
    video_ui::render_tracks(ui);
    dashboard_ui::set_texts(&ui.global::<DashState>(), settings_ui::tr);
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
    let media = matches!(
        update,
        Update::Media(_)
            | Update::Radio(_)
            | Update::Line(_)
            | Update::Cd(_)
            | Update::Files(_)
            | Update::Sources(_)
            | Update::Look(_)
            | Update::Open(_)
            | Update::Fonts(_)
    );
    match update {
        Update::Media(m) => media_ui::apply_media(ui, m),
        Update::Radio(r) => media_ui::apply_radio(ui, *r),
        Update::Line(l) => media_ui::apply_line(ui, l),
        Update::Cd(c) => media_ui::apply_cd(ui, c),
        Update::Files(f) => media_ui::apply_files(ui, *f),
        Update::Sources(list) => media_ui::apply_sources(ui, list),
        Update::Dash(d) => {
            let before = dashboard_ui::map_shown(ui);
            dashboard_ui::apply(ui, *d);
            if ui.get_page() == Page::Dashboard && dashboard_ui::map_shown(ui) != before {
                report_page(ui);
            }
        }
        Update::DashOn(screen, d) => CLIENT.with_borrow(|c| {
            if let Some(c) = c {
                secondary::dash(c, screen, *d);
            }
        }),
        Update::Secondary(list) => CLIENT.with_borrow(|c| {
            if let Some(c) = c {
                secondary::follow(ui, c, list);
            }
        }),
        Update::Front(front) => follow_front(ui, front),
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
        Update::Spectrum(bands) => {
            if ui.get_page() == Page::Media && ui.get_show_spectrum() {
                spectrum_ui::draw(
                    ui.window(),
                    &ui.global::<SpectrumState>(),
                    ui.global::<Theme>().get_highlight(),
                    &bands,
                );
            }
            secondary::spectrum(&bands);
        }
        Update::Open(path) if interaction_ui::open() && ui.get_page() == Page::Interaction => {
            println!("[ui] {path} waits for the open question")
        }
        Update::Open(path) => open_path(ui, &path),
        Update::Ask(interaction, update) => interaction_ui::follow(ui, interaction, *update),
        Update::Key(name) => CLIENT.with_borrow(|c| {
            if let Some(c) = c {
                keys_ui::from_core(ui, c, &name);
            }
        }),
        Update::Volume(level) => overlay_ui::volume(ui, level),
        Update::PhoneName(name) => overlay_ui::phone(ui, &name),
        Update::Camera(found) => {
            ui.set_camera_found(found);
            secondary::camera(found);
        }
        Update::MainMask(mask) => ui.set_main_mask(dashboard_ui::mask_data(mask)),
        Update::ViewArea(area) => ui.set_view_area(view_area(area)),
        Update::Video(video) => video_ui::show(ui, video),
        Update::Tracks(tracks) => video_ui::show_tracks(ui, tracks),
        Update::Caption(text) => video_ui::show_caption(ui, &text),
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
                secondary::relayout();
            }
        }
    }
    if media {
        secondary::media(ui);
    }
}

pub(crate) fn want_spectrum(ui: &AppWindow) {
    let on = ui.get_page() == Page::Media && ui.get_show_spectrum() || secondary::spectrum_shown();
    CLIENT.with_borrow(|c| {
        if let Some(c) = c {
            c.spectrum(on);
        }
    });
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
        None | Some("projection") => Page::Projection,
        Some("media") => Page::Media,
        Some("dashboard") => Page::Dashboard,
        Some("camera") => Page::Camera,
        Some("settings") => Page::Settings,
        Some(other) => {
            println!("[ui] no page for {other}");
            return;
        }
    };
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

fn has_tab(ui: &AppWindow, page: Page) -> bool {
    ui.get_tabs().iter().any(|t| t.page == page)
}

pub(crate) fn open_landing(ui: &AppWindow) {
    let first = ui.get_tabs().iter().find(|t| t.page != Page::Projection);
    open_tab(ui, first.map_or(Page::Settings, |t| t.page));
}

fn open_tab(ui: &AppWindow, page: Page) {
    if page == Page::Media {
        media_ui::chosen(ui);
    }
    choose(ui, page);
    if page == Page::Settings {
        CLIENT.with_borrow(|c| {
            if let Some(c) = c {
                settings_ui::reset_to_root(ui, c);
            }
        });
    }
}

fn follow_front(ui: &AppWindow, front: Front) {
    let now = front::Now {
        page: ui.get_page(),
        streaming: ui.get_phone() == PhoneState::Streaming,
        ask_open: interaction_ui::open(),
        after_ask: interaction_ui::returns_to(),
    };
    let mut back = BEFORE_CAMERA.take();
    let go = front::follow(front, &now, &mut back);
    BEFORE_CAMERA.set(back);
    match go {
        Go::Stay => {}
        Go::Landing => open_landing(ui),
        Go::Open(page) => choose(ui, page),
        Go::Ask { then } => interaction_ui::show(ui, then),
        Go::AfterAsk(page) => interaction_ui::return_to(page),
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
        Page::Dashboard if dashboard_ui::map_shown(ui) => {
            (Front::Cluster, Some("/dashboard".into()))
        }
        Page::Dashboard => (Front::Livi, Some("/dashboard".into())),
        Page::Media => (Front::Livi, Some(media_ui::path(ui))),
        Page::Camera => (Front::Camera, Some("/camera".into())),
        Page::Settings => (Front::Livi, Some("/settings".into())),
        Page::Interaction => (Front::Livi, None),
    };
    let reversing = page == Page::Camera && BEFORE_CAMERA.get().is_some();
    if page != Page::Interaction && !reversing {
        interaction_ui::left();
    }
    client.show(Screen::Main, front);
    if let Some(path) = path {
        client.path(&path);
    }
    want_spectrum(ui);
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

pub(crate) fn detach_video(screen: &str) {
    #[cfg(ui_video)]
    livi_video_view::set_window(screen, 0);
    #[cfg(not(ui_video))]
    let _ = screen;
}

fn follow_core(weak: Weak<AppWindow>) -> impl FnMut(Event, &Mutex<Mirror>) + Send + 'static {
    let mut follow = Follow::default();
    move |ev, mirror| {
        let read = || mirror.lock().unwrap_or_else(|e| e.into_inner());
        let mut updates = match ev {
            Event::Welcome { version } => {
                println!("[ui] core {version}");
                follow.changed(None, &read().state)
            }
            Event::Changed(keys) => follow.changed(Some(&keys), &read().state),
            Event::Spectrum(bands) => vec![Update::Spectrum(bands)],
            Event::OpenPage(path) => vec![Update::Open(path)],
            Event::Key(name) => vec![Update::Key(name)],
            Event::Gone(why) => {
                eprintln!("[ui] core gone: {why}");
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
    let wait = std::env::var("LIVI_UI_SNAPSHOT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3000);
    Timer::single_shot(Duration::from_millis(wait), move || {
        let Some(ui) = weak.upgrade() else { return };
        let size = ui.window().size();
        println!(
            "[ui] window {}x{} at scale {}",
            size.width,
            size.height,
            ui.window().scale_factor()
        );
        let Ok(buf) = ui.window().take_snapshot() else {
            return;
        };
        let saved = image::RgbaImage::from_raw(buf.width(), buf.height(), buf.as_bytes().to_vec())
            .map(|img| img.save(&path));
        println!("[ui] snapshot {path}: {}", matches!(saved, Some(Ok(()))));
    });
}

fn wire(ui: &AppWindow, client: &Client) {
    let weak = ui.as_weak();
    ui.on_page_chosen({
        let weak = weak.clone();
        move |page| {
            if let Some(ui) = weak.upgrade() {
                open_tab(&ui, page);
            }
        }
    });
    ui.on_touch({
        let c = client.clone();
        move |phase, x, y| send_touch(&c, phase, x, y)
    });
    media_ui::wire(ui, client);
    ui.on_spectrum_changed({
        let weak = weak.clone();
        move |_| {
            if let Some(ui) = weak.upgrade() {
                want_spectrum(&ui);
            }
        }
    });
    dashboard_ui::wire(&ui.global::<DashState>(), client);
    ui.global::<DashState>().on_band({
        let weak = ui.as_weak();
        let c = client.clone();
        move |b| {
            if let Some(ui) = weak.upgrade() {
                dashboard_ui::band(&c, Screen::Main, ui.window(), b);
            }
        }
    });
    interaction_ui::wire(ui, client);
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

pub fn seek_step(steps: i32) {
    if let Some(ui) = MAIN.with_borrow(|m| m.as_ref().and_then(Weak::upgrade)) {
        media_ui::step(&ui, steps);
    }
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
    #[cfg(target_os = "ios")]
    defer_system_gestures(ui);
}

// Slint's Skia renderer sends no rendering notifier on iOS, so the winit window is awaited instead.
#[cfg(target_os = "ios")]
fn defer_system_gestures(ui: &AppWindow) {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::platform::ios::{ScreenEdge, WindowExtIOS};
    let weak = ui.as_weak();
    let _ = slint::spawn_local(async move {
        let Some(ui) = weak.upgrade() else { return };
        let Ok(window) = ui.window().winit_window().await else {
            eprintln!("[ui] no winit window to hide the home indicator in");
            return;
        };
        window.set_prefers_home_indicator_hidden(true);
        window.set_preferred_screen_edges_deferring_system_gestures(ScreenEdge::ALL);
    });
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
    clock::show(&ui.global::<DashState>());

    let mut _peer = None;
    let stream = if fixture.is_some() {
        let (ours, theirs) = UnixStream::pair()?;
        _peer = Some(theirs);
        ours
    } else {
        connect()?
    };
    let weak = ui.as_weak();
    let client = Client::start(stream, "LIVI", follow_core(weak.clone()))?;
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
                clock::show(&ui.global::<DashState>());
                secondary::tick_clock();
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
                secondary::poll_fullscreen(&client);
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
    // The software renderer has no notifier, its window is set up once the event loop runs.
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
    if let Ok(page) = std::env::var("LIVI_UI_PAGE") {
        let page = match page.as_str() {
            "projection" => Page::Projection,
            "settings" => Page::Settings,
            "dashboard" => Page::Dashboard,
            _ => Page::Media,
        };
        choose(&ui, page);
        if page == Page::Settings {
            settings_ui::open_path(
                &ui,
                &client,
                &std::env::var("LIVI_UI_SETTINGS").unwrap_or_default(),
            );
        }
    }
    if let Ok(path) = std::env::var("LIVI_UI_SNAPSHOT") {
        snapshot_later(weak.clone(), path);
    }
    slint::run_event_loop_until_quit()?;
    let _ = ui.hide();
    Ok(())
}
