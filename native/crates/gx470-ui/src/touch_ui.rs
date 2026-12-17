// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::{Cell, RefCell};
use std::time::Duration;

use livi_core_client::Client;
use livi_core_proto::input::{Input, Point};
use livi_core_proto::state::Screen;
use livi_ui_model::touch::{Change, Fingers};
use slint::ComponentHandle;
#[cfg(winit)]
use slint::winit_030::winit;

use crate::{AppWindow, Gx470State, Page, PhoneState};

const MOVE_EVERY: Duration = Duration::from_millis(16);

thread_local! {
    static FINGERS: RefCell<Fingers> = RefCell::new(Fingers::default());
    static FLUSH_DUE: Cell<bool> = const { Cell::new(false) };
}

pub fn in_climate_dock(y: f64, window_height: f64, scale_factor: f64, dock_open: bool) -> bool {
    let dock_logical = f64::from(if dock_open {
        crate::DOCK_OPEN_LOGICAL
    } else {
        crate::DOCK_COLLAPSED_LOGICAL
    });
    let dock_top = window_height - dock_logical * scale_factor;
    y >= dock_top
}

fn picture(ui: &AppWindow, x: f64, y: f64) -> Option<(f64, f64)> {
    let size = ui.window().size();
    let (ww, wh) = (f64::from(size.width), f64::from(size.height));
    let (sw, sh) = (
        f64::from(ui.get_stream_width().max(1)),
        f64::from(ui.get_stream_height().max(1)),
    );
    let pw = ww.min(wh * sw / sh);
    let ph = wh.min(ww * sh / sw);
    let (lx, ly) = (x - (ww - pw) / 2.0, y - (wh - ph) / 2.0);
    (pw > 0.0 && ph > 0.0 && (0.0..=pw).contains(&lx) && (0.0..=ph).contains(&ly))
        .then(|| (lx / pw, ly / ph))
}

fn send(client: &Client, points: Vec<Point>) {
    client.input(Input::Pointer {
        screen: Screen::Main,
        points,
    });
}

#[cfg(winit)]
pub fn winit(ui: &AppWindow, client: &Client, touch: &winit::event::Touch) -> bool {
    use winit::event::TouchPhase;
    if touch.phase == TouchPhase::Started {
        crate::keys_ui::touched(ui);
    }
    let change = match touch.phase {
        TouchPhase::Started => Change::Down,
        TouchPhase::Moved => Change::Move,
        TouchPhase::Ended | TouchPhase::Cancelled => Change::Up,
    };
    handle(
        ui,
        client,
        touch.id,
        (touch.location.x, touch.location.y),
        change,
    )
}

#[cfg(not(winit))]
pub fn wire(ui: &AppWindow, client: &Client) {
    let weak = ui.as_weak();
    let client = client.clone();
    i_slint_backend_android_activity::set_touch_handler(move |id, phase, x, y| {
        use i_slint_backend_android_activity::Touch;
        let Some(ui) = weak.upgrade() else {
            return false;
        };
        if phase == Touch::Started {
            crate::keys_ui::touched(&ui);
        }
        let change = match phase {
            Touch::Started => Change::Down,
            Touch::Moved => Change::Move,
            Touch::Ended | Touch::Cancelled => Change::Up,
        };
        let finger = u64::try_from(id).unwrap_or_default();
        handle(&ui, &client, finger, (f64::from(x), f64::from(y)), change)
    });
}

fn handle(
    ui: &AppWindow,
    client: &Client,
    finger: u64,
    (x, y): (f64, f64),
    change: Change,
) -> bool {
    let dock_open = ui.global::<Gx470State>().get_dock_open();
    let show_home = ui.global::<Gx470State>().get_show_home();
    let show_map = ui.global::<Gx470State>().get_show_map();
    let on_picture = !show_home
        && !show_map
        && ui.get_page() == Page::Projection
        && ui.get_phone() == PhoneState::Streaming
        && !ui.get_video_shown()
        && !ui.get_mirrored();
    let held = FINGERS.with_borrow(|f| f.holds(finger));
    if !held {
        let size = ui.window().size();
        let scale = f64::from(ui.window().scale_factor());
        if in_climate_dock(y, f64::from(size.height), scale, dock_open) {
            return false;
        }
    }
    if !on_picture && !held {
        return false;
    }
    let change = if on_picture { change } else { Change::Up };
    let at = picture(ui, x, y);
    if let Some(points) = FINGERS.with_borrow_mut(|f| f.touch(finger, at, change)) {
        send(client, points);
    } else if change == Change::Move && !FLUSH_DUE.replace(true) {
        let client = client.clone();
        slint::Timer::single_shot(MOVE_EVERY, move || {
            FLUSH_DUE.set(false);
            if let Some(points) = FINGERS.with_borrow_mut(Fingers::flush) {
                send(&client, points);
            }
        });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_hit_test_guards_bottom_region() {
        // 1080x1920 physical at scale 2.0 => open dock is 380px tall (y >= 1540).
        assert!(!in_climate_dock(1539.0, 1920.0, 2.0, true));
        assert!(in_climate_dock(1540.0, 1920.0, 2.0, true));
        // Collapsed dock is 148px tall (y >= 1772).
        assert!(!in_climate_dock(1771.0, 1920.0, 2.0, false));
        assert!(in_climate_dock(1772.0, 1920.0, 2.0, false));
    }
}
