// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use livi_core_proto::config::Config;
use livi_core_proto::state::{ClientLink, ClientSecurity, NetInterface, WifiNetwork, WifiPeer};
use livi_link_host::link::CHOICE;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::hub::Hub;
use crate::server::Core;
use crate::system::privileged::Privileged;

const HELPER_LIMIT: Duration = Duration::from_secs(60);

pub enum WifiAsk {
    Scan,
    Join { ssid: String, password: String },
    Forget { ssid: String },
}

async fn helper(p: &Privileged, args: &[&str], input: Option<String>) -> Result<String, String> {
    let mut cmd = Command::new("sudo");
    cmd.arg("-n")
        .arg(&p.helper_named)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin
            .write_all(text.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
    }
    let out = tokio::time::timeout(HELPER_LIMIT, child.wait_with_output())
        .await
        .map_err(|_| "the helper did not answer".to_string())?
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if why.is_empty() {
            format!("the helper failed ({})", out.status)
        } else {
            why
        })
    }
}

fn interface_of(cfg: &Config) -> Result<String, String> {
    let iface = &cfg.wifi_client_interface;
    if iface.is_empty() || iface == CHOICE {
        return Err("No interface".into());
    }
    if !cfg.wifi_client_enabled {
        return Err("Not enabled".into());
    }
    Ok(iface.clone())
}

async fn scan(core: &Core, p: &Privileged) {
    core.hub.update(|s| {
        let c = &mut s.system.wifi_client;
        c.scanning = true;
        c.error = None;
        c.failed = None;
    });
    let found = match interface_of(&core.hub.config()) {
        Ok(iface) => helper(p, &["--wifi-client-scan", &iface], None)
            .await
            .and_then(|text| {
                serde_json::from_str::<Vec<WifiNetwork>>(&text).map_err(|e| e.to_string())
            }),
        Err(e) => Err(e),
    };
    core.hub.update(|s| {
        let c = &mut s.system.wifi_client;
        c.scanning = false;
        match found {
            Ok(networks) => c.networks = networks,
            Err(e) => c.error = Some(e),
        }
    });
}

async fn join(core: &Core, p: &Privileged, ssid: String, password: String) {
    let cfg = core.hub.config();
    let security = core
        .hub
        .watch()
        .borrow()
        .system
        .wifi_client
        .networks
        .iter()
        .find(|n| n.ssid == ssid)
        .map(|n| ClientSecurity::of_scan(&n.security));
    let tried = match (interface_of(&cfg), security) {
        (Err(e), _) => Err(e),
        (_, None | Some(None)) => Err("Connection failed".into()),
        (Ok(iface), Some(Some(security))) => {
            core.hub.update(|s| {
                let c = &mut s.system.wifi_client;
                c.joining = true;
                c.error = None;
                c.failed = None;
            });
            let input = json!({ "ssid": ssid, "password": password }).to_string();
            helper(
                p,
                &["--wifi-client-join", &iface, security.key_mgmt()],
                Some(input),
            )
            .await
        }
    };
    let saved = match tried {
        Ok(_) => core
            .set_config(&json!({
                "wifiClientEnabled": true,
                "wifiClientPick": "",
            }))
            .await
            .err(),
        Err(e) => Some(e),
    };
    core.hub.update(|s| {
        let c = &mut s.system.wifi_client;
        c.joining = false;
        if saved.is_none() {
            for n in &mut c.networks {
                n.in_use = n.ssid == ssid;
                n.saved |= n.in_use;
            }
        }
        c.failed = saved.is_some().then_some(ssid);
        c.error = saved;
    });
}

async fn forget(core: &Core, p: &Privileged, ssid: String) {
    let iface = core.hub.config().wifi_client_interface;
    let input = json!({ "ssid": ssid }).to_string();
    let forgotten = match iface.as_str() {
        "" | CHOICE => Err("No interface".to_string()),
        iface => helper(p, &["--wifi-client-forget", iface], Some(input)).await,
    };
    core.hub.update(|s| {
        let c = &mut s.system.wifi_client;
        match forgotten {
            Ok(_) => {
                c.networks.retain(|n| !(n.ssid == ssid && n.away));
                for n in c.networks.iter_mut().filter(|n| n.ssid == ssid) {
                    n.saved = false;
                }
                if c.failed.as_deref() == Some(ssid.as_str()) {
                    c.failed = None;
                    c.error = None;
                }
            }
            Err(e) => {
                c.failed = Some(ssid);
                c.error = Some(e);
            }
        }
    });
}

