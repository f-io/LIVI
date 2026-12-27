// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use livi_output_proto::CameraOrder;
use livi_output_proto::ctrl::{Command, Region};
use livi_output_proto::display::Correction;
use livi_output_proto::plane_place;
use livi_video_player::{CameraPlayer, Player, Say, UrlPlayer};

use crate::main_thread::on_main;

#[cfg(target_os = "macos")]
mod window {
    unsafe extern "C" {
        fn livi_set_backdrop(parent: usize, r: f64, g: f64, b: f64);
        fn livi_prepare_window(ui: usize);
        fn livi_set_window_curves(ui: usize, rgb: *const f32, count: i32);
        fn livi_set_blur(ui: usize, x: f64, y: f64, w: f64, h: f64);
    }

    pub fn blur(window: usize, band: Option<[f64; 4]>) {
        let [x, y, w, h] = band.unwrap_or_default();
        // SAFETY: window is the UI window's NSView or 0, which is ignored.
        unsafe { livi_set_blur(window, x, y, w, h) };
    }

    pub fn backdrop(window: usize, [r, g, b]: [f64; 3]) {
        // SAFETY: window is the UI window's NSView or 0, which is ignored.
        unsafe { livi_set_backdrop(window, r, g, b) };
    }

    pub fn prepare(window: usize) {
        // SAFETY: window is the UI window's NSView or 0, which is ignored.
        unsafe { livi_prepare_window(window) };
    }

    const CURVE_POINTS: usize = 256;

    pub fn correct(window: usize, correction: super::Correction) {
        let rgb: Vec<f32> = if correction.neutral() {
            Vec::new()
        } else {
            let [r, g, b] = correction.curves(CURVE_POINTS);
            (0..CURVE_POINTS)
                .flat_map(|i| [r[i] as f32, g[i] as f32, b[i] as f32])
                .collect()
        };
        let count = i32::try_from(rgb.len() / 3).unwrap_or(0);
        let rgb = if count == 0 {
            std::ptr::null()
        } else {
            rgb.as_ptr()
        };
        // SAFETY: rgb holds 3 * count floats or is null with count 0.
        unsafe { livi_set_window_curves(window, rgb, count) };
    }
}

#[cfg(not(target_os = "macos"))]
mod window {
    pub fn backdrop(_window: usize, _rgb: [f64; 3]) {}

    pub fn prepare(_window: usize) {}

    pub fn blur(_window: usize, _band: Option<[f64; 4]>) {}

    pub fn correct(window: usize, correction: super::Correction) {
        livi_video_player::correct(window, correction);
    }
}

fn correct(window: usize, v: [f64; 5]) {
    window::correct(window, Correction::from_line(v));
}

pub trait View: Send + Sync {
    fn start(&self);
    fn stop(&self);
    fn place(&self, r: Region);
    fn set_visible(&self, shown: bool);
}

impl View for Player {
    fn start(&self) {
        Player::start(self)
    }

    fn stop(&self) {
        Player::stop(self)
    }

    fn place(&self, r: Region) {
        self.set_content_region(r.crop_l, r.crop_t, r.vis_w, r.vis_h, r.tier_w, r.tier_h);
    }

    fn set_visible(&self, shown: bool) {
        Player::set_visible(self, shown)
    }
}

impl View for UrlPlayer {
    fn start(&self) {
        UrlPlayer::start(self)
    }

    fn stop(&self) {
        UrlPlayer::stop(self)
    }

    fn place(&self, r: Region) {
        self.set_content_region(r.crop_l, r.crop_t, r.vis_w, r.vis_h, r.tier_w, r.tier_h);
    }

    fn set_visible(&self, shown: bool) {
        UrlPlayer::set_visible(self, shown)
    }
}

impl View for CameraPlayer {
    fn start(&self) {
        CameraPlayer::start(self)
    }

    fn stop(&self) {
        CameraPlayer::stop(self)
    }

    fn place(&self, r: Region) {
        self.set_content_region(r.crop_l, r.crop_t, r.vis_w, r.vis_h, r.tier_w, r.tier_h);
    }

    fn set_visible(&self, shown: bool) {
        CameraPlayer::set_visible(self, shown)
    }
}

#[derive(Clone, Copy)]
struct Placement {
    region: Region,
    shown: bool,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            region: Region::default(),
            shown: true,
        }
    }
}

struct Drawn {
    tag: String,
    screen: &'static str,
    view: Arc<dyn View>,
}

#[derive(Default)]
struct Screens {
    windows: HashMap<String, usize>,
    placements: HashMap<String, Placement>,
    drawn: HashMap<u32, Drawn>,
    gamma: HashMap<String, [f64; 5]>,
    backdrop: Option<[u8; 3]>,
    blur: HashMap<String, [f64; 4]>,
}

static SCREENS: LazyLock<Mutex<Screens>> = LazyLock::new(Mutex::default);

fn screens() -> MutexGuard<'static, Screens> {
    SCREENS.lock().unwrap_or_else(|e| e.into_inner())
}

fn paint(window: usize, [r, g, b]: [u8; 3]) {
    let c = |v: u8| f64::from(v) / 255.0;
    window::backdrop(window, [c(r), c(g), c(b)]);
}

