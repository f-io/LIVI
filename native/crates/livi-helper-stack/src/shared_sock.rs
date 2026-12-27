// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use livi_core_proto::aa_events::Track;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
#[cfg(feature = "bluez")]
use zbus::OwnedVariant;

use crate::BtError;
use crate::livi_sock::{Broadcaster, Bus};
use crate::pairing::Pairing;

#[cfg(feature = "bluez")]
const WAKE_UUID: &str = "0000111f-0000-1000-8000-00805f9b34fb";
#[cfg(feature = "bluez")]
const SCAN: std::time::Duration = std::time::Duration::from_secs(20);

type SetPlaybackStatus = Box<dyn Fn(&str) + Send + Sync>;
type SetTrack = Box<dyn Fn(Track) + Send + Sync>;

pub type Bluetooth = Arc<dyn Fn(&str, &str) -> Result<(), BtError> + Send + Sync>;

pub struct SharedSockDeps {
    pub adapter: String,
    pub wifi_iface: String,
    pub events: Broadcaster,
    pub set_playback_status: SetPlaybackStatus,
    pub set_track: SetTrack,
    pub deauth_dongle: Option<fn() -> Option<usize>>,
    pub bluetooth: Option<Bluetooth>,
    pub pairing: Pairing,
}

pub async fn serve(path: &Path, bus: Option<Bus>, deps: SharedSockDeps) -> io::Result<()> {
    let listener = bind(path, "shared-sock")?;
    let deps = Arc::new(deps);
    loop {
        let (stream, _) = listener.accept().await?;
        let bus = bus.clone();
        let deps = deps.clone();
        tokio::spawn(async move {
            if let Err(e) = handle(stream, bus, deps).await {
                eprintln!("[shared-sock] connection error: {e}");
            }
        });
    }
}

pub(crate) fn bind(path: &Path, name: &str) -> io::Result<UnixListener> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
    println!("[{name}] listening on {}", path.display());
    Ok(listener)
}

async fn handle(
    mut stream: UnixStream,
    bus: Option<Bus>,
    deps: Arc<SharedSockDeps>,
) -> io::Result<()> {
    let line = read_line(&mut stream).await?;
    let (verb, arg) = match line.split_once(' ') {
        Some((v, a)) => (v, a.trim()),
        None => (line.as_str(), ""),
    };

    if verb == "subscribe" {
        return run_subscriber(stream, deps.events.clone(), "shared-sock").await;
    }

    let json = match verb {
        "list_paired" | "list_devices" | "scan" | "pair" | "connect" | "disconnect-profile"
        | "connect-full" | "disconnect" | "remove" => {
            match (bus.as_ref(), deps.bluetooth.clone()) {
                (Some(bus), _) => bluez_verb(bus, verb, arg, &deps).await,
                (None, Some(bluetooth)) => {
                    let (verb, arg) = (verb.to_string(), arg.to_string());
                    tokio::task::spawn_blocking(move || action(bluetooth(&verb, &arg)))
                        .await
                        .unwrap_or_else(|e| err_json(&e.to_string()))
                }
                (None, None) => err_json("bluetooth unavailable on this platform"),
            }
        }
        "pairing-answer" => match arg.split_once(' ') {
            Some((id, answer @ ("yes" | "no" | "off"))) => match id.parse::<u32>() {
                Ok(id)
                    if match answer {
                        "no" => deps.pairing.decline(id),
                        _ => deps.pairing.answer(id, answer == "yes"),
                    } =>
                {
                    ok_json()
                }
                Ok(id) => err_json(&format!("no pairing {id} waits for an answer")),
                Err(_) => err_json(&format!("{id} is no pairing id")),
            },
            _ => err_json("pairing-answer needs <id> yes|no|off"),
        },
        "pairing-pin" => {
            if deps.pairing.enter(arg) {
                ok_json()
            } else {
                err_json("no pairing waits for a PIN")
            }
        }
        "playback-status" => match arg {
            "playing" | "paused" | "stopped" => {
                (deps.set_playback_status)(arg);
                ok_json()
            }
            other => err_json(&format!("unknown playback status: {other}")),
        },
        "track" => match serde_json::from_str(arg) {
            Ok(track) => {
                (deps.set_track)(track);
                ok_json()
            }
            Err(e) => err_json(&format!("no track: {e}")),
        },
        "deauth-ap" => {
            let count = match deps.deauth_dongle {
                Some(deauth) => tokio::task::spawn_blocking(deauth)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or(0),
                None => deauth_ap(&deps.wifi_iface).await,
            };
            println!("[shared-sock] deauth-ap: kicked {count} client(s)");
            format!("{{\"ok\":true,\"count\":{count}}}")
        }
        other => err_json(&format!("unknown command: {other}")),
    };
    reply(&mut stream, &json).await
}

