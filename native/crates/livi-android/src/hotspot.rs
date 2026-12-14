// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::time::{Duration, Instant};

use jni::objects::{JClass, JObjectArray, JString};
use jni::sys::jint;
use jni::{EnvUnowned, JValue, jni_sig, jni_str};
use livi_helper::wireless::{ApGranted, ApRequest};

const LINK_LOCAL_POLL: Duration = Duration::from_millis(500);
const LINK_LOCAL_WAIT: Duration = Duration::from_secs(15);

pub fn open(request: &ApRequest) -> Result<ApGranted, String> {
    let granted = crate::activity::with(|env, activity| {
        let ssid = env.new_string(&request.ssid)?;
        let passphrase = env.new_string(&request.passphrase)?;
        let granted = env
            .call_method(
                activity,
                jni_str!("hotspot"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;I)[Ljava/lang/String;"),
                &[
                    JValue::Object(&ssid),
                    JValue::Object(&passphrase),
                    JValue::Int(jint::try_from(request.frequency).unwrap_or_default()),
                ],
            )?
            .l()?;
        let granted = JObjectArray::<JString>::cast_local(env, granted)?;
        if granted.is_null() {
            return Ok(None);
        }
        let mut fields = Vec::new();
        for i in 0..granted.len(env)? {
            fields.push(granted.get_element(env, i)?.try_to_string(env)?);
        }
        Ok(Some(fields))
    })
    .map_err(|e| format!("Wi-Fi: {e}"))?
    .ok_or_else(|| format!("Android opened no access point {}", request.ssid))?;
    let [iface, ssid, passphrase, frequency] =
        <[String; 4]>::try_from(granted).map_err(|fields| {
            format!(
                "Android described its access point with {} fields",
                fields.len()
            )
        })?;
    link_local(&iface);
    Ok(ApGranted {
        iface,
        ssid,
        passphrase,
        frequency: frequency.parse().unwrap_or_default(),
    })
}

pub fn close() {
    let closed = crate::activity::with(|env, activity| {
        env.call_method(activity, jni_str!("closeHotspot"), jni_sig!("()V"), &[])?;
        Ok(())
    });
    if let Err(e) = closed {
        eprintln!("[hotspot] {e}");
    }
}

fn link_local(iface: &str) {
    let start = Instant::now();
    while livi_helper_stack::net::wlan_link_local(iface).is_none() {
        if start.elapsed() >= LINK_LOCAL_WAIT {
            return;
        }
        std::thread::sleep(LINK_LOCAL_POLL);
    }
    if start.elapsed() >= LINK_LOCAL_POLL {
        println!(
            "[hotspot] {iface} got its link-local address after {:?}",
            start.elapsed()
        );
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_fio_livi_LiviHotspot_stopped<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    livi_helper::wireless::off_air();
}
