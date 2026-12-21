// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_base::proc::{self, read_trim};
use livi_link_ap::radio::{self, Radio};

use crate::http::js;
use crate::{BUILD, VERSION, caps};

const WAITING: &str = "off, waiting for LIVI";

pub(crate) fn caps_json() -> String {
    format!(
        r#"{{"flash":{{"mtd":{}}},"led":{},"led_color":{}}}"#,
        !caps().flash.mtd.is_empty(),
        caps().led,
        caps().led_color
    )
}

pub(crate) fn bt_json() -> String {
    let bt = caps().bt.as_str();
    let mut mac = read_trim(&format!("/sys/class/bluetooth/{bt}/address"));
    if mac.is_empty() {
        mac = read_trim(livi_base::run::BT_MAC);
    }
    let mut name = read_trim(&format!("/sys/class/bluetooth/{bt}/name"));
    if name.is_empty() {
        name = livi_link_ap::server::ap_name_from(
            std::path::Path::new(livi_base::run::HOSTAPD_BASE),
            &[
                std::path::Path::new(livi_base::run::HOSTAPD_LIVE[0]),
                std::path::Path::new(livi_base::run::HOSTAPD_LIVE[1]),
            ],
        )
        .unwrap_or_default();
    }
    let present = std::path::Path::new(&format!("/sys/class/bluetooth/{bt}")).exists();
    let enabled = radio::enabled(Radio::Bt);
    let state = if !enabled {
        "switched off"
    } else if !present {
        "not present"
    } else if mac.is_empty() {
        "up, MAC unknown"
    } else if !std::path::Path::new(livi_base::run::LED_DIR)
        .join(livi_base::run::LED_BT_HOST)
        .exists()
    {
        WAITING
    } else {
        "up"
    };
    format!(
        r#"{{"enabled":{enabled},"name":"{}","mac":"{}","state":"{}"}}"#,
        js(&name),
        js(&mac),
        js(state)
    )
}

pub(crate) fn wifi_json() -> String {
    let iface = caps().wifi_iface.as_str();
    let mut ssid = String::new();
    let mut ch = String::new();
    let mut band = String::new();
    let mut width = 0;
    if let Some(ap) = livi_wifi::ap_state(iface) {
        ssid = ap.ssid;
        ch = ap.channel.number.to_string();
        width = ap.width;
        band = ap.channel.band.to_string();
    }
    if ssid.is_empty() {
        let cfg = livi_link_ap::server::ap_config_from(
            std::path::Path::new(livi_base::run::HOSTAPD_BASE),
            &[
                std::path::Path::new(livi_base::run::HOSTAPD_LIVE[0]),
                std::path::Path::new(livi_base::run::HOSTAPD_LIVE[1]),
            ],
        );
        if let Some(cfg) = cfg {
            for line in cfg.lines() {
                let l = line.trim();
                if let Some(v) = l.strip_prefix("ssid=") {
                    ssid = v.to_string();
                } else if let Some(v) = l.strip_prefix("channel=") {
                    ch = v.to_string();
                    if let Ok(number) = v.parse() {
                        band = livi_wifi::Channel::of_number(number).band.to_string();
                    }
                }
            }
        }
    }
    let mac = read_trim(&format!("/sys/class/net/{iface}/address"));
    let enabled = radio::enabled(Radio::Wifi);
    let state = if !enabled {
        "switched off"
    } else if livi_wifi::hostapd::on_air(iface) {
        "up"
    } else {
        WAITING
    };
    let stations = livi_wifi::stations(iface);
    let clients = stations.count;
    let (downrate, uprate) = stations.rates.unwrap_or((0, 0));
    let downbytes = read_trim(&format!("/sys/class/net/{iface}/statistics/rx_bytes"))
        .parse::<u64>()
        .unwrap_or(0);
    let upbytes = read_trim(&format!("/sys/class/net/{iface}/statistics/tx_bytes"))
        .parse::<u64>()
        .unwrap_or(0);
    format!(
        r#"{{"enabled":{},"state":"{}","ssid":"{}","mac":"{}","band":"{}","channel":"{}","width":{},"clients":{},"downrate":{},"uprate":{},"downbytes":{},"upbytes":{}}}"#,
        enabled,
        js(state),
        js(&ssid),
        js(&mac),
        js(&band),
        js(&ch),
        width,
        clients,
        downrate,
        uprate,
        downbytes,
        upbytes
    )
}

pub(crate) fn status_json() -> String {
    let kernel = proc::kernel();
    let uptime = proc::uptime();
    let load = proc::load();
    let cpu = proc::cpu();
    let mem = proc::memory();
    let mac = read_trim(&format!("/sys/class/net/{}/address", caps().host_iface));
    let mut cp = read_trim(&caps().mfi);
    if cp.is_empty() {
        cp = "not found".into();
    }
    format!(
        r#"{{"model":"{}","target":"{}","version":"{}","build":"{}","kernel":"{}","uptime":"{}","cpu":"{}","load":"{}","mem":"{}","mac":"{}","cp":"{}"}}"#,
        js(&caps().model),
        js(&caps().target),
        js(VERSION),
        js(BUILD),
        js(&kernel),
        js(&uptime),
        js(&cpu),
        js(&load),
        js(&mem),
        js(&mac),
        js(&cp)
    )
}

/// A session does not give all its memory back, the room has to exceed the bundle.
const FLASH_HEADROOM: u64 = 6 << 20;

pub(crate) fn flash_room_json() -> String {
    let room = proc::meminfo_kb().1 * 1024 >= crate::http::max_body() + FLASH_HEADROOM;
    format!(r#"{{"room":{room}}}"#)
}

#[cfg(test)]
mod tests {
    use crate::flash::raw_mtd;

    #[test]
    fn a_block_node_is_read_back_through_its_character_device() {
        assert_eq!(raw_mtd("mtdblock6"), "/dev/mtd6");
        assert_eq!(raw_mtd("mtdblock12"), "/dev/mtd12");
        assert_eq!(raw_mtd("mtd6"), "/dev/mtd6");
    }
}