async fn deauth_ap(iface: &str) -> usize {
    let cli = |args: &[&str]| {
        tokio::process::Command::new(livi_base::sys::tool("hostapd_cli"))
            .args(["-p", "/var/run/hostapd", "-i", iface])
            .args(args)
            .output()
    };
    let Ok(out) = cli(&["list_sta"]).await else {
        return 0;
    };
    let macs: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| l.len() == 17 && l.matches(':').count() == 5)
        .map(str::to_string)
        .collect();
    for mac in &macs {
        let _ = cli(&["deauthenticate", mac]).await;
    }
    macs.len()
}

pub(crate) async fn run_subscriber(
    mut stream: UnixStream,
    events: Broadcaster,
    name: &str,
) -> io::Result<()> {
    println!("[{name}] event subscriber connected");
    let mut rx = events.subscribe();
    let mut probe = [0u8; 64];
    loop {
        tokio::select! {
            line = rx.recv() => match line {
                Some(line) => {
                    stream.write_all(line.as_bytes()).await?;
                    stream.write_all(b"\n").await?;
                    stream.flush().await?;
                }
                None => return Ok(()),
            },
            read = stream.read(&mut probe) => {
                if read? == 0 {
                    println!("[{name}] event subscriber gone");
                    return Ok(());
                }
            }
        }
    }
}

pub(crate) async fn reply(stream: &mut UnixStream, json: &str) -> io::Result<()> {
    stream.write_all(json.as_bytes()).await?;
    stream.write_all(b"\n").await?;
    stream.flush().await
}

pub(crate) fn ok_json() -> String {
    "{\"ok\":true}".to_string()
}

pub(crate) fn err_json(msg: &str) -> String {
    serde_json::json!({ "ok": false, "error": msg.trim() }).to_string()
}

pub(crate) fn action(result: Result<(), BtError>) -> String {
    match result {
        Ok(()) => ok_json(),
        Err(e) => err_json(&e.to_string()),
    }
}

pub(crate) async fn read_line(stream: &mut UnixStream) -> io::Result<String> {
    let mut buf = Vec::new();
    loop {
        let b = stream.read_u8().await?;
        if b == b'\n' || buf.len() > 4096 {
            break;
        }
        buf.push(b);
    }
    Ok(String::from_utf8_lossy(&buf).trim().to_string())
}

#[cfg(feature = "bluez")]
fn device_path(adapter: &str, mac: &str) -> String {
    format!(
        "/org/bluez/{}/dev_{}",
        adapter,
        mac.replace(':', "_").to_uppercase()
    )
}

#[cfg(feature = "bluez")]
async fn device_call(
    bus: &Bus,
    adapter: &str,
    mac: &str,
    method: &'static str,
    uuid: Option<&str>,
) -> Result<(), BtError> {
    if mac.is_empty() {
        return Err(BtError::NoMac(method));
    }
    let path = device_path(adapter, mac);
    let result = match uuid {
        Some(uuid) => {
            bus.call_method(
                Some("org.bluez"),
                path.as_str(),
                Some("org.bluez.Device1"),
                method,
                &(uuid,),
            )
            .await
        }
        None => {
            bus.call_method(
                Some("org.bluez"),
                path.as_str(),
                Some("org.bluez.Device1"),
                method,
                &(),
            )
            .await
        }
    };
    result?;
    Ok(())
}

#[cfg(feature = "bluez")]
pub(crate) async fn remove_device(bus: &Bus, adapter: &str, mac: &str) -> Result<(), BtError> {
    if mac.is_empty() {
        return Err(BtError::NoMac("remove"));
    }
    let path = zbus::ObjectPath::try_from(device_path(adapter, mac))?;
    let adapter_path = format!("/org/bluez/{adapter}");
    bus.call_method(
        Some("org.bluez"),
        adapter_path.as_str(),
        Some("org.bluez.Adapter1"),
        "RemoveDevice",
        &(path,),
    )
    .await?;
    Ok(())
}

