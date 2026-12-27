// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::fs;
use std::path::Path;
use std::process::Command;

use livi_netstack::host::{Host, Kind};

use super::NcmBridge;
use crate::Error;
use crate::linux::{find_iphones, open_by_address};

fn kernel_ncm_iface(sysfs: &Path) -> Option<String> {
    let root = sysfs.canonicalize().ok()?;
    for e in fs::read_dir("/sys/class/net").ok()?.flatten() {
        let Ok(driver) = e.path().join("device/driver").canonicalize() else {
            continue;
        };
        if driver.file_name().and_then(|n| n.to_str()) != Some("cdc_ncm") {
            continue;
        }
        if let Ok(dev) = e.path().join("device").canonicalize()
            && dev.starts_with(&root)
        {
            return e.file_name().into_string().ok();
        }
    }
    None
}

fn run_cmd(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

const PROFILE_PREFIX: &str = "livi-carkit-";

fn bound_to_a_name(profile: &str) -> bool {
    profile
        .strip_prefix(PROFILE_PREFIX)
        .is_some_and(|rest| rest.len() != 12 || !rest.chars().all(|c| c.is_ascii_hexdigit()))
}

pub fn drop_name_bound_profiles() {
    let Ok(out) = Command::new("nmcli")
        .args(["-g", "NAME", "connection", "show"])
        .output()
    else {
        return;
    };
    for name in String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|n| bound_to_a_name(n))
    {
        let gone = run_cmd("nmcli", &["connection", "delete", name]);
        println!(
            "[ncm] NetworkManager profile {name} bound to an interface name: {}",
            if gone { "deleted" } else { "not deleted" }
        );
    }
}

fn link_local_profile(ifname: &str) {
    let _ = fs::write(format!("/proc/sys/net/ipv6/conf/{ifname}/accept_dad"), "0");
    run_cmd("ip", &["link", "set", ifname, "up"]);
    let Ok(mac) = fs::read_to_string(format!("/sys/class/net/{ifname}/address")) else {
        return;
    };
    let mac = mac.trim().to_uppercase();
    let name = format!("{PROFILE_PREFIX}{}", mac.replace(':', ""));
    if !run_cmd(
        "nmcli",
        &["-g", "connection.id", "connection", "show", &name],
    ) {
        let added = run_cmd(
            "nmcli",
            &[
                "connection",
                "add",
                "type",
                "ethernet",
                "con-name",
                &name,
                "ethernet.mac-address",
                &mac,
                "ipv4.method",
                "disabled",
                "ipv6.method",
                "link-local",
                "ipv6.addr-gen-mode",
                "eui64",
                "connection.autoconnect",
                "yes",
                "connection.autoconnect-priority",
                "999",
            ],
        );
        println!(
            "[ncm] NetworkManager profile {name}: {}",
            if added { "added" } else { "not added" }
        );
    }
    run_cmd("nmcli", &["connection", "up", &name, "ifname", ifname]);
}

impl NcmBridge {
    pub fn start(serial: &str, host: &Host) -> Result<Self, Error> {
        let dev = find_iphones()
            .into_iter()
            .find(|d| d.serial == serial)
            .ok_or_else(|| Error::NotFound(serial.to_string()))?;
        let device = open_by_address(dev.bus, dev.address)?;
        Self::over(&device, serial, host, Kind::Phone)
    }
}

pub fn ncm_iface(serial: &str) -> Result<String, Error> {
    let dev = find_iphones()
        .into_iter()
        .find(|d| d.serial == serial)
        .ok_or_else(|| Error::NotFound(serial.to_string()))?;
    kernel_ncm_iface(&dev.sysfs).ok_or(Error::NoNcmFunction)
}

pub fn kernel_ncm(serial: &str) -> Result<String, Error> {
    let ifname = ncm_iface(serial)?;
    println!("[ncm] using kernel cdc_ncm interface {ifname}");
    link_local_profile(&ifname);
    Ok(ifname)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_profiles_named_after_an_interface_go() {
        assert!(bound_to_a_name("livi-carkit-usb0"));
        assert!(bound_to_a_name("livi-carkit-enx0e6ac4630dd2"));
        assert!(!bound_to_a_name("livi-carkit-0E6AC4630DD2"));
        assert!(!bound_to_a_name("Wired connection 2"));
    }
}
