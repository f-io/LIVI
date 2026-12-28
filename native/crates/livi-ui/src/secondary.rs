// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::cell::RefCell;

use livi_core_client::Client;
use livi_core_proto::state::{Front, Screen};
use livi_ui_model::dashboard::screens::{Secondary, name};
use livi_ui_model::shell::Tab;
#[cfg(winit)]
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, VecModel};

use crate::dashboard_ui::{DashView, fill};
use crate::fullscreen::{Tracked, in_compositor};
use crate::{
    AppWindow, DabState, DashState, MediaText, Page, SecondaryWindow, SpectrumState, Theme,
};

struct Open {
    spec: Secondary,
    window: SecondaryWindow,
    map: bool,
    front: Option<Front>,
    fullscreen: Option<Tracked>,
}

impl Open {
    fn on(&self, page: Page) -> bool {
        self.window.get_page() == page && self.window.get_tabs().iter().any(|t| t.page == page)
    }

    fn set_tabs(&self) {
        let w = &self.window;
        let tabs: Vec<_> = self.spec.tabs.iter().copied().map(crate::tab).collect();
        w.set_tabs(ModelRc::new(VecModel::from(tabs)));
        if !self.on(w.get_page()) {
            let landing = [Tab::Dashboard, Tab::Media, Tab::Camera]
                .into_iter()
                .find(|t| self.spec.tabs.contains(t));
            if let Some(tab) = landing {
                w.set_page(crate::tab(tab).page);
            }
        }
    }

    fn report(&mut self, client: &Client) {
        let front = if self.on(Page::Camera) {
            Front::Camera
        } else if self.map && self.on(Page::Dashboard) {
            Front::Cluster
        } else {
            Front::Livi
        };
        if self.front != Some(front) {
            self.front = Some(front);
            client.show(self.spec.screen, front);
        }
    }
}

thread_local! {
    static OPEN: RefCell<Vec<Open>> = const { RefCell::new(Vec::new()) };
}

fn title(screen: Screen) -> String {
    if in_compositor() {
        format!("livi:{}", name(screen))
    } else {
        match screen {
            Screen::Cluster => "Cluster".into(),
            Screen::Aux => "Auxiliary".into(),
            Screen::Main => "LIVI".into(),
        }
    }
}

fn copy_theme(main: &AppWindow, w: &SecondaryWindow) {
    let from = main.global::<Theme>();
    let to = w.global::<Theme>();
    to.set_dark(from.get_dark());
    to.set_primary_override(from.get_primary_override());
    to.set_highlight_override(from.get_highlight_override());
    to.set_background_override(from.get_background_override());
    to.set_text_override(from.get_text_override());
    w.set_right_hand(main.get_right_hand());
}

fn open(main: &AppWindow, client: &Client, spec: &Secondary) -> Option<SecondaryWindow> {
    let w = SecondaryWindow::new().ok()?;
    crate::dashboard_ui::wire(&w.global::<DashState>(), client);
    w.global::<DashState>().on_band({
        let weak = w.as_weak();
        let c = client.clone();
        let screen = spec.screen;
        move |b| {
            if let Some(w) = weak.upgrade() {
                crate::dashboard_ui::band(&c, screen, w.window(), b);
            }
        }
    });
    w.set_window_title(title(spec.screen).into());
    w.set_camera_found(main.get_camera_found());
    w.set_view_area(crate::view_area(spec.view_area));
    copy_theme(main, &w);
    set_window_texts(&w);
    wire_media(main, client, &w, spec.screen);
    crate::clock::show(&w.global::<DashState>());
    let window = w.window();
    match spec.bounds.as_ref().filter(|_| !in_compositor()) {
        Some(b) => {
            window.set_size(LogicalSize::new(b.width as f32, b.height as f32));
            window.set_position(LogicalPosition::new(b.x as f32, b.y as f32));
        }
        None => window.set_size(LogicalSize::new(spec.width as f32, spec.height as f32)),
    }
    if in_compositor() {
        window.set_fullscreen(true);
    }
    let weak = w.as_weak();
    let screen = name(spec.screen);
    let _ = window.set_rendering_notifier(move |state, _| {
        if let (slint::RenderingState::RenderingSetup, Some(w)) = (state, weak.upgrade())
            && !crate::attach_video(w.window(), screen)
        {
            eprintln!("[ui] the {screen} window has no native handle for the video");
        }
    });
    follow_input(&w);
    w.show().ok()?;
    Some(w)
}

