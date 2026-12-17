// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#![cfg(target_os = "android")]

mod activity;
mod audio;
mod black;
mod bluetooth;
mod hotspot;
mod logcat;
mod media;
mod planes;
mod storage;
mod update;
mod volume;
mod web;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use jni::errors::LogErrorAndDefault;
use jni::objects::{JClass, JObject, JString};
use jni::sys::{jboolean, jfloat, jint};
use jni::{EnvUnowned, JValue, jni_sig, jni_str};
use livi_core::{Exit, Helper, Installer, Instance, OutputBackend, Paths, Resources};
use livi_helper::in_process::{Host, InProcessHelper};
use livi_helper::uart_module::blink;
use livi_helper::wireless::{Page, Phones};
use livi_helper_stack::livi_sock::DropLink;
use slint::android::AndroidApp;
use slint::android::android_activity::WindowManagerFlags;

const CORE_START: Duration = Duration::from_secs(15);
const MODULE_ADDRESS_WAIT: Duration = Duration::from_secs(3);

static CORE: OnceLock<Result<PathBuf, String>> = OnceLock::new();
static CORE_EXIT: OnceLock<bool> = OnceLock::new();

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    if let Err(e) = start(app) {
        eprintln!("[android] {e}");
    }
}

fn start(app: AndroidApp) -> Result<(), Box<dyn std::error::Error>> {
    activity::set(&app);
    app.set_window_flags(
        WindowManagerFlags::KEEP_SCREEN_ON,
        WindowManagerFlags::empty(),
    );
    let socket = CORE.get_or_init(|| core(&app)).clone()?;
    slint::android::init(app.clone())?;
    livi_ui::set_media_sink(|playing, audible| {
        if let Err(e) = media_state(playing, audible) {
            eprintln!("[android] media state: {e}");
        }
    });
    livi_ui::set_now_playing_sink(|now| {
        if let Err(e) = now_playing(now) {
            eprintln!("[android] now playing: {e}");
        }
    });
    livi_ui::set_copier(|text| {
        if let Err(e) = copy(text) {
            eprintln!("[android] clipboard: {e}");
        }
    });
    livi_ui::set_projection_sink(|projection| {
        let kind = match projection {
            Some(livi_ui::Protocol::Carplay) => 1,
            Some(livi_ui::Protocol::Androidauto) => 2,
            _ => 0,
        };
        if blink::present() {
            blink::projection(kind);
        }
        if let Err(e) = projection_state(kind) {
            eprintln!("[android] projection: {e}");
        }
    });
    livi_ui::run(
        || livi_core_client::wait_for_socket(&socket, CORE_START),
        None,
        move |on| {
            if let Err(e) = call(jni_str!("kiosk"), on) {
                eprintln!("[android] kiosk: {e}");
            }
        },
        Some(Box::new(pick)),
        false,
    )?;
    if let Some(&restart) = CORE_EXIT.get() {
        call(jni_str!("exit"), restart)?;
    }
    Ok(())
}