pub fn apply(cmd: Command) -> Option<String> {
    match cmd {
        Command::Place { tag, region, .. } => on_main(|| {
            let mut s = screens();
            s.placements.entry(tag.clone()).or_default().region = region;
            s.drawn
                .values()
                .filter(|d| d.tag == tag)
                .for_each(|d| d.view.place(region));
        }),
        Command::Show { tag, shown } => on_main(|| {
            let mut s = screens();
            s.placements.entry(tag.clone()).or_default().shown = shown;
            s.drawn
                .values()
                .filter(|d| d.tag == tag)
                .for_each(|d| d.view.set_visible(shown));
        }),
        Command::Backdrop(rgb) => on_main(|| {
            let mut s = screens();
            s.backdrop = Some(rgb);
            s.windows.values().for_each(|&w| paint(w, rgb));
        }),
        Command::Blur { role, band } => {
            on_main(|| {
                let mut s = screens();
                match band {
                    Some(b) => s.blur.insert(role.clone(), b),
                    None => s.blur.remove(&role),
                };
                if let Some(&w) = s.windows.get(&role) {
                    window::blur(w, band);
                }
            });
            return Some(format!("blurs {}\n", u8::from(cfg!(target_os = "macos"))));
        }
        Command::Gamma { role, values } => on_main(|| {
            let mut s = screens();
            // Every state change brings it again, the display only takes a new one.
            if s.gamma.insert(role.clone(), values) == Some(values) {
                return;
            }
            if let Some(&w) = s.windows.get(&role) {
                correct(w, values);
            }
        }),
        _ => {}
    }
    None
}

pub fn create(
    id: u32,
    codec: livi_output_proto::VideoCodec,
    codec_data: &[u8],
) -> Option<Arc<Player>> {
    let player = draw(id, |window| Player::new(id, codec, window, codec_data))?;
    eprintln!("[video] plane 0x{id:x} plays as player {}", player.id());
    Some(player)
}

pub fn play(id: u32, url: &str, audio_device: &str, say: Say) -> Option<Arc<UrlPlayer>> {
    draw(id, |window| {
        UrlPlayer::new(id, url, audio_device, window, say)
    })
}

pub fn camera(id: u32, order: CameraOrder, say: Say) -> Option<Arc<CameraPlayer>> {
    draw(id, move |window| CameraPlayer::new(id, &order, window, say))
}

fn draw<V: View + 'static>(
    id: u32,
    make: impl FnOnce(usize) -> Option<V> + Send,
) -> Option<Arc<V>> {
    let Some((tag, screen)) = plane_place(id) else {
        eprintln!("[video] plane 0x{id:x} belongs to no screen");
        return None;
    };
    let (view, replaced) = on_main(|| {
        let mut s = screens();
        let Some(&window) = s.windows.get(screen) else {
            eprintln!("[video] no {screen} window to draw plane 0x{id:x} in");
            return (None, None);
        };
        let Some(view) = make(window).map(Arc::new) else {
            return (None, None);
        };
        let at = s.placements.get(&tag).copied().unwrap_or_default();
        view.place(at.region);
        view.set_visible(at.shown);
        view.start();
        let replaced = s.drawn.insert(
            id,
            Drawn {
                tag,
                screen,
                view: view.clone(),
            },
        );
        (Some(view), replaced)
    });
    if let Some(old) = replaced {
        on_main(|| old.view.stop());
    }
    view
}

pub fn remove<V: View + 'static>(id: u32, view: &Arc<V>) {
    on_main(|| {
        let mut s = screens();
        if s.drawn
            .get(&id)
            .is_some_and(|d| std::ptr::addr_eq(Arc::as_ptr(&d.view), Arc::as_ptr(view)))
        {
            s.drawn.remove(&id);
        }
        drop(s);
        view.stop();
    });
}

pub fn set_window(screen: &str, window: usize) {
    on_main(|| {
        let mut s = screens();
        let before = if window == 0 {
            s.windows.remove(screen)
        } else {
            s.windows.insert(screen.to_string(), window)
        };
        let gone: Vec<Arc<dyn View>> = if before.is_some_and(|b| b != window) {
            let ids: Vec<u32> = s
                .drawn
                .iter()
                .filter(|(_, d)| d.screen == screen)
                .map(|(id, _)| *id)
                .collect();
            ids.iter()
                .filter_map(|id| s.drawn.remove(id))
                .map(|d| d.view)
                .collect()
        } else {
            Vec::new()
        };
        let (backdrop, gamma, blur) = (
            s.backdrop,
            s.gamma.get(screen).copied(),
            s.blur.get(screen).copied(),
        );
        drop(s);
        gone.iter().for_each(|v| v.stop());
        if window != 0 {
            window::prepare(window);
            if screen == "main" {
                livi_video_player::reserve_scanout(window);
            }
        }
        if let (true, Some(rgb)) = (window != 0, backdrop) {
            paint(window, rgb);
        }
        if let (true, Some(v)) = (window != 0, gamma) {
            correct(window, v);
        }
        if window != 0 {
            window::blur(window, blur);
        }
    });
}
