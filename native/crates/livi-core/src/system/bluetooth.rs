// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::sync::Arc;
use std::time::Duration;

use livi_core_proto::config::Config;
use livi_core_proto::helper::MODULE;
use livi_core_proto::state::{Bluetooth, BtDevice};
use livi_link_host::link::CHOICE;
use serde_json::Value;

use crate::devices::Shared;
use crate::hub::Hub;

const POLL: Duration = Duration::from_secs(2);
const QUICK: Duration = Duration::from_secs(5);
const SCAN: Duration = Duration::from_secs(30);
const CONNECT: Duration = Duration::from_secs(32);
const PAIR: Duration = Duration::from_secs(100);

pub enum Do {
    Pair,
    Connect,
    Disconnect,
}

fn hosted(cfg: &Config) -> bool {
    cfg!(target_os = "linux") && cfg.bt_adapter != CHOICE && cfg.bt_adapter != MODULE
}

fn reason(error: &str) -> String {
    error
        .strip_prefix("org.bluez.Error.")
        .and_then(|e| e.split_once(": "))
        .map_or(error, |(_, why)| why)
        .to_string()
}

async fn ask(shared: &Shared, line: String, within: Duration) -> Result<Value, String> {
    let answer = shared.request(line, within).await.map_err(|e| reason(&e))?;
    if answer["ok"].as_bool() == Some(true) {
        Ok(answer)
    } else {
        Err(reason(answer["error"].as_str().unwrap_or("refused")))
    }
}

async fn refresh(hub: &Hub, shared: &Shared) {
    let Ok(mut answer) = ask(shared, "list_devices".into(), QUICK).await else {
        return;
    };
    let devices: Vec<BtDevice> =
        serde_json::from_value(answer["devices"].take()).unwrap_or_default();
    hub.update(|s| s.system.bluetooth.devices = devices);
}

pub async fn follow(
    hub: Arc<Hub>,
    shared: Shared,
    mut viewers: tokio::sync::watch::Receiver<usize>,
) {
    while viewers.wait_for(|n| *n > 0).await.is_ok() {
        if hosted(&hub.config()) {
            refresh(&hub, &shared).await;
        }
        tokio::time::sleep(POLL).await;
    }
}

pub async fn scan(hub: Arc<Hub>, shared: Shared) {
    hub.update(|s| {
        let b = &mut s.system.bluetooth;
        b.scanning = true;
        b.failed = None;
        b.error = None;
    });
    let scanned = ask(&shared, "scan".into(), SCAN).await;
    hub.update(|s| {
        let b = &mut s.system.bluetooth;
        b.scanning = false;
        if b.busy.is_none() && b.failed.is_none() {
            b.error = scanned.err();
        }
    });
}

pub async fn act(hub: Arc<Hub>, shared: Shared, mac: String, what: Do) {
    let mut free = false;
    hub.update(|s| {
        let b = &mut s.system.bluetooth;
        free = b.busy.is_none();
        if free {
            b.busy = Some(mac.clone());
            b.failed = None;
            b.error = None;
        }
    });
    if !free {
        return;
    }
    let (verb, within) = match what {
        Do::Pair => ("pair", PAIR),
        Do::Connect => ("connect-full", CONNECT),
        Do::Disconnect => ("disconnect", CONNECT),
    };
    println!("[bluetooth] {verb} {mac}");
    let done = ask(&shared, format!("{verb} {mac}"), within).await;
    if let Err(e) = &done {
        eprintln!("[bluetooth] {verb} {mac}: {e}");
    }
    refresh(&hub, &shared).await;
    hub.update(|s| {
        let b = &mut s.system.bluetooth;
        b.busy = None;
        b.pin = None;
        b.code = None;
        b.failed = done.is_err().then_some(mac);
        b.error = done.err();
    });
}

pub async fn enter_pin(shared: Shared, pin: String) {
    if let Err(e) = ask(&shared, format!("pairing-pin {pin}"), QUICK).await {
        eprintln!("[bluetooth] PIN not taken: {e}");
    }
}

pub async fn forget(hub: Arc<Hub>, shared: Shared, mac: String) {
    shared.clone().unpair(mac.clone()).await;
    hub.update(|s| {
        #[cfg(not(target_os = "android"))]
        crate::audio::audio_devices::forget(&mut s.system, &mac);
        let b = &mut s.system.bluetooth;
        if b.failed.as_deref() == Some(mac.as_str()) {
            b.failed = None;
            b.error = None;
        }
    });
    refresh(&hub, &shared).await;
}

pub fn pairs(bluetooth: &Bluetooth, mac: &str) -> bool {
    bluetooth
        .busy
        .as_deref()
        .is_some_and(|b| b.eq_ignore_ascii_case(mac))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bluez_error_shows_only_its_reason() {
        assert_eq!(
            reason("org.bluez.Error.ConnectionAttemptFailed: Page Timeout"),
            "Page Timeout"
        );
        assert_eq!(reason("timed out"), "timed out");
    }

    #[test]
    fn only_the_device_being_paired_passes() {
        let b = Bluetooth {
            busy: Some("AA:BB".into()),
            ..Bluetooth::default()
        };
        assert!(pairs(&b, "aa:bb") && !pairs(&b, "AA:CC"));
        assert!(!pairs(&Bluetooth::default(), "AA:BB"));
    }
}
