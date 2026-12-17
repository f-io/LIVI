// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use livi_core_proto::aa_events::{AaHelperEvent, RemoteCommand};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::timeout;

use crate::livi_sock::Broadcaster;

const INPUTS: &str = "/sys/class/input";
const SUFFIX: &str = " (AVRCP)";
const RESCAN: Duration = Duration::from_secs(2);
const HOLD_REPEAT: Duration = Duration::from_millis(750);
const EV_KEY: u16 = 1;
const KEY_REWIND: u16 = 168;
const KEY_FASTFORWARD: u16 = 208;
const RELEASED: i32 = 0;
const PRESSED: i32 = 1;
const TIME: usize = size_of::<libc::timeval>();
const EVENT: usize = TIME + 8;

enum Key {
    Down(RemoteCommand),
    Up,
}

fn key(event: &[u8; EVENT]) -> Option<Key> {
    let short = |at: usize| u16::from_ne_bytes([event[at], event[at + 1]]);
    if short(TIME) != EV_KEY {
        return None;
    }
    let command = match short(TIME + 2) {
        KEY_FASTFORWARD => RemoteCommand::FastForward,
        KEY_REWIND => RemoteCommand::Rewind,
        _ => return None,
    };
    match i32::from_ne_bytes(event[TIME + 4..].try_into().ok()?) {
        PRESSED => Some(Key::Down(command)),
        RELEASED => Some(Key::Up),
        _ => None,
    }
}

fn remotes(inputs: &Path) -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(inputs) else {
        return Vec::new();
    };
    dir.flatten()
        .filter(|e| {
            std::fs::read_to_string(e.path().join("device/name"))
                .is_ok_and(|name| name.trim_end().ends_with(SUFFIX))
        })
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name.starts_with("event"))
        .collect()
}

fn read(name: &str, keys: &UnboundedSender<Key>) -> std::io::Result<()> {
    let mut file = File::open(format!("/dev/input/{name}"))?;
    let mut event = [0u8; EVENT];
    loop {
        file.read_exact(&mut event)?;
        if let Some(key) = key(&event) {
            let _ = keys.send(key);
        }
    }
}

async fn repeat_held(mut keys: UnboundedReceiver<Key>, emit: impl Fn(RemoteCommand)) {
    let mut held = None;
    loop {
        let key = match held {
            Some(_) => timeout(HOLD_REPEAT, keys.recv()).await,
            None => Ok(keys.recv().await),
        };
        match key {
            Ok(Some(Key::Down(command))) => held = Some(command),
            Ok(Some(Key::Up)) => held = None,
            Ok(None) => return,
            Err(_) => {}
        }
        if let Some(command) = held {
            emit(command);
        }
    }
}

pub async fn watch(events: Broadcaster) {
    let open = Arc::new(Mutex::new(HashSet::new()));
    loop {
        for name in remotes(Path::new(INPUTS)) {
            if !open.lock().unwrap().insert(name.clone()) {
                continue;
            }
            let (keys, pressed) = unbounded_channel();
            let events = events.clone();
            tokio::spawn(repeat_held(pressed, move |command| {
                events.push_json(AaHelperEvent::Input { command }.to_line());
            }));
            let open = open.clone();
            std::thread::spawn(move || {
                if let Err(e) = read(&name, &keys) {
                    println!("[avrcp] {name} closed: {e}");
                }
                open.lock().unwrap().remove(&name);
            });
        }
        tokio::time::sleep(RESCAN).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: u16, code: u16, value: i32) -> [u8; EVENT] {
        let mut e = [0u8; EVENT];
        e[TIME..TIME + 2].copy_from_slice(&kind.to_ne_bytes());
        e[TIME + 2..TIME + 4].copy_from_slice(&code.to_ne_bytes());
        e[TIME + 4..].copy_from_slice(&value.to_ne_bytes());
        e
    }

    #[test]
    fn only_seek_keys_count() {
        assert!(matches!(
            key(&event(EV_KEY, KEY_FASTFORWARD, 1)),
            Some(Key::Down(RemoteCommand::FastForward))
        ));
        assert!(matches!(
            key(&event(EV_KEY, KEY_REWIND, 1)),
            Some(Key::Down(RemoteCommand::Rewind))
        ));
        assert!(matches!(key(&event(EV_KEY, KEY_REWIND, 0)), Some(Key::Up)));
        assert!(key(&event(EV_KEY, KEY_REWIND, 2)).is_none());
        assert!(key(&event(EV_KEY, 163, 1)).is_none());
        assert!(key(&event(4, KEY_REWIND, 1)).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_key_repeats_until_released_or_gone() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let (keys, pressed) = unbounded_channel();
        let log = sent.clone();
        let task = tokio::spawn(repeat_held(pressed, move |c| log.lock().unwrap().push(c)));
        let count = || sent.lock().unwrap().len();

        let _ = keys.send(Key::Down(RemoteCommand::FastForward));
        tokio::time::sleep(HOLD_REPEAT * 5 / 2).await;
        assert_eq!(count(), 3);

        let _ = keys.send(Key::Up);
        tokio::time::sleep(HOLD_REPEAT * 4).await;
        assert_eq!(count(), 3);

        let _ = keys.send(Key::Down(RemoteCommand::Rewind));
        tokio::time::sleep(HOLD_REPEAT / 2).await;
        drop(keys);
        task.await.unwrap();
        assert_eq!(count(), 4);
        assert_eq!(sent.lock().unwrap().last(), Some(&RemoteCommand::Rewind));
    }

    #[test]
    fn only_a_bluetooth_remote_is_read() {
        let dir = std::env::temp_dir().join(format!("livi-avrcp-{}", std::process::id()));
        for (node, name) in [
            ("event3", "Car (AVRCP)\n"),
            ("event4", "Keyboard\n"),
            ("input9", "Car (AVRCP)\n"),
        ] {
            std::fs::create_dir_all(dir.join(node).join("device")).unwrap();
            std::fs::write(dir.join(node).join("device/name"), name).unwrap();
        }
        assert_eq!(remotes(&dir), ["event3"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
