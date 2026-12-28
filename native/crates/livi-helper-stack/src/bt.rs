// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::time::Duration;

use livi_core_proto::aa_events::{AaHelperEvent, RemoteCommand, Track};
use tokio::sync::{mpsc, watch};
use zbus::Connection;
use zbus::{ObjectPath, OwnedVariant, Variant};

use crate::BtError;
use crate::bluez_device::{self, AGENT_PATH};
use crate::pairing::Pairing;
use crate::shared_sock::trust;

pub use crate::bluetoothd::Wireless;

pub const AA_UUID: &str = "4de17a00-52cb-11e6-bdf4-0800200c9a66";
pub const AA_CHANNEL: u16 = 8;
const AA_PATH: &str = "/livi/aa/profile";
const NETWORK_ROLE: &str = "nap";

const AA_RECORD: &str = r#"<?xml version="1.0" encoding="UTF-8" ?>
<record>
  <attribute id="0x0001"><sequence><uuid value="4de17a00-52cb-11e6-bdf4-0800200c9a66" /></sequence></attribute>
  <attribute id="0x0004"><sequence>
    <sequence><uuid value="0x0100" /></sequence>
    <sequence><uuid value="0x0003" /><uint8 value="0x08" /></sequence>
  </sequence></attribute>
  <attribute id="0x0005"><sequence><uuid value="0x1002" /></sequence></attribute>
  <attribute id="0x0100"><text value="Android Auto Wireless" /></attribute>
</record>
"#;

pub const IAP_SERVER_UUID: &str = "00000000-deca-fade-deca-deafdecacaff";
pub const IAP_CLIENT_UUID: &str = "00000000-deca-fade-deca-deafdecacafe";
pub const CARPLAY_SERVICE_UUID: &str = "ec884348-cd41-40a2-9727-575d50bf1fd3";
pub const IAP_CHANNEL: u16 = 3;

const ADAPTER_WAIT: Duration = Duration::from_secs(20);
const ADAPTER_POLL: Duration = Duration::from_millis(200);
const LET_GO_WAIT: Duration = Duration::from_secs(1);
const PAIRED_POLL: Duration = Duration::from_millis(250);
const PAIRED_POLLS: usize = 120;
const SERVICES_POLLS: usize = 20;

const IAP_SERVER_PATH: &str = "/livi/cp/iap_server";
const IAP_CLIENT_PATH: &str = "/livi/cp/iap_client";
const CARPLAY_PATH: &str = "/livi/cp/carplay";

const IAP_RECORD: &str = r#"<?xml version="1.0" encoding="UTF-8" ?>
<record>
    <attribute id="0x0001"><sequence><uuid value="00000000-deca-fade-deca-deafdecacaff" /></sequence></attribute>
    <attribute id="0x0002"><uint32 value="0x00000000" /></attribute>
    <attribute id="0x0004"><sequence>
        <sequence><uuid value="0x0100" /></sequence>
        <sequence><uuid value="0x0003" /><uint8 value="0x03" /></sequence>
    </sequence></attribute>
    <attribute id="0x0005"><sequence><uuid value="0x1002" /></sequence></attribute>
    <attribute id="0x0008"><uint8 value="0xff" /></attribute>
    <attribute id="0x0009"><sequence><sequence><uuid value="0x1101" /><uint16 value="0x0100" /></sequence></sequence></attribute>
    <attribute id="0x0100"><text value="Wireless iAP" /></attribute>
</record>
"#;

const CARPLAY_RECORD: &str = r#"<?xml version="1.0" encoding="UTF-8" ?>
<record>
    <attribute id="0x0001"><sequence><uuid value="ec884348-cd41-40a2-9727-575d50bf1fd3" /></sequence></attribute>
    <attribute id="0x0002"><uint32 value="0x00000000" /></attribute>
    <attribute id="0x0004"><sequence>
        <sequence><uuid value="0x0100" /></sequence>
        <sequence><uuid value="0x0003" /><uint8 value="0x04" /></sequence>
    </sequence></attribute>
    <attribute id="0x0005"><sequence><uuid value="0x1002" /></sequence></attribute>
    <attribute id="0x0008"><uint8 value="0xff" /></attribute>
    <attribute id="0x0009"><sequence><sequence><uuid value="0x1101" /><uint16 value="0x0100" /></sequence></sequence></attribute>
    <attribute id="0x0100"><text value="CarPlay" /></attribute>
</record>
"#;

pub struct IncomingConn {
    pub fd: OwnedFd,
    pub peer_mac: String,
}

