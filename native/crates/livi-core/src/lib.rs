// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::fs::{self, File, OpenOptions, TryLockError};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use livi_core_proto::state::{Front, PerScreen, State};
use tokio::net::UnixListener;
use tokio::sync::Notify;

mod app;
mod audio;
mod camera;
mod cd;
mod color_profile;
mod devices;
#[cfg(all(usb_host, feature = "sdr", feature = "net"))]
mod dns;
mod dongle;
mod files;
#[cfg(feature = "net")]
mod fonts;
mod gnss;
mod helper;
#[cfg(feature = "net")]
mod http;
mod hub;
mod library;
mod line;
mod local;
mod media;
mod mfi;
mod pairing;
mod projection;
mod queue;
mod radio;
pub mod removable;
pub mod resources;
mod server;
mod service;
mod services;
mod system;
#[cfg(feature = "uart-module")]
mod uart_module;
mod ui;
#[cfg_attr(not(feature = "net"), allow(dead_code, unused_imports))]
mod update;
mod vehicle;
mod video_tracks;
#[cfg(all(any(target_os = "linux", target_os = "android"), feature = "net"))]
mod web;

pub use app::main;

#[cfg(any(target_os = "ios", target_os = "android"))]
pub use audio::device_volume::{DeviceVolume, register as set_device_volume};
use devices::Shared;
use files::config_file::{Board, CAR_NAME_MAX, ConfigFile, HostFacts};
pub use files::log_file;
pub use files::paths::Paths;
pub use helper::Helper;
use hub::Hub;
pub use livi_media::output::{InProcessOutput, OutputBackend};
pub use projection::foregrounded;
pub use resources::Resources;
use server::Core;
use services::Services;
#[cfg(in_process)]
pub use system::host::set_screen;
#[cfg(target_os = "android")]
pub use system::hwaddr::set_bt_mac;
pub use system::power;
pub use update::{Install, Installer};
#[cfg(in_process)]
pub use vehicle::api::publish_from_host;
pub use vehicle::api_cli;
#[cfg(all(target_os = "android", feature = "net"))]
pub use web::{WebHost, set_web_host};

pub enum Exit {
    Quit,
    PowerOff,
    Restart(Option<PathBuf>),
}

pub struct Instance {
    paths: Paths,
    _lock: File,
}

impl Instance {
    pub fn claim(paths: Paths) -> Result<Self, String> {
        private_dir(&paths.runtime)?;
        let lock = lock_instance(&paths.lock())?;
        if let Some(user_data) = paths.config.parent() {
            files::log_file::start(&user_data.join("log"));
        }
        Ok(Self { paths, _lock: lock })
    }
}

async fn goodbye(core: &Core) {
    let _ = tokio::time::timeout(Duration::from_secs(3), core.goodbye()).await;
    let _ = tokio::time::timeout(Duration::from_secs(4), core.shared.clone().leave_phones()).await;
}