fn core(app: &AndroidApp) -> Result<PathBuf, String> {
    if let Err(e) = logcat::capture() {
        logcat::write(&format!("[android] stdout stays unread: {e}"));
    }
    let files = app.internal_data_path().ok_or("no app data dir")?;
    let paths = Paths::within(&files, files.join("run"));
    let socket = paths.socket();
    livi_core::set_device_volume(volume::Volume);
    livi_aaudio::register().map_err(|e| format!("no AAudio elements: {e}"))?;
    livi_aaudio::set_lister(audio::lister());
    livi_video_player::set_views(planes::Planes);
    livi_video_view::set_window(livi_output_proto::SCREENS[0], planes::STAGE);
    livi_video_view::serve(&paths.runtime.join("compositor.ctrl"))
        .map_err(|e| format!("no video control: {e}"))?;
    let (phones, drop_phone, page_phone): (Phones, DropLink, Page) = if blink::present() {
        (
            Arc::new(blink::phones),
            Arc::new(|mac: String| livi_helper::uart_module::disconnect(&mac).map_err(Into::into)),
            Arc::new(blink::page),
        )
    } else {
        (
            Arc::new(bluetooth::phones),
            Arc::new(|mac| bluetooth::drop(mac).map_err(Into::into)),
            Arc::new(bluetooth::page),
        )
    };
    let host = Host {
        sockets: paths.helper.clone(),
        mfi: files.join("mfi"),
        lockdown: files.join("lockdown"),
        net: net(),
        phones,
        close_phones: Arc::new(bluetooth::close),
        hotspot: Arc::new(hotspot::open),
        close_hotspot: Arc::new(hotspot::close),
        drop_phone,
        page_phone,
        bt_keys: files.join("bluetooth-keys"),
    };
    let res = Resources {
        helper: Some(Helper::InProcess(Arc::new(move |start| {
            InProcessHelper::start(start, host.clone())
                .map(|helper| Box::new(helper) as Box<dyn Send>)
                .map_err(|e| format!("no helper thread: {e}"))
        }))),
        output: Some(OutputBackend::InProcess(Arc::new(media::InProcess))),
        installer: Some(Installer {
            downloads: files.join("update"),
            install: Arc::new(update::install),
        }),
        ..Resources::in_process()
    };
    web::start(&paths, &files.join("update"));
    livi_core::removable::provide(Box::new(storage::Shared));
    let instance = Instance::claim(paths)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("no runtime: {e}"))?;
    std::thread::Builder::new()
        .name("core".into())
        .spawn(move || {
            let outcome = runtime.block_on(livi_core::run(instance, res, std::future::pending()));
            let restart = match outcome {
                Ok(exit) => matches!(exit, Exit::Restart(_)),
                Err(e) => {
                    eprintln!("[core] {e}");
                    false
                }
            };
            if restart && call(jni_str!("exit"), true).is_ok() {
                return;
            }
            let _ = CORE_EXIT.set(restart);
            let _ = slint::invoke_from_event_loop(|| {
                let _ = slint::quit_event_loop();
            });
        })
        .map_err(|e| format!("no core thread: {e}"))?;
    Ok(socket)
}

fn net() -> Option<Arc<livi_netstack::host::Host>> {
    let net = livi_netstack::host::Host::start()
        .inspect_err(|e| eprintln!("[android] no network stack: {e}"))
        .ok()?;
    livi_netstack::client::set(net.connector());
    Some(net)
}

fn call(method: &jni::strings::JNIStr, flag: bool) -> jni::errors::Result<()> {
    activity::with(|env, activity| {
        env.call_method(activity, method, jni_sig!("(Z)V"), &[JValue::Bool(flag)])
            .map(drop)
    })
}

fn projection_state(kind: u8) -> jni::errors::Result<()> {
    activity::with(|env, activity| {
        env.call_method(
            activity,
            jni_str!("projection"),
            jni_sig!("(I)V"),
            &[JValue::Int(jint::from(kind))],
        )
        .map(drop)
    })
}

fn media_state(playing: bool, audible: bool) -> jni::errors::Result<()> {
    activity::with(|env, activity| {
        env.call_method(
            activity,
            jni_str!("mediaState"),
            jni_sig!("(ZZ)V"),
            &[JValue::Bool(playing), JValue::Bool(audible)],
        )
        .map(drop)
    })
}

