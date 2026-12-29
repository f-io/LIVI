// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::sync::{Arc, OnceLock};

use serde_json::json;
use tokio::sync::mpsc;

use livi_core_proto::state::State;

use crate::server::Core;

#[derive(Debug, Clone, Copy)]
pub enum Key {
    Mute,
    #[cfg(feature = "uart-module")]
    Display,
    VolumeUp,
    VolumeDown,
}

const VOLUME_STEP: f64 = 5.0;

static KEYS: OnceLock<mpsc::UnboundedSender<Key>> = OnceLock::new();

pub fn pressed(key: Key) {
    if let Some(tx) = KEYS.get() {
        let _ = tx.send(key);
    }
}

fn toggle(core: &Core, key: Key, flag: impl Fn(&mut State) -> &mut bool) {
    let mut on = false;
    core.hub.update(|s| {
        let flag = flag(s);
        *flag = !*flag;
        on = *flag;
    });
    println!("[keys] {key:?} {}", if on { "on" } else { "off" });
}

fn stepped(level: f64, step: f64) -> f64 {
    ((level * 100.0).round() + step).clamp(0.0, 100.0) / 100.0
}

async fn step_volume(core: &Core, step: f64) {
    if step > 0.0 && core.hub.watch().borrow().system.muted {
        core.hub.update(|s| s.system.muted = false);
    }
    let before = core.hub.config().hu_volume;
    let level = stepped(before, step);
    if level == before {
        return;
    }
    if let Err(e) = core.set_config(&json!({ "huVolume": level })).await {
        eprintln!("[keys] volume not saved: {e}");
    }
}

pub async fn follow(core: Arc<Core>) {
    let (tx, mut keys) = mpsc::unbounded_channel();
    if KEYS.set(tx).is_err() {
        return;
    }
    while let Some(key) = keys.recv().await {
        match key {
            Key::Mute => toggle(&core, key, |s| &mut s.system.muted),
            #[cfg(feature = "uart-module")]
            Key::Display => toggle(&core, key, |s| &mut s.system.display_off),
            Key::VolumeUp => step_volume(&core, VOLUME_STEP).await,
            Key::VolumeDown => step_volume(&core, -VOLUME_STEP).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_steps_stay_within_the_range() {
        assert_eq!(stepped(0.4, VOLUME_STEP), 0.45);
        assert_eq!(stepped(0.35, -VOLUME_STEP), 0.3);
        assert_eq!(stepped(0.97, VOLUME_STEP), 1.0);
        assert_eq!(stepped(1.0, VOLUME_STEP), 1.0);
        assert_eq!(stepped(0.02, -VOLUME_STEP), 0.0);
    }
}