#[cfg(feature = "bluez")]
async fn list_devices(bus: &Bus, adapter: &str, all: bool) -> Result<String, BtError> {
    let reply = bus
        .call_method(
            Some("org.bluez"),
            "/",
            Some("org.freedesktop.DBus.ObjectManager"),
            "GetManagedObjects",
            &(),
        )
        .await?;
    let objects: std::collections::HashMap<
        zbus::OwnedObjectPath,
        std::collections::HashMap<String, std::collections::HashMap<String, OwnedVariant>>,
    > = reply.body().deserialize()?;

    let prefix = format!("/org/bluez/{adapter}/dev_");
    let mut devices = Vec::new();
    for (path, ifaces) in &objects {
        let path = path.as_str();
        let Some(props) = ifaces
            .get("org.bluez.Device1")
            .filter(|_| path.starts_with(&prefix))
        else {
            continue;
        };
        let value = |key: &str| props.get(key).and_then(|v| v.try_clone().ok());
        let flag = |key| value(key).and_then(|v| bool::try_from(v).ok()) == Some(true);
        let text = |key| {
            value(key)
                .and_then(|v| String::try_from(v).ok())
                .unwrap_or_default()
        };
        let paired = flag("Paired");
        if !all && !paired {
            continue;
        }
        let mac = text("Address").to_uppercase();
        let name = Some(text("Name"))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| text("Alias"));
        let connected = flag("Connected");
        let class = value("Class")
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        devices.push((
            (!connected, name.to_lowercase(), mac.clone()),
            serde_json::json!({
                "mac": mac,
                "name": name,
                "paired": paired,
                "connected": connected,
                "trusted": flag("Trusted"),
                "class": class,
                "path": path,
            }),
        ));
    }
    devices.sort_by(|a, b| a.0.cmp(&b.0));
    let devices: Vec<_> = devices.into_iter().map(|d| d.1).collect();
    Ok(serde_json::json!({ "ok": true, "devices": devices }).to_string())
}

#[cfg(feature = "bluez")]
pub(crate) async fn trust(bus: &Bus, device: &str) {
    let set = bus
        .call_method(
            Some("org.bluez"),
            device,
            Some("org.freedesktop.DBus.Properties"),
            "Set",
            &("org.bluez.Device1", "Trusted", zbus::Variant::from(true)),
        )
        .await;
    if let Err(e) = set {
        println!("[bt] {device}: not marked trusted: {e}");
    }
}

#[cfg(feature = "bluez")]
async fn discovery(bus: &Bus, adapter: &str, method: &'static str) -> Result<(), BtError> {
    let path = format!("/org/bluez/{adapter}");
    bus.call_method(
        Some("org.bluez"),
        path.as_str(),
        Some("org.bluez.Adapter1"),
        method,
        &(),
    )
    .await?;
    Ok(())
}

#[cfg(feature = "bluez")]
async fn scan(bus: &Bus, adapter: &str) -> Result<(), BtError> {
    discovery(bus, adapter, "StartDiscovery").await?;
    tokio::time::sleep(SCAN).await;
    let _ = discovery(bus, adapter, "StopDiscovery").await;
    Ok(())
}

#[cfg(feature = "bluez")]
async fn pair(bus: &Bus, adapter: &str, mac: &str, pairing: &Pairing) -> Result<(), BtError> {
    let _ = discovery(bus, adapter, "StopDiscovery").await;
    pairing.dial(Some(mac));
    let paired = device_call(bus, adapter, mac, "Pair", None).await;
    pairing.dial(None);
    paired?;
    trust(bus, &device_path(adapter, mac)).await;
    device_call(bus, adapter, mac, "Connect", None).await
}

#[cfg(not(feature = "bluez"))]
async fn bluez_verb(bus: &Bus, _verb: &str, _arg: &str, _deps: &SharedSockDeps) -> String {
    match *bus {}
}

#[cfg(feature = "bluez")]
async fn bluez_verb(bus: &Bus, verb: &str, arg: &str, deps: &SharedSockDeps) -> String {
    let adapter = deps.adapter.as_str();
    match verb {
        "list_paired" | "list_devices" => list_devices(bus, adapter, verb == "list_devices")
            .await
            .unwrap_or_else(|e| err_json(&e.to_string())),
        "scan" => action(scan(bus, adapter).await),
        "pair" => action(pair(bus, adapter, arg, &deps.pairing).await),
        "connect" => {
            let (mac, uuid) = match arg.split_once(' ') {
                Some((m, u)) => (m, Some(u)),
                None => (arg, None),
            };
            action(
                device_call(
                    bus,
                    adapter,
                    mac,
                    "ConnectProfile",
                    uuid.or(Some(WAKE_UUID)),
                )
                .await,
            )
        }
        "disconnect-profile" => {
            let (mac, uuid) = match arg.split_once(' ') {
                Some((m, u)) => (m, Some(u)),
                None => (arg, None),
            };
            action(
                device_call(
                    bus,
                    adapter,
                    mac,
                    "DisconnectProfile",
                    uuid.or(Some(WAKE_UUID)),
                )
                .await,
            )
        }
        "connect-full" => action(device_call(bus, adapter, arg, "Connect", None).await),
        "disconnect" => action(device_call(bus, adapter, arg, "Disconnect", None).await),
        "remove" => action(remove_device(bus, adapter, arg).await),
        other => err_json(&format!("unknown command: {other}")),
    }
}
