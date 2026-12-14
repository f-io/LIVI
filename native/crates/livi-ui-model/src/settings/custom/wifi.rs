// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::config::{WIFI_PASSWORD_MAX, WIFI_PASSWORD_MIN};
use livi_core_proto::message::Action;
use livi_core_proto::state::{ClientSecurity, NetInterface, WifiClient, WifiPeer};
use serde_json::{Value, json};

use super::{DASH, info, mono};
use crate::i18n::Strings;
use crate::icons::settings_icon;
use crate::settings::view::{Change, Local, Row, RowKind, Tool};

pub const PICK: &str = "wifiClientPick";
pub const PASSWORD: &str = "wifiClientPassword";
pub const LINK: &str = "wifiClientLink";
pub const AP_NAME: &str = "wifiApName";
pub const ETHERNET_LINK: &str = "ethernetLink";
const PASSWORD_PAGE: &[&str] = &[
    "general",
    "connections",
    "wifi",
    "client",
    "networks",
    PASSWORD,
];

fn client(state: &Value) -> WifiClient {
    serde_json::from_value(state["system"]["wifiClient"].clone()).unwrap_or_default()
}

pub fn watched(path: &str) -> bool {
    [LINK, AP_NAME, ETHERNET_LINK].contains(&path)
}

pub fn route_value(path: &str, state: &Value, t: &Strings) -> Option<String> {
    match path {
        LINK => Some(client(state).link.map(|l| l.ssid).unwrap_or_default()),
        AP_NAME => Some(
            state["system"]["apSsid"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        ),
        ETHERNET_LINK => {
            let nets: Vec<NetInterface> =
                serde_json::from_value(state["system"]["interfaces"].clone()).unwrap_or_default();
            Some(if nets.iter().any(|n| n.up) {
                t.t("settings.wifiConnected", "Connected")
            } else {
                t.t("settings.wifiClientOffline", "Not connected")
            })
        }
        _ => None,
    }
}

fn dbm(signal: Option<i32>) -> String {
    signal.map_or_else(|| DASH.to_string(), |s| format!("{s} dBm"))
}

fn rates(down: u32, up: u32) -> String {
    if down == 0 && up == 0 {
        DASH.to_string()
    } else {
        format!("↓ {down} · ↑ {up} Mbps")
    }
}

fn since(secs: u32) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn channel_number(freq_mhz: u32) -> Option<u32> {
    match freq_mhz {
        2484 => Some(14),
        2412..=2472 => Some((freq_mhz - 2407) / 5),
        5935 => Some(2),
        5955..=7115 => Some((freq_mhz - 5950) / 5),
        5000..=5925 => Some((freq_mhz - 5000) / 5),
        _ => None,
    }
}

fn channel(freq_mhz: u32, width_mhz: u32) -> String {
    let Some(number) = channel_number(freq_mhz) else {
        return DASH.to_string();
    };
    let mut text = format!("{number} · {freq_mhz} MHz");
    if width_mhz > 0 {
        text.push_str(&format!(" · {width_mhz} MHz wide"));
    }
    text
}

pub fn peers(state: &Value, t: &Strings) -> Vec<Row> {
    let peers: Vec<WifiPeer> =
        serde_json::from_value(state["system"]["apPeers"].clone()).unwrap_or_default();
    if peers.is_empty() {
        return vec![info(
            t.t("settings.wifiPeers", "Connected devices"),
            Some("wifiPeers"),
            t.t("settings.wifiNoPeers", "None"),
        )];
    }
    peers
        .iter()
        .map(|p| {
            mono(
                p.mac.clone(),
                format!(
                    "{} · {} · {}",
                    dbm(p.signal_dbm),
                    rates(p.down_rate, p.up_rate),
                    since(p.connected_secs)
                ),
            )
        })
        .collect()
}

pub fn client_info(state: &Value, t: &Strings) -> Vec<Row> {
    let Some(link) = client(state).link else {
        return vec![info(
            t.t("settings.wifiClientStatus", "Status"),
            None,
            t.t("settings.wifiClientOffline", "Not connected"),
        )];
    };
    vec![
        info(t.t("settings.wifiSsid", "SSID"), None, link.ssid),
        mono(t.t("settings.wifiBssid", "BSSID"), link.bssid),
        mono(t.t("settings.wifiSignal", "Signal"), dbm(link.signal_dbm)),
        mono(
            t.t("settings.wifiChannel", "Wi-Fi Channel"),
            channel(link.freq_mhz, link.width_mhz),
        ),
        mono(
            t.t("settings.wifiRate", "Rate"),
            rates(link.down_rate, link.up_rate),
        ),
        mono(
            t.t("settings.wifiIp", "IP"),
            link.ip
                .map_or_else(|| DASH.to_string(), |ip| address(&ip, link.dhcp, t)),
        ),
        mono(
            t.t("settings.netGateway", "Gateway"),
            link.gateway.unwrap_or_else(|| DASH.to_string()),
        ),
    ]
}

fn address(ip: &str, dhcp: bool, t: &Strings) -> String {
    let how = if dhcp {
        "DHCP".to_string()
    } else {
        t.t("settings.netStatic", "Static")
    };
    format!("{ip} · {how}")
}

pub fn networks(state: &Value, t: &Strings) -> Vec<Row> {
    let c = client(state);
    let cfg = &state["config"];
    let chosen = cfg["wifiClientInterface"]
        .as_str()
        .is_some_and(|i| !i.is_empty() && i != crate::settings::sources::DONGLE_LINK);
    let missing = if !chosen {
        Some((
            t.t("settings.wifiNoInterface", "No interface"),
            "wifiClientInterface",
        ))
    } else if cfg["wifiClientEnabled"].as_bool() != Some(true) {
        Some((
            t.t("settings.wifiClientDisabled", "Not enabled"),
            "wifiClientEnabled",
        ))
    } else {
        None
    };
    if let Some((why, icon)) = missing {
        return vec![info(why, Some(icon), String::new())];
    }
    let scan_failed = c.error.as_ref().filter(|_| c.failed.is_none());
    let mut out = vec![Row {
        kind: RowKind::Button,
        label: scan_failed.cloned().unwrap_or_else(|| {
            t.with(
                "settings.wifiNetworksFound",
                "{{count}} networks",
                &[(
                    "count",
                    &c.networks.iter().filter(|n| !n.away).count().to_string(),
                )],
            )
        }),
        alert: scan_failed.is_some(),
        icon: settings_icon("wifiNetworks"),
        button: if c.scanning {
            t.t("settings.wifiScanning", "Scanning")
        } else {
            t.t("settings.wifiScan", "Scan")
        },
        action: Some(Action::WifiScan),
        enabled: !c.scanning && !c.joining,
        ..Row::default()
    }];
    let picked = state["config"][PICK].as_str().unwrap_or_default();
    out.extend(c.networks.iter().map(|n| {
        let security = ClientSecurity::of_scan(&n.security);
        let failed = c.failed.as_deref() == Some(n.ssid.as_str());
        let note = if c.joining && n.ssid == picked {
            Some(t.t("settings.wifiJoining", "Connecting"))
        } else if failed {
            c.error.clone()
        } else {
            None
        };
        let mut value = Vec::new();
        if n.in_use {
            value.push(t.t("settings.wifiConnected", "Connected"));
        } else if n.saved {
            value.push(t.t("settings.wifiSaved", "Saved"));
        }
        if !n.away {
            value.push(if n.security.trim().is_empty() {
                t.t("settings.wifiOpen", "Open")
            } else {
                n.security.clone()
            });
            value.push(format!("{} %", n.signal));
        }
        let pick = || Some(Change::Config(json!({ PICK: n.ssid })));
        let (change, local, action) = match security {
            _ if n.away || n.in_use => (None, None, None),
            Some(s) if s.needs_password() && (!n.saved || failed) => {
                (pick(), Some(Local::Open(PASSWORD_PAGE)), None)
            }
            Some(_) => (
                pick(),
                None,
                Some(Action::WifiConnect {
                    ssid: n.ssid.clone(),
                    password: String::new(),
                }),
            ),
            None => (None, None, None),
        };
        Row {
            kind: RowKind::Pick,
            label: note.map_or_else(|| n.ssid.clone(), |note| format!("{} · {note}", n.ssid)),
            alert: failed,
            icon: settings_icon("wifiNetworks"),
            value: value.join(" · "),
            enabled: (security.is_some() || n.away) && !c.joining,
            dimmed: n.away,
            change,
            local,
            action,
            tools: if n.saved {
                vec![Tool {
                    icon: "Close",
                    label: t.t("settings.wifiForget", "Delete network"),
                    on: false,
                    tint: None,
                    enabled: !c.joining,
                    switch: false,
                    action: Action::WifiForget {
                        ssid: n.ssid.clone(),
                    },
                }]
            } else {
                Vec::new()
            },
            ..Row::default()
        }
    }));
    out
}

pub fn ethernet(state: &Value, t: &Strings) -> Vec<Row> {
    let nets: Vec<NetInterface> =
        serde_json::from_value(state["system"]["interfaces"].clone()).unwrap_or_default();
    if nets.is_empty() {
        return vec![info(
            t.t("settings.ethernet", "Ethernet"),
            Some("ethernet"),
            t.t("settings.wifiNoPeers", "None"),
        )];
    }
    let mut out = Vec::new();
    for n in nets {
        let mut state_text = vec![if n.up {
            t.t("settings.wifiConnected", "Connected")
        } else {
            t.t("settings.wifiClientOffline", "Not connected")
        }];
        if let Some(speed) = n.speed_mbps {
            state_text.push(format!("{speed} Mbps"));
        }
        out.push(info(n.name, Some("ethernet"), state_text.join(" · ")));
        for ip in &n.ipv4 {
            out.push(mono(t.t("settings.wifiIp", "IP"), address(ip, n.dhcp, t)));
        }
        if let Some(gateway) = n.gateway {
            out.push(mono(t.t("settings.netGateway", "Gateway"), gateway));
        }
        if !n.mac.is_empty() {
            out.push(mono(t.t("settings.netMac", "MAC"), n.mac));
        }
    }
    out
}

pub fn join(state: &Value, password: &str) -> Option<Change> {
    let ssid = state["config"][PICK].as_str().filter(|s| !s.is_empty())?;
    let n = password.chars().count();
    let hex = n == 64 && password.chars().all(|c| c.is_ascii_hexdigit());
    let fits = (WIFI_PASSWORD_MIN..=WIFI_PASSWORD_MAX).contains(&n) && password.is_ascii();
    (fits || hex).then(|| {
        Change::Act(Action::WifiConnect {
            ssid: ssid.to_string(),
            password: password.to_string(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(system: Value) -> Value {
        json!({
            "config": { PICK: "Home", "wifiClientEnabled": true, "wifiClientInterface": "wlan1" },
            "system": system
        })
    }

    #[test]
    fn a_protected_network_opens_the_password_and_an_open_one_joins() {
        let s = state(json!({ "wifiClient": { "networks": [
            { "ssid": "Home", "security": "WPA2", "signal": 70, "freqMhz": 5180, "inUse": false },
            { "ssid": "Cafe", "security": "", "signal": 40, "freqMhz": 2412, "inUse": false },
            { "ssid": "Office", "security": "WPA2 802.1X", "signal": 30, "freqMhz": 2412, "inUse": false },
        ] } }));
        let rows = networks(&s, &Strings::new("en"));
        assert_eq!(rows[1].local, Some(Local::Open(PASSWORD_PAGE)));
        assert_eq!(
            rows[2].action,
            Some(Action::WifiConnect {
                ssid: "Cafe".into(),
                password: String::new()
            })
        );
        assert!(!rows[3].enabled);
    }

    #[test]
    fn a_saved_network_joins_without_a_password_and_can_be_forgotten() {
        let s = state(json!({ "wifiClient": { "networks": [
            { "ssid": "Home", "security": "WPA2", "signal": 70, "freqMhz": 5180, "inUse": false, "saved": true },
            { "ssid": "Away", "security": "", "signal": 0, "freqMhz": 0, "inUse": false, "saved": true, "away": true },
        ] } }));
        let rows = networks(&s, &Strings::new("en"));
        assert_eq!(rows[1].value, "Saved · WPA2 · 70 %");
        assert_eq!(
            rows[1].action,
            Some(Action::WifiConnect {
                ssid: "Home".into(),
                password: String::new()
            })
        );
        assert_eq!(
            rows[2].tools[0].action,
            Action::WifiForget {
                ssid: "Away".into()
            }
        );
        assert!(rows[2].dimmed && rows[2].action.is_none());
        assert_eq!(rows[0].label, "1 networks");
    }

    #[test]
    fn a_failed_join_shows_at_its_network_and_asks_the_password_again() {
        let s = state(
            json!({ "wifiClient": { "error": "Connection failed (7)", "failed": "Home", "networks": [
            { "ssid": "Home", "security": "WPA2", "signal": 70, "freqMhz": 5180, "inUse": false, "saved": true },
        ] } }),
        );
        let rows = networks(&s, &Strings::new("en"));
        assert_eq!(rows[0].label, "1 networks");
        assert_eq!(rows[1].label, "Home · Connection failed (7)");
        assert!(rows[1].alert);
        assert_eq!(rows[1].local, Some(Local::Open(PASSWORD_PAGE)));
    }

    #[test]
    fn without_an_enabled_interface_only_that_shows() {
        let s = json!({ "config": { "wifiClientInterface": "wlan1" }, "system": {} });
        let rows = networks(&s, &Strings::new("en"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "Not enabled");
        let s = json!({ "config": { "wifiClientEnabled": true }, "system": {} });
        assert_eq!(networks(&s, &Strings::new("en"))[0].label, "No interface");
    }

    #[test]
    fn the_scan_button_stays_and_waits_while_scanning() {
        let s = state(json!({ "wifiClient": { "scanning": true } }));
        let rows = networks(&s, &Strings::new("en"));
        assert_eq!(
            (rows[0].button.as_str(), rows[0].enabled),
            ("Scanning", false)
        );
    }

    #[test]
    fn the_password_joins_the_picked_network_only_when_it_fits() {
        let s = state(json!({}));
        assert_eq!(join(&s, "short"), None);
        assert_eq!(
            join(&s, "long enough"),
            Some(Change::Act(Action::WifiConnect {
                ssid: "Home".into(),
                password: "long enough".into()
            }))
        );
    }

    #[test]
    fn each_interface_lists_its_address_gateway_and_mac() {
        let s = json!({ "system": { "interfaces": [
            { "name": "eth0", "up": true, "mac": "aa:bb", "speedMbps": 1000,
              "ipv4": ["10.0.0.2/24"], "dhcp": false, "gateway": "10.0.0.1" },
            { "name": "enx1", "up": true, "ipv4": ["192.168.50.2/24"], "dhcp": true },
        ] } });
        let rows = ethernet(&s, &Strings::new("en"));
        let text: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.label.as_str(), r.value.as_str()))
            .collect();
        assert_eq!(
            text,
            [
                ("eth0", "Connected · 1000 Mbps"),
                ("IP", "10.0.0.2/24 · Static"),
                ("Gateway", "10.0.0.1"),
                ("MAC", "aa:bb"),
                ("enx1", "Connected"),
                ("IP", "192.168.50.2/24 · DHCP"),
            ]
        );
    }

    #[test]
    fn the_client_info_shows_address_dhcp_and_gateway() {
        let s = state(json!({ "wifiClient": { "link": {
            "ssid": "Home", "ip": "10.0.20.101/24", "dhcp": true, "gateway": "10.0.20.1"
        } } }));
        let rows = client_info(&s, &Strings::new("en"));
        let n = rows.len();
        assert_eq!(rows[n - 2].value, "10.0.20.101/24 · DHCP");
        assert_eq!(rows[n - 1].value, "10.0.20.1");
    }

    #[test]
    fn the_time_reads_as_a_clock() {
        assert_eq!(since(75), "1:15");
        assert_eq!(since(3725), "1:02:05");
    }
}