struct Profile {
    tx: mpsc::UnboundedSender<IncomingConn>,
    adapter: String,
}

#[zbus::interface(name = "org.bluez.Profile1")]
impl Profile {
    async fn new_connection(
        &self,
        device: ObjectPath<'_>,
        fd: zbus::OwnedFd,
        _options: HashMap<String, OwnedVariant>,
        #[zbus(connection)] conn: &Connection,
    ) -> zbus::fdo::Result<()> {
        refuse_other_adapter(device.as_str(), &self.adapter)?;
        trust(conn, device.as_str()).await;
        let peer_mac = address(conn, device.as_str()).await;
        let fd = OwnedFd::from(fd);
        let _ = self.tx.send(IncomingConn { fd, peer_mac });
        Ok(())
    }

    fn request_disconnection(&self, _device: ObjectPath<'_>) {}

    fn release(&self) {}
}

struct Agent {
    adapter: String,
    pairing: Pairing,
}

impl Agent {
    async fn ask(
        &self,
        conn: &Connection,
        device: &ObjectPath<'_>,
        passkey: Option<u32>,
    ) -> zbus::fdo::Result<()> {
        refuse_other_adapter(device.as_str(), &self.adapter)?;
        let mac = address(conn, device.as_str()).await;
        let name = bluez_device::text(conn, device.as_str(), "Alias")
            .await
            .unwrap_or_default();
        if self.pairing.asked(&mac, &name, passkey).await {
            if !self.pairing.dials(&mac) {
                tokio::spawn(connect_after_pairing(conn.clone(), device.to_string()));
            }
            Ok(())
        } else {
            Err(zbus::fdo::Error::AccessDenied(format!(
                "pairing with {mac} declined"
            )))
        }
    }