#[cfg(winit)]
fn follow_input(w: &SecondaryWindow) {
    let weak = w.as_weak();
    w.window().on_winit_window_event(move |_, event| {
        let event = match event {
            winit::event::WindowEvent::KeyboardInput { event, .. } => event,
            winit::event::WindowEvent::MouseInput { .. }
            | winit::event::WindowEvent::Touch(_)
            | winit::event::WindowEvent::CursorMoved { .. }
            | winit::event::WindowEvent::MouseWheel { .. } => {
                let later = weak.clone();
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    if let Some(w) = later.upgrade() {
                        w.invoke_wake_nav();
                    }
                });
                return EventResult::Propagate;
            }
            _ => return EventResult::Propagate,
        };
        let winit::keyboard::PhysicalKey::Code(physical) = event.physical_key else {
            return EventResult::Propagate;
        };
        let down = event.state == winit::event::ElementState::Pressed;
        let printed = crate::keys_ui::printed(event);
        crate::key(
            &format!("{physical:?}"),
            printed.as_deref(),
            down,
            event.repeat,
        );
        EventResult::PreventDefault
    });
}

#[cfg(not(winit))]
fn follow_input(_: &SecondaryWindow) {}

macro_rules! forward {
    ($main:expr, $from:expr, $ui:ident => $to:expr; $($on:ident $invoke:ident($($arg:ident)?);)*) => {$(
        $from.$on({
            let weak = $main.as_weak();
            move |$($arg)?| {
                if let Some($ui) = weak.upgrade() {
                    $to.$invoke($($arg)?);
                    crate::media_ui::follow(&$ui);
                }
            }
        });
    )*};
}

macro_rules! copy {
    ($from:expr, $to:expr; $($get:ident $set:ident;)*) => {$( $to.$set($from.$get()); )*};
}

fn wire_media(main: &AppWindow, client: &Client, w: &SecondaryWindow, screen: Screen) {
    forward! { main, w, ui => ui;
        on_play_pause invoke_play_pause();
        on_prev invoke_prev();
        on_next invoke_next();
        on_seek invoke_seek(to);
    }
    let d = w.global::<DabState>();
    forward! { main, d, ui => ui.global::<DabState>();
        on_pick invoke_pick(id);
        on_toggle_favorite invoke_toggle_favorite();
        on_pick_source invoke_pick_source(i);
        on_to_picker invoke_to_picker();
        on_files_open invoke_files_open(i);
        on_files_up invoke_files_up();
        on_files_browse invoke_files_browse();
        on_track_shuffle_toggle invoke_track_shuffle_toggle();
        on_track_repeat_cycle invoke_track_repeat_cycle();
        on_cd_eject invoke_cd_eject();
        on_station_list invoke_station_list();
    }
    w.on_spectrum_changed({
        let weak = main.as_weak();
        move |_| {
            if let Some(ui) = weak.upgrade() {
                crate::want_spectrum(&ui);
            }
        }
    });
    w.on_page_chosen({
        let (weak, c) = (main.as_weak(), client.clone());
        move |page| {
            OPEN.with_borrow_mut(|open| {
                if let Some(o) = open.iter_mut().find(|o| o.spec.screen == screen) {
                    o.window.set_page(page);
                    o.report(&c);
                }
            });
            if let Some(ui) = weak.upgrade() {
                pages_changed(&ui);
            }
        }
    });
}

