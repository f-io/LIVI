// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use livi_core_proto::aa_events::{AaHelperEvent, RemoteCommand, Track};
use livi_core_proto::config::Config;
use livi_core_proto::helper::HelperSockets;
use livi_core_proto::message::MediaControl;
use livi_core_proto::state::{Front, NowPlaying, PerScreen, Player, Protocol, Screen, State};
use livi_cp::helper_sock::HelperSock;
use livi_cp::net::Listener;
use livi_cp::pairings::Pairings;
use livi_cp::stack::StackCtx;
use livi_output_proto::{PLANE_AIRPLAY, PLANE_CLUSTER_RECV, PLANE_MAIN};
use livi_session_io::line::Feed;
use tokio::process::Child;
use tokio::sync::{Notify, mpsc, oneshot, watch};

use crate::audio::spectrum;
use crate::cd::CdAsk;
use crate::devices::{Devices, Shared};
use crate::files::paths::Paths;
use crate::helper::{self, HelperSupervisor, Spec};
use crate::hub::Hub;
use crate::local::FilesAsk;
use crate::media::{Activity, Router};
use crate::projection::android_auto::{self, GstAaMedia};
use crate::projection::carplay::{ConfigSource, GstMedia};
use crate::projection::{Drivers, Projection, UiAsks, UiCommand};
use crate::resources::{Resources, gst_env};
use crate::ui::UiSupervisor;
use livi_aa_stack::helper_sock::AaHelperSock;
use livi_media::compositor::{self, CompositorControl, Ui, backdrop_hex};
use livi_media::output::{Launch, Output, OutputBackend, OutputEvent, Process};
use livi_media::planes::{ClusterPlanes, MainPlane, VideoPlane, VideoRoom, crop_for};

const SEEK_STEP_MS: f64 = 15_000.0;

const HELPER_RESTART_DELAY: Duration = Duration::from_secs(2);
const HELPER_MAX_RESTARTS: u32 = 5;
const COMPOSITOR_STOP_GRACE: Duration = Duration::from_secs(3);
const SILENT_AFTER: Duration = Duration::from_secs(5);

pub struct Services {
    helper: Option<HelperSupervisor>,
    compositor: Option<Watched>,
    ui: Option<UiSupervisor>,
}