pub async fn run(
    instance: Instance,
    mut res: Resources,
    stop: impl Future<Output = ()>,
) -> Result<Exit, String> {
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let paths = &instance.paths;

    let host = HostFacts {
        car_name: system::host::hostname().and_then(|h| system::host::car_name(&h, CAR_NAME_MAX)),
        panel: system::host::panel_native(),
    };
    let config_file = ConfigFile::new(paths.config.clone(), paths.config_backup.clone())
        .with_board(Board::from_env());
    let config = config_file.load(&host);
    let user_data = paths
        .config
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let mut saved = files::state_files::saved(&user_data);
    let (resume_radio, resume_media) = (saved.radio, saved.media.take());
    let start = projection::start_page(
        &config,
        saved.ui_path.as_deref(),
        saved.last_source.as_deref(),
    );
    let wants = projection::first_wants(&start);
    let livi = PerScreen {
        main: Front::Livi,
        cluster: Front::Livi,
        aux: Front::Livi,
    };
    let quit = Arc::new(Notify::new());
    let hub = Hub::new(State {
        front: livi,
        sessions: Default::default(),
        now_playing: Default::default(),
        audio: None,
        video_playback: None,
        video_tracks: Default::default(),
        video_caption: String::new(),
        signals: Default::default(),
        gnss: Default::default(),
        navigation: Default::default(),
        route: Default::default(),
        system: livi_core_proto::state::System {
            start_page: start,
            ..Default::default()
        },
        devices: Default::default(),
        update: Default::default(),
        cluster: Default::default(),
        dab: Default::default(),
        fm: Default::default(),
        line: Default::default(),
        cd: Default::default(),
        files: Default::default(),
        library: Default::default(),
        interaction: None,
        cameras: Vec::new(),
        mfi: Default::default(),
        api_token: vehicle::viss::auth::issued(&user_data.join("api/jwt")),
        config,
    });
    let (asks_tx, asks, dongle_asks, update_asks) = projection::ui_channels(wants);
    let core = Arc::new(
        Core::new(hub, config_file, uid, quit.clone(), asks_tx)
            .with_mfi(user_data.join("mfi"))
            .with_jwt(user_data.join("api/jwt"))
            .with_profiles(user_data.join(color_profile::DIR))
            .with_service(user_data.clone())
            .with_shared(Shared::new(&paths.helper.shared)),
    );
    if let Err(e) = core.refresh_mfi().await {
        eprintln!("[core] mfi files: {e}");
    }

    let socket = paths.socket();
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)
        .map_err(|e| format!("cannot listen on {}: {e}", socket.display()))?;
    println!("[core] listening on {}", socket.display());
    let compositor =
        services::start_compositor(&res, paths, &user_data, &core.hub.config(), quit.clone());

    tokio::spawn(dongle::run(core.hub.clone(), dongle_asks));
    tokio::spawn(core.clone().save_on_apply());
    tokio::spawn(service::follow(core.clone()));
    tokio::spawn(system::wifi_options::follow(core.clone()));
    let (inside, inside_rx) = tokio::sync::mpsc::unbounded_channel();
    let (outside, outside_rx) = tokio::sync::mpsc::unbounded_channel();
    let (phone, phone_rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(vehicle::api::run(
        core.clone(),
        vehicle::api::Sources {
            inside: inside_rx,
            outside: outside_rx,
            phone: phone_rx,
        },
        saved,
        user_data.join("api"),
    ));
    tokio::spawn(gnss::run(core.clone(), inside.clone()));
    #[cfg(in_process)]
    tokio::spawn(vehicle::api::forward_host(inside.clone()));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    tokio::spawn(vehicle::car_bridge::run(core.clone(), outside.clone()));
    #[cfg(feature = "kuksa")]
    tokio::spawn(vehicle::kuksa::run(
        core.clone(),
        user_data.join("kuksa"),
        outside.clone(),
    ));
    drop(outside);
    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "ios",
        target_os = "android"
    ))]
    tokio::spawn(audio::system_volume::follow(core.clone()));
    #[cfg(target_os = "linux")]
    tokio::spawn(system::backlight::follow(core.clone()));
    #[cfg(any(target_os = "linux", feature = "uart-module"))]
    tokio::spawn(system::keys::follow(core.clone()));
    #[cfg(feature = "uart-module")]
    uart_module::start();
    #[cfg(feature = "net")]
    tokio::spawn(update::run(
        core.clone(),
        update_asks,
        res.installer.clone(),
    ));
    #[cfg(all(any(target_os = "linux", target_os = "android"), feature = "net"))]
    tokio::spawn(web::run(core.clone(), paths.helper.web.clone()));
    #[cfg(not(feature = "net"))]
    drop(update_asks);
    #[cfg(feature = "net")]
    tokio::spawn(fonts::follow(core.clone(), user_data.join("fonts")));
    let leaving =
        files::state_files::wanted().then(|| files::state_files::start(&core, &user_data));
    tokio::spawn(audio::audio_devices::follow(
        core.hub.clone(),
        res.gstreamer.clone(),
        core.shared.clone(),
    ));
    if cfg!(target_os = "linux") {
        tokio::spawn(system::bluetooth::follow(
            core.hub.clone(),
            core.shared.clone(),
            core.link_speed_viewers(),
        ));
    }
    system::host_setup::prepare();
    if let Some(Helper::Process(bin)) = &mut res.helper {
        *bin = helper::resolve_bin(bin, &user_data);
    }
    let privileged = res
        .helper_bin()
        .zip(res.templates.clone())
        .map(|(helper, templates)| system::privileged::Privileged {
            templates,
            helper: helper.to_path_buf(),
            user_data: user_data.clone(),
        });
    if let Some(privileged) = privileged {
        let leave = if system::udev_rule::ensure(&privileged).await {
            Some(Exit::Restart(None))
        } else if system::kiosk_unit::ensure(&privileged).await {
            Some(Exit::Quit)
        } else {
            None
        };
        if let Some(exit) = leave {
            if let Some(compositor) = compositor {
                compositor.stop().await;
            }
            return Ok(exit);
        }
        tokio::spawn(system::gvfs_guard::start(privileged.clone()));
        if cfg!(target_os = "linux") && system::wifi_ap::wanted(&core.hub.config()) {
            core.ap_ready().send_replace(false);
        }
        if cfg!(target_os = "linux") {
            let (asks, heard) = tokio::sync::mpsc::unbounded_channel();
            let _ = core.wifi_asks.set(asks);
            tokio::spawn(system::wifi_client::serve(
                core.clone(),
                privileged.clone(),
                heard,
            ));
        }
        tokio::spawn(system::wifi_ap::follow(core.clone(), privileged));
    }
    audio::host_output::prepare(&core.hub).await;
    let (settings, mut patches) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    let saving = core.clone();
    tokio::spawn(async move {
        while let Some(patch) = patches.recv().await {
            if let Err(e) = saving.set_config(&patch).await {
                eprintln!("[core] setting from the phone not saved: {e}");
            }
        }
    });
    let services = Services::start(
        res,
        compositor,
        paths,
        &user_data,
        core.hub.clone(),
        quit.clone(),
        asks,
        phone,
        settings,
        resume_radio,
        resume_media,
        core.ui_path.subscribe(),
    );

    tokio::select! {
        _ = server::serve(core.clone(), listener) => {}
        _ = stop => {}
        _ = quit.notified() => println!("[core] stopping"),
    }
    core.flush_config();
    if let Some(leaving) = leaving {
        let _ = tokio::time::timeout(Duration::from_secs(2), leaving.save()).await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), system::gvfs_guard::stop()).await;
    goodbye(&core).await;
    services.stop().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), system::wifi_ap::release_for_quit()).await;
    let _ = fs::remove_file(&paths.helper.web);
    let _ = fs::remove_file(&socket);
    Ok(if core.restart.load(Ordering::SeqCst) {
        Exit::Restart(
            core.relaunch
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(),
        )
    } else if core.quit_asked.load(Ordering::SeqCst) && system::power::owns_host() {
        Exit::PowerOff
    } else {
        Exit::Quit
    })
}

fn private_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("cannot restrict {}: {e}", dir.display()))
}

fn lock_instance(path: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err("another livi-core is running".into()),
        Err(TryLockError::Error(e)) => Err(format!("cannot lock {}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::config_file::tests::TempDir;

    #[test]
    fn a_second_core_finds_the_lock_taken() {
        let dir = TempDir::new();
        let path = dir.0.join("core.lock");
        let first = lock_instance(&path).unwrap();
        assert_eq!(
            lock_instance(&path).err().as_deref(),
            Some("another livi-core is running")
        );
        drop(first);
        let relocked = (0..100).any(|_| {
            let ok = lock_instance(&path).is_ok();
            if !ok {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            ok
        });
        assert!(relocked);
    }

    #[test]
    fn the_runtime_dir_is_private() {
        let dir = TempDir::new();
        let runtime = dir.0.join("run/livi");
        private_dir(&runtime).unwrap();
        let mode = fs::metadata(&runtime).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
}
