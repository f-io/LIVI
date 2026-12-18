// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_client::Client;
use livi_core_proto::message::{Action, MediaControl};
use livi_core_proto::state::VideoPlayback;
use livi_ui_model::keys::{Context, Focused, Outcome, Zone, decide};
use livi_ui_model::media::Pressed;
use slint::ComponentHandle;

use crate::keys_ui::SEEK_STEP_MS;
use crate::{AppWindow, Focus, Page, PhoneState};

const CLOSE: i32 = 0;
const PLAY: i32 = 1;
const PROGRESS: i32 = 2;

pub fn show(ui: &AppWindow, video: Option<VideoPlayback>) {
    if video.is_some() && !ui.get_video_shown() {
        wake_mirror(ui);
    }
    if video.is_some() != ui.get_video_shown() {
        unfocus(ui);
    }
    ui.set_video_shown(video.is_some());
    let v = video.unwrap_or_default();
    ui.set_video_playing(v.playing);
    ui.set_video_elapsed_ms(v.position_ms as f32);
    ui.set_video_total_ms(v.duration_ms.unwrap_or(0.0) as f32);
    crate::media_ui::follow(ui);
}

pub fn mirrored(ui: &AppWindow, mirrored: bool) {
    ui.set_mirrored(mirrored);
    unfocus(ui);
    if mirrored {
        ui.set_mirror_shown(false);
    }
}

pub fn mirror_on_screen(ui: &AppWindow) -> bool {
    ui.get_mirrored()
        && !ui.get_video_shown()
        && ui.get_page() == Page::Projection
        && ui.get_phone() == PhoneState::Streaming
}

pub fn controls_on_screen(ui: &AppWindow) -> bool {
    match ui.get_page() {
        Page::Media => ui.get_local_video(),
        Page::Projection => {
            ui.get_phone() == PhoneState::Streaming && (ui.get_video_shown() || ui.get_mirrored())
        }
        _ => false,
    }
}

pub fn unfocus(ui: &AppWindow) {
    let f = ui.global::<Focus>();
    if f.get_video() >= 0 {
        f.set_video(-1);
        f.set_editing(false);
    }
}

pub fn steer(ui: &AppWindow, code: &str, config: &serde_json::Value, repeat: bool) {
    let f = ui.global::<Focus>();
    let fresh = !ui.get_mirror_shown() || f.get_video() < 0;
    wake_mirror(ui);
    if fresh {
        f.set_editing(false);
        f.set_video(PLAY);
        return;
    }
    let last = if seekable(ui) { PROGRESS } else { PLAY };
    let at = f.get_video().min(last);
    let ctx = Context {
        zone: Zone::Main,
        focused: if at == PROGRESS {
            Focused::Slider
        } else {
            Focused::Plain
        },
        editing: f.get_editing(),
        projection: false,
        streaming: false,
        dashboard: false,
        settings_depth: 0,
        first: false,
        repeat,
        keyboard: false,
    };
    match decide(code, ctx, config) {
        Outcome::MainStep(d) | Outcome::RowStep(d) => {
            f.set_editing(false);
            f.set_video((at + d).clamp(CLOSE, last));
        }
        Outcome::Activate if !repeat && at == CLOSE => {
            if ui.get_video_shown() || ui.get_page() == Page::Media {
                ui.invoke_video_close();
            } else {
                leave_mirror(ui);
            }
        }
        Outcome::Activate if !repeat => ui.invoke_video_play_pause(),
        Outcome::StartEditing if !repeat => f.set_editing(true),
        Outcome::StopEditing if !repeat => f.set_editing(false),
        Outcome::Adjust(d) => seek_by(ui, d as f32 * SEEK_STEP_MS),
        _ => {}
    }
}

fn seekable(ui: &AppWindow) -> bool {
    ui.get_video_total_ms() > 0.0
        || (ui.get_page() == Page::Projection && ui.get_can_seek() && ui.get_total_ms() > 0.0)
}

fn seek_by(ui: &AppWindow, ms: f32) {
    let total = ui.get_video_total_ms();
    if total > 0.0 {
        let at = (ui.get_video_elapsed_ms() + ms).clamp(0.0, total);
        ui.set_video_elapsed_ms(at);
        ui.invoke_video_seek(at / total);
    } else {
        let total = ui.get_total_ms();
        ui.invoke_seek((ui.get_elapsed_ms() + ms).clamp(0.0, total) / total);
    }
}

pub fn wake_mirror(ui: &AppWindow) {
    ui.set_mirror_shown(true);
    ui.set_mirror_idle(0);
}

pub fn leave_mirror(ui: &AppWindow) {
    ui.set_mirror_shown(false);
    unfocus(ui);
    crate::open_landing(ui);
}

pub fn wire(ui: &AppWindow, client: &Client) {
    let weak = ui.as_weak();
    ui.on_mirror_leave({
        let weak = weak.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                leave_mirror(&ui);
            }
        }
    });
    ui.on_video_play_pause({
        let (c, weak) = (client.clone(), weak.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_video_shown() {
                c.act(Action::VideoPlay {
                    playing: !ui.get_video_playing(),
                });
            } else {
                crate::media_ui::pressed_feedback(&ui, Pressed::Play);
                c.act(Action::PhoneMedia {
                    control: MediaControl::PlayPause,
                });
            }
        }
    });
    ui.on_video_seek({
        let c = client.clone();
        move |share| {
            if let Some(ui) = weak.upgrade() {
                let at = f64::from(ui.get_video_total_ms()) * f64::from(share);
                c.act(Action::VideoSeek {
                    position_ms: at.round() as u32,
                });
            }
        }
    });
    ui.on_video_close({
        let c = client.clone();
        move || c.act(Action::VideoClose)
    });
}