fn pages_changed(main: &AppWindow) {
    crate::media_ui::follow(main);
    crate::want_spectrum(main);
}

fn on_media(run: impl Fn(&SecondaryWindow)) {
    OPEN.with_borrow(|open| {
        open.iter()
            .filter(|o| o.on(Page::Media))
            .for_each(|o| run(&o.window))
    });
}

pub fn media_shown() -> bool {
    OPEN.with_borrow(|open| open.iter().any(|o| o.on(Page::Media)))
}

pub fn progress(main: &AppWindow) {
    on_media(|w| {
        copy! { main, w;
            get_playing set_playing;
            get_progress set_progress;
            get_elapsed_ms set_elapsed_ms;
        }
        let (from, to) = (main.global::<DabState>(), w.global::<DabState>());
        copy! { from, to;
            get_playing set_playing;
            get_picked set_picked;
            get_track_progress set_track_progress;
            get_track_elapsed_ms set_track_elapsed_ms;
        }
    });
}

pub fn media(main: &AppWindow) {
    progress(main);
    on_media(|w| {
        copy! { main, w;
            get_track_title set_track_title;
            get_artist set_artist;
            get_album set_album;
            get_app set_app;
            get_artwork set_artwork;
            get_has_artwork set_has_artwork;
            get_total_ms set_total_ms;
            get_can_seek set_can_seek;
        }
        let (from, to) = (main.global::<DabState>(), w.global::<DabState>());
        copy! { from, to;
            get_receiver set_receiver;
            get_source set_source;
            get_tunable set_tunable;
            get_stereo set_stereo;
            get_active set_active;
            get_title set_title;
            get_text set_text;
            get_ensemble set_ensemble;
            get_signal_bars set_signal_bars;
            get_has_tuned set_has_tuned;
            get_favorite set_favorite;
            get_has_logo set_has_logo;
            get_logo set_logo;
            get_has_slide set_has_slide;
            get_slide set_slide;
            get_initials set_initials;
            get_badge set_badge;
            get_stations set_stations;
            get_tuned_index set_tuned_index;
            get_view set_view;
            get_line_in set_line_in;
            get_line_playing set_line_playing;
            get_sources set_sources;
            get_picking set_picking;
            get_can_pick set_can_pick;
            get_source_icon set_source_icon;
            get_source_title set_source_title;
            get_source_detail set_source_detail;
            get_track_active set_track_active;
            get_track_playing set_track_playing;
            get_track_total_ms set_track_total_ms;
            get_track_shuffle set_track_shuffle;
            get_track_repeat set_track_repeat;
            get_track_art set_track_art;
            get_track_has_art set_track_has_art;
            get_files_browsing set_files_browsing;
            get_folder_up set_folder_up;
            get_entries set_entries;
        }
        let (from, to) = (main.global::<MediaText>(), w.global::<MediaText>());
        copy! { from, to;
            get_phone_source set_phone_source;
            get_dab_source set_dab_source;
            get_fm_source set_fm_source;
            get_line_source set_line_source;
            get_cd_source set_cd_source;
            get_usb_source set_usb_source;
            get_local_media set_local_media;
            get_cd_track set_cd_track;
            get_cd_tracks set_cd_tracks;
            get_sources_title set_sources_title;
            get_no_stations set_no_stations;
            get_no_fm_stations set_no_fm_stations;
            get_no_artwork set_no_artwork;
            get_no_files set_no_files;
        }
    });
}

pub fn spectrum_shown() -> bool {
    OPEN.with_borrow(|open| {
        open.iter()
            .any(|o| o.on(Page::Media) && o.window.get_show_spectrum())
    })
}

pub fn hide_spectrum() {
    OPEN.with_borrow(|open| open.iter().for_each(|o| o.window.set_show_spectrum(false)));
}

