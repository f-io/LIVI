// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::PathBuf;
use std::sync::Arc;

use livi_core_proto::signals::Read;
use livi_core_proto::vss::paths as p;

use crate::server::Core;

const BACKLIGHTS: &str = "/sys/class/backlight";

struct Backlight {
    brightness: PathBuf,
    max: u32,
}

fn backlights() -> Vec<Backlight> {
    let Ok(dir) = std::fs::read_dir(BACKLIGHTS) else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| {
            let max = std::fs::read_to_string(e.path().join("max_brightness")).ok()?;
            Some(Backlight {
                brightness: e.path().join("brightness"),
                max: max.trim().parse().ok().filter(|&m| m > 0)?,
            })
        })
        .collect()
}

pub async fn follow(core: Arc<Core>) {
    let lights = backlights();
    if lights.is_empty() {
        return;
    }
    let mut state = core.hub.watch();
    let mut applied: Option<Option<f64>> = None;
    loop {
        let level = {
            let s = state.borrow_and_update();
            let dimmer = s
                .config
                .display_brightness_auto
                .then(|| s.signals.num(p::Cabin::Infotainment::HMI::Dimmer))
                .flatten()
                .map(|pct| pct / 100.0);
            (!s.system.display_off).then(|| dimmer.unwrap_or(s.config.display_brightness))
        };
        if level.is_none_or(f64::is_finite) && applied != Some(level) {
            applied = Some(level);
            for l in &lights {
                // Only switching the display off reaches 0, no brightness setting can leave it dark.
                let raw = level.map_or(0, |level| {
                    ((level.clamp(0.0, 1.0) * l.max as f64).round() as u32).max(1)
                });
                if let Err(e) = std::fs::write(&l.brightness, raw.to_string()) {
                    eprintln!("[backlight] {}: {e}", l.brightness.display());
                }
            }
        }
        if state.changed().await.is_err() {
            return;
        }
    }
}
