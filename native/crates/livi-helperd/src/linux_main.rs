// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::process::ExitCode;

use livi_core_proto::helper::HelperSockets;
use livi_helper::in_process::Host;
use livi_wifi::{Band, Channel};
use serde_json::Value;

pub(crate) fn config_path() -> std::path::PathBuf {
    if let Some(dir) =
        std::env::var_os(livi_core_proto::helper::USER_DATA).filter(|d| !d.is_empty())
    {
        return std::path::PathBuf::from(dir).join("config.json");
    }
    let user = std::env::var("SUDO_USER")
        .ok()
        .filter(|u| !u.is_empty() && u != "root")
        .or_else(|| std::env::var("USER").ok());
    let home = match user {
        Some(u) if u != "root" => format!("/home/{u}"),
        _ => std::env::var("HOME").unwrap_or_else(|_| "/root".into()),
    };
    std::path::Path::new(&home).join(".config/LIVI/config.json")
}

/// The config file with core's defaults behind it, so a missing or empty key reads as core reads it.
struct DeviceConfig {
    file: Value,
    defaults: Value,
}

impl DeviceConfig {
    fn load() -> Self {
        Self {
            file: std::fs::read_to_string(config_path())
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or(Value::Null),
            defaults: serde_json::to_value(livi_core_proto::config::defaults())
                .unwrap_or(Value::Null),
        }
    }

    fn text(&self, key: &str) -> String {
        [&self.file, &self.defaults]
            .into_iter()
            .find_map(|v| v.get(key)?.as_str().filter(|s| !s.is_empty()))
            .unwrap_or_default()
            .to_string()
    }

    fn number(&self, key: &str) -> u32 {
        [&self.file, &self.defaults]
            .into_iter()
            .find_map(|v| u32::try_from(v.get(key)?.as_u64()?).ok())
            .unwrap_or_default()
    }

    fn on(&self, key: &str) -> bool {
        [&self.file, &self.defaults]
            .into_iter()
            .find_map(|v| v.get(key)?.as_bool())
            .unwrap_or_default()
    }

    fn channel(&self) -> Channel {
        let band = Band::of_setting(&self.text("wifiType")).unwrap_or(Band::Ghz5);
        Channel::of_setting(band, self.number("wifiChannel"))
    }

    fn ap_iface(&self) -> String {
        livi_helper::ap_iface(&self.text("wifiInterface"))
    }
}

pub fn host() -> Host {
    let config = config_path();
    let sockets = HelperSockets::system();
    Host {
        net: net(&sockets.netstack),
        sockets,
        mfi: config.with_file_name("mfi"),
        lockdown: crate::lockdown_dir(),
        bt_keys: config.with_file_name("bluetooth-keys"),
        config,
    }
}

pub fn share_over_link() -> livi_helper_stack::gateway::Gateway {
    use livi_helper_stack::gateway::{Gateway, Phones, WIFI, shares_in};
    use livi_link_host::link;

    let mut told = livi_link_host::ap::Gateway::default();
    Gateway::start(
        WIFI,
        || {
            (DeviceConfig::load().text("wifiInterface") == link::CHOICE).then_some(())?;
            let iface = link::host_iface()?;
            let address = livi_helper_stack::net::ipv4_of(&iface)?;
            Some(Phones { iface, address })
        },
        shares_in(config_path()),
        move |now| told.tell(now),
    )
}

fn net(path: &std::path::Path) -> Option<std::sync::Arc<livi_netstack::host::Host>> {
    let net = livi_netstack::host::Host::start()
        .inspect_err(|e| eprintln!("[helper] no network stack: {e}"))
        .ok()?;
    match net.serve(path) {
        Ok(()) => println!("[helper] network stack at {}", path.display()),
        Err(e) => eprintln!(
            "[helper] network stack not served at {}: {e}",
            path.display()
        ),
    }
    livi_netstack::client::set(net.connector());
    Some(net)
}