pub async fn serve(core: Arc<Core>, p: Privileged, mut asks: mpsc::UnboundedReceiver<WifiAsk>) {
    while let Some(ask) = asks.recv().await {
        match ask {
            WifiAsk::Scan => scan(&core, &p).await,
            WifiAsk::Join { ssid, password } => join(&core, &p, ssid, password).await,
            WifiAsk::Forget { ssid } => forget(&core, &p, ssid).await,
        }
    }
}

type Wanted = (bool, String);

fn settings(cfg: &Config) -> Wanted {
    (cfg.wifi_client_enabled, cfg.wifi_client_interface.clone())
}

pub struct Applied(Wanted);

impl Applied {
    pub fn new(cfg: &Config) -> Self {
        Self(settings(cfg))
    }

    pub fn changed(&mut self, cfg: &Config) -> Option<(Wanted, Wanted)> {
        let now = settings(cfg);
        (now != self.0).then(|| (std::mem::replace(&mut self.0, now.clone()), now))
    }
}

async fn switch(p: &Privileged, iface: &str, on: bool) {
    if iface.is_empty() || iface == CHOICE {
        return;
    }
    let state = if on { "on" } else { "off" };
    if let Err(e) = helper(p, &["--wifi-client-apply", iface, state], None).await {
        eprintln!("[wifi-client] {iface} {state}: {e}");
    }
}

pub async fn apply(p: &Privileged, change: &Option<(Wanted, Wanted)>, cfg: &Config) {
    let Some(((was_on, was), (now_on, now))) = change else {
        return;
    };
    let ap_holds = |iface: &str| cfg.ap_on() && iface == cfg.wifi_interface;
    if *was_on && (!now_on || was != now) && !ap_holds(was) {
        switch(p, was, false).await;
    }
    if *now_on {
        switch(p, now, true).await;
    }
}

pub async fn start(p: &Privileged, cfg: &Config) {
    if cfg.wifi_client_enabled {
        switch(p, &cfg.wifi_client_interface, true).await;
    }
}

fn dbm(signal: Option<i32>) -> Option<i32> {
    signal.filter(|s| *s < 0)
}

fn ip_json(args: &[&str]) -> String {
    std::process::Command::new(livi_base::sys::tool("ip"))
        .args(args)
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default()
}

fn carries(iface: &Value) -> bool {
    let carrier = || {
        iface["flags"]
            .as_array()
            .is_some_and(|f| f.iter().any(|f| f == "LOWER_UP"))
    };
    iface["operstate"] == "UP" || (iface["operstate"] == "UNKNOWN" && carrier())
}

pub fn interfaces_in(addrs: &str, routes: &str) -> Vec<NetInterface> {
    let addrs: Vec<Value> = serde_json::from_str(addrs).unwrap_or_default();
    let routes: Vec<Value> = serde_json::from_str(routes).unwrap_or_default();
    addrs
        .iter()
        .filter(|a| a["link_type"] == "ether" || a["link_type"] == "none")
        .filter_map(|a| {
            let name = a["ifname"].as_str()?;
            let inet: Vec<&Value> = a["addr_info"]
                .as_array()
                .map(|all| all.iter().filter(|i| i["family"] == "inet").collect())
                .unwrap_or_default();
            Some(NetInterface {
                name: name.to_string(),
                up: carries(a),
                mac: a["address"].as_str().unwrap_or_default().to_string(),
                ipv4: inet
                    .iter()
                    .filter_map(|i| {
                        Some(format!(
                            "{}/{}",
                            i["local"].as_str()?,
                            i["prefixlen"].as_u64()?
                        ))
                    })
                    .collect(),
                dhcp: inet.iter().any(|i| i["dynamic"] == true),
                gateway: routes
                    .iter()
                    .find(|r| r["dev"] == name)
                    .and_then(|r| r["gateway"].as_str())
                    .map(String::from),
                ..NetInterface::default()
            })
        })
        .collect()
}

fn speed_of(n: &NetInterface) -> Option<u32> {
    let sys = std::path::Path::new("/sys/class/net").join(&n.name);
    std::fs::read_to_string(sys.join("speed"))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|s| n.up && *s > 0)
}

