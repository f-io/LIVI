// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::time::{Duration, Instant};

use livi_core_proto::state::{ClientSecurity, WifiNetwork};
use zbus::export::serde::Serialize;
use zbus::{Connection, DynamicType, Message, ObjectPath, OwnedObjectPath, OwnedVariant, Variant};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NOT_RUNNING: &str = "org.freedesktop.DBus.Error.ServiceUnknown";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const SECURITY: &str = "802-11-wireless-security";
const SCAN_WAIT: Duration = Duration::from_secs(10);
const JOIN_WAIT: Duration = Duration::from_secs(45);
const MANAGE_WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(250);

const AP_FLAGS_PRIVACY: u32 = 0x1;
const SEC_KEY_MGMT_PSK: u32 = 0x100;
const SEC_KEY_MGMT_802_1X: u32 = 0x200;
const SEC_KEY_MGMT_SAE: u32 = 0x400;
const SEC_KEY_MGMT_OWE: u32 = 0x800;
const ACTIVE_ACTIVATED: u32 = 2;
const ACTIVE_DEACTIVATED: u32 = 4;
const DEVICE_DISCONNECTED: u32 = 30;
const DEVICE_PREPARE: u32 = 40;
const DEVICE_NEED_AUTH: u32 = 60;
const DEVICE_ACTIVATED: u32 = 100;

type Owned = HashMap<String, HashMap<String, OwnedVariant>>;
type Settings = HashMap<String, HashMap<String, Variant<'static>>>;

