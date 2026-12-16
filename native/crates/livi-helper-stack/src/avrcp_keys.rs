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

use crate::livi_sock::Broadcaster;

const INPUTS: &str = "/sys/class/input";
const SUFFIX: &str = " (AVRCP)";
const RESCAN: Duration = Duration::from_secs(2);
const EV_KEY: u16 = 1;
const KEY_REWIND: u16 = 168;
const KEY_FASTFORWARD: u16 = 208;
const PRESSED: i32 = 1;
const TIME: usize = size_of::<libc::timeval>();
const EVENT: usize = TIME + 8;

fn command(event: &[u8; EVENT]) -> Option<RemoteCommand> {
    let short = |at: usize| u16::from_ne_bytes([event[at], event[at + 1]]);
    let value = i32::from_ne_bytes(event[TIME + 4..].try_into().ok()?);
    if short(TIME) != EV_KEY || value != PRESSED {
        return None;
    }
    match short(TIME + 2) {
        KEY_FASTFORWARD => Some(RemoteCommand::FastForward),
        KEY_REWIND => Some(RemoteCommand::Rewind),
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

fn read(name: &str, events: &Broadcaster) -> std::io::Result<()> {
    let mut file = File::open(format!("/dev/input/{name}"))?;
    let mut event = [0u8; EVENT];
    loop {
        file.read_exact(&mut event)?;
        if let Some(command) = command(&event) {
            events.push_json(AaHelperEvent::Input { command }.to_line());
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
            let (open, events) = (open.clone(), events.clone());
            std::thread::spawn(move || {
                if let Err(e) = read(&name, &events) {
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
    fn only_a_pressed_seek_key_counts() {
        assert_eq!(
            command(&event(EV_KEY, KEY_FASTFORWARD, 1)),
            Some(RemoteCommand::FastForward)
        );
        assert_eq!(
            command(&event(EV_KEY, KEY_REWIND, 1)),
            Some(RemoteCommand::Rewind)
        );
        assert_eq!(command(&event(EV_KEY, KEY_REWIND, 0)), None);
        assert_eq!(command(&event(EV_KEY, KEY_REWIND, 2)), None);
        assert_eq!(command(&event(EV_KEY, 163, 1)), None);
        assert_eq!(command(&event(4, KEY_REWIND, 1)), None);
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