fn ap_ip() -> String {
    std::env::var("LIVI_AP_IP").unwrap_or_else(|_| "10.10.0.1".into())
}

pub fn serve_web() {
    livi_helper::web::start(HelperSockets::system().web, || {
        let config = DeviceConfig::load();
        let over_link = config.text("wifiInterface") == livi_link_host::link::CHOICE;
        let iface = if over_link {
            livi_link_host::link::host_iface()?
        } else {
            config.ap_iface()
        };
        let address = livi_helper_stack::net::ipv4_of(&iface)?;
        (over_link || address.to_string() == ap_ip())
            .then_some(livi_helper::web::Facing { iface, address })
    });
}

pub fn run_wifi_ap() -> ExitCode {
    let dc = DeviceConfig::load();
    let cfg = livi_helper_stack::wifi_ap::ApConfig {
        iface: dc.ap_iface(),
        ssid: dc.text("carName"),
        passphrase: dc.text("wifiPassword"),
        channel: dc.channel(),
        width: dc.number("wifiChannelWidth"),
        country: dc.text("country"),
        ap_ip: ap_ip(),
    };
    livi_helper_stack::wifi_ap::run(cfg, &config_path())
}

pub fn run_wifi_ap_status() -> ExitCode {
    let dc = DeviceConfig::load();
    print!("{}", livi_helper_stack::wifi_ap::status(&dc.ap_iface()));
    ExitCode::SUCCESS
}

fn installed(
    what: &str,
    result: Result<(), livi_helper_stack::privileged::PrivilegedError>,
) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[{what}] install failed: {e}");
            ExitCode::FAILURE
        }
    }
}

pub fn run_install_wifi_ap(unit: Option<String>, rule: Option<String>) -> ExitCode {
    let (Some(unit), Some(rule)) = (unit, rule) else {
        eprintln!("[wifi-ap] usage: --install-wifi-ap <unit file> <sudoers file>");
        return ExitCode::FAILURE;
    };
    installed(
        "wifi-ap",
        livi_helper_stack::privileged::install_wifi_ap(&unit, &rule),
    )
}

pub fn run_install_udev_rule(rule: Option<String>, filter: Option<String>) -> ExitCode {
    let Some(rule) = rule else {
        eprintln!("[udev] usage: --install-udev-rule <rule file> [<touch filter>]");
        return ExitCode::FAILURE;
    };
    installed(
        "udev",
        livi_helper_stack::privileged::install_udev_rule(&rule, filter.as_deref()),
    )
}

pub fn run_install_kiosk_unit(unit: Option<String>) -> ExitCode {
    let Some(unit) = unit else {
        eprintln!("[kiosk] usage: --install-kiosk-unit <unit file>");
        return ExitCode::FAILURE;
    };
    installed(
        "kiosk",
        livi_helper_stack::privileged::install_kiosk_unit(&unit),
    )
}

pub fn run_install_gvfs_guard(script: Option<String>, rule: Option<String>) -> ExitCode {
    let (Some(script), Some(rule)) = (script, rule) else {
        eprintln!("[gvfs] usage: --install-gvfs-guard <script file> <sudoers file>");
        return ExitCode::FAILURE;
    };
    installed(
        "gvfs",
        livi_helper_stack::privileged::install_gvfs_guard(&script, &rule),
    )
}

pub fn run_wifi_ap_claim() -> ExitCode {
    livi_helper_stack::wifi_ap::release_iface_from_nm(&DeviceConfig::load().ap_iface());
    ExitCode::SUCCESS
}

pub fn run_wifi_ap_stopped() -> ExitCode {
    if !DeviceConfig::load().on("wifiDedicatedInterface") {
        return run_wifi_ap_teardown();
    }
    if let Some(iface) = livi_helper_stack::wifi_ap::unmanaged_iface() {
        livi_helper_stack::wifi_ap::stopped(&iface);
    }
    ExitCode::SUCCESS
}