async fn call(
    conn: &Connection,
    path: &str,
    iface: &str,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> Result<Message, String> {
    conn.call_method(Some(NM), path, Some(iface), method, body)
        .await
        .map_err(|e| match e {
            zbus::Error::MethodError(name, _, _) if name.as_str() == NOT_RUNNING => {
                "NetworkManager is not running".into()
            }
            zbus::Error::MethodError(_, Some(text), _) => text,
            e => e.to_string(),
        })
}

async fn prop<T: TryFrom<OwnedVariant>>(
    conn: &Connection,
    path: &str,
    iface: &str,
    name: &str,
) -> Option<T> {
    let reply = call(conn, path, PROPERTIES, "Get", &(iface, name))
        .await
        .ok()?;
    T::try_from(reply.body().deserialize::<OwnedVariant>().ok()?).ok()
}

async fn system() -> Result<Connection, String> {
    Connection::system()
        .await
        .map_err(|e| format!("NetworkManager is not reachable: {e}"))
}

async fn device_of(conn: &Connection, iface: &str) -> Result<OwnedObjectPath, String> {
    call(conn, NM_PATH, NM, "GetDeviceByIpIface", &(iface,))
        .await?
        .body()
        .deserialize::<OwnedObjectPath>()
        .map_err(|e| e.to_string())
}

async fn managed(conn: &Connection, iface: &str) -> Result<OwnedObjectPath, String> {
    let dev = device_of(conn, iface).await?;
    if prop::<bool>(conn, &dev, DEVICE, "Managed").await != Some(false) {
        return Ok(dev);
    }
    call(
        conn,
        &dev,
        PROPERTIES,
        "Set",
        &(DEVICE, "Managed", Variant::from(true)),
    )
    .await?;
    let deadline = Instant::now() + MANAGE_WAIT;
    while Instant::now() < deadline
        && prop::<u32>(conn, &dev, DEVICE, "State")
            .await
            .is_none_or(|s| s < DEVICE_DISCONNECTED)
    {
        tokio::time::sleep(POLL).await;
    }
    Ok(dev)
}

fn security_of(flags: u32, wpa: u32, rsn: u32) -> String {
    let mut words = Vec::new();
    if wpa & SEC_KEY_MGMT_PSK != 0 {
        words.push("WPA1");
    }
    if rsn & SEC_KEY_MGMT_PSK != 0 {
        words.push("WPA2");
    }
    if rsn & SEC_KEY_MGMT_SAE != 0 {
        words.push("WPA3");
    }
    if (wpa | rsn) & SEC_KEY_MGMT_802_1X != 0 {
        words.push("802.1X");
    }
    if rsn & SEC_KEY_MGMT_OWE != 0 {
        words.push("OWE");
    }
    if words.is_empty() && flags & AP_FLAGS_PRIVACY != 0 {
        words.push("WEP");
    }
    words.join(" ")
}

pub fn strongest(found: Vec<WifiNetwork>) -> Vec<WifiNetwork> {
    let mut networks: Vec<WifiNetwork> = Vec::new();
    for n in found.into_iter().filter(|n| !n.ssid.is_empty()) {
        match networks.iter_mut().find(|k| k.ssid == n.ssid) {
            Some(known) => {
                let in_use = known.in_use || n.in_use;
                if n.signal > known.signal {
                    *known = n;
                }
                known.in_use = in_use;
            }
            None => networks.push(n),
        }
    }
    networks.sort_by(|a, b| b.in_use.cmp(&a.in_use).then(b.signal.cmp(&a.signal)));
    networks
}

pub async fn scan(iface: &str) -> Result<Vec<WifiNetwork>, String> {
    let conn = system().await?;
    let dev = managed(&conn, iface).await?;
    let before: i64 = prop(&conn, &dev, WIRELESS, "LastScan").await.unwrap_or(0);
    let options: HashMap<&str, Variant> = HashMap::new();
    let asked = call(&conn, &dev, WIRELESS, "RequestScan", &(options,)).await;
    if asked.is_ok() {
        let deadline = Instant::now() + SCAN_WAIT;
        while Instant::now() < deadline
            && prop::<i64>(&conn, &dev, WIRELESS, "LastScan")
                .await
                .unwrap_or(0)
                <= before
        {
            tokio::time::sleep(POLL).await;
        }
    }
    let aps: Vec<OwnedObjectPath> = call(&conn, &dev, WIRELESS, "GetAllAccessPoints", &())
        .await?
        .body()
        .deserialize()
        .map_err(|e| e.to_string())?;
    if aps.is_empty() {
        asked?;
    }
    let active: Option<OwnedObjectPath> = match prop::<u32>(&conn, &dev, DEVICE, "State").await {
        Some(DEVICE_ACTIVATED) => prop(&conn, &dev, WIRELESS, "ActiveAccessPoint").await,
        _ => None,
    };
    let mut found = Vec::new();
    for ap in aps {
        let Ok(reply) = call(&conn, &ap, PROPERTIES, "GetAll", &(ACCESS_POINT,)).await else {
            continue;
        };
        let Ok(mut p) = reply.body().deserialize::<HashMap<String, OwnedVariant>>() else {
            continue;
        };
        let mut take = |k: &str| p.remove(k);
        let number = |v: Option<OwnedVariant>| v.and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
        let ssid: Vec<u8> = take("Ssid")
            .and_then(|v| Vec::try_from(v).ok())
            .unwrap_or_default();
        let strength = take("Strength")
            .and_then(|v| u8::try_from(v).ok())
            .unwrap_or(0);
        let flags = number(take("Flags"));
        let wpa = number(take("WpaFlags"));
        let rsn = number(take("RsnFlags"));
        found.push(WifiNetwork {
            ssid: String::from_utf8_lossy(&ssid).into_owned(),
            security: security_of(flags, wpa, rsn),
            signal: u32::from(strength),
            freq_mhz: number(take("Frequency")),
            in_use: active.as_ref() == Some(&ap),
            ..WifiNetwork::default()
        });
    }
    let saved: Vec<String> = profiles(&conn, iface)
        .await
        .iter()
        .filter_map(|(_, s)| ssid_of(s))
        .collect();
    Ok(mark_saved(strongest(found), &saved))
}

fn text_of<'a>(settings: &'a Owned, section: &str, key: &str) -> Option<&'a str> {
    settings
        .get(section)?
        .get(key)
        .and_then(|v| <&str>::try_from(v).ok())
}

