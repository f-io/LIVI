// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::cell::RefCell;

use livi_core_client::Client;
use livi_core_proto::message::{Action, MediaControl};
use livi_core_proto::state::VideoPlayback;
use livi_ui_model::keys::{Context, Focused, Outcome, Zone, decide};
use livi_ui_model::media::Pressed;
use livi_ui_model::tracks::{Choice, Row, rows, step};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::keys_ui::SEEK_STEP_MS;
use crate::{AppWindow, Focus, Page, PhoneState, TrackRow, VideoTracks};

const CLOSE: i32 = 0;
const PLAY: i32 = 1;
const PROGRESS: i32 = 2;
const TRACKS: i32 = 3;

thread_local! {
    static SHOWN: RefCell<(livi_core_proto::state::VideoTracks, Vec<Row>)> = RefCell::default();
}

pub fn show_caption(ui: &AppWindow, markup: &str) {
    let markdown = livi_ui_model::caption::markdown(markup);
    let t = ui.global::<VideoTracks>();
    t.set_captioned(!markdown.is_empty());
    t.set_caption(slint::StyledText::from_markdown(&markdown).unwrap_or_default());
}

pub fn show_tracks(ui: &AppWindow, tracks: livi_core_proto::state::VideoTracks) {
    SHOWN.with_borrow_mut(|s| s.0 = tracks);
    render_tracks(ui);
}

pub fn render_tracks(ui: &AppWindow) {
    let shown = SHOWN.with_borrow_mut(|s| {
        s.1 = rows(&s.0, crate::settings_ui::tr);
        s.1.iter()
            .map(|r| TrackRow {
                label: r.label.as_str().into(),
                heading: r.choice == Choice::Heading,
                on: r.on,
            })
            .collect::<Vec<_>>()
    });
    let t = ui.global::<VideoTracks>();
    if shown.is_empty() {
        t.set_open(false);
    }
    t.set_rows(ModelRc::new(VecModel::from(shown)));
}

pub fn close_tracks(ui: &AppWindow) -> bool {
    let t = ui.global::<VideoTracks>();
    let was = t.get_open();
    t.set_open(false);
    was
}

fn has_tracks() -> bool {
    SHOWN.with_borrow(|s| !s.1.is_empty())
}

fn steer_menu(ui: &AppWindow, outcome: &Outcome, repeat: bool) {
    let t = ui.global::<VideoTracks>();
    let at = usize::try_from(t.get_row()).unwrap_or(0);
    match outcome {
        Outcome::MainStep(d) | Outcome::RowStep(d) => {
            let to = SHOWN.with_borrow(|s| step(&s.1, at, *d));
            t.set_row(i32::try_from(to).unwrap_or(0));
        }
        Outcome::Activate if !repeat => t.invoke_pick(t.get_row()),
        _ => {}
    }
}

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
    let open = ui.global::<VideoTracks>().get_open();
    let mut spots = vec![CLOSE, PLAY];
    spots.extend(seekable(ui).then_some(PROGRESS));
    spots.extend((!mirror_on_screen(ui) && has_tracks()).then_some(TRACKS));
    let at = f.get_video();
    let at = if spots.contains(&at) { at } else { PLAY };
    let ctx = Context {
        zone: Zone::Main,
        focused: if at == PROGRESS && !open {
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
    let outcome = decide(code, ctx, config);
    if open {
        return steer_menu(ui, &outcome, repeat);
    }
    match outcome {
        Outcome::MainStep(d) | Outcome::RowStep(d) => {
            f.set_editing(false);
            let spot = spots.iter().position(|s| *s == at).unwrap_or(0) as i32;
            let to = (spot + d).clamp(0, spots.len() as i32 - 1);
            f.set_video(spots[to as usize]);
        }
        Outcome::Activate if !repeat && at == TRACKS => {
            let t = ui.global::<VideoTracks>();
            t.set_row(0);
            steer_menu(ui, &Outcome::MainStep(1), repeat);
            t.set_open(true);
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
    ui.global::<VideoTracks>().on_pick({
        let (c, weak) = (client.clone(), ui.as_weak());
        move |row| {
            let choice = SHOWN.with_borrow(|s| {
                let row = usize::try_from(row).ok()?;
                s.1.get(row).map(|r| r.choice)
            });
            match choice {
                Some(Choice::Audio(index)) => c.act(Action::VideoAudioTrack { index }),
                Some(Choice::Subtitles(index)) => c.act(Action::VideoSubtitles { index }),
                Some(Choice::Heading) | None => return,
            }
            if let Some(ui) = weak.upgrade() {
                close_tracks(&ui);
                wake_mirror(&ui);
            }
        }
    });
    ui.on_video_close({
        let c = client.clone();
        move || c.act(Action::VideoClose)
    });
}

#[cfg(test)]
mod tests {
    use slint::StyledText;

    #[test]
    fn captions_are_markdown_the_ui_accepts() {
        for markup in [
            "<b>one</b><i>two</i>\n<u><i>\"three\"</i></u>four",
            "- 1. # > `x` [a](b) ~~c~~ &lt;u&gt;\n    ===",
            "<i>\"Hello!\"</i>she said",
        ] {
            let markdown = livi_ui_model::caption::markdown(markup);
            assert!(StyledText::from_markdown(&markdown).is_ok(), "{markdown}");
        }
    }
}