pub fn run_wifi_ap_teardown() -> ExitCode {
    let iface = livi_helper_stack::wifi_ap::unmanaged_iface()
        .unwrap_or_else(|| DeviceConfig::load().text("wifiInterface"));
    livi_helper_stack::wifi_ap::teardown(&iface);
    ExitCode::SUCCESS
}

pub fn run_bt_tunnel() -> ExitCode {
    match livi_link_host::bt::tunnel(&|_| {}) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[bt] {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(feature = "nm")]
fn client<T>(work: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(work)
}

#[cfg(not(feature = "nm"))]
fn client<T>(_work: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    Err("this helper is built without NetworkManager".into())
}

fn client_done(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

pub fn run_wifi_client_scan(iface: Option<String>) -> ExitCode {
    let Some(iface) = iface else {
        eprintln!("[wifi-client] usage: --wifi-client-scan <interface>");
        return ExitCode::FAILURE;
    };
    #[cfg(feature = "nm")]
    let found = client(livi_helper_stack::wifi_client::scan(&iface));
    #[cfg(not(feature = "nm"))]
    let found = {
        let _ = iface;
        client(std::future::ready(Ok(Vec::<()>::new())))
    };
    client_done(found.and_then(|networks| {
        serde_json::to_string(&networks)
            .map(|text| println!("{text}"))
            .map_err(|e| e.to_string())
    }))
}

pub fn run_wifi_client_join(iface: Option<String>, key_mgmt: Option<String>) -> ExitCode {
    let security = key_mgmt
        .as_deref()
        .and_then(livi_core_proto::state::ClientSecurity::of_key_mgmt);
    let (Some(iface), Some(security)) = (iface, security) else {
        eprintln!(
            "[wifi-client] usage: --wifi-client-join <interface> <key-mgmt> < {{ssid, password}}"
        );
        return ExitCode::FAILURE;
    };
    let wanted: Value = serde_json::from_reader(std::io::stdin()).unwrap_or(Value::Null);
    let field = |k: &str| wanted[k].as_str().unwrap_or_default().to_string();
    let (ssid, password) = (field("ssid"), field("password"));
    #[cfg(feature = "nm")]
    let joined = client(livi_helper_stack::wifi_client::join(
        &iface, &ssid, security, &password,
    ));
    #[cfg(not(feature = "nm"))]
    let joined = {
        let _ = (iface, ssid, security, password);
        client(std::future::ready(Ok(())))
    };
    client_done(joined)
}

pub fn run_wifi_client_apply(iface: Option<String>, on: Option<String>) -> ExitCode {
    let (Some(iface), Some(on)) = (iface, on) else {
        eprintln!("[wifi-client] usage: --wifi-client-apply <interface> on|off");
        return ExitCode::FAILURE;
    };
    #[cfg(feature = "nm")]
    let applied = client(livi_helper_stack::wifi_client::apply(&iface, on == "on"));
    #[cfg(not(feature = "nm"))]
    let applied = {
        let _ = (iface, on);
        client(std::future::ready(Ok(())))
    };
    client_done(applied)
}

pub fn run_wifi_client_forget(iface: Option<String>) -> ExitCode {
    let Some(iface) = iface else {
        eprintln!("[wifi-client] usage: --wifi-client-forget <interface> < {{ssid}}");
        return ExitCode::FAILURE;
    };
    let wanted: Value = serde_json::from_reader(std::io::stdin()).unwrap_or(Value::Null);
    let ssid = wanted["ssid"].as_str().unwrap_or_default().to_string();
    #[cfg(feature = "nm")]
    let forgotten = client(livi_helper_stack::wifi_client::forget(&iface, &ssid));
    #[cfg(not(feature = "nm"))]
    let forgotten = {
        let _ = (iface, ssid);
        client(std::future::ready(Ok(())))
    };
    client_done(forgotten)
}