pub struct Watched {
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl Watched {
    pub async fn stop(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

fn compositor_ctrl(paths: &Paths) -> PathBuf {
    paths.runtime.join("compositor.ctrl")
}

pub fn start_compositor(
    res: &Resources,
    paths: &Paths,
    user_data: &Path,
    cfg: &Config,
    quit: Arc<Notify>,
) -> Option<Watched> {
    let bin = res
        .compositor
        .as_deref()
        .filter(|_| cfg!(target_os = "linux"))?;
    let log = user_data.join("log/compositor.log");
    let started = compositor::start(bin, cfg, &compositor_ctrl(paths), &log);
    if started.is_none() {
        println!("[core] running without the compositor");
    }
    started.map(|child| watch_compositor(child, quit))
}

fn watch_compositor(mut child: Child, quit: Arc<Notify>) -> Watched {
    let (stop, stop_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        let _lifeline = crate::system::child::hold_lifeline(&mut child);
        tokio::select! {
            status = child.wait() => {
                println!("[core] the compositor closed: {status:?}");
                quit.notify_one();
            }
            _ = stop_rx => {
                crate::system::child::terminate(&mut child, COMPOSITOR_STOP_GRACE, false).await;
            }
        }
    });
    Watched { stop, task }
}

async fn follow_displays(
    mut displays: tokio::sync::watch::Receiver<Option<Vec<livi_core_proto::state::Display>>>,
    hub: Arc<Hub>,
) {
    while displays.changed().await.is_ok() {
        let Some(list) = displays.borrow_and_update().clone() else {
            continue;
        };
        hub.update(|s| {
            s.system.displays_settable = true;
            s.system.displays = list;
        });
    }
}

async fn follow_blurs(mut blurs: tokio::sync::watch::Receiver<bool>, hub: Arc<Hub>) {
    while blurs.changed().await.is_ok() {
        let on = *blurs.borrow_and_update();
        hub.update(|s| s.system.blurs = on);
    }
}

fn crash_log() -> PathBuf {
    let dir = std::env::var_os("APPIMAGE")
        .and_then(|a| Path::new(&a).parent().map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    dir.join("livi-output-crash.log")
}

fn host_launch(res: &Resources, user_data: &Path, ui: Option<&Ui>) -> Option<Launch> {
    let bin = match res.output.clone()? {
        OutputBackend::Process(bin) => bin,
        OutputBackend::InProcess(host) => return Some(Launch::InProcess(host)),
    };
    let mut env = res.gstreamer.as_deref().map(gst_env).unwrap_or_default();
    #[cfg(target_os = "linux")]
    if let Some(path) = livi_netstack::client::path() {
        env.push((
            livi_netstack::client::ENV.into(),
            path.to_string_lossy().into_owned(),
        ));
    }
    if cfg!(target_os = "linux") {
        if let Ok(preload) = std::env::var("LIVI_GST_PRELOAD") {
            env.push(("LD_PRELOAD".into(), preload));
        }
        env.push(("GST_GL_WINDOW".into(), "surfaceless".into()));
        env.push(("GST_GL_PLATFORM".into(), "egl".into()));
    }
    if let Some(ui) = ui {
        env.push(("WAYLAND_DISPLAY".into(), ui.wayland_display.clone()));
        if let Some(node) = &ui.render_node {
            env.push(("LIVI_RENDER_NODE".into(), node.clone()));
        }
    }
    Some(Launch::Process(Process {
        bin,
        env,
        log: user_data.join("log/output.log"),
        crash: crash_log(),
    }))
}

impl Services {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        res: Resources,
        compositor: Option<Watched>,
        paths: &Paths,
        user_data: &Path,
        hub: Arc<Hub>,
        quit: Arc<Notify>,
        mut asks: UiAsks,
        publish: mpsc::UnboundedSender<serde_json::Value>,
        settings: mpsc::UnboundedSender<serde_json::Value>,
        resume_radio: Option<crate::radio::Band>,
        resume_media: Option<livi_core_proto::state::NowPlaying>,
        ui_path: watch::Receiver<String>,
    ) -> Self {
        let state = hub.watch();
        let cfg = state.borrow().config.clone();
        let identity = livi_cp::identity::load_or_create(&user_data.join("cp/identity.json"));
        let accessory = livi_cp::identity::accessory_id(
            &user_data.join("cp/accessory-id"),
            &identity.pairing_id,
            || crate::system::hwaddr::accessory_id(&cfg.wifi_interface),
        );
        #[cfg(target_os = "linux")]
        if matches!(res.helper, Some(helper::Helper::Process(_))) {
            livi_netstack::client::at(paths.helper.netstack.clone());
        }
        let airplay = carplay_listener();
        let airplay_port = airplay
            .as_ref()
            .map(|l| livi_cp::net::local_port(l.local_addr()));
        let receiver = cfg
            .airplay_enabled
            .then(|| {
                crate::projection::airplay::bind(
                    &identity,
                    &accessory,
                    match cfg.car_play_source_version.trim() {
                        "" => livi_core_proto::config::defaults().car_play_source_version,
                        s => s.to_string(),
                    },
                )
            })
            .flatten();
        let mirror = receiver
            .as_ref()
            .map(crate::projection::airplay::Receiver::mirror);
        let mirror_features = receiver
            .as_ref()
            .map(crate::projection::airplay::Receiver::features);
        let codecs = probe_codecs(host_launch(&res, user_data, None), mirror_features.clone());
        let mut probed = codecs.clone();
        let announced = mirror_features.clone();
        let helper_restart = Arc::new(Notify::new());
        let applied = hub.applied();
        let env_identity = identity.clone();
        let env_accessory = accessory.clone();
        let helper = res.helper.clone().map(|helper| {
            HelperSupervisor::start(Spec {
                helper,
                ready: Some(Box::pin(async move {
                    let _ = probed.wait_for(Option::is_some).await;
                })),
                start: Box::new(move || {
                    let cfg = applied.borrow().clone();
                    let start =
                        helper::helper_start(&cfg, &env_identity, &env_accessory, airplay_port);
                    livi_core_proto::helper::HelperStart {
                        mirror: mirror.clone().map(|m| livi_core_proto::helper::Mirror {
                            name: livi_core_proto::helper::mirror_name(&start.settings.car_name),
                            txt: match &announced {
                                Some(f) => livi_core_proto::features::with_features(
                                    &m.txt,
                                    f.load(Ordering::Relaxed),
                                ),
                                None => m.txt.clone(),
                            },
                            ..m
                        }),
                        ..start
                    }
                }),
                restart: helper_restart.clone(),
                // SAFETY: geteuid has no preconditions.
                use_sudo: cfg!(target_os = "linux") && unsafe { libc::geteuid() } != 0,
                user_data: user_data.to_path_buf(),
                restart_delay: HELPER_RESTART_DELAY,
                max_restarts: Some(HELPER_MAX_RESTARTS),
            })
        });
        if helper.is_none() {
            println!("[core] running without the helper");
        }

        let ctrl_path = compositor_ctrl(paths);
        let ctrl = if compositor.is_some() {
            hub.update(|s| s.system.color_profiles = crate::color_profile::SUPPORTED);
            CompositorControl::connect_starting(ctrl_path)
        } else {
            CompositorControl::connect(ctrl_path)
        };
        tokio::spawn(follow_displays(ctrl.displays(), hub.clone()));
        tokio::spawn(follow_blurs(ctrl.blurs(), hub.clone()));
        if let Some(blur) = asks.blur.take() {
            tokio::spawn(follow_blur(blur, ctrl.clone()));
        }
        let gst = Output::new(paths.runtime.join("gst.sock"));
        if let Some(launch) = host_launch(&res, user_data, None) {
            if compositor.is_some() {
                gst.hold_launch();
            } else {
                gst.set_launch(launch);
            }
        }
        let plane = MainPlane::new(gst.clone(), ctrl.clone());
        let clusters = ClusterPlanes::new(gst.clone(), ctrl.clone());
        let airplay_plane = MainPlane::airplay(gst.clone(), ctrl.clone());
        let video = VideoPlane::new(gst.clone(), ctrl.clone());
        let (airplay_events_tx, airplay_events) = mpsc::unbounded_channel();
        let airplay_audio = crate::projection::airplay::ApAudio::new(gst.clone());
        if let Some(receiver) = receiver {
            crate::projection::airplay::start(
                receiver,
                user_data,
                &identity,
                &paths.helper.carplay,
                gst.clone(),
                crate::projection::airplay::Airplay {
                    plane: airplay_plane.clone(),
                    audio: airplay_audio.clone(),
                    events: airplay_events_tx,
                    hub: hub.clone(),
                    settings: settings.clone(),
                },
            );
        }

        let (host_ready, host_ready_rx) = watch::channel(compositor.is_none());
        let display = compositor.is_some().then(|| ctrl.ui());
        let ui = res
            .ui
            .clone()
            .map(|cmd| UiSupervisor::start(cmd, paths.socket(), display, quit));
        if ui.is_none() {
            println!("[core] running without a UI");
        }
        tokio::spawn(spectrum::follow(
            gst.clone(),
            asks.spectrum.clone(),
            state.clone(),
        ));
        tokio::spawn(crate::vehicle::blinker::run(hub.clone(), gst.clone()));
        tokio::spawn(crate::audio::heard::follow(hub.clone(), gst.clone()));
        if let Some(tracks) = asks.tracks.take() {
            tokio::spawn(crate::video_tracks::run(
                hub.clone(),
                gst.clone(),
                video.clone(),
                tracks,
            ));
        }
        tokio::spawn(crate::camera::run(
            hub.clone(),
            gst.clone(),
            livi_media::planes::CameraPlane::new(gst.clone(), ctrl.clone()),
            asks.commands_back.clone(),
            settings.clone(),
            host_ready_rx,
        ));
        tokio::spawn(follow_display_mode(hub.applied(), ctrl.clone()));
        tokio::spawn(follow_screen_mm(hub.clone()));
        tokio::spawn(forward_touches(
            ctrl.touches(),
            asks.input_from_compositor.clone(),
        ));
        #[cfg(target_os = "linux")]
        tokio::spawn(follow_volume_keys(ctrl.volume_keys()));
        tokio::spawn(follow_fullscreen(
            ctrl.fullscreen_changes(),
            hub.clone(),
            settings.clone(),
        ));
        #[cfg(all(usb_host, feature = "sdr"))]
        if let Some(radio_asks) = asks.radio.take() {
            asks.router
                .adapt(crate::media::Kind::Radio, crate::radio::now);
            tokio::spawn(crate::radio::run(
                hub.clone(),
                gst.clone(),
                radio_asks,
                asks.router.register(crate::media::Kind::Radio),
                asks.router.clone(),
                user_data.to_path_buf(),
                resume_radio,
            ));
        }
        #[cfg(not(all(usb_host, feature = "sdr")))]
        let _ = (asks.radio.take(), resume_radio);
        tokio::spawn(crate::library::run(hub.clone()));
        asks.router.wait_for(resume_media.clone());
        tokio::spawn(crate::media::run(
            asks.router.clone(),
            hub.clone(),
            asks.activity.subscribe(),
        ));
        if let Some(cd_asks) = asks.cd.take() {
            asks.router.adapt(crate::media::Kind::Cd, crate::cd::now);
            tokio::spawn(crate::cd::run(
                hub.clone(),
                gst.clone(),
                cd_asks,
                asks.router.register(crate::media::Kind::Cd),
                asks.router.clone(),
                user_data.to_path_buf(),
                resume_media.clone(),
            ));
        }
        if let Some(files_asks) = asks.files.take() {
            tokio::spawn(crate::local::run(
                hub.clone(),
                gst.clone(),
                video.clone(),
                files_asks,
                asks.router.register(crate::media::Kind::Files),
                asks.router.clone(),
                resume_media,
            ));
        }
        if let Some(line_asks) = asks.line.take() {
            asks.router
                .adapt(crate::media::Kind::Line, crate::line::now);
            tokio::spawn(crate::line::run(
                hub.clone(),
                gst.clone(),
                line_asks,
                asks.router.register(crate::media::Kind::Line),
                asks.router.clone(),
                paths.runtime.join("line.sock"),
            ));
        }

        let carplay = CarPlay {
            airplay_events,
            airplay_audio,
            listener: airplay,
            identity,
            accessory,
            user_data: user_data.to_path_buf(),
            sockets: paths.helper.clone(),
            codecs,
            debug: helper::debug(&cfg),
            helper_restart,
            publish,
            settings,
            video: video.clone(),
        };
        tokio::spawn(follow_sounding(
            hub.clone(),
            gst.sounding(),
            asks.activity.subscribe(),
        ));
        carplay.start(hub, &ctrl, &gst, plane.clone(), clusters.clone(), asks);

        tokio::spawn(follow_display(
            ctrl.ui(),
            gst.clone(),
            res,
            user_data.to_path_buf(),
            host_ready,
        ));
        tokio::spawn(follow_profiles(
            user_data.join(crate::color_profile::DIR),
            state.clone(),
            ctrl.clone(),
        ));
        tokio::spawn(follow_state(
            state.clone(),
            ui_path,
            ctrl,
            plane.clone(),
            airplay_plane.clone(),
            video,
            clusters.clone(),
        ));
        tokio::spawn(follow_audio_output(state.clone(), gst.clone()));
        tokio::spawn(follow_muted(state.clone(), gst.clone()));
        tokio::spawn(crate::audio::eq::follow(state.clone(), gst.clone()));
        tokio::spawn(follow_host(gst, plane, airplay_plane, clusters, state));

        Self {
            helper,
            compositor,
            ui,
        }
    }

    pub async fn stop(mut self) {
        if let Some(ui) = self.ui.take() {
            ui.stop().await;
        }
        if let Some(compositor) = self.compositor.take() {
            compositor.stop().await;
        }
        if let Some(helper) = self.helper.take() {
            helper.stop().await;
        }
    }
}

fn probe_codecs(
    launch: Option<Launch>,
    mirror: Option<Arc<AtomicU64>>,
) -> watch::Receiver<Option<Option<livi_output_proto::Probe>>> {
    let (tx, rx) = watch::channel(None);
    tokio::spawn(async move {
        let codecs = match &launch {
            Some(launch) => livi_media::output::probe_codecs(launch).await,
            None => livi_media::output::board_codecs(),
        };
        if let Some(codecs) = codecs {
            println!("[core] output codecs {codecs}");
            if let Some(f) = &mirror {
                crate::projection::airplay::offer_hevc(f, android_auto::codecs(&codecs).hevc);
            }
        }
        let _ = tx.send(Some(codecs));
    });
    rx
}

fn carplay_listener() -> Option<Listener> {
    match livi_cp::net::tcp_listener() {
        Ok(listener) => {
            let port = livi_cp::net::local_port(listener.local_addr());
            println!("[core] CarPlay listening on :{port} (dual-stack)");
            Some(listener)
        }
        Err(e) => {
            eprintln!("[core] CarPlay cannot listen: {e}");
            None
        }
    }
}

struct CarPlay {
    airplay_events: mpsc::UnboundedReceiver<crate::projection::ApEvent>,
    video: Arc<VideoPlane>,
    airplay_audio: Arc<crate::projection::airplay::ApAudio>,
    listener: Option<Listener>,
    identity: livi_cp::identity::Identity,
    accessory: String,
    user_data: PathBuf,
    sockets: HelperSockets,
    codecs: watch::Receiver<Option<Option<livi_output_proto::Probe>>>,
    debug: bool,
    helper_restart: Arc<Notify>,
    publish: mpsc::UnboundedSender<serde_json::Value>,
    settings: mpsc::UnboundedSender<serde_json::Value>,
}

impl CarPlay {
    fn start(
        self,
        hub: Arc<Hub>,
        ctrl: &CompositorControl,
        gst: &Output,
        plane: Arc<MainPlane>,
        clusters: Arc<ClusterPlanes>,
        asks: UiAsks,
    ) {
        let state = hub.watch();
        let (source, config, aa_config) = ConfigSource::new(
            state.clone(),
            ctrl.panels(),
            self.accessory.clone(),
            self.user_data.join("carplay-images"),
        );
        source.follow();
        let probing = source.clone();
        let mut codecs = self.codecs;
        tokio::spawn(async move {
            let Ok(Some(codecs)) = codecs.wait_for(Option::is_some).await.map(|c| c.flatten())
            else {
                return;
            };
            let offered = android_auto::codecs(&codecs);
            probing.set_codecs(offered);
            probing.set_url_video(codecs.url);
            let _ = tokio::task::spawn_blocking(move || probing.refresh()).await;
        });
        let refreshing = source.clone();
        let ctx = Arc::new(StackCtx {
            identity: self.identity,
            pairings: Pairings::new(self.user_data.join("cp/pairings.json")),
            helper: HelperSock::new(&self.sockets.carplay),
            media: GstMedia::new(gst.clone(), self.video),
            config,
            refresh: Some(Arc::new(move || refreshing.refresh())),
            debug: self.debug,
            video_capture: self
                .debug
                .then(|| self.user_data.join("log/video-playback")),
        });
        let (events_tx, events) = mpsc::unbounded_channel();
        let cp = livi_cp::manager::start(self.listener, ctx, events_tx);
        tokio::spawn(crate::projection::cp_radio::run(hub.clone(), cp.clone()));
        let wants = *asks.wants.borrow();
        let shared = Shared::new(&self.sockets.shared);
        let remote = Remote {
            router: asks.router.clone(),
            commands: asks.commands_back.clone(),
            cd: asks.cd_from_phone.clone(),
            files: asks.files_from_phone.clone(),
        };
        tokio::spawn(remote_input(shared.clone(), hub.watch(), remote));
        tokio::spawn(report_playback(shared.clone(), hub.watch()));
        tokio::spawn(crate::pairing::run(shared.clone(), hub.clone()));
        let devices = Devices::new(
            &self.user_data.join("devices.json"),
            HelperSock::new(&self.sockets.carplay),
            shared.clone(),
        );
        let aa_media = GstAaMedia::new(
            gst.clone(),
            plane.clone(),
            clusters.clone(),
            state.clone(),
            self.sockets.sco_mic.clone(),
        );
        let (aa_events_tx, aa_events) = mpsc::unbounded_channel();
        let aa = livi_aa_stack::manager::start(
            AaHelperSock::new(&self.sockets.android_auto),
            aa_media.clone(),
            aa_config,
            aa_events_tx,
        );
        let (phone_io, phone_asks) = mpsc::unbounded_channel();
        let (phone_answers, phone_back) = mpsc::unbounded_channel();
        tokio::spawn(crate::projection::android_auto::hands_free_io(
            phone_asks,
            aa_media.clone(),
            AaHelperSock::new(&self.sockets.android_auto),
            shared,
            phone_answers,
        ));
        let drivers = Drivers {
            cp,
            aa,
            aa_crop: aa_media.crop(),
            phone_io,
            phone_back,
            publish: self.publish,
            settings: self.settings,
            themes: self.user_data.join("themes"),
            mfi_chip: self.sockets.mfi_chip.clone(),
            ui_keys: asks.ui_keys.clone(),
            pages: asks.pages.clone(),
        };
        let mut projection = Projection::new(
            hub,
            drivers,
            plane,
            clusters,
            self.helper_restart,
            devices,
            wants,
        );
        projection.hear_airplay(self.airplay_events, self.airplay_audio);
        tokio::spawn(projection.run(events, aa_events, asks, state));
    }
}

struct Remote {
    router: Arc<Router>,
    commands: mpsc::UnboundedSender<UiCommand>,
    cd: mpsc::UnboundedSender<CdAsk>,
    files: mpsc::UnboundedSender<FilesAsk>,
}

impl Remote {
    fn media(&self, control: MediaControl, state: &State) {
        if !self.router.media(control, state, true) {
            let _ = self.commands.send(UiCommand::Media(control));
        }
    }

    fn seek(&self, ms: u32, player: Option<Player>) {
        let _ = match player {
            Some(Player::Cd) => self.cd.send(CdAsk::Seek(ms)).is_ok(),
            Some(Player::Files) => self.files.send(FilesAsk::Seek(ms)).is_ok(),
            _ => self.commands.send(UiCommand::Seek(ms)).is_ok(),
        };
    }
}

struct Position {
    told: Option<f64>,
    playing: bool,
    ms: f64,
    since: Instant,
}

impl Position {
    fn new(now: &NowPlaying, at: Instant) -> Self {
        Self {
            told: now.elapsed_ms,
            playing: now.playing == Some(true),
            ms: now.elapsed_ms.unwrap_or(0.0),
            since: at,
        }
    }

    fn at(&self, at: Instant) -> f64 {
        let run = if self.playing {
            (at - self.since).as_secs_f64() * 1000.0
        } else {
            0.0
        };
        self.ms + run
    }

    fn follow(&mut self, now: &NowPlaying, at: Instant) {
        if now.elapsed_ms != self.told {
            *self = Self::new(now, at);
        } else if self.playing != (now.playing == Some(true)) {
            self.ms = self.at(at);
            self.since = at;
            self.playing = !self.playing;
        }
    }

    fn step(&mut self, by: f64, now: &NowPlaying, at: Instant) -> Option<u32> {
        let total = now.duration_ms.filter(|d| now.can.seek && *d > 0.0)?;
        self.ms = (self.at(at) + by).clamp(0.0, total);
        self.since = at;
        Some(self.ms.round() as u32)
    }
}

async fn remote_input(shared: Shared, mut state: watch::Receiver<State>, remote: Remote) {
    let mut feed = shared.subscribe();
    let mut position = Position::new(&state.borrow().now_playing, Instant::now());
    loop {
        let item = tokio::select! {
            item = feed.recv() => item,
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
                position.follow(&state.borrow_and_update().now_playing, Instant::now());
                continue;
            }
        };
        let Some(item) = item else { return };
        let Feed::Event(event) = item else { continue };
        let command = match serde_json::from_value::<AaHelperEvent>(event) {
            Ok(AaHelperEvent::Input { command }) => command,
            Ok(_) => continue,
            Err(e) => {
                eprintln!("[core] shared sock event not understood: {e}");
                continue;
            }
        };
        println!("[core] remote input {command:?}");
        let state = state.borrow();
        let now = &state.now_playing;
        match remote_ask(command) {
            RemoteAsk::Media(control) => remote.media(control, &state),
            RemoteAsk::Step(by) => match position.step(by, now, Instant::now()) {
                Some(ms) => remote.seek(ms, now.player),
                None => println!("[core] the source can not seek"),
            },
        }
    }
}

async fn report_playback(shared: Shared, mut state: watch::Receiver<State>) {
    let mut feed = shared.subscribe();
    let mut told = None;
    let mut shown = None;
    loop {
        tokio::select! {
            item = feed.recv() => match item {
                Some(Feed::Connected) => (told, shown) = (None, None),
                Some(Feed::Event(_)) => continue,
                None => return,
            },
            changed = state.changed() => if changed.is_err() { return },
        }
        let (playing, track) = {
            let now = &state.borrow_and_update().now_playing;
            (now.playing, track_of(now))
        };
        let mut lines = Vec::new();
        if shown.as_ref() != Some(&track) {
            let json = serde_json::to_string(&track).unwrap_or_default();
            lines.push(format!("track {json}"));
            shown = Some(track);
        }
        if let Some(on) = playing.filter(|_| playing != told) {
            let status = if on { "playing" } else { "paused" };
            lines.push(format!("playback-status {status}"));
            told = playing;
        }
        for line in lines {
            let _ = shared.request(line, Duration::from_secs(2)).await;
        }
    }
}

fn track_of(now: &NowPlaying) -> Track {
    let text = |field: &Option<String>| field.clone().unwrap_or_default();
    Track {
        title: text(&now.title),
        artist: text(&now.artist),
        album: text(&now.album),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum RemoteAsk {
    Media(MediaControl),
    Step(f64),
}

fn remote_ask(command: RemoteCommand) -> RemoteAsk {
    match command {
        RemoteCommand::Play => RemoteAsk::Media(MediaControl::Play),
        RemoteCommand::Pause | RemoteCommand::Stop => RemoteAsk::Media(MediaControl::Pause),
        RemoteCommand::PlayPause => RemoteAsk::Media(MediaControl::PlayPause),
        RemoteCommand::Next => RemoteAsk::Media(MediaControl::Next),
        RemoteCommand::Previous => RemoteAsk::Media(MediaControl::Prev),
        RemoteCommand::FastForward => RemoteAsk::Step(SEEK_STEP_MS),
        RemoteCommand::Rewind => RemoteAsk::Step(-SEEK_STEP_MS),
    }
}

async fn follow_display(
    mut ui: watch::Receiver<Option<Ui>>,
    gst: Output,
    res: Resources,
    user_data: PathBuf,
    host_ready: watch::Sender<bool>,
) {
    while ui.changed().await.is_ok() {
        let current = ui.borrow_and_update().clone();
        if let Some(ui) = current {
            println!(
                "[core] compositor display {} on {}",
                ui.wayland_display,
                ui.render_node.as_deref().unwrap_or("-")
            );
            if let Some(launch) = host_launch(&res, &user_data, Some(&ui)) {
                gst.set_launch(launch);
            }
            host_ready.send_replace(true);
        }
    }
}

async fn follow_profiles(dir: PathBuf, mut state: watch::Receiver<State>, ctrl: CompositorControl) {
    let mut last = None;
    loop {
        let now = state.borrow_and_update().config.display_profile.clone();
        if last.as_ref() != Some(&now) {
            for screen in Screen::ALL {
                let table = &now.get(screen).table;
                let table = (!table.is_empty()).then(|| dir.join(table));
                ctrl.profile(name_of(screen), table.as_deref());
            }
            last = Some(now);
        }
        if state.changed().await.is_err() {
            return;
        }
    }
}

fn apply_display(cfg: &Config, ctrl: &CompositorControl) {
    ctrl.backdrop(&backdrop_hex(cfg));
    for screen in Screen::ALL {
        ctrl.gamma(name_of(screen), cfg.correction(screen));
    }
}

type ScreenWant = (&'static str, bool, Option<(u32, u32)>);

fn secondary_screens(cfg: &Config) -> [ScreenWant; 2] {
    let size = |w: u32, h: u32| (w > 0 && h > 0).then_some((w, h));
    [
        (
            "cluster",
            cfg.cluster_screen_active,
            size(cfg.cluster_screen_width, cfg.cluster_screen_height),
        ),
        (
            "aux",
            cfg.aux_screen_active,
            size(cfg.aux_screen_width, cfg.aux_screen_height),
        ),
    ]
}

fn changed_screens(last: Option<&Config>, now: &Config) -> Vec<ScreenWant> {
    let before = last.map(secondary_screens);
    secondary_screens(now)
        .into_iter()
        .enumerate()
        .filter(|(i, want)| before.is_none_or(|b| b[*i] != *want))
        .map(|(_, want)| want)
        .collect()
}

/// Only what the compositor follows, the whole state also carries artwork and device lists.
struct Seen {
    config: Config,
    front: PerScreen<Front>,
    shown: Shown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Shown {
    main: bool,
    airplay: bool,
    local_video: bool,
}

impl Shown {
    fn on(front: Front, ui_path: &str, mirrored: bool, held: bool) -> Self {
        let projection = front == Front::Projection;
        Self {
            main: projection && !mirrored,
            airplay: projection && mirrored && !held,
            local_video: front == Front::Livi && ui_path.starts_with("/media") && !held,
        }
    }
}

async fn follow_state(
    mut state: watch::Receiver<State>,
    mut ui_path: watch::Receiver<String>,
    ctrl: CompositorControl,
    plane: Arc<MainPlane>,
    airplay: Arc<MainPlane>,
    video: Arc<VideoPlane>,
    clusters: Arc<ClusterPlanes>,
) {
    let shown = |s: &State, ui_path: &str| {
        let mirrored = s.sessions.active == Some(Protocol::Airplay);
        Shown::on(s.front.main, ui_path, mirrored, s.sessions.held)
    };
    let mut last: Option<Seen> = None;
    loop {
        let now = {
            let s = state.borrow_and_update();
            Seen {
                config: s.config.clone(),
                front: s.front,
                shown: shown(&s, &ui_path.borrow_and_update()),
            }
        };
        let display_changed = last.as_ref().is_none_or(|l| {
            l.config.dark_mode != now.config.dark_mode
                || l.config.background_color_dark != now.config.background_color_dark
                || l.config.background_color_light != now.config.background_color_light
                || Screen::ALL
                    .iter()
                    .any(|&s| l.config.correction(s) != now.config.correction(s))
        });
        if display_changed {
            apply_display(&now.config, &ctrl);
        }
        if last
            .as_ref()
            .is_none_or(|l| l.config.touch_calibration != now.config.touch_calibration)
        {
            ctrl.touch_calibration(&now.config.touch_calibration);
        }
        for (role, on, size) in changed_screens(last.as_ref().map(|l| &l.config), &now.config) {
            ctrl.screen(role, on, size);
        }
        if last
            .as_ref()
            .is_none_or(|l| l.config.kiosk != now.config.kiosk)
        {
            let k = &now.config.kiosk;
            ctrl.fullscreen("main", k.main);
            ctrl.fullscreen("cluster", k.cluster);
            ctrl.fullscreen("aux", k.aux);
        }
        let stream = |c: &Config| (c.projection_width, c.projection_height);
        if last
            .as_ref()
            .is_none_or(|l| stream(&l.config) != stream(&now.config))
        {
            ctrl.aspect("main", Some(stream(&now.config)));
        }
        if last.as_ref().is_none_or(|l| l.front != now.front) {
            let f = &now.front;
            let cluster_on_main = f.main == Front::Cluster;
            if cluster_on_main {
                plane.give_way(true);
            }
            clusters.show_on([f.main, f.cluster, f.aux].map(|f| f == Front::Cluster));
            if !cluster_on_main {
                plane.give_way(false);
            }
        }
        if last.as_ref().is_none_or(|l| l.shown != now.shown) {
            plane.set_visible(now.shown.main);
            airplay.set_visible(now.shown.airplay);
            video.set_room(VideoRoom {
                local: now.shown.local_video,
                phone: now.shown.main,
            });
        }
        last = Some(now);
        let open = tokio::select! {
            r = state.changed() => r.is_ok(),
            r = ui_path.changed() => r.is_ok(),
        };
        if !open {
            return;
        }
    }
}

#[cfg(target_os = "linux")]
async fn follow_volume_keys(mut keys: tokio::sync::broadcast::Receiver<compositor::VolumeKey>) {
    use crate::system::keys::{Key, pressed};
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match keys.recv().await {
            Ok(compositor::VolumeKey::Up) => pressed(Key::VolumeUp),
            Ok(compositor::VolumeKey::Down) => pressed(Key::VolumeDown),
            Ok(compositor::VolumeKey::Mute) => pressed(Key::Mute),
            Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return,
        }
    }
}

async fn forward_touches(
    mut touches: tokio::sync::broadcast::Receiver<livi_core_proto::input::Input>,
    input: mpsc::UnboundedSender<livi_core_proto::input::Input>,
) {
    loop {
        match touches.recv().await {
            Ok(touch) => {
                if input.send(touch).is_err() {
                    return;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
    }
}

async fn follow_fullscreen(
    mut changes: tokio::sync::broadcast::Receiver<(Screen, bool)>,
    hub: Arc<Hub>,
    settings: mpsc::UnboundedSender<serde_json::Value>,
) {
    loop {
        match changes.recv().await {
            Ok((screen, on)) => {
                if *hub.config().kiosk.get(screen) == on {
                    continue;
                }
                let patch = serde_json::json!({ "kiosk": { name_of(screen): on } });
                if settings.send(patch).is_err() {
                    return;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
    }
}

async fn follow_blur(
    mut asks: mpsc::UnboundedReceiver<livi_core_proto::message::Blur>,
    ctrl: CompositorControl,
) {
    while let Some(b) = asks.recv().await {
        ctrl.blur(name_of(b.screen), b.band);
    }
}

fn name_of(screen: Screen) -> &'static str {
    match screen {
        Screen::Main => "main",
        Screen::Cluster => "cluster",
        Screen::Aux => "aux",
    }
}

async fn follow_screen_mm(hub: Arc<Hub>) {
    let mut applied = hub.applied();
    loop {
        let mm = {
            let cfg = applied.borrow_and_update();
            Some((cfg.screen_width_mm.main, cfg.screen_height_mm.main))
                .filter(|&(w, h)| w > 0 && h > 0)
        };
        hub.update(|s| s.system.screen_mm = mm);
        if applied.changed().await.is_err() {
            return;
        }
    }
}

async fn follow_display_mode(mut applied: watch::Receiver<Config>, ctrl: CompositorControl) {
    let mut last = None;
    loop {
        let now = {
            let cfg = applied.borrow_and_update();
            (cfg.display_mode.clone(), cfg.display_rotation)
        };
        if last.as_ref() != Some(&now) {
            let (mode, rotation) = &now;
            ctrl.mode("main", &mode.main);
            ctrl.mode("cluster", &mode.cluster);
            ctrl.mode("aux", &mode.aux);
            ctrl.rotation("main", rotation.main);
            ctrl.rotation("cluster", rotation.cluster);
            ctrl.rotation("aux", rotation.aux);
            last = Some(now);
        }
        if applied.changed().await.is_err() {
            return;
        }
    }
}

async fn follow_audio_output(mut state: watch::Receiver<State>, gst: Output) {
    use crate::audio::system_volume::{default_output_uid, watch_default};

    let mut device = state.borrow_and_update().config.audio_output_device.clone();
    let (tx, mut moved) = tokio::sync::mpsc::unbounded_channel();
    let _watch = watch_default(tx);
    loop {
        tokio::select! {
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
                let now = state.borrow_and_update().config.audio_output_device.clone();
                if now != device {
                    gst.set_audio_output(now.as_deref().unwrap_or(""));
                    device = now;
                }
            }
            Some(()) = moved.recv() => {
                if device.as_deref().is_none_or(|d| d.trim().is_empty())
                    && let Ok(Some(uid)) = tokio::task::spawn_blocking(default_output_uid).await
                {
                    gst.set_audio_output(&uid);
                }
            }
        }
    }
}

async fn follow_sounding(
    hub: Arc<Hub>,
    mut streams: watch::Receiver<std::collections::HashSet<u32>>,
    mut activity: watch::Receiver<Activity>,
) {
    loop {
        let sounding = !streams.borrow_and_update().is_empty()
            || *activity.borrow_and_update() != Activity::default();
        if sounding {
            hub.update(|s| s.system.sounding = true);
        }
        let alive = if sounding {
            either(&mut streams, &mut activity).await
        } else {
            match tokio::time::timeout(SILENT_AFTER, either(&mut streams, &mut activity)).await {
                Ok(alive) => alive,
                Err(_) => {
                    hub.update(|s| s.system.sounding = false);
                    either(&mut streams, &mut activity).await
                }
            }
        };
        if !alive {
            return;
        }
    }
}

async fn either<A, B>(a: &mut watch::Receiver<A>, b: &mut watch::Receiver<B>) -> bool {
    tokio::select! {
        changed = a.changed() => changed.is_ok(),
        changed = b.changed() => changed.is_ok(),
    }
}

async fn follow_muted(mut state: watch::Receiver<State>, gst: Output) {
    let mut muted = false;
    while state.changed().await.is_ok() {
        let now = state.borrow_and_update().system.muted;
        if now != muted {
            gst.set_audio_muted(now);
            muted = now;
        }
    }
}

async fn follow_host(
    gst: Output,
    plane: Arc<MainPlane>,
    airplay: Arc<MainPlane>,
    clusters: Arc<ClusterPlanes>,
    state: watch::Receiver<State>,
) {
    let mut events = gst.subscribe();
    loop {
        match events.recv().await {
            Ok(OutputEvent::Config {
                plane: PLANE_MAIN,
                codec,
                atom,
            }) => {
                plane.prepare(codec, atom);
                place_carplay(&plane, &state.borrow().config);
            }
            Ok(OutputEvent::Config {
                plane: PLANE_AIRPLAY,
                codec,
                atom,
            }) => {
                airplay.prepare(codec, atom);
                airplay.set_crop(None);
            }
            Ok(OutputEvent::Config {
                plane: PLANE_CLUSTER_RECV,
                codec,
                atom,
            }) => {
                let cfg = state.borrow().config.clone();
                let size = (cfg.cluster_width, cfg.cluster_height);
                clusters.set_crop(crop_for(size, size));
                clusters.prepare(codec, atom);
            }
            Ok(_) => {}
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
    }
}

fn carplay_tier(cfg: &Config) -> (u32, u32) {
    let or = |v: u32, d: u32| if v == 0 { d } else { v };
    (
        or(cfg.projection_width, 1920),
        or(cfg.projection_height, 1080),
    )
}

fn place_carplay(plane: &MainPlane, cfg: &Config) {
    let tier = carplay_tier(cfg);
    plane.set_crop(crop_for(
        tier,
        (cfg.projection_width, cfg.projection_height),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::config_file::defaults;
    use crate::files::config_file::tests::TempDir;
    use crate::vehicle::api::tests::state;
    use livi_core_proto::state::MediaCaps;

    #[test]
    fn every_page_shows_only_its_own_planes() {
        let on = |front, path, mirrored, held| {
            let s = Shown::on(front, path, mirrored, held);
            (s.main, s.airplay, s.local_video)
        };
        let fronts = [
            Front::Livi,
            Front::Projection,
            Front::Cluster,
            Front::Camera,
        ];
        let paths = ["", "/", "/media", "/media/local", "/dashboard", "/settings"];
        for front in fronts {
            for path in paths {
                for (mirrored, held) in [(false, false), (false, true), (true, false), (true, true)]
                {
                    let wanted = match (front, path, mirrored, held) {
                        (Front::Projection, _, false, _) => (true, false, false),
                        (Front::Projection, _, true, false) => (false, true, false),
                        (Front::Livi, "/media" | "/media/local", _, false) => (false, false, true),
                        _ => (false, false, false),
                    };
                    assert_eq!(
                        on(front, path, mirrored, held),
                        wanted,
                        "{front:?} {path} {mirrored} {held}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn a_bluetooth_remote_reaches_what_plays() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = std::env::temp_dir().join(format!("livi-remote-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shared.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (cd, mut disc) = mpsc::unbounded_channel();
        let (files, _) = mpsc::unbounded_channel();
        let remote = Remote {
            router: Arc::default(),
            commands: tx,
            cd,
            files,
        };
        let mut start = state(defaults(), Default::default());
        start.now_playing = song();
        let (state, seen) = watch::channel(start);
        tokio::spawn(remote_input(Shared::new(&path), seen, remote));
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut asked = [0u8; 10];
        sock.read_exact(&mut asked).await.unwrap();
        assert_eq!(&asked, b"subscribe\n");
        sock.write_all(
            b"{\"event\":\"input\",\"command\":\"previous\"}\n\
              {\"event\":\"input\",\"command\":\"rewind\"}\n\
              {\"event\":\"input\",\"command\":\"eject\"}\n\
              {\"event\":\"input\",\"command\":\"stop\"}\n\
              {\"event\":\"input\",\"command\":\"playPause\"}\n",
        )
        .await
        .unwrap();
        assert_eq!(rx.recv().await, Some(UiCommand::Media(MediaControl::Prev)));
        assert_eq!(rx.recv().await, Some(UiCommand::Seek(45_000)));
        assert_eq!(rx.recv().await, Some(UiCommand::Media(MediaControl::Pause)));
        assert_eq!(
            rx.recv().await,
            Some(UiCommand::Media(MediaControl::PlayPause))
        );
        state.send_modify(|s| s.now_playing.player = Some(Player::Cd));
        sock.write_all(b"{\"event\":\"input\",\"command\":\"fastForward\"}\n")
            .await
            .unwrap();
        assert!(matches!(disc.recv().await, Some(CdAsk::Seek(60_000))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn song() -> NowPlaying {
        NowPlaying {
            elapsed_ms: Some(60_000.0),
            duration_ms: Some(100_000.0),
            playing: Some(false),
            can: MediaCaps::ALL,
            ..Default::default()
        }
    }

    #[test]
    fn a_step_goes_on_from_where_the_song_is_now() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut now = NowPlaying {
            playing: Some(true),
            ..song()
        };
        let mut p = Position::new(&now, start);
        assert_eq!(p.step(15_000.0, &now, at(5)), Some(80_000));
        assert_eq!(p.step(15_000.0, &now, at(6)), Some(96_000));
        assert_eq!(p.step(15_000.0, &now, at(6)), Some(100_000));
        now.elapsed_ms = Some(10_000.0);
        p.follow(&now, at(7));
        now.playing = Some(false);
        p.follow(&now, at(9));
        assert_eq!(p.step(-15_000.0, &now, at(20)), Some(0));
        now.can.seek = false;
        assert_eq!(p.step(15_000.0, &now, at(20)), None);
    }

    #[tokio::test]
    async fn a_car_hears_each_change_once_and_again_after_a_reconnect() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        async fn line(listener: &tokio::net::UnixListener) -> (String, tokio::net::UnixStream) {
            let mut sock = BufReader::new(listener.accept().await.unwrap().0);
            let mut line = String::new();
            sock.read_line(&mut line).await.unwrap();
            (line.trim_end().to_string(), sock.into_inner())
        }

        async fn told(listener: &tokio::net::UnixListener) -> String {
            let (line, mut sock) = line(listener).await;
            sock.write_all(b"{\"ok\":true}\n").await.unwrap();
            line
        }

        let dir = TempDir::new();
        let path = dir.0.join("shared.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let (state, seen) = watch::channel(state(defaults(), Default::default()));
        tokio::spawn(report_playback(Shared::new(&path), seen));
        let empty = r#"track {"title":"","artist":"","album":""}"#;
        let song = r#"track {"title":"Song","artist":"Band","album":""}"#;
        let (asked, feed) = line(&listener).await;
        assert_eq!(asked, "subscribe");
        assert_eq!(told(&listener).await, empty);
        state.send_modify(|s| s.now_playing.playing = Some(true));
        assert_eq!(told(&listener).await, "playback-status playing");
        state.send_modify(|s| {
            s.now_playing.title = Some("Song".into());
            s.now_playing.artist = Some("Band".into());
        });
        assert_eq!(told(&listener).await, song);
        state.send_modify(|s| s.now_playing.elapsed_ms = Some(1000.0));
        state.send_modify(|s| s.now_playing.playing = None);
        state.send_modify(|s| s.now_playing.playing = Some(false));
        assert_eq!(told(&listener).await, "playback-status paused");
        drop(feed);
        let (asked, _feed) = line(&listener).await;
        assert_eq!(asked, "subscribe");
        assert_eq!(told(&listener).await, song);
        assert_eq!(told(&listener).await, "playback-status paused");
    }

    #[test]
    fn carplay_tier_falls_back_to_1080p() {
        let mut cfg = defaults();
        assert_eq!(carplay_tier(&cfg), (1280, 720));
        cfg.projection_width = 0;
        cfg.projection_height = 0;
        assert_eq!(carplay_tier(&cfg), (1920, 1080));
    }

    #[test]
    fn secondary_screens_follow_the_config() {
        let mut cfg = defaults();
        cfg.cluster_screen_active = false;
        cfg.aux_screen_active = false;
        cfg.cluster_screen_width = 800;
        cfg.cluster_screen_height = 480;
        cfg.aux_screen_width = 0;
        cfg.aux_screen_height = 0;
        assert_eq!(
            changed_screens(None, &cfg),
            vec![("cluster", false, Some((800, 480))), ("aux", false, None)],
            "the first state tells the compositor every role"
        );
        assert!(changed_screens(Some(&cfg), &cfg).is_empty());

        let mut on = cfg.clone();
        on.cluster_screen_active = true;
        assert_eq!(
            changed_screens(Some(&cfg), &on),
            vec![("cluster", true, Some((800, 480)))]
        );

        let mut resized = on.clone();
        resized.cluster_screen_width = 1024;
        assert_eq!(
            changed_screens(Some(&on), &resized),
            vec![("cluster", true, Some((1024, 480)))]
        );

        let mut off = resized.clone();
        off.cluster_screen_active = false;
        off.aux_screen_active = true;
        assert_eq!(
            changed_screens(Some(&resized), &off),
            vec![("cluster", false, Some((1024, 480))), ("aux", true, None)]
        );
    }

    #[test]
    fn the_host_lands_on_the_compositor_display() {
        let res = Resources {
            helper: Some(helper::Helper::Process(PathBuf::from("/h"))),
            output: Some(OutputBackend::Process(PathBuf::from("/g"))),
            compositor: Some(PathBuf::from("/c")),
            gstreamer: None,
            templates: Some(PathBuf::from("/t")),
            ui: None,
            installer: None,
        };
        let ui = Ui {
            wayland_display: "wayland-1".into(),
            render_node: Some("/dev/dri/renderD128".into()),
        };
        let process = |launch| match launch {
            Some(Launch::Process(process)) => process,
            _ => panic!("the host should be a program"),
        };
        let launch = process(host_launch(&res, Path::new("/u"), Some(&ui)));
        let get = |k: &str| {
            launch
                .env
                .iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("WAYLAND_DISPLAY"), Some("wayland-1"));
        assert_eq!(get("LIVI_RENDER_NODE"), Some("/dev/dri/renderD128"));
        let gl = cfg!(target_os = "linux").then_some("surfaceless");
        assert_eq!(
            get("GST_GL_WINDOW"),
            gl,
            "EGL without a window only on Linux"
        );
        assert_eq!(launch.log, PathBuf::from("/u/log/output.log"));
        assert_eq!(
            process(host_launch(&res, Path::new("/u"), None))
                .env
                .iter()
                .filter(|(k, _)| k == "WAYLAND_DISPLAY")
                .count(),
            0
        );
        assert!(host_launch(&Resources::in_process(), Path::new("/u"), None).is_none());
    }
}