pub fn usable(settings: &Owned, iface: &str) -> bool {
    let bound = text_of(settings, "connection", "interface-name").unwrap_or_default();
    text_of(settings, "connection", "type") == Some("802-11-wireless")
        && matches!(
            text_of(settings, "802-11-wireless", "mode"),
            None | Some("infrastructure")
        )
        && (bound.is_empty() || bound == iface)
}

fn ssid_of(settings: &Owned) -> Option<String> {
    let bytes: Vec<u8> = settings
        .get("802-11-wireless")?
        .get("ssid")?
        .clone()
        .try_into()
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

async fn profiles(conn: &Connection, iface: &str) -> Vec<(OwnedObjectPath, Owned)> {
    let Ok(list) = call(conn, SETTINGS_PATH, SETTINGS, "ListConnections", &())
        .await
        .and_then(|r| {
            r.body()
                .deserialize::<Vec<OwnedObjectPath>>()
                .map_err(|e| e.to_string())
        })
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for path in list {
        let Ok(reply) = call(conn, &path, CONNECTION, "GetSettings", &()).await else {
            continue;
        };
        if let Ok(settings) = reply.body().deserialize::<Owned>()
            && usable(&settings, iface)
        {
            found.push((path, settings));
        }
    }
    found.sort_by_key(|(_, s)| {
        text_of(s, "connection", "interface-name")
            .unwrap_or_default()
            .is_empty()
    });
    found
}

pub fn mark_saved(mut networks: Vec<WifiNetwork>, saved: &[String]) -> Vec<WifiNetwork> {
    for n in &mut networks {
        n.saved = saved.contains(&n.ssid);
    }
    for ssid in saved {
        if !networks.iter().any(|n| &n.ssid == ssid) {
            networks.push(WifiNetwork {
                ssid: ssid.clone(),
                saved: true,
                away: true,
                ..WifiNetwork::default()
            });
        }
    }
    networks
}

fn fresh_uuid() -> String {
    let mut b = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = std::io::Read::read_exact(&mut f, &mut b);
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

fn section(pairs: Vec<(&str, Variant<'static>)>) -> HashMap<String, Variant<'static>> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

pub fn settings_for(
    uuid: &str,
    iface: &str,
    ssid: &str,
    security: ClientSecurity,
    password: &str,
) -> Settings {
    let mut s = Settings::new();
    s.insert(
        "connection".into(),
        section(vec![
            ("id", Variant::from(ssid.to_string())),
            ("uuid", Variant::from(uuid.to_string())),
            ("type", Variant::from("802-11-wireless".to_string())),
            ("interface-name", Variant::from(iface.to_string())),
            ("autoconnect", Variant::from(true)),
        ]),
    );
    s.insert(
        "802-11-wireless".into(),
        section(vec![
            ("ssid", Variant::from(ssid.as_bytes().to_vec())),
            ("mode", Variant::from("infrastructure".to_string())),
        ]),
    );
    if security != ClientSecurity::Open {
        let mut sec = vec![("key-mgmt", Variant::from(security.key_mgmt().to_string()))];
        if security.needs_password() {
            sec.push(("psk", Variant::from(password.to_string())));
            sec.push(("psk-flags", Variant::from(0u32)));
        }
        s.insert(SECURITY.into(), section(sec));
    }
    for ip in ["ipv4", "ipv6"] {
        s.insert(
            ip.into(),
            section(vec![("method", Variant::from("auto".to_string()))]),
        );
    }
    s
}

fn borrowed(owned: Owned) -> Settings {
    owned
        .into_iter()
        .map(|(k, v)| {
            (
                k,
                v.into_iter().map(|(k, v)| (k, Variant::from(v))).collect(),
            )
        })
        .collect()
}

async fn with_password(
    conn: &Connection,
    path: &OwnedObjectPath,
    owned: Owned,
    fresh: Settings,
) -> Result<(), String> {
    let mut settings = borrowed(owned);
    let mut fresh = fresh;
    settings.remove(SECURITY);
    if let Some(security) = fresh.remove(SECURITY) {
        settings.insert(SECURITY.into(), security);
    }
    call(conn, path, CONNECTION, "Update", &(settings,))
        .await
        .map(|_| ())
}

async fn state_reason(conn: &Connection, dev: &OwnedObjectPath) -> Option<(u32, u32)> {
    let s = prop::<zbus::Structure>(conn, dev, DEVICE, "StateReason").await?;
    let field = |i: usize| s.fields().get(i).and_then(|v| u32::try_from(v).ok());
    Some((field(0)?, field(1)?))
}

async fn activate(
    conn: &Connection,
    profile: &ObjectPath<'_>,
    dev: &OwnedObjectPath,
) -> Result<(), String> {
    let none = ObjectPath::from_static_str_unchecked("/");
    let active: OwnedObjectPath = call(
        conn,
        NM_PATH,
        NM,
        "ActivateConnection",
        &(profile, dev, none),
    )
    .await?
    .body()
    .deserialize()
    .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + JOIN_WAIT;
    let mut reason = None;
    while Instant::now() < deadline {
        match prop::<u32>(conn, &active, ACTIVE, "State").await {
            Some(ACTIVE_ACTIVATED) => return Ok(()),
            Some(ACTIVE_DEACTIVATED) | None => break,
            Some(_) => {}
        }
        if let Some((DEVICE_NEED_AUTH, r)) = state_reason(conn, dev).await
            && r != 0
        {
            reason = Some(r);
            break;
        }
        tokio::time::sleep(POLL).await;
    }
    let reason = match reason {
        Some(r) => Some(r),
        None => state_reason(conn, dev).await.map(|(_, r)| r),
    };
    let _ = call(conn, NM_PATH, NM, "DeactivateConnection", &(&active,)).await;
    Err(match reason.filter(|r| *r != 0) {
        Some(r) => format!("Connection failed ({r})"),
        None => "Connection failed".into(),
    })
}

pub async fn join(
    iface: &str,
    ssid: &str,
    security: ClientSecurity,
    password: &str,
) -> Result<(), String> {
    let conn = system().await?;
    let dev = managed(&conn, iface).await?;
    let wanted = settings_for(&fresh_uuid(), iface, ssid, security, password);
    let found = profiles(&conn, iface)
        .await
        .into_iter()
        .find(|(_, s)| ssid_of(s).as_deref() == Some(ssid));
    let (path, fresh) = match found {
        Some((path, _)) if password.is_empty() => (path, false),
        Some((path, owned)) => {
            with_password(&conn, &path, owned, wanted).await?;
            (path, false)
        }
        None => {
            let path: OwnedObjectPath =
                call(&conn, SETTINGS_PATH, SETTINGS, "AddConnection", &(wanted,))
                    .await?
                    .body()
                    .deserialize()
                    .map_err(|e| e.to_string())?;
            (path, true)
        }
    };
    let joined = activate(&conn, &path, &dev).await;
    if joined.is_err() && fresh {
        let _ = call(&conn, &path, CONNECTION, "Delete", &()).await;
    }
    joined
}

pub async fn forget(iface: &str, ssid: &str) -> Result<(), String> {
    let conn = system().await?;
    for (path, settings) in profiles(&conn, iface).await {
        if ssid_of(&settings).as_deref() == Some(ssid) {
            call(&conn, &path, CONNECTION, "Delete", &()).await?;
        }
    }
    Ok(())
}

pub async fn apply(iface: &str, enabled: bool) -> Result<(), String> {
    let conn = system().await?;
    let dev = if enabled {
        managed(&conn, iface).await?
    } else {
        device_of(&conn, iface).await?
    };
    call(
        &conn,
        &dev,
        PROPERTIES,
        "Set",
        &(DEVICE, "Autoconnect", Variant::from(true)),
    )
    .await?;
    if !enabled {
        return Ok(());
    }
    if prop::<u32>(&conn, &dev, DEVICE, "State")
        .await
        .is_some_and(|s| s >= DEVICE_PREPARE)
    {
        return Ok(());
    }
    let none = ObjectPath::from_static_str_unchecked("/");
    let _ = call(
        &conn,
        NM_PATH,
        NM,
        "ActivateConnection",
        &(&none, &dev, &none),
    )
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flags_read_as_the_security_names() {
        assert_eq!(security_of(0, 0, 0), "");
        assert_eq!(security_of(AP_FLAGS_PRIVACY, 0, 0), "WEP");
        assert_eq!(
            security_of(AP_FLAGS_PRIVACY, 0, SEC_KEY_MGMT_PSK | SEC_KEY_MGMT_SAE),
            "WPA2 WPA3"
        );
        assert_eq!(security_of(1, 0, SEC_KEY_MGMT_802_1X), "802.1X");
        for (text, wanted) in [
            ("", Some(ClientSecurity::Open)),
            ("WEP", None),
            ("WPA2 WPA3", Some(ClientSecurity::Psk)),
            ("WPA3", Some(ClientSecurity::Sae)),
            ("802.1X", None),
        ] {
            assert_eq!(ClientSecurity::of_scan(text), wanted, "{text}");
        }
    }

    #[test]
    fn the_strongest_entry_of_each_network_stays() {
        let n = |ssid: &str, signal, in_use| WifiNetwork {
            ssid: ssid.into(),
            signal,
            in_use,
            ..WifiNetwork::default()
        };
        let found = strongest(vec![
            n("Home", 54, true),
            n("Home", 71, false),
            n("", 90, false),
            n("Cafe", 80, false),
        ]);
        assert_eq!(found, [n("Home", 71, true), n("Cafe", 80, false)]);
    }

    #[test]
    fn the_profile_holds_the_ssid_as_bytes_and_the_password_for_the_system() {
        let s = settings_for("u", "wlan1", "Café", ClientSecurity::Psk, "secret12");
        assert_eq!(
            s["802-11-wireless"]["ssid"],
            Variant::from("Café".as_bytes().to_vec())
        );
        assert_eq!(s[SECURITY]["psk-flags"], Variant::from(0u32));
        assert_eq!(s["connection"]["id"], Variant::from("Café".to_string()));
        assert_eq!(
            s["connection"]["interface-name"],
            Variant::from("wlan1".to_string())
        );
        assert!(
            !settings_for("u", "wlan1", "Cafe", ClientSecurity::Open, "").contains_key(SECURITY)
        );
    }

    #[test]
    fn saved_networks_are_marked_and_kept_when_out_of_range() {
        let n = |ssid: &str| WifiNetwork {
            ssid: ssid.into(),
            ..WifiNetwork::default()
        };
        let found = mark_saved(
            vec![n("Home"), n("Cafe")],
            &["Home".into(), "Office".into()],
        );
        assert_eq!(
            found
                .iter()
                .map(|n| (n.ssid.as_str(), n.saved, n.away))
                .collect::<Vec<_>>(),
            [
                ("Home", true, false),
                ("Cafe", false, false),
                ("Office", true, true)
            ]
        );
    }

    #[test]
    fn only_client_profiles_free_or_bound_to_the_interface_count() {
        let profile = |kind: &str, mode: &str, bound: &str| -> Owned {
            let v = |s: &str| OwnedVariant::try_from(Variant::from(s.to_string())).unwrap();
            HashMap::from([
                (
                    "connection".to_string(),
                    HashMap::from([
                        ("type".to_string(), v(kind)),
                        ("interface-name".to_string(), v(bound)),
                    ]),
                ),
                (
                    "802-11-wireless".to_string(),
                    HashMap::from([("mode".to_string(), v(mode))]),
                ),
            ])
        };
        assert!(usable(
            &profile("802-11-wireless", "infrastructure", ""),
            "wlan1"
        ));
        assert!(usable(
            &profile("802-11-wireless", "infrastructure", "wlan1"),
            "wlan1"
        ));
        assert!(!usable(
            &profile("802-11-wireless", "infrastructure", "wlan0"),
            "wlan1"
        ));
        assert!(!usable(&profile("802-11-wireless", "ap", ""), "wlan1"));
        assert!(!usable(
            &profile("802-3-ethernet", "infrastructure", ""),
            "wlan1"
        ));
    }
}
