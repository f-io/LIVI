// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::message::Action;
use livi_core_proto::state::{Bluetooth, BtDevice};
use serde_json::Value;

use crate::i18n::Strings;
use crate::icons::settings_icon;
use crate::settings::view::{Change, Local, Row, RowKind, Tool};

pub const PIN: &str = "bluetoothPin";
pub const PIN_MAX: usize = 16;
const PIN_PAGE: &[&str] = &[
    "general",
    "connections",
    "wifi",
    "bluetooth",
    "devices",
    PIN,
];
const COMPUTER: u32 = 1;
const PHONE: u32 = 2;

fn major(d: &BtDevice) -> u32 {
    (d.class >> 8) & 0x1f
}

fn named(d: &BtDevice) -> bool {
    !d.name.is_empty() && !d.name.eq_ignore_ascii_case(&d.mac.replace(':', "-"))
}

pub fn devices(state: &Value, t: &Strings) -> Vec<Row> {
    let b: Bluetooth =
        serde_json::from_value(state["system"]["bluetooth"].clone()).unwrap_or_default();
    let failed = b.error.as_ref().filter(|_| b.failed.is_none());
    let mut out = vec![Row {
        kind: RowKind::Button,
        label: failed
            .cloned()
            .unwrap_or_else(|| t.t("settings.btSearch", "Search for devices")),
        alert: failed.is_some(),
        icon: settings_icon("btInterface"),
        button: if b.scanning {
            t.t("settings.wifiScanning", "Scanning")
        } else {
            t.t("settings.btScan", "Scan")
        },
        action: Some(Action::BtScan),
        enabled: !b.scanning && b.busy.is_none(),
        ..Row::default()
    }];
    let (paired, found): (Vec<_>, Vec<_>) = b.devices.iter().partition(|d| d.paired);
    let found = found
        .into_iter()
        .filter(|d| named(d) && ![COMPUTER, PHONE].contains(&major(d)));
    out.extend(paired.into_iter().chain(found).map(|d| row(d, &b, t)));
    out
}

fn row(d: &BtDevice, b: &Bluetooth, t: &Strings) -> Row {
    let is = |mac: &Option<String>| mac.as_deref() == Some(d.mac.as_str());
    let wants_pin = is(&b.pin);
    let failed = is(&b.failed);
    let note = if wants_pin {
        Some(t.t("settings.btEnterPin", "Enter PIN"))
    } else if let Some(code) = b.code.as_ref().filter(|_| is(&b.busy)) {
        Some(t.with(
            "settings.btTypeCode",
            "Type {{code}} on the device",
            &[("code", code)],
        ))
    } else if is(&b.busy) {
        Some(t.t("settings.wifiJoining", "Connecting"))
    } else if failed {
        b.error.clone()
    } else {
        None
    };
    let name = if d.name.is_empty() { &d.mac } else { &d.name };
    let mac = d.mac.clone();
    let idle = b.busy.is_none();
    let phone = major(d) == PHONE;
    let action = if !idle || phone {
        None
    } else if !d.paired {
        Some(Action::BtPair { mac })
    } else if d.connected {
        Some(Action::BtDisconnect { mac })
    } else {
        Some(Action::BtConnect { mac })
    };
    Row {
        kind: RowKind::Pick,
        label: note.map_or_else(|| name.clone(), |note| format!("{name} · {note}")),
        alert: failed || wants_pin,
        icon: settings_icon(if phone { "wirelessCp" } else { "btInterface" }),
        value: if d.connected {
            t.t("settings.wifiConnected", "Connected")
        } else if d.paired {
            t.t("settings.btPaired", "Paired")
        } else {
            String::new()
        },
        enabled: idle || wants_pin,
        local: wants_pin.then_some(Local::Open(PIN_PAGE)),
        action,
        tools: if d.paired {
            vec![Tool {
                icon: "Close",
                label: t.t("settings.forgetDevice", "Delete device"),
                on: false,
                tint: None,
                enabled: idle,
                switch: false,
                action: Action::BtForget { mac: d.mac.clone() },
            }]
        } else {
            Vec::new()
        },
        ..Row::default()
    }
}

pub fn enter(pin: &str) -> Option<Change> {
    let pin = pin.trim();
    let fits = (1..=PIN_MAX).contains(&pin.len()) && pin.chars().all(|c| c.is_ascii_graphic());
    fits.then(|| {
        Change::Act(Action::BtPin {
            pin: pin.to_string(),
        })
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const RADIO: u32 = 0x240420;

    fn rows(mut bluetooth: Value) -> Vec<Row> {
        bluetooth["devices"] = json!([
            { "mac": "AA:01", "name": "Phone", "paired": true, "connected": true, "class": 0x5a020c },
            { "mac": "AA:02", "name": "Radio", "paired": true, "connected": false, "class": RADIO },
            { "mac": "AA:03", "name": "Kit", "paired": false, "connected": false, "class": RADIO },
            { "mac": "AA:04", "name": "Laptop", "paired": false, "connected": false, "class": 0x10010c },
            { "mac": "AA:05", "name": "OBDII", "paired": false, "connected": false, "class": 0 },
            { "mac": "AA:06", "name": "AA-06", "paired": false, "connected": false, "class": 0 },
        ]);
        devices(
            &json!({ "system": { "bluetooth": bluetooth } }),
            &Strings::new("en"),
        )
    }

    #[test]
    fn a_found_kit_pairs_a_paired_one_connects_and_a_phone_only_goes() {
        let rows = rows(json!({}));
        let labels: Vec<_> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Search for devices", "Phone", "Radio", "Kit", "OBDII"]
        );
        assert_eq!(rows[1].action, None);
        assert_eq!(rows[1].tools.len(), 1);
        assert_eq!(
            rows[2].action,
            Some(Action::BtConnect {
                mac: "AA:02".into()
            })
        );
        assert_eq!(
            rows[3].action,
            Some(Action::BtPair {
                mac: "AA:03".into()
            })
        );
        assert!(rows[3].tools.is_empty());
    }

    #[test]
    fn a_device_that_asks_for_a_pin_opens_its_page() {
        let rows = rows(json!({ "busy": "AA:03", "pin": "AA:03" }));
        assert_eq!(rows[3].local, Some(Local::Open(PIN_PAGE)));
        assert_eq!(rows[3].label, "Kit · Enter PIN");
        assert!(rows[3].enabled && !rows[2].enabled);
        assert_eq!(rows[3].action, None);
    }

    #[test]
    fn a_keyboard_shows_the_code_to_type() {
        let rows = rows(json!({ "busy": "AA:03", "code": "004521" }));
        assert_eq!(rows[3].label, "Kit · Type 004521 on the device");
        assert_eq!(rows[2].label, "Radio");
    }

    #[test]
    fn a_failure_shows_on_its_device() {
        let rows = rows(json!({ "failed": "AA:03", "error": "Page Timeout" }));
        assert_eq!(rows[3].label, "Kit · Page Timeout");
        assert!(rows[3].alert && !rows[0].alert);
    }

    #[test]
    fn a_pin_is_short_and_plain() {
        assert_eq!(
            enter(" 1234 "),
            Some(Change::Act(Action::BtPin { pin: "1234".into() }))
        );
        assert_eq!(enter(""), None);
        assert_eq!(enter("12 34"), None);
        assert_eq!(enter("12345678901234567"), None);
    }
}
