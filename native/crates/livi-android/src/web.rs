// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::{Path, PathBuf};
use std::process::Command;

use jni::objects::JString;
use jni::{jni_sig, jni_str};
use livi_core::{Paths, WebHost};

pub fn start(paths: &Paths, downloads: &Path) {
    let package = match package() {
        Ok(package) => package,
        Err(e) => {
            eprintln!("[web] Android named no package file: {e}");
            return;
        }
    };
    livi_core::set_web_host(WebHost {
        package,
        upload: downloads.join("upload.apk"),
        model,
        ap,
        bluetooth_on,
    });
    livi_helper::web::start(paths.helper.web.clone(), livi_helper::web::phones);
}

fn package() -> jni::errors::Result<PathBuf> {
    crate::activity::with(|env, activity| {
        let path = env
            .call_method(
                activity,
                jni_str!("getPackageCodePath"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        JString::cast_local(env, path)?.try_to_string(env)
    })
    .map(PathBuf::from)
}

fn property(name: &str) -> String {
    Command::new("getprop")
        .arg(name)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn model() -> String {
    format!(
        "{} {}, Android {}",
        property("ro.product.manufacturer"),
        property("ro.product.model"),
        property("ro.build.version.release")
    )
}

fn ap() -> Option<(String, livi_wifi::Channel, Option<String>)> {
    let on_air = livi_helper::wireless::on_air()?;
    let iface = livi_helper::wireless::granted()?.iface;
    let mac = livi_helper_stack::net::wlan_mac(&iface);
    Some((on_air.ssid, on_air.channel, mac))
}

fn bluetooth_on() -> bool {
    crate::activity::with(|env, activity| {
        env.call_method(activity, jni_str!("bluetoothOn"), jni_sig!("()Z"), &[])?
            .z()
    })
    .unwrap_or(false)
}