    async fn pin(
        &self,
        conn: &Connection,
        device: &ObjectPath<'_>,
    ) -> Option<zbus::fdo::Result<String>> {
        let mac = address(conn, device.as_str()).await;
        if !self.pairing.dials(&mac) {
            return None;
        }
        Some(
            self.pairing
                .pin(&mac)
                .await
                .ok_or_else(|| zbus::fdo::Error::AccessDenied(format!("no PIN for {mac}"))),
        )
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {}
    fn authorize_service(&self, device: ObjectPath<'_>, _uuid: String) -> zbus::fdo::Result<()> {
        refuse_other_adapter(device.as_str(), &self.adapter)
    }
    async fn request_pin_code(
        &self,
        device: ObjectPath<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> zbus::fdo::Result<String> {
        if let Some(pin) = self.pin(conn, &device).await {
            return pin;
        }
        self.ask(conn, &device, None).await?;
        Ok("0000".into())
    }
    async fn request_passkey(
        &self,
        device: ObjectPath<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> zbus::fdo::Result<u32> {
        if let Some(pin) = self.pin(conn, &device).await {
            return pin?
                .parse()
                .map_err(|_| zbus::fdo::Error::AccessDenied("the PIN is no number".into()));
        }
        self.ask(conn, &device, None).await?;
        Ok(0)
    }
    async fn display_passkey(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
        _entered: u16,
        #[zbus(connection)] conn: &Connection,
    ) {
        let mac = address(conn, device.as_str()).await;
        self.pairing.show(&mac, format!("{passkey:06}"));
    }
    async fn display_pin_code(
        &self,
        device: ObjectPath<'_>,
        pincode: String,
        #[zbus(connection)] conn: &Connection,
    ) {
        self.pairing
            .show(&address(conn, device.as_str()).await, pincode);
    }
    async fn request_confirmation(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
        #[zbus(connection)] conn: &Connection,
    ) -> zbus::fdo::Result<()> {
        self.ask(conn, &device, Some(passkey)).await
    }
    async fn request_authorization(
        &self,
        device: ObjectPath<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> zbus::fdo::Result<()> {
        if self.pairing.dials(&address(conn, device.as_str()).await) {
            return Ok(());
        }
        self.ask(conn, &device, None).await
    }
    fn cancel(&self) {}
}

#[derive(Clone, Debug, PartialEq)]
struct Found {
    alias: String,
    discoverable: bool,
    pairable: bool,
    discoverable_timeout: u32,
}

#[derive(Default)]
pub struct Held(Vec<(String, Found)>);

fn to_put_back(found: Found, alias: &str) -> Found {
    if found.alias == alias {
        Found {
            alias: String::new(),
            discoverable: false,
            ..found
        }
    } else {
        found
    }
}

async fn controllers(conn: &Connection) -> Result<Vec<(String, Found)>, BtError> {
    let objects = bluez_device::objects(conn).await?;
    let mut out = Vec::new();
    for (path, interfaces) in objects {
        let Some(props) = interfaces.get("org.bluez.Adapter1") else {
            continue;
        };
        let Some(name) = path.as_str().strip_prefix("/org/bluez/") else {
            continue;
        };
        let value = |key: &str| props.get(key).and_then(|v| v.try_clone().ok());
        out.push((
            name.to_string(),
            Found {
                alias: value("Alias")
                    .and_then(|v| String::try_from(v).ok())
                    .unwrap_or_default(),
                discoverable: value("Discoverable").and_then(|v| bool::try_from(v).ok())
                    == Some(true),
                pairable: value("Pairable").and_then(|v| bool::try_from(v).ok()) == Some(true),
                discoverable_timeout: value("DiscoverableTimeout")
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(0),
            },
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

async fn hold(conn: &Connection, adapter: &str, alias: &str) -> Held {
    let found = match controllers(conn).await {
        Ok(found) => found,
        Err(e) => {
            eprintln!("[bt] the controllers could not be read, nothing will be put back: {e}");
            return Held::default();
        }
    };
    let held: Vec<(String, Found)> = found
        .into_iter()
        .map(|(name, found)| (name, to_put_back(found, alias)))
        .collect();
    for (name, back) in &held {
        if name == adapter {
            continue;
        }
        let path = format!("/org/bluez/{name}");
        if back.alias.is_empty()
            && let Err(e) = set_prop(conn, &path, "Alias", Variant::from("")).await
        {
            eprintln!("[bt] {name} keeps LIVI's name: {e}");
        }
        for prop in ["Discoverable", "Pairable"] {
            if let Err(e) = set_prop(conn, &path, prop, Variant::from(false)).await {
                eprintln!("[bt] {name} could not be set {prop}=false: {e}");
            }
        }
    }
    Held(held)
}

pub async fn let_go(conn: &Connection, adapter: &str, held: &Held) {
    stop_ble_ad(conn, adapter).await;
    for (name, back) in &held.0 {
        let path = format!("/org/bluez/{name}");
        let props = [
            ("Alias", Variant::from(back.alias.as_str())),
            (
                "DiscoverableTimeout",
                Variant::from(back.discoverable_timeout),
            ),
            ("Discoverable", Variant::from(back.discoverable)),
            ("Pairable", Variant::from(back.pairable)),
        ];
        for (prop, value) in props {
            if let Err(e) = set_prop_within(conn, &path, prop, value, LET_GO_WAIT).await {
                eprintln!("[bt] {name}: {prop} could not be put back: {e}");
            }
        }
    }
}

async fn address(conn: &Connection, path: &str) -> String {
    match bluez_device::text(conn, path, "Address").await {
        Some(mac) => mac.to_uppercase(),
        None => address_in(path),
    }
}

fn address_in(path: &str) -> String {
    let tail = path.rsplit("/dev_").next().unwrap_or("");
    let parts: Vec<&str> = tail.split('_').collect();
    if parts.len() != 6 {
        return String::new();
    }
    parts.join(":").to_uppercase()
}

async fn connect_after_pairing(conn: Connection, path: String) {
    let mut paired = 0;
    for _ in 0..PAIRED_POLLS {
        tokio::time::sleep(PAIRED_POLL).await;
        match bluez_device::flag(&conn, &path, "Paired").await {
            Some(true) => paired += 1,
            Some(false) => continue,
            None => return,
        }
        let read = bluez_device::flag(&conn, &path, "ServicesResolved").await == Some(true);
        if !read && paired < SERVICES_POLLS {
            continue;
        }
        let mac = address(&conn, &path).await;
        trust(&conn, &path).await;
        match crate::reconnect::page(&conn, &path, None).await {
            Err(e) if e.to_string().contains("InProgress") => continue,
            Err(e) => println!("[bt] {mac} not connected after pairing: {e}"),
            Ok(()) => println!("[bt] {mac} connected after pairing"),
        }
        return;
    }
}

fn refuse_other_adapter(device: &str, adapter: &str) -> zbus::fdo::Result<()> {
    if device.starts_with(&format!("/org/bluez/{adapter}/")) {
        return Ok(());
    }
    println!(
        "[bt] {} came in over another controller than {adapter}, turned away",
        address_in(device)
    );
    Err(zbus::fdo::Error::AccessDenied(format!(
        "LIVI listens on {adapter} only"
    )))
}

async fn register_profile(
    conn: &Connection,
    path: &str,
    uuid: &str,
    options: HashMap<&str, Variant<'_>>,
) -> Result<(), BtError> {
    let object_path = ObjectPath::try_from(path)?;
    conn.call_method(
        Some("org.bluez"),
        "/org/bluez",
        Some("org.bluez.ProfileManager1"),
        "RegisterProfile",
        &(object_path, uuid, options),
    )
    .await?;
    Ok(())
}

pub async fn start(
    adapter: &str,
    alias: &str,
    wireless: Wireless,
    pairing: Pairing,
) -> Result<(Connection, mpsc::UnboundedReceiver<IncomingConn>, Held), BtError> {
    let conn = Connection::system().await?;
    let (tx, rx) = mpsc::unbounded_channel();

    let ours = || adapter.to_string();
    conn.object_server()
        .at(
            AGENT_PATH,
            Agent {
                adapter: ours(),
                pairing,
            },
        )
        .await?;
    if wireless.carplay {
        start_carplay(&conn, adapter, tx).await?;
    }

    conn.call_method(
        Some("org.bluez"),
        "/org/bluez",
        Some("org.bluez.AgentManager1"),
        "RegisterAgent",
        &(ObjectPath::try_from(AGENT_PATH)?, "KeyboardDisplay"),
    )
    .await?;
    bluez_device::answer_pairings(&conn).await?;

    let adapter_path = format!("/org/bluez/{adapter}");
    wait_for_adapter(&conn, &adapter_path).await?;
    let held = hold(&conn, adapter, alias).await;
    set_prop(&conn, &adapter_path, "Alias", Variant::from(alias)).await?;
    if wireless.any() {
        set_prop(
            &conn,
            &adapter_path,
            "DiscoverableTimeout",
            Variant::from(0u32),
        )
        .await?;
    }
    let _ = std::process::Command::new(livi_base::sys::tool("rfkill"))
        .args(["unblock", "bluetooth"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    set_prop(&conn, &adapter_path, "Powered", Variant::from(true)).await?;
    set_prop(
        &conn,
        &adapter_path,
        "Discoverable",
        Variant::from(wireless.any()),
    )
    .await?;
    set_prop(&conn, &adapter_path, "Pairable", Variant::from(true)).await?;

    Ok((conn, rx, held))
}

async fn start_carplay(
    conn: &Connection,
    adapter: &str,
    tx: mpsc::UnboundedSender<IncomingConn>,
) -> Result<(), BtError> {
    let ours = || adapter.to_string();
    conn.object_server()
        .at(
            IAP_SERVER_PATH,
            Profile {
                tx: tx.clone(),
                adapter: ours(),
            },
        )
        .await?;
    conn.object_server()
        .at(
            IAP_CLIENT_PATH,
            Profile {
                tx: tx.clone(),
                adapter: ours(),
            },
        )
        .await?;
    conn.object_server()
        .at(
            CARPLAY_PATH,
            Profile {
                tx,
                adapter: ours(),
            },
        )
        .await?;

    let mut iap_opts: HashMap<&str, Variant> = HashMap::new();
    iap_opts.insert("Role", Variant::from("server"));
    iap_opts.insert("Channel", Variant::from(IAP_CHANNEL));
    iap_opts.insert("ServiceRecord", Variant::from(IAP_RECORD));
    iap_opts.insert("RequireAuthentication", Variant::from(false));
    iap_opts.insert("RequireAuthorization", Variant::from(false));
    register_profile(conn, IAP_SERVER_PATH, IAP_SERVER_UUID, iap_opts).await?;

    let mut client_opts: HashMap<&str, Variant> = HashMap::new();
    client_opts.insert("Role", Variant::from("client"));
    client_opts.insert("AutoConnect", Variant::from(true));
    client_opts.insert("RequireAuthentication", Variant::from(true));
    if let Err(e) = register_profile(conn, IAP_CLIENT_PATH, IAP_CLIENT_UUID, client_opts).await {
        eprintln!("[cp] could not register iAP client profile: {e}");
    }

    let mut cp_opts: HashMap<&str, Variant> = HashMap::new();
    cp_opts.insert("Role", Variant::from("server"));
    cp_opts.insert("ServiceRecord", Variant::from(CARPLAY_RECORD));
    cp_opts.insert("RequireAuthentication", Variant::from(false));
    cp_opts.insert("RequireAuthorization", Variant::from(false));
    if let Err(e) = register_profile(conn, CARPLAY_PATH, CARPLAY_SERVICE_UUID, cp_opts).await {
        eprintln!("[cp] could not publish CarPlay service UUID: {e}");
    }

    Ok(())
}

async fn wait_for_adapter(conn: &Connection, path: &str) -> Result<(), BtError> {
    let deadline = std::time::Instant::now() + ADAPTER_WAIT;
    loop {
        let asked = conn
            .call_method(
                Some("org.bluez"),
                path,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.bluez.Adapter1", "Address"),
            )
            .await;
        match asked {
            Ok(_) => return Ok(()),
            Err(e) if std::time::Instant::now() >= deadline => {
                return Err(BtError::NoAdapter {
                    path: path.to_string(),
                    source: e,
                });
            }
            Err(_) => tokio::time::sleep(ADAPTER_POLL).await,
        }
    }
}

async fn set_prop(
    conn: &Connection,
    path: &str,
    name: &str,
    value: Variant<'_>,
) -> Result<(), BtError> {
    set_prop_within(conn, path, name, value, ADAPTER_WAIT).await
}

async fn set_prop_within(
    conn: &Connection,
    path: &str,
    name: &str,
    value: Variant<'_>,
    patience: Duration,
) -> Result<(), BtError> {
    let deadline = std::time::Instant::now() + patience;
    loop {
        let asked = conn
            .call_method(
                Some("org.bluez"),
                path,
                Some("org.freedesktop.DBus.Properties"),
                "Set",
                &("org.bluez.Adapter1", name, &value),
            )
            .await;
        match asked {
            Ok(_) => return Ok(()),
            Err(e) if busy(&e) && std::time::Instant::now() < deadline => {
                println!("[bt] {path} is still busy, offering {name} again");
                tokio::time::sleep(ADAPTER_POLL).await;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn busy(e: &zbus::Error) -> bool {
    match e {
        zbus::Error::MethodError(name, message, _) => {
            busy_answer(name.as_str(), message.as_deref())
        }
        _ => false,
    }
}

fn busy_answer(name: &str, message: Option<&str>) -> bool {
    name == "org.bluez.Error.Busy" || (name == "org.bluez.Error.Failed" && message == Some("Busy"))
}

pub async fn start_aa(
    conn: &Connection,
    adapter: &str,
) -> Result<mpsc::UnboundedReceiver<IncomingConn>, BtError> {
    let (tx, rx) = mpsc::unbounded_channel();
    conn.object_server()
        .at(
            AA_PATH,
            Profile {
                tx,
                adapter: adapter.to_string(),
            },
        )
        .await?;

    let mut opts: HashMap<&str, Variant> = HashMap::new();
    opts.insert("Role", Variant::from("server"));
    opts.insert("Channel", Variant::from(AA_CHANNEL));
    opts.insert("ServiceRecord", Variant::from(AA_RECORD));
    opts.insert("RequireAuthentication", Variant::from(false));
    opts.insert("RequireAuthorization", Variant::from(false));
    register_profile(conn, AA_PATH, AA_UUID, opts).await?;
    println!("[aa] profile registered (RFCOMM ch {AA_CHANNEL})");
    Ok(rx)
}

pub async fn offer_network(conn: Connection, adapter: String, mut offered: watch::Receiver<bool>) {
    let path = format!("/org/bluez/{adapter}");
    let mut registered = false;
    loop {
        let on = *offered.borrow_and_update();
        if on != registered {
            let (to, iface) = (Some("org.bluez"), Some("org.bluez.NetworkServer1"));
            let done = if on {
                let network = (NETWORK_ROLE, crate::pan::BRIDGE);
                conn.call_method(to, path.as_str(), iface, "Register", &network)
                    .await
            } else {
                conn.call_method(to, path.as_str(), iface, "Unregister", &(NETWORK_ROLE,))
                    .await
            };
            match done {
                Ok(_) => {
                    registered = on;
                    let state = if on { "on" } else { "off" };
                    println!("[pan] internet over bluetooth is {state}");
                }
                Err(e) => eprintln!("[pan] no internet over bluetooth: {e}"),
            }
        }
        if offered.changed().await.is_err() {
            return;
        }
    }
}

pub const HFP_HF_UUID: &str = "0000111e-0000-1000-8000-00805f9b34fb";
const HFP_PATH: &str = "/livi/bt/hfp";
const BLE_AD_PATH: &str = "/livi/bt/ble";
const PLAYER_PATH: &str = "/livi/bt/player";

struct HfpProfile {
    hfp: crate::hfp::Hfp,
    adapter: String,
}

#[zbus::interface(name = "org.bluez.Profile1")]
impl HfpProfile {
    async fn new_connection(
        &self,
        device: ObjectPath<'_>,
        fd: zbus::OwnedFd,
        _options: HashMap<String, OwnedVariant>,
        #[zbus(connection)] conn: &Connection,
    ) -> zbus::fdo::Result<()> {
        refuse_other_adapter(device.as_str(), &self.adapter)?;
        let mac = address(conn, device.as_str()).await;
        println!("[hfp] connection from {mac}");
        self.hfp.accept(OwnedFd::from(fd), mac);
        Ok(())
    }

    fn request_disconnection(&self, _device: ObjectPath<'_>) {}

    fn release(&self) {}
}

pub async fn start_hfp(
    conn: &Connection,
    adapter: &str,
    hfp: crate::hfp::Hfp,
) -> Result<(), BtError> {
    conn.object_server()
        .at(
            HFP_PATH,
            HfpProfile {
                hfp,
                adapter: adapter.to_string(),
            },
        )
        .await?;
    let mut opts: HashMap<&str, Variant> = HashMap::new();
    opts.insert("Name", Variant::from("HFP Hands-Free"));
    opts.insert("Role", Variant::from("client"));
    opts.insert("RequireAuthentication", Variant::from(true));
    opts.insert("RequireAuthorization", Variant::from(false));
    opts.insert("Features", Variant::from(0x009cu16));
    opts.insert("Version", Variant::from(0x0108u16));
    match register_profile(conn, HFP_PATH, HFP_HF_UUID, opts).await {
        Ok(()) => println!("[hfp] HF profile registered"),
        Err(e) => println!("[hfp] HF profile held by the audio daemon ({e})"),
    }
    Ok(())
}

struct BleAd {
    name: String,
}

#[zbus::interface(name = "org.bluez.LEAdvertisement1")]
impl BleAd {
    fn release(&self) {}

    #[zbus(property, name = "Type")]
    fn ad_type(&self) -> String {
        "peripheral".into()
    }

    #[zbus(property, name = "ServiceUUIDs")]
    fn service_uuids(&self) -> Vec<String> {
        vec![AA_UUID.into()]
    }

    #[zbus(property, name = "LocalName")]
    fn local_name(&self) -> String {
        self.name.clone()
    }
}

pub async fn start_ble_ad(conn: &Connection, adapter: &str, name: &str) -> Result<(), BtError> {
    conn.object_server()
        .at(BLE_AD_PATH, BleAd { name: name.into() })
        .await?;
    let path = format!("/org/bluez/{adapter}");
    let opts: HashMap<&str, Variant> = HashMap::new();
    conn.call_method(
        Some("org.bluez"),
        path.as_str(),
        Some("org.bluez.LEAdvertisingManager1"),
        "RegisterAdvertisement",
        &(ObjectPath::try_from(BLE_AD_PATH)?, opts),
    )
    .await?;
    println!("[aa] BLE advertisement registered");
    Ok(())
}

async fn stop_ble_ad(conn: &Connection, adapter: &str) {
    let Ok(ad) = ObjectPath::try_from(BLE_AD_PATH) else {
        return;
    };
    let _ = conn
        .call_method(
            Some("org.bluez"),
            format!("/org/bluez/{adapter}").as_str(),
            Some("org.bluez.LEAdvertisingManager1"),
            "UnregisterAdvertisement",
            &(ad,),
        )
        .await;
}

struct MprisRoot;

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl MprisRoot {
    fn raise(&self) {}
    fn quit(&self) {}

    #[zbus(property, name = "CanQuit")]
    fn can_quit(&self) -> bool {
        false
    }

    #[zbus(property, name = "CanRaise")]
    fn can_raise(&self) -> bool {
        false
    }

    #[zbus(property, name = "HasTrackList")]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property, name = "Identity")]
    fn identity(&self) -> String {
        "LIVI".into()
    }

    #[zbus(property, name = "SupportedUriSchemes")]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec![]
    }

    #[zbus(property, name = "SupportedMimeTypes")]
    fn supported_mime_types(&self) -> Vec<String> {
        vec![]
    }
}

pub struct MprisPlayer {
    events: crate::livi_sock::Broadcaster,
    status: std::sync::Arc<std::sync::Mutex<String>>,
    track: std::sync::Arc<std::sync::Mutex<Track>>,
}

#[derive(Clone)]
pub struct MediaPlayerHandle {
    conn: Connection,
    status: std::sync::Arc<std::sync::Mutex<String>>,
    track: std::sync::Arc<std::sync::Mutex<Track>>,
}

impl MediaPlayerHandle {
    pub async fn set_status(&self, status: &str) {
        {
            let mut s = self.status.lock().unwrap();
            if *s == status {
                return;
            }
            *s = status.to_string();
        }
        println!("[aa] avrcp playback status -> {status}");
        if let Ok(iface) = self
            .conn
            .object_server()
            .interface::<_, MprisPlayer>(PLAYER_PATH)
            .await
        {
            let _ = iface
                .get()
                .await
                .playback_status_changed(iface.signal_emitter())
                .await;
        }
    }

    pub async fn set_track(&self, track: Track) {
        *self.track.lock().unwrap() = track;
        if let Ok(iface) = self
            .conn
            .object_server()
            .interface::<_, MprisPlayer>(PLAYER_PATH)
            .await
        {
            let _ = iface
                .get()
                .await
                .metadata_changed(iface.signal_emitter())
                .await;
        }
    }
}

impl MprisPlayer {
    fn emit(&self, command: RemoteCommand) {
        self.events
            .push_json(AaHelperEvent::Input { command }.to_line());
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl MprisPlayer {
    fn play(&self) {
        self.emit(RemoteCommand::Play);
    }
    fn pause(&self) {
        self.emit(RemoteCommand::Pause);
    }
    fn play_pause(&self) {
        self.emit(RemoteCommand::PlayPause);
    }
    fn stop(&self) {
        self.emit(RemoteCommand::Stop);
    }
    fn next(&self) {
        self.emit(RemoteCommand::Next);
    }
    fn previous(&self) {
        self.emit(RemoteCommand::Previous);
    }
    fn seek(&self, offset: i64) {
        self.emit(if offset > 0 {
            RemoteCommand::FastForward
        } else {
            RemoteCommand::Rewind
        });
    }
    fn set_position(&self, _track: ObjectPath<'_>, _position: i64) {}
    fn open_uri(&self, _uri: String) {}

    #[zbus(property, name = "PlaybackStatus")]
    fn playback_status(&self) -> String {
        self.status.lock().unwrap().clone()
    }

    #[zbus(property, name = "LoopStatus")]
    fn loop_status(&self) -> String {
        "None".into()
    }

    #[zbus(property, name = "Rate")]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property, name = "Shuffle")]
    fn shuffle(&self) -> bool {
        false
    }

    #[zbus(property, name = "Metadata")]
    fn metadata(&self) -> HashMap<String, OwnedVariant> {
        let track = self.track.lock().unwrap().clone();
        [
            ("xesam:title", Variant::from(track.title)),
            ("xesam:artist", Variant::from(vec![track.artist])),
            ("xesam:album", Variant::from(track.album)),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_string(), value.try_to_owned().ok()?)))
        .collect()
    }

    #[zbus(property, name = "Volume")]
    fn volume(&self) -> f64 {
        1.0
    }

    #[zbus(property, name = "Position")]
    fn position(&self) -> i64 {
        0
    }

    #[zbus(property, name = "MinimumRate")]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property, name = "MaximumRate")]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property, name = "CanGoNext")]
    fn can_go_next(&self) -> bool {
        true
    }

    #[zbus(property, name = "CanGoPrevious")]
    fn can_go_previous(&self) -> bool {
        true
    }

    #[zbus(property, name = "CanPlay")]
    fn can_play(&self) -> bool {
        true
    }

    #[zbus(property, name = "CanPause")]
    fn can_pause(&self) -> bool {
        true
    }

    #[zbus(property, name = "CanSeek")]
    fn can_seek(&self) -> bool {
        false
    }

    #[zbus(property, name = "CanControl")]
    fn can_control(&self) -> bool {
        true
    }
}

pub async fn start_media_player(
    conn: &Connection,
    adapter: &str,
    events: crate::livi_sock::Broadcaster,
) -> Result<MediaPlayerHandle, BtError> {
    let status = std::sync::Arc::new(std::sync::Mutex::new("Playing".to_string()));
    let track = std::sync::Arc::<std::sync::Mutex<Track>>::default();
    conn.object_server().at(PLAYER_PATH, MprisRoot).await?;
    conn.object_server()
        .at(
            PLAYER_PATH,
            MprisPlayer {
                events,
                status: status.clone(),
                track: track.clone(),
            },
        )
        .await?;

    let mut props: HashMap<&str, Variant> = HashMap::new();
    props.insert("PlaybackStatus", Variant::from("Playing"));
    props.insert("LoopStatus", Variant::from("None"));
    props.insert("Rate", Variant::from(1.0f64));
    props.insert("Shuffle", Variant::from(false));
    props.insert("Volume", Variant::from(1.0f64));
    props.insert("Position", Variant::from(0i64));
    props.insert("MinimumRate", Variant::from(1.0f64));
    props.insert("MaximumRate", Variant::from(1.0f64));
    props.insert("CanGoNext", Variant::from(true));
    props.insert("CanGoPrevious", Variant::from(true));
    props.insert("CanPlay", Variant::from(true));
    props.insert("CanPause", Variant::from(true));
    props.insert("CanSeek", Variant::from(false));
    props.insert("CanControl", Variant::from(true));

    let path = format!("/org/bluez/{adapter}");
    conn.call_method(
        Some("org.bluez"),
        path.as_str(),
        Some("org.bluez.Media1"),
        "RegisterPlayer",
        &(ObjectPath::try_from(PLAYER_PATH)?, props),
    )
    .await?;
    println!("[aa] media player registered at {PLAYER_PATH}");
    Ok(MediaPlayerHandle {
        conn: conn.clone(),
        status,
        track,
    })
}

pub async fn adapter_address(conn: &Connection, adapter: &str) -> Result<[u8; 6], BtError> {
    let path = format!("/org/bluez/{adapter}");
    let reply = conn
        .call_method(
            Some("org.bluez"),
            path.as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.bluez.Adapter1", "Address"),
        )
        .await?;
    let value: OwnedVariant = reply.body().deserialize()?;
    let addr = String::try_from(value)?;
    livi_base::hex::parse_mac(&addr)
        .ok_or_else(|| BtError::Other(format!("{adapter} has no address in {addr}")))
}

pub fn drop_link(conn: &Connection, adapter: &str, mac: String) {
    let (conn, adapter) = (conn.clone(), adapter.to_string());
    tokio::spawn(async move {
        if let Err(e) = crate::livi_sock::device_disconnect(&conn, &adapter, &mac).await {
            eprintln!("[helperd] {mac} stays on bluetooth: {e}");
        }
    });
}

pub fn on_cable(
    state: std::sync::Arc<crate::state::HelperState>,
    conn: &Connection,
    adapter: &str,
) -> crate::bringup::OnCable {
    let (conn, adapter) = (conn.clone(), adapter.to_string());
    crate::bringup::OnCable::dropping(state, move |mac| {
        drop_link(&conn, &adapter, mac.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_chosen_controller_is_answered() {
        let phone = "/org/bluez/hci2/dev_0C_6A_C4_4E_F3_2A";
        assert!(refuse_other_adapter(phone, "hci2").is_ok());
        assert!(refuse_other_adapter(phone, "hci0").is_err());
        assert!(refuse_other_adapter("/org/bluez/hci10/dev_0C_6A_C4_4E_F3_2A", "hci1").is_err());
    }

    #[test]
    fn the_path_tells_the_address_when_bluez_does_not() {
        assert_eq!(
            address_in("/org/bluez/hci0/dev_02_11_22_33_44_5a"),
            "02:11:22:33:44:5A"
        );
        assert_eq!(address_in("/org/bluez/hci0"), "");
    }

    fn found(alias: &str, discoverable: bool) -> Found {
        Found {
            alias: alias.into(),
            discoverable,
            pairable: true,
            discoverable_timeout: 180,
        }
    }

    #[test]
    fn a_controller_goes_back_the_way_it_was_found() {
        assert_eq!(
            to_put_back(found("host", false), "LIVI host"),
            found("host", false)
        );
        assert_eq!(
            to_put_back(found("host #2", true), "LIVI host"),
            found("host #2", true)
        );
    }

    #[test]
    fn livis_name_left_on_a_controller_goes_back_to_the_systems() {
        let back = to_put_back(found("LIVI host", true), "LIVI host");
        assert_eq!(
            back,
            Found {
                alias: String::new(),
                discoverable: false,
                ..found("", true)
            }
        );
    }

    #[test]
    fn busy_comes_as_its_own_error_or_as_a_failed_mode_change() {
        assert!(busy_answer("org.bluez.Error.Busy", None));
        assert!(busy_answer("org.bluez.Error.Failed", Some("Busy")));
        assert!(!busy_answer("org.bluez.Error.Failed", Some("Not Powered")));
        assert!(!busy_answer("org.bluez.Error.Blocked", Some("Busy")));
    }
}
