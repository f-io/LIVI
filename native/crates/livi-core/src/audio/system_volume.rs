// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::server::Core;

#[cfg(target_os = "macos")]
mod coreaudio;
#[cfg(target_os = "linux")]
mod pactl;

#[cfg(target_os = "macos")]
use coreaudio as output;
#[cfg(target_os = "macos")]
pub use coreaudio::{default_output_uid, watch_default};
#[cfg(target_os = "linux")]
use output::glides;

#[cfg(not(target_os = "macos"))]
pub struct DefaultWatch;

#[cfg(not(target_os = "macos"))]
pub fn watch_default(_tx: mpsc::UnboundedSender<()>) -> DefaultWatch {
    DefaultWatch
}

#[cfg(not(target_os = "macos"))]
pub fn default_output_uid() -> Option<String> {
    None
}

#[cfg(target_os = "linux")]
mod output {
    use tokio::sync::mpsc;

    use super::{Fault, OutputEvent, pactl};
    #[cfg(feature = "uart-module")]
    use crate::uart_module;

    pub enum Watch {
        #[cfg(feature = "uart-module")]
        Module(#[allow(dead_code)] uart_module::Watch),
        Pactl(#[allow(dead_code)] pactl::Watch),
    }

    #[cfg(feature = "uart-module")]
    fn module() -> bool {
        livi_core_proto::helper::uart_module().is_some()
    }

    pub fn glides() -> bool {
        #[cfg(feature = "uart-module")]
        let by_module = module();
        #[cfg(not(feature = "uart-module"))]
        let by_module = false;
        !by_module
    }

    pub async fn get(device: &str) -> Result<f64, Fault> {
        #[cfg(feature = "uart-module")]
        if module() {
            return uart_module::get(device).await;
        }
        pactl::get(device).await
    }

    pub async fn set(device: &str, level: f64) -> Result<(), Fault> {
        #[cfg(feature = "uart-module")]
        if module() {
            return uart_module::set(device, level).await;
        }
        pactl::set(device, level).await
    }

    pub fn watch(tx: mpsc::UnboundedSender<OutputEvent>) -> Watch {
        #[cfg(feature = "uart-module")]
        if module() {
            return Watch::Module(uart_module::watch(tx));
        }
        Watch::Pactl(pactl::watch(tx))
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
mod output {
    use tokio::sync::mpsc;

    use super::{Fault, OutputEvent, SAME};

    pub struct Watch(tokio::task::JoinHandle<()>);

    impl Drop for Watch {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    pub async fn get(_device: &str) -> Result<f64, Fault> {
        crate::audio::device_volume::get().ok_or(Fault::Missing)
    }

    pub async fn set(_device: &str, level: f64) -> Result<(), Fault> {
        crate::audio::device_volume::set(level);
        Ok(())
    }

    pub fn watch(tx: mpsc::UnboundedSender<OutputEvent>) -> Watch {
        Watch(tokio::spawn(async move {
            let mut last: Option<f64> = None;
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(200));
            loop {
                tick.tick().await;
                if let Some(v) = crate::audio::device_volume::get()
                    && last.is_none_or(|l| (v - l).abs() >= SAME)
                {
                    last = Some(v);
                    if tx.send(OutputEvent::Changed).is_err() {
                        break;
                    }
                }
            }
        }))
    }
}

const ECHO_WINDOW: Duration = Duration::from_millis(400);
const STABLE: Duration = Duration::from_millis(1500);
const READ_DEBOUNCE: Duration = Duration::from_millis(120);
const SAME: f64 = 0.005;
const GLIDE_EVERY: Duration = Duration::from_millis(30);

pub enum Fault {
    Missing,
    #[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
    Other(String),
    #[cfg_attr(not(feature = "uart-module"), allow(dead_code))]
    Unset,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fault::Missing => f.write_str("not there"),
            Fault::Other(e) => f.write_str(e),
            Fault::Unset => f.write_str("no level set yet"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputEvent {
    Changed,
    #[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
    Listed,
    #[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
    Switched,
}

#[cfg(not(target_os = "linux"))]
fn glides() -> bool {
    false
}

fn towards(level: f64, target: f64) -> f64 {
    let gap = target - level;
    let step = (gap.abs() / 5.0).max(0.01);
    if gap.abs() - step < SAME {
        return target;
    }
    ((level + step.copysign(gap)) * 100.0).round() / 100.0
}

fn configured(device: Option<&str>) -> &str {
    device.map(str::trim).unwrap_or("")
}

#[derive(Default)]
struct Mixer {
    missing: Option<String>,
    wrote_at: Option<Instant>,
}

impl Mixer {
    fn fall_back(&mut self, device: &str) {
        if self.missing.as_deref() != Some(device) {
            eprintln!("[volume] {device} is not there, the default output is followed until it is");
            self.missing = Some(device.to_string());
        }
    }

    async fn get(&mut self, device: Option<&str>) -> Result<f64, Fault> {
        let device = configured(device);
        match output::get(device).await {
            Ok(level) => {
                self.missing = None;
                Ok(level)
            }
            Err(Fault::Missing) if !device.is_empty() => {
                self.fall_back(device);
                output::get("").await
            }
            Err(e) => Err(e),
        }
    }

    async fn set(&mut self, level: f64, device: Option<&str>, arrived: bool) {
        let device = configured(device);
        let pct = (level.clamp(0.0, 1.0) * 100.0).round() as u32;
        self.wrote_at = Some(Instant::now());
        let mut res = output::set(device, level).await;
        match &res {
            Err(Fault::Missing) if !device.is_empty() => {
                self.fall_back(device);
                res = output::set("", level).await;
            }
            Ok(()) => self.missing = None,
            Err(_) => {}
        }
        self.wrote_at = Some(Instant::now());
        match res {
            Ok(()) if arrived => println!("[volume] system volume {pct} %"),
            Ok(()) => {}
            Err(e) => {
                let name = if device.is_empty() {
                    "the default output"
                } else {
                    device
                };
                eprintln!("[volume] {name} not set to {pct} %: {e}");
            }
        }
    }

    fn on_default(&self, device: Option<&str>) -> bool {
        configured(device).is_empty() || self.missing.is_some()
    }

    fn own_echo(&self) -> bool {
        self.wrote_at.is_some_and(|at| at.elapsed() < ECHO_WINDOW)
    }
}

async fn take_system_level(core: &Core, level: f64, how: &str) {
    if (level - core.hub.config().hu_volume).abs() < SAME {
        return;
    }
    println!("[volume] head unit {how}, {} %", (level * 100.0).round());
    if let Err(e) = core.set_config(&json!({ "huVolume": level })).await {
        eprintln!("[volume] head unit level not saved: {e}");
    }
}

pub async fn follow(core: Arc<Core>) {
    let mut state = core.hub.watch();
    let mut mixer = Mixer::default();
    let mut following: Option<Option<String>> = None;
    let mut starting: Option<(Option<String>, Instant)> = None;
    let mut held = false;
    let mut applied: Option<f64> = None;
    let mut watcher: Option<output::Watch> = None;
    let (tx, mut events) = mpsc::unbounded_channel();
    let mut read_at: Option<Instant> = None;
    let mut glide_at: Option<Instant> = None;
    let mut last: Option<f64> = None;
    let mut unreadable = false;
    #[cfg(feature = "uart-module")]
    let mut was_silent: Option<bool> = None;
    loop {
        let (level, linked, device, muted) = {
            let s = state.borrow_and_update();
            let c = &s.config;
            let device = (c.hu_volume_link_system
                && following.as_ref() != Some(&c.audio_output_device))
            .then(|| c.audio_output_device.clone());
            (c.hu_volume, c.hu_volume_link_system, device, s.system.muted)
        };
        #[cfg(feature = "uart-module")]
        {
            let silent = {
                let s = state.borrow();
                s.system.hushed || !s.system.sounding
            };
            if was_silent != Some(silent) {
                was_silent = Some(silent);
                crate::uart_module::silence(silent);
            }
        }
        let target = if muted { 0.0 } else { level };
        if !linked {
            starting = None;
            if following.take().is_some() {
                watcher = None;
                println!("[volume] the system volume goes its own way");
            }
        } else if let Some(device) = device {
            if watcher.is_none() {
                watcher = Some(output::watch(tx.clone()));
                println!("[volume] watching the output for changes made outside LIVI");
            }
            if !held && starting.as_ref().is_none_or(|(d, _)| *d != device) {
                starting = Some((device, Instant::now() + STABLE));
            }
        } else if glide_at.is_none() && applied.is_none_or(|a| (target - a).abs() >= SAME) {
            let next = match applied {
                Some(a) if !muted && glides() => towards(a, target),
                _ => target,
            };
            applied = Some(next);
            mixer
                .set(
                    next,
                    following.as_ref().and_then(|d| d.as_deref()),
                    next == target,
                )
                .await;
            glide_at = (next != target).then(|| Instant::now() + GLIDE_EVERY);
        }
        let deadline = read_at;
        let debounce = async move {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let gliding = async move {
            match glide_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let settled = starting.as_ref().map(|(_, at)| *at);
        let settle = async move {
            match settled {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
                held = false;
            }
            Some(event) = events.recv() => match event {
                OutputEvent::Changed => match &mut starting {
                    Some((_, at)) => *at = Instant::now() + STABLE,
                    None => read_at = Some(Instant::now() + READ_DEBOUNCE),
                },
                OutputEvent::Switched => {
                    if let Some((_, at)) = &mut starting {
                        *at = Instant::now() + STABLE;
                    } else if following.as_ref().is_some_and(|d| mixer.on_default(d.as_deref())) {
                        println!("[volume] the default output is another one now, it gets LIVI's level");
                        following = None;
                        read_at = None;
                    }
                }
                OutputEvent::Listed => {
                    if let Some(device) = mixer.missing.clone() {
                        if output::get(&device).await.is_ok() {
                            println!("[volume] {device} is back");
                            mixer.missing = None;
                            following = None;
                            read_at = None;
                        }
                    } else if let Some(Some(device)) = following.clone()
                        && !configured(Some(&device)).is_empty()
                        && matches!(output::get(configured(Some(&device))).await, Err(Fault::Missing))
                    {
                        mixer.fall_back(configured(Some(&device)));
                        following = None;
                        read_at = None;
                    }
                }
            },
            () = gliding => glide_at = None,
            () = settle => {
                let Some((device, _)) = starting.take() else { continue };
                match mixer.get(device.as_deref()).await {
                    Ok(level) if (level - target).abs() < SAME => {}
                    Ok(_) | Err(Fault::Unset) => mixer.set(target, device.as_deref(), true).await,
                    Err(_) => {
                        held = true;
                        if !unreadable {
                            unreadable = true;
                            eprintln!("[volume] the system volume cannot be read, LIVI leaves it as it is");
                        }
                        continue;
                    }
                }
                following = Some(device);
                applied = Some(target);
                last = Some(target);
                unreadable = false;
            }
            () = debounce => {
                read_at = None;
                if mixer.own_echo() || watcher.is_none() || following.is_none() {
                    continue;
                }
                let Ok(level) = mixer.get(following.as_ref().and_then(|d| d.as_deref())).await else {
                    continue;
                };
                if last.is_some_and(|l| (level - l).abs() < SAME) {
                    continue;
                }
                last = Some(level);
                if muted {
                    core.hub.update(|s| s.system.muted = false);
                    continue;
                }
                applied = Some(level);
                take_system_level(&core, level, "follows the system").await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_output_glides_onto_the_level() {
        let path = |mut level: f64, target: f64| {
            let mut levels = Vec::new();
            while level != target {
                level = towards(level, target);
                levels.push((level * 100.0).round() as u32);
                assert!(levels.len() < 30);
            }
            levels
        };
        assert_eq!(path(0.4, 0.45), [41, 42, 43, 44, 45]);
        assert_eq!(path(0.05, 0.0), [4, 3, 2, 1, 0]);
        assert_eq!(path(0.4, 0.405), [41]);
        assert!(path(0.0, 1.0).is_sorted());
        assert!(path(1.0, 0.0).len() < 20);
    }

    #[test]
    fn a_missing_output_leaves_the_default_one() {
        let mut mixer = Mixer::default();
        assert!(mixer.on_default(None) && mixer.on_default(Some(" ")));
        assert!(!mixer.on_default(Some("speaker")));
        mixer.fall_back("speaker");
        assert!(mixer.on_default(Some("speaker")));
    }

    #[test]
    fn no_configured_output_is_the_default_one() {
        assert_eq!(configured(None), "");
        assert_eq!(configured(Some("  ")), "");
        assert_eq!(
            configured(Some(" BuiltInSpeakerDevice ")),
            "BuiltInSpeakerDevice"
        );
    }
}