pub fn spectrum(bands: &[f32]) {
    on_media(|w| {
        if w.get_show_spectrum() {
            crate::spectrum_ui::draw(
                w.window(),
                &w.global::<SpectrumState>(),
                w.global::<Theme>().get_highlight(),
                bands,
            );
        }
    });
}

pub fn camera(found: bool) {
    OPEN.with_borrow(|open| open.iter().for_each(|o| o.window.set_camera_found(found)));
}

pub fn follow(main: &AppWindow, client: &Client, wanted: Vec<Secondary>) {
    OPEN.with_borrow_mut(|open| {
        open.retain(|o| {
            let keep = wanted.iter().any(|s| s.screen == o.spec.screen);
            if !keep {
                crate::detach_video(name(o.spec.screen));
                let _ = o.window.hide();
                client.show(o.spec.screen, Front::Livi);
            }
            keep
        });
        for spec in wanted {
            match open.iter_mut().find(|o| o.spec.screen == spec.screen) {
                Some(o) if o.spec == spec => {}
                Some(o) => {
                    let tabs = o.spec.tabs != spec.tabs;
                    o.window.set_view_area(crate::view_area(spec.view_area));
                    if let Some(t) = o.fullscreen.as_mut() {
                        t.apply(o.window.window(), spec.kiosk);
                    }
                    o.spec = spec;
                    if tabs {
                        o.set_tabs();
                        o.report(client);
                    }
                }
                None => {
                    if let Some(window) = open_window(main, client, &spec) {
                        let fullscreen =
                            (!in_compositor()).then(|| Tracked::new(window.window(), spec.kiosk));
                        let mut o = Open {
                            spec,
                            window,
                            map: false,
                            front: None,
                            fullscreen,
                        };
                        o.set_tabs();
                        o.report(client);
                        open.push(o);
                    }
                }
            }
        }
    });
    pages_changed(main);
}

fn open_window(main: &AppWindow, client: &Client, spec: &Secondary) -> Option<SecondaryWindow> {
    let w = open(main, client, spec);
    if w.is_none() {
        eprintln!("[ui] no window for the {} screen", name(spec.screen));
    }
    w
}

pub fn dash(client: &Client, screen: Screen, view: DashView) {
    OPEN.with_borrow_mut(|open| {
        let Some(o) = open.iter_mut().find(|o| o.spec.screen == screen) else {
            return;
        };
        o.map = view.map();
        o.report(client);
        fill(&o.window.global::<DashState>(), view);
    });
}

pub fn theme(main: &AppWindow) {
    OPEN.with_borrow(|open| open.iter().for_each(|o| copy_theme(main, &o.window)));
}

fn set_window_texts(w: &SecondaryWindow) {
    let tr = crate::settings_ui::tr;
    crate::dashboard_ui::set_texts(&w.global::<DashState>(), tr);
    w.set_no_camera(tr("camera.noCamera", "No camera found").into());
    w.set_empty_label(tr("secondary.noContent", "No content on this screen").into());
}

pub fn set_texts() {
    OPEN.with_borrow(|open| open.iter().for_each(|o| set_window_texts(&o.window)));
}

pub fn relayout() {
    OPEN.with_borrow(|open| {
        open.iter()
            .for_each(|o| crate::fonts::relayout(o.window.window()))
    });
}

pub fn tick_clock() {
    OPEN.with_borrow(|open| {
        open.iter()
            .for_each(|o| crate::clock::show(&o.window.global::<DashState>()))
    });
}

pub fn poll_fullscreen(client: &Client) {
    let changed: Vec<(Screen, bool)> = OPEN.with_borrow_mut(|open| {
        open.iter_mut()
            .filter_map(|o| {
                let on = o.fullscreen.as_mut()?.changed(o.window.window())?;
                o.spec.kiosk = on;
                Some((o.spec.screen, on))
            })
            .collect()
    });
    for (screen, on) in changed {
        crate::fullscreen::save(client, screen, on);
    }
}
