// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;

use zbus::{Connection, ObjectPath, OwnedObjectPath, OwnedVariant};

use crate::BtError;

pub(crate) const AGENT_PATH: &str = "/livi/cp/agent";
const DEVICE: &str = "org.bluez.Device1";

pub(crate) type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>>;

pub(crate) async fn objects(conn: &Connection) -> Result<Objects, zbus::Error> {
    conn.call_method(
        Some("org.bluez"),
        "/",
        Some("org.freedesktop.DBus.ObjectManager"),
        "GetManagedObjects",
        &(),
    )
    .await?
    .body()
    .deserialize()
}

async fn property(conn: &Connection, path: &str, name: &str) -> Option<OwnedVariant> {
    conn.call_method(
        Some("org.bluez"),
        path,
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &(DEVICE, name),
    )
    .await
    .ok()?
    .body()
    .deserialize()
    .ok()
}

pub(crate) async fn text(conn: &Connection, path: &str, name: &str) -> Option<String> {
    String::try_from(property(conn, path, name).await?).ok()
}

pub(crate) async fn flag(conn: &Connection, path: &str, name: &str) -> Option<bool> {
    bool::try_from(property(conn, path, name).await?).ok()
}

pub(crate) async fn path(conn: &Connection, adapter: &str, mac: &str) -> String {
    let usual = path_for(adapter, mac);
    if text(conn, &usual, "Address").await.is_some() {
        return usual;
    }
    let found = objects(conn)
        .await
        .ok()
        .and_then(|all| holding(&all, adapter, mac));
    found.unwrap_or(usual)
}

fn holding(objects: &Objects, adapter: &str, mac: &str) -> Option<String> {
    let prefix = format!("/org/bluez/{adapter}/dev_");
    objects.iter().find_map(|(path, interfaces)| {
        let address = interfaces.get(DEVICE)?.get("Address")?.try_clone().ok()?;
        let ours = path.as_str().starts_with(&prefix)
            && String::try_from(address).is_ok_and(|a| a.eq_ignore_ascii_case(mac));
        ours.then(|| path.to_string())
    })
}

fn path_for(adapter: &str, mac: &str) -> String {
    format!(
        "/org/bluez/{adapter}/dev_{}",
        mac.replace(':', "_").to_uppercase()
    )
}

pub(crate) async fn answer_pairings(conn: &Connection) -> Result<(), BtError> {
    conn.call_method(
        Some("org.bluez"),
        "/org/bluez",
        Some("org.bluez.AgentManager1"),
        "RequestDefaultAgent",
        &(ObjectPath::try_from(AGENT_PATH)?,),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use zbus::Variant;

    use super::*;

    fn known(path: &str, mac: &str) -> Objects {
        let address = OwnedVariant::try_from(Variant::from(mac)).unwrap();
        let device = HashMap::from([("Address".to_string(), address)]);
        HashMap::from([(
            OwnedObjectPath::try_from(path).unwrap(),
            HashMap::from([(DEVICE.to_string(), device)]),
        )])
    }

    #[test]
    fn a_phone_paired_over_le_is_found_by_its_real_address() {
        let path = "/org/bluez/hci2/dev_59_00_00_00_00_01";
        let all = known(path, "02:11:22:33:44:55");
        assert_eq!(
            holding(&all, "hci2", "02:11:22:33:44:55").as_deref(),
            Some(path)
        );
        assert_eq!(holding(&all, "hci2", "59:00:00:00:00:01"), None);
        assert_eq!(holding(&all, "hci0", "02:11:22:33:44:55"), None);
    }

    #[test]
    fn the_usual_path_is_made_of_the_address() {
        let path = path_for("hci0", "02:11:22:33:44:5a");
        assert_eq!(path, "/org/bluez/hci0/dev_02_11_22_33_44_5A");
    }
}