pub async fn refresh(hub: &Hub, cfg: &Config, dongle: Option<&HashMap<String, String>>) {
    let dongle_ssid = dongle
        .filter(|s| s.get("state").map(String::as_str) == Some("on"))
        .and_then(|s| s.get("ssid").cloned());
    let ap = (cfg.wifi_interface != CHOICE).then(|| cfg.wifi_interface.clone());
    let client = (!cfg.wifi_client_interface.is_empty()).then(|| cfg.wifi_client_interface.clone());
    let (peers, link, nets, ap_ssid) = tokio::task::spawn_blocking(move || {
        let ap_ssid = match &ap {
            Some(iface) => livi_wifi::ap_state(iface).map(|a| a.ssid),
            None => dongle_ssid,
        };
        let all = interfaces_in(
            &ip_json(&["-j", "addr"]),
            &ip_json(&["-j", "-4", "route", "show", "default"]),
        );
        let peers: Vec<WifiPeer> = ap
            .filter(|_| ap_ssid.is_some())
            .map(|iface| livi_wifi::peers(&iface))
            .unwrap_or_default()
            .into_iter()
            .map(|p| WifiPeer {
                mac: livi_wifi::mac_text(&p.mac),
                signal_dbm: dbm(p.signal_dbm),
                down_rate: p.down_rate,
                up_rate: p.up_rate,
                connected_secs: p.connected_secs,
            })
            .collect();
        let link = client.and_then(|iface| {
            let joined = livi_wifi::joined(&iface)?;
            let net = all.iter().find(|n| n.name == iface);
            let peer = livi_wifi::peers(&iface)
                .into_iter()
                .find(|p| p.mac == joined.bssid)
                .unwrap_or_default();
            Some(ClientLink {
                ssid: joined.ssid,
                bssid: livi_wifi::mac_text(&joined.bssid),
                signal_dbm: dbm(peer.signal_dbm),
                freq_mhz: joined.freq_mhz,
                width_mhz: joined.width_mhz,
                down_rate: peer.down_rate,
                up_rate: peer.up_rate,
                ip: net.and_then(|n| n.ipv4.first().cloned()),
                dhcp: net.is_some_and(|n| n.dhcp),
                gateway: net.and_then(|n| n.gateway.clone()),
            })
        });
        let nets: Vec<NetInterface> = all
            .into_iter()
            .filter(|n| livi_net::wired(&n.name))
            .map(|n| NetInterface {
                speed_mbps: speed_of(&n),
                ..n
            })
            .collect();
        (peers, link, nets, ap_ssid)
    })
    .await
    .unwrap_or_default();
    hub.update(|s| {
        s.system.ap_peers = peers;
        s.system.wifi_client.link = link;
        s.system.interfaces = nets;
        s.system.ap_ssid = ap_ssid.filter(|s| !s.is_empty());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_works_only_on_its_enabled_interface() {
        let mut cfg = livi_core_proto::config::defaults();
        cfg.wifi_client_interface = "wlan1".into();
        assert!(interface_of(&cfg).is_err());
        cfg.wifi_client_enabled = true;
        assert_eq!(interface_of(&cfg).as_deref(), Ok("wlan1"));
        cfg.wifi_client_interface = String::new();
        assert!(interface_of(&cfg).is_err());
    }

    #[test]
    fn interfaces_carry_address_dhcp_and_gateway() {
        let addrs = r#"[
            {"ifname":"lo","link_type":"loopback","operstate":"UNKNOWN","addr_info":[]},
            {"ifname":"eth0","link_type":"ether","operstate":"DOWN","address":"aa:bb","addr_info":[]},
            {"ifname":"wlan1","link_type":"ether","operstate":"UP","address":"cc:dd","addr_info":[
                {"family":"inet","local":"10.0.20.101","prefixlen":24,"dynamic":true},
                {"family":"inet6","local":"fe80::1","prefixlen":64}]},
            {"ifname":"wwan0","link_type":"none","operstate":"UNKNOWN",
                "flags":["POINTOPOINT","NOARP","UP","LOWER_UP"],"addr_info":[
                {"family":"inet","local":"100.64.1.2","prefixlen":30}]}
        ]"#;
        let routes = r#"[{"dst":"default","gateway":"10.0.20.1","dev":"wlan1"}]"#;
        let found = interfaces_in(addrs, routes);
        assert_eq!(found.len(), 3);
        assert!(found[2].up && found[2].gateway.is_none());
        assert!(!found[0].up && found[0].ipv4.is_empty());
        let w = &found[1];
        assert_eq!(
            (w.up, w.dhcp, w.ipv4.clone(), w.gateway.as_deref()),
            (
                true,
                true,
                vec!["10.0.20.101/24".to_string()],
                Some("10.0.20.1")
            )
        );
    }
}