fn now_playing(now: &livi_ui::NowPlaying) -> jni::errors::Result<()> {
    activity::with(|env, activity| {
        let title = env.new_string(now.title)?;
        let artist = env.new_string(now.artist)?;
        let album = env.new_string(now.album)?;
        let (art, width, height) = match now.artwork {
            Some((pixels, w, h)) => (
                JObject::from(env.byte_array_from_slice(pixels)?),
                jint::try_from(w).unwrap_or(0),
                jint::try_from(h).unwrap_or(0),
            ),
            None => (JObject::null(), 0, 0),
        };
        env.call_method(
            activity,
            jni_str!("nowPlaying"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;J[BII)V"),
            &[
                JValue::Object(&title),
                JValue::Object(&artist),
                JValue::Object(&album),
                JValue::Long(now.duration_ms as i64),
                JValue::Object(&art),
                JValue::Int(width),
                JValue::Int(height),
            ],
        )
        .map(drop)
    })
}

fn copy(text: &str) -> jni::errors::Result<()> {
    activity::with(|env, activity| {
        let text = env.new_string(text)?;
        env.call_method(
            activity,
            jni_str!("copy"),
            jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&text)],
        )
        .map(drop)
    })
}

fn pick() {
    let opened = activity::with(|env, activity| {
        env.call_method(activity, jni_str!("pick"), jni_sig!("()V"), &[])
            .map(drop)
    });
    if let Err(e) = opened {
        eprintln!("[android] file picker: {e}");
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_fio_livi_LiviActivity_screen<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    width_px: jint,
    height_px: jint,
    width_mm: jfloat,
    height_mm: jfloat,
) {
    let px = |v: jint| usize::try_from(v).unwrap_or(0);
    livi_core::set_screen(
        width_mm.into(),
        height_mm.into(),
        px(width_px),
        px(height_px),
    );
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_fio_livi_LiviActivity_bluetoothAddress<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    address: JString<'caller>,
) {
    let address = env
        .with_env(|env| address.try_to_string(env))
        .resolve::<LogErrorAndDefault>();
    let address = if blink::present() {
        module_address().unwrap_or(address)
    } else {
        address
    };
    livi_core::set_bt_mac(&address);
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_fio_livi_LiviActivity_publish<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    json: JString<'caller>,
) {
    let json = env
        .with_env(|env| json.try_to_string(env))
        .resolve::<LogErrorAndDefault>();
    livi_core::publish_from_host(&json);
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_fio_livi_LiviActivity_picked<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    path: JString<'caller>,
) {
    let path = env
        .with_env(|env| path.try_to_string(env))
        .resolve::<LogErrorAndDefault>();
    if !path.is_empty() {
        let _ = slint::invoke_from_event_loop(move || livi_ui::file_picked(Path::new(&path)));
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_fio_livi_LiviActivity_surface<'caller>(
    env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    plane: jint,
    surface: JObject<'caller>,
) {
    let Ok(plane) = u64::try_from(plane) else {
        return;
    };
    media::plane_surface(env.as_raw(), plane, surface.as_raw());
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_fio_livi_LiviActivity_key<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    keycode: jint,
    scancode: jint,
    typed: jint,
    down: jboolean,
    repeat: jboolean,
) {
    let Some(code) = livi_ui_model::keycode::name(keycode, scancode) else {
        return;
    };
    let typed = u32::try_from(typed)
        .ok()
        .filter(|c| *c != 0)
        .and_then(char::from_u32)
        .map(String::from);
    let _ =
        slint::invoke_from_event_loop(move || livi_ui::key(&code, typed.as_deref(), down, repeat));
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_fio_livi_LiviActivity_media<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    control: jint,
) {
    let _ = slint::invoke_from_event_loop(move || livi_ui::media(control));
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_fio_livi_LiviActivity_seekStep<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    steps: jint,
) {
    let _ = slint::invoke_from_event_loop(move || livi_ui::seek_step(steps));
}

fn module_address() -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Some(address) = blink::address()
            && let Err(late) = tx.send(address)
        {
            livi_core::set_bt_mac(&late.0);
        }
    });
    let address = rx.recv_timeout(MODULE_ADDRESS_WAIT).ok();
    match &address {
        Some(address) => println!("[blink] phones pair with the module {address}"),
        None => eprintln!("[blink] the module's address is not known yet"),
    }
    address
}
