// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use livi_core_client::{socket_path, wait_for_socket};
use livi_core_proto::LIFELINE_ENV;
use serde_json::{Value, json};

use crate::core_process::{CoreProcess, RELAUNCH};

fn connect(
    started_by_core: bool,
    core: &mut Option<CoreProcess>,
    quit_code: &Arc<AtomicI32>,
    planes: &Path,
) -> std::io::Result<UnixStream> {
    let path = socket_path();
    if started_by_core || cfg!(not(target_os = "macos")) {
        return wait_for_socket(&path, Duration::from_secs(15));
    }
    if let Ok(s) = wait_for_socket(&path, Duration::from_secs(1)) {
        return Ok(s);
    }
    let code = quit_code.clone();
    *core = Some(CoreProcess::start(planes, move |c| {
        code.store(c.unwrap_or(0), Ordering::SeqCst);
        let _ = slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        });
    })?);
    wait_for_socket(&path, Duration::from_secs(15))
}

fn preview_fixture() -> Value {
    json!({
        "sessions": {
            "active": null,
            "video": false,
            "held": false,
            "position": 0,
            "total": 0
        },
        "nowPlaying": {
            "title": "Cruisin' GX470",
            "artist": "Preview Audio Source",
            "album": "Off-Road Mix",
            "app": "LIVI Media",
            "durationMs": 215000.0,
            "elapsedMs": 48000.0,
            "playing": false,
            "player": "phone",
            "can": {
                "pause": true,
                "next": true,
                "previous": true,
                "seek": true
            }
        },
        "devices": [
            {
                "id": "preview-iphone",
                "name": "Mitchell's iPhone",
                "protocol": "carplay",
                "lastTransport": "wireless",
                "status": "available",
                "batteryLevel": 0.88,
                "batteryCharging": false,
                "carrierName": "5G"
            }
        ],
        "config": {
            "wirelessCpEnabled": true,
            "wirelessAaEnabled": true,
            "airplayEnabled": true,
            "pairingEnabled": true,
            "projectionWidth": 1080,
            "projectionHeight": 1920,
            "mainScreenWidth": 1080,
            "mainScreenHeight": 1920
        }
    })
}

fn fixture() -> Result<Option<Value>, Box<dyn std::error::Error>> {
    if let Some(path) = std::env::var_os("LIVI_UI_STATE") {
        return Ok(Some(serde_json::from_str(&std::fs::read_to_string(path)?)?));
    }
    if std::env::var("GX470_UI_PREVIEW").is_ok_and(|v| v == "1") {
        return Ok(Some(preview_fixture()));
    }
    Ok(None)
}

pub fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(b) = crate::bundle::find() {
        b.use_bundled_gstreamer();
    }
    let started_by_core = std::env::var(LIFELINE_ENV).is_ok_and(|v| v == "1");
    let runtime = socket_path()
        .parent()
        .map(Path::to_path_buf)
        .ok_or("no runtime dir")?;
    std::fs::create_dir_all(&runtime)?;
    let planes = runtime.join("ui-planes.sock");
    let fixture = fixture()?;
    #[cfg(ui_video)]
    if fixture.is_none() {
        livi_video_view::serve(&runtime.join("compositor.ctrl"), &planes)?;
    }

    let quit_code = Arc::new(AtomicI32::new(0));
    let mut core = None;
    crate::run(
        || connect(started_by_core, &mut core, &quit_code, &planes),
        fixture,
        |_| {},
        None,
        false,
    )?;

    let code = match core {
        Some(core) => core
            .stop(Duration::from_secs(8))
            .unwrap_or(quit_code.load(Ordering::SeqCst)),
        None => quit_code.load(Ordering::SeqCst),
    };
    if code == RELAUNCH {
        if let Some(b) = crate::bundle::find() {
            b.relaunch()?;
            return Ok(());
        }
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(std::env::current_exe()?).exec();
        return Err(err.into());
    }
    Ok(())
}
