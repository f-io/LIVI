// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_base::proc;
#[cfg(target_os = "linux")]
use livi_base::proc::read_trim;
use livi_core_proto::config::Config;
use livi_core_proto::state::{Mfi, MfiMiss};
use livi_link_host::{ap, link::CHOICE};
use serde_json::{Value, json};

use crate::resources::platform_dir;
use crate::system::hwaddr;

#[cfg(target_os = "android")]
fn model() -> String {
    super::DEVICE.get().map(|h| (h.model)()).unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn model() -> String {
    let board = read_trim("/proc/device-tree/model");
    if board.is_empty() {
        os_name(&read_trim("/etc/os-release"))
    } else {
        board.trim_end_matches('\0').to_string()
    }
}

#[cfg(target_os = "linux")]
fn os_name(release: &str) -> String {
    release
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|name| name.trim_matches(['"', '\'']).to_string())
        .unwrap_or_default()
}

fn cp(mfi: &Mfi) -> String {
    let usable = mfi.certificate && mfi.identity && mfi.error.is_none();
    if let Some(generation) = mfi.generation.filter(|_| usable) {
        return format!("Gen{generation}, software authentication");
    }
    match &mfi.chip {
        Some(chip) => format!(
            "Gen{} @ /dev/i2c-{}",
            chip.generation.map_or("?".into(), |g| g.to_string()),
            chip.bus
        ),
        None if mfi.miss == Some(MfiMiss::Denied) => "no access to I2C".into(),
        None => "not found".into(),
    }
}

pub fn status(mfi: &Mfi, sha256: Option<&String>) -> Value {
    json!({
        "model": model(),
        "target": platform_dir(),
        "version": env!("CARGO_PKG_VERSION"),
        "build": option_env!("LIVI_BUILD_SHA").unwrap_or("dev"),
        "sha256": sha256,
        "kernel": proc::kernel(),
        "uptime": proc::uptime(),
        "cpu": proc::cpu(),
        "load": proc::load(),
        "mem": proc::memory(),
        "cp": cp(mfi),
    })
}

pub fn wifi(cfg: &Config) -> Value {
    if cfg.wifi_interface == CHOICE {
        over_link(cfg.wifi_channel_width)
    } else {
        on_host(&cfg.wifi_interface, cfg.wifi_ap_enabled)
    }
}

#[cfg(target_os = "android")]
pub type Ap = (String, livi_wifi::Channel, Option<String>);

#[cfg(target_os = "android")]
fn on_host(_iface: &str, wanted: bool) -> Value {
    let Some((ssid, channel, mac)) = super::DEVICE.get().and_then(|h| (h.ap)()) else {
        let state = if wanted { "not up" } else { "switched off" };
        return json!({ "state": state });
    };
    json!({
        "state": "up",
        "ssid": ssid,
        "mac": mac,
        "band": channel.band.to_string(),
        "channel": channel.number,
    })
}

#[cfg(target_os = "linux")]
fn on_host(iface: &str, wanted: bool) -> Value {
    let iface = if iface.is_empty() { "wlan0" } else { iface };
    let sysfs = |file: &str| read_trim(&format!("/sys/class/net/{iface}/{file}"));
    let bytes = |dir: &str| {
        sysfs(&format!("statistics/{dir}_bytes"))
            .parse::<u64>()
            .ok()
    };
    let mac = sysfs("address");
    let Some(ap) = livi_wifi::ap_state(iface) else {
        let state = if wanted { "not up" } else { "switched off" };
        return json!({ "state": state, "mac": mac });
    };
    let stations = livi_wifi::stations(iface);
    let (down, up) = stations.rates.unwrap_or_default();
    json!({
        "state": "up",
        "ssid": ap.ssid,
        "mac": mac,
        "band": ap.channel.band.to_string(),
        "channel": ap.channel.number,
        "width": ap.width,
        "clients": stations.count,
        "downrate": down,
        "uprate": up,
        "downbytes": bytes("rx"),
        "upbytes": bytes("tx"),
    })
}

fn over_link(width: u32) -> Value {
    let Some(status) = ap::status() else {
        return json!({ "state": "LIVI Link not connected" });
    };
    let get = |key: &str| status.get(key).map(String::as_str);
    if get("state") != Some("on") {
        let off = get("wifi-enabled") == Some("off");
        let state = if off { "switched off" } else { "not up" };
        return json!({ "state": state, "mac": get("mac") });
    }
    let channel = get("channel")
        .and_then(|c| c.parse().ok())
        .map(livi_wifi::Channel::of_number);
    let rates = ap::rates().unwrap_or_default();
    let rate = |key: &str| rates.get(key).and_then(|v| v.parse::<u32>().ok());
    let bytes = |key: &str| get(key).and_then(|v| v.parse::<u64>().ok());
    json!({
        "state": "up",
        "ssid": get("ssid"),
        "mac": get("mac"),
        "band": channel.map(|c| c.band.to_string()),
        "channel": channel.map(|c| c.number),
        "width": width,
        "downrate": rate("downrate"),
        "uprate": rate("uprate"),
        "downbytes": bytes("downbytes"),
        "upbytes": bytes("upbytes"),
    })
}

#[cfg(target_os = "android")]
pub fn bluetooth(cfg: &Config) -> Value {
    let (mac, on) = if cfg.bt_adapter == CHOICE {
        let mac = ap::bt_mac().map(|b| livi_base::hex::mac(&b));
        let on = mac.is_some();
        (mac, on)
    } else {
        let on = super::DEVICE.get().is_some_and(|h| (h.bluetooth_on)());
        (hwaddr::android_bt_mac(), on)
    };
    let state = if on { "up" } else { "switched off" };
    json!({ "name": cfg.car_name, "mac": mac, "state": state })
}

#[cfg(target_os = "linux")]
pub fn bluetooth(cfg: &Config) -> Value {
    let Some(adapter) = hwaddr::bluez(&cfg.bt_adapter) else {
        return json!({ "state": "not present" });
    };
    let state = match adapter.powered {
        true => "up",
        false if adapter.mac.is_empty() => "no answer from BlueZ",
        false => "switched off",
    };
    json!({ "name": adapter.name, "mac": adapter.mac, "state": state })
}

#[cfg(test)]
mod tests {
    use super::*;
    use livi_core_proto::state::MfiChip;

    #[test]
    fn a_pc_goes_by_its_os() {
        let release = "NAME=\"Fedora Linux\"\nPRETTY_NAME=\"Fedora Linux 45\"\nID=fedora\n";
        assert_eq!(os_name(release), "Fedora Linux 45");
        assert_eq!(os_name("ID=fedora"), "");
    }

    #[test]
    fn the_files_sign_before_the_chip() {
        let mut mfi = Mfi::default();
        assert_eq!(cp(&mfi), "not found");
        mfi.miss = Some(MfiMiss::Denied);
        assert_eq!(cp(&mfi), "no access to I2C");
        mfi.chip = Some(MfiChip {
            bus: 1,
            address: 16,
            generation: Some(3),
        });
        assert_eq!(cp(&mfi), "Gen3 @ /dev/i2c-1");
        mfi.certificate = true;
        assert_eq!(cp(&mfi), "Gen3 @ /dev/i2c-1");
        mfi.identity = true;
        mfi.generation = Some(2);
        assert_eq!(cp(&mfi), "Gen2, software authentication");
        mfi.error = Some("the files do not match".into());
        assert_eq!(cp(&mfi), "Gen3 @ /dev/i2c-1");
    }
}
