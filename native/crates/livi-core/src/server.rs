// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use livi_core_proto::PROTOCOL;
use livi_core_proto::apply;
use livi_core_proto::config::{ColorProfile, Config};
use livi_core_proto::frame::{Decoder, FrameError, encode};
use livi_core_proto::message::{Action, FromCore, MediaControl, ToCore};
use livi_core_proto::state::{Front, Interaction, NowPlaying, Protocol, Screen};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, Notify, broadcast, oneshot, watch};

use livi_output_proto::tracks::{Pick as TrackPick, TrackKind};

use crate::audio::spectrum::Viewer;
use crate::cd::CdAsk;
use crate::devices::Shared;
use crate::dongle::LinkSpeedViewer;
use crate::files::config_file::ConfigFile;
use crate::gnss::clock::Pick;
use crate::hub::{Frame, Hub};
use crate::line::LineAsk;
use crate::local::FilesAsk;
use crate::media::Activity;
use crate::projection::{UiCommand, UiSenders};
use crate::radio::{Band, RadioAsk, Station};
use crate::service::Service;
use crate::system::bluetooth;
use crate::update::UpdateAsk;

/// Sliders send every 100 ms, each NOR flash save takes longer and wears it.
const SAVE_QUIET: Duration = Duration::from_millis(500);

struct ConfigSaves {
    file: ConfigFile,
    wanted: AtomicU64,
    on_disk: std::sync::Mutex<Config>,
}

impl ConfigSaves {
    fn write(&self, hub: &Hub) {
        let next = apply::saved(&hub.config(), &hub.applied_config());
        let mut on_disk = self.on_disk.lock().unwrap_or_else(|e| e.into_inner());
        if *on_disk == next {
            return;
        }
        match self.file.save(&next) {
            Ok(()) => *on_disk = next,
            Err(e) => eprintln!("[core] config not saved: {e}"),
        }
    }
}

pub struct Core {
    pub hub: Arc<Hub>,
    config_saves: Arc<ConfigSaves>,
    config_writes: Mutex<()>,
    pub quit: Arc<Notify>,
    pub restart: AtomicBool,
    pub quit_asked: AtomicBool,
    pub ui_path: watch::Sender<String>,
    pub open_page: broadcast::Sender<String>,
    #[cfg(feature = "kuksa")]
    pub to_car: broadcast::Sender<livi_kuksa::Wish>,
    pub relaunch: std::sync::Mutex<Option<PathBuf>>,
    pub wifi_asks: std::sync::OnceLock<
        tokio::sync::mpsc::UnboundedSender<crate::system::wifi_client::WifiAsk>,
    >,
    asks: UiSenders,
    uid: u32,
    mfi_dir: PathBuf,
    jwt_dir: PathBuf,
    profile_dir: PathBuf,
    pub service: Service,
    pub shared: Shared,
}

impl Core {
    pub fn new(
        hub: Hub,
        config_file: ConfigFile,
        uid: u32,
        quit: Arc<Notify>,
        asks: UiSenders,
    ) -> Self {
        let on_disk = std::sync::Mutex::new(hub.config());
        Self {
            hub: Arc::new(hub),
            config_saves: Arc::new(ConfigSaves {
                file: config_file,
                wanted: AtomicU64::new(0),
                on_disk,
            }),
            config_writes: Mutex::new(()),
            quit,
            restart: AtomicBool::new(false),
            quit_asked: AtomicBool::new(false),
            relaunch: std::sync::Mutex::new(None),
            wifi_asks: std::sync::OnceLock::new(),
            ui_path: watch::channel(String::new()).0,
            open_page: asks.pages.clone(),
            #[cfg(feature = "kuksa")]
            to_car: broadcast::channel(64).0,
            asks,
            uid,
            mfi_dir: PathBuf::new(),
            jwt_dir: PathBuf::new(),
            profile_dir: PathBuf::new(),
            service: Service::default(),
            shared: Shared::new(PathBuf::new()),
        }
    }

    pub fn link_speed_viewers(&self) -> watch::Receiver<usize> {
        self.asks.link_speed_viewers.subscribe()
    }

    pub fn ap_ready(&self) -> &watch::Sender<bool> {
        &self.asks.ap_ready
    }

    pub fn with_mfi(mut self, dir: PathBuf) -> Self {
        self.mfi_dir = dir;
        self
    }

    pub fn with_jwt(mut self, dir: PathBuf) -> Self {
        self.jwt_dir = dir;
        self
    }

    pub fn with_service(mut self, dir: PathBuf) -> Self {
        self.service = Service::new(dir);
        self
    }

    pub fn with_profiles(mut self, dir: PathBuf) -> Self {
        self.profile_dir = dir;
        self
    }

    pub fn with_shared(mut self, shared: Shared) -> Self {
        self.shared = shared;
        self
    }

    pub fn open_app(&self, target: String) {
        let _ = self.asks.commands.send(UiCommand::OpenApp(target));
    }

    pub fn press_key(&self, binding: String) {
        let _ = self.asks.commands.send(UiCommand::PressKey(binding));
    }

    pub async fn refresh_mfi(&self) -> Result<(), String> {
        let view = crate::mfi::read(&self.mfi_dir);
        let files = crate::mfi::digest(&self.mfi_dir);
        self.hub.update(|s| {
            s.mfi = livi_core_proto::state::Mfi {
                chip: s.mfi.chip.take(),
                miss: s.mfi.miss,
                ..view
            }
        });
        if self.hub.config().car_play_mfi_files == files {
            return Ok(());
        }
        self.set_config(&serde_json::json!({ "carPlayMfiFiles": files }))
            .await
    }

    async fn set_color_profile(&self, screen: Screen, profile: ColorProfile) -> Result<(), String> {
        let mut all = self.hub.config().display_profile;
        *all.get_mut(screen) = profile;
        self.set_config(&serde_json::json!({ "displayProfile": all }))
            .await?;
        crate::color_profile::tidy(&self.profile_dir, &all);
        Ok(())
    }

    pub async fn set_config(&self, patch: &Value) -> Result<(), String> {
        let _one_at_a_time = self.config_writes.lock().await;
        let next = self.config_saves.file.patch(&self.hub.config(), patch)?;
        self.hub.update(|s| s.config = next);
        let wanted = self.config_saves.wanted.fetch_add(1, Ordering::SeqCst) + 1;
        let (saves, hub) = (self.config_saves.clone(), self.hub.clone());
        tokio::spawn(async move {
            tokio::time::sleep(SAVE_QUIET).await;
            if saves.wanted.load(Ordering::SeqCst) == wanted {
                saves.write(&hub);
            }
        });
        Ok(())
    }

    pub fn flush_config(&self) {
        self.config_saves.write(&self.hub);
    }

    pub async fn save_on_apply(self: Arc<Self>) {
        let mut applied = self.hub.applied();
        while applied.changed().await.is_ok() {
            self.config_saves.write(&self.hub);
        }
    }

    pub fn activity(&self) -> watch::Receiver<Activity> {
        self.asks.activity.clone()
    }

    pub fn ask_update(&self, ask: UpdateAsk) -> Result<(), String> {
        self.asks
            .update
            .send(ask)
            .map_err(|_| "updates are not available".to_string())
    }

    #[cfg(feature = "net")]
    pub fn relaunch(&self, program: PathBuf) {
        *self.relaunch.lock().unwrap_or_else(|e| e.into_inner()) = Some(program);
        self.restart.store(true, Ordering::SeqCst);
        self.quit.notify_one();
    }

    pub fn media(&self, control: MediaControl) {
        let routed = {
            let state = self.hub.watch();
            let s = state.borrow();
            self.asks.router.media(control, &s, true)
        };
        if !routed {
            let _ = self.asks.commands.send(UiCommand::Media(control));
        }
    }

    fn ask_wifi(&self, ask: crate::system::wifi_client::WifiAsk) -> Result<(), String> {
        self.wifi_asks
            .get()
            .and_then(|asks| asks.send(ask).ok())
            .ok_or_else(|| "the Wi-Fi client is not available".to_string())
    }

    fn bluetooth(&self, mac: String, what: bluetooth::Do) -> Result<(), String> {
        tokio::spawn(bluetooth::act(
            self.hub.clone(),
            self.shared.clone(),
            mac,
            what,
        ));
        Ok(())
    }

    fn ask_radio(&self, ask: RadioAsk) -> Result<(), String> {
        self.asks
            .radio
            .send(ask)
            .map_err(|_| "the radio is not available".to_string())
    }

    fn phone_resume(&self) {
        let radio_on = {
            let state = self.hub.watch();
            let s = state.borrow();
            s.dab.active || s.fm.active || s.line.active || s.cd.active || s.files.active
        };
        let phone_playing = self.asks.router.phone_plays();
        self.asks.router.stop_locals();
        if radio_on && !phone_playing {
            let _ = self
                .asks
                .commands
                .send(UiCommand::Media(MediaControl::PlayPause));
        }
    }

    fn phone_media(&self, control: MediaControl) {
        let play = matches!(control, MediaControl::Play | MediaControl::PlayPause);
        let carplay = self.hub.watch().borrow().sessions.active == Some(Protocol::Carplay);
        let app = self.asks.router.phone_app().filter(|_| play && carplay);
        let Some(url) = app.as_ref().and_then(music_url) else {
            let _ = self.asks.commands.send(UiCommand::Media(control));
            return;
        };
        println!("[core] a car source played last, the phone opens {url}");
        let _ = self.open_page.send("/projection".into());
        self.open_app(url);
    }

    fn hold_clock(&self, pick: Pick) {
        let _ = self.asks.commands.send(UiCommand::HoldClock(pick));
    }

    fn local_video(&self) -> bool {
        let state = self.hub.watch();
        let s = state.borrow();
        s.files.video && s.front.main != Front::Projection
    }

    fn ask_track(&self, ask: crate::video_tracks::TrackAsk) -> Result<(), String> {
        self.asks
            .tracks
            .send(ask)
            .map_err(|_| "no video".to_string())
    }

    fn ask_files(&self, ask: FilesAsk) -> Result<(), String> {
        self.asks
            .files
            .send(ask)
            .map_err(|_| "the file player is not available".to_string())
    }

    fn ask_cd(&self, ask: CdAsk) -> Result<(), String> {
        self.asks
            .cd
            .send(ask)
            .map_err(|_| "the cd player is not available".to_string())
    }

    fn ask_line(&self, ask: LineAsk) -> Result<(), String> {
        self.asks
            .line
            .send(ask)
            .map_err(|_| "the line input is not available".to_string())
    }

    pub fn goodbye(&self) -> oneshot::Receiver<()> {
        let (done, heard) = oneshot::channel();
        let _ = self.asks.goodbye.send(done);
        heard
    }

    pub async fn act(&self, action: Action) -> Result<(), String> {
        if matches!(
            action,
            Action::DabPause
                | Action::DabStop
                | Action::LinePause
                | Action::CdPause
                | Action::FilesPause
        ) {
            self.asks.router.let_go();
        }
        match action {
            Action::SetConfig { patch } => self.set_config(&patch).await,
            Action::Quit => {
                self.quit_asked.store(true, Ordering::SeqCst);
                self.quit.notify_one();
                Ok(())
            }
            Action::Restart => {
                self.restart.store(true, Ordering::SeqCst);
                self.quit.notify_one();
                Ok(())
            }
            Action::Show { screen, front } => {
                self.asks.wants.send_modify(|w| *w.get_mut(screen) = front);
                Ok(())
            }
            Action::Media { control } => {
                self.media(control);
                Ok(())
            }
            Action::PhoneMedia { control } => {
                self.phone_media(control);
                Ok(())
            }
            Action::ImportMfi { file, path } => {
                match crate::mfi::import(&self.mfi_dir, file, std::path::Path::new(&path)) {
                    Ok(()) => self.refresh_mfi().await,
                    Err(e) => {
                        self.hub.update(|s| s.mfi.error = Some(e.clone()));
                        Err(e)
                    }
                }
            }
            Action::RemoveMfi { file } => {
                crate::mfi::remove(&self.mfi_dir, file)?;
                self.refresh_mfi().await
            }
            Action::ImportColorProfile { screen, path } => {
                let (dir, source) = (self.profile_dir.clone(), PathBuf::from(path));
                let read = tokio::task::spawn_blocking(move || {
                    crate::color_profile::import(&dir, &source)
                })
                .await
                .map_err(|e| e.to_string())?;
                self.hub.update(|s| {
                    *s.system.color_profile_error.get_mut(screen) = read.as_ref().err().cloned();
                });
                self.set_color_profile(screen, read?).await
            }
            Action::RemoveColorProfile { screen } => {
                self.hub
                    .update(|s| *s.system.color_profile_error.get_mut(screen) = None);
                self.set_color_profile(screen, ColorProfile::default())
                    .await
            }
            Action::CreateApiToken => {
                let token = crate::vehicle::viss::auth::issue(&self.jwt_dir)?;
                self.hub.update(|s| s.api_token = Some(token));
                Ok(())
            }
            Action::DeleteApiToken => {
                crate::vehicle::viss::auth::revoke(&self.jwt_dir)?;
                self.hub.update(|s| s.api_token = None);
                Ok(())
            }
            Action::ResetService => self.service.reset(&self.hub),
            Action::DabScan => self.ask_radio(RadioAsk::Scan(Band::Dab)),
            Action::WifiScan => self.ask_wifi(crate::system::wifi_client::WifiAsk::Scan),
            Action::WifiConnect { ssid, password } => {
                self.ask_wifi(crate::system::wifi_client::WifiAsk::Join { ssid, password })
            }
            Action::WifiForget { ssid } => {
                self.ask_wifi(crate::system::wifi_client::WifiAsk::Forget { ssid })
            }
            Action::FmScan => self.ask_radio(RadioAsk::Scan(Band::Fm)),
            Action::DabStopScan => self.ask_radio(RadioAsk::StopScan),
            Action::DabRefreshLogos => self.ask_radio(RadioAsk::RefreshLogos),
            Action::DabPlay { service_id } => {
                self.ask_radio(RadioAsk::Play(Station::dab(service_id)))
            }
            Action::FmPlay { khz } => self.ask_radio(RadioAsk::Play(Station::fm(khz))),
            Action::FmSeek { up } => self.ask_radio(RadioAsk::Seek { up }),
            Action::DabResume => self.ask_radio(RadioAsk::Resume(Some(Band::Dab))),
            Action::FmResume => self.ask_radio(RadioAsk::Resume(Some(Band::Fm))),
            Action::DabPause => self.ask_radio(RadioAsk::Pause),
            Action::DabStop => self.ask_radio(RadioAsk::Stop),
            Action::PhoneResume => {
                self.phone_resume();
                Ok(())
            }
            Action::LineResume => self.ask_line(LineAsk::Resume),
            Action::LinePause => self.ask_line(LineAsk::Pause),
            Action::CdResume => self.ask_cd(CdAsk::Resume),
            Action::CdPause => self.ask_cd(CdAsk::Pause),
            Action::CdTrack { track } => self.ask_cd(CdAsk::Track(track)),
            Action::CdSeek { ms } => self.ask_cd(CdAsk::Seek(ms)),
            Action::CdShuffle => self.ask_cd(CdAsk::Shuffle),
            Action::CdRepeat => self.ask_cd(CdAsk::Repeat),
            Action::CdEject => self.ask_cd(CdAsk::Eject),
            Action::FilesOpen { path } => self.ask_files(FilesAsk::Open(path)),
            Action::FilesPlay { path } => self.ask_files(FilesAsk::Play(path)),
            Action::FilesResume => self.ask_files(FilesAsk::Resume),
            Action::FilesPause => self.ask_files(FilesAsk::Pause),
            Action::FilesSeek { ms } => self.ask_files(FilesAsk::Seek(ms)),
            Action::FilesShuffle => self.ask_files(FilesAsk::Shuffle),
            Action::FilesRepeat => self.ask_files(FilesAsk::Repeat),
            Action::DabFavorite {
                service_id,
                favorite,
            } => self.ask_radio(RadioAsk::Favorite {
                station: Station::dab(service_id),
                favorite,
            }),
            Action::FmFavorite { khz, favorite } => self.ask_radio(RadioAsk::Favorite {
                station: Station::fm(khz),
                favorite,
            }),
            Action::DabHide { service_id, hidden } => self.ask_radio(RadioAsk::Hide {
                station: Station::dab(service_id),
                hidden,
            }),
            Action::FmHide { khz, hidden } => self.ask_radio(RadioAsk::Hide {
                station: Station::fm(khz),
                hidden,
            }),
            Action::DabMove { service_id, by } => self.ask_radio(RadioAsk::Move {
                station: Station::dab(service_id),
                by,
            }),
            Action::FmMove { khz, by } => self.ask_radio(RadioAsk::Move {
                station: Station::fm(khz),
                by,
            }),
            Action::Seek { position_ms } => {
                let _ = self.asks.commands.send(UiCommand::Seek(position_ms));
                Ok(())
            }
            Action::VideoPlay { playing } if self.local_video() => self.ask_files(if playing {
                FilesAsk::Resume
            } else {
                FilesAsk::Pause
            }),
            Action::VideoSeek { position_ms } if self.local_video() => {
                self.ask_files(FilesAsk::Seek(position_ms))
            }
            Action::VideoAudioTrack { index } => {
                self.ask_track((TrackKind::Audio, TrackPick::At(index)))
            }
            Action::VideoSubtitles { index } => self.ask_track((
                TrackKind::Subtitles,
                index.map_or(TrackPick::Off, TrackPick::At),
            )),
            Action::VideoClose if self.local_video() => self.ask_files(FilesAsk::Close),
            Action::VideoPlay { playing } => {
                let _ = self.asks.commands.send(UiCommand::VideoPlay(playing));
                Ok(())
            }
            Action::VideoSeek { position_ms } => {
                let _ = self.asks.commands.send(UiCommand::VideoSeek(position_ms));
                Ok(())
            }
            Action::VideoClose => {
                let _ = self.asks.commands.send(UiCommand::VideoClose);
                Ok(())
            }
            Action::NextDevice => {
                let _ = self.asks.commands.send(UiCommand::NextDevice);
                Ok(())
            }
            Action::SelectClusterLayout { layout } => {
                let _ = self
                    .asks
                    .commands
                    .send(UiCommand::SelectClusterLayout(layout));
                Ok(())
            }
            Action::StepClusterLayout { by } => {
                let _ = self.asks.commands.send(UiCommand::StepClusterLayout(by));
                Ok(())
            }
            Action::SetDate { year, month, day } => {
                self.hold_clock(Pick::Date { year, month, day });
                Ok(())
            }
            Action::SetTime {
                hour,
                minute,
                second,
            } => {
                self.hold_clock(Pick::Time {
                    hour,
                    minute,
                    second,
                });
                Ok(())
            }
            Action::MoveClusterLayout { layout, by } => {
                let _ = self
                    .asks
                    .commands
                    .send(UiCommand::MoveClusterLayout(layout, by));
                Ok(())
            }
            Action::ShowClusterLayout { layout, on } => {
                let _ = self
                    .asks
                    .commands
                    .send(UiCommand::ShowClusterLayout(layout, on));
                Ok(())
            }
            Action::SelectDevice { id } => {
                let _ = self.asks.commands.send(UiCommand::SelectDevice(id));
                Ok(())
            }
            Action::ForgetDevice { id } => {
                let _ = self.asks.commands.send(UiCommand::ForgetDevice(id));
                Ok(())
            }
            Action::ConnectDevice { id } => {
                tokio::spawn(self.shared.clone().connect_paired(id));
                Ok(())
            }
            Action::BtScan => {
                tokio::spawn(bluetooth::scan(self.hub.clone(), self.shared.clone()));
                Ok(())
            }
            Action::BtPair { mac } => self.bluetooth(mac, bluetooth::Do::Pair),
            Action::BtConnect { mac } => self.bluetooth(mac, bluetooth::Do::Connect),
            Action::BtDisconnect { mac } => self.bluetooth(mac, bluetooth::Do::Disconnect),
            Action::BtPin { pin } => {
                self.hub.update(|s| s.system.bluetooth.pin = None);
                tokio::spawn(bluetooth::enter_pin(self.shared.clone(), pin));
                Ok(())
            }
            Action::BtForget { mac } => {
                let known = self
                    .hub
                    .watch()
                    .borrow()
                    .devices
                    .iter()
                    .any(|d| d.id.eq_ignore_ascii_case(&mac));
                if known {
                    let _ = self.asks.commands.send(UiCommand::ForgetDevice(mac));
                } else {
                    tokio::spawn(bluetooth::forget(
                        self.hub.clone(),
                        self.shared.clone(),
                        mac,
                    ));
                }
                Ok(())
            }
            Action::AnswerPairing { id, accept } => {
                self.hub.update(|s| crate::pairing::close(s, id));
                let answer = if accept { "yes" } else { "no" };
                tokio::spawn(crate::pairing::answer(self.shared.clone(), id, answer));
                Ok(())
            }
            Action::AnswerRestart { accept } => {
                let mut asked = false;
                self.hub.update(|s| {
                    if matches!(s.interaction, Some(Interaction::Restart { .. })) {
                        asked = true;
                        self.restart.fetch_or(accept, Ordering::SeqCst);
                        s.interaction = None;
                    }
                });
                if asked && accept {
                    self.quit.notify_one();
                }
                Ok(())
            }
            Action::ApplySettings => {
                let _ = self.asks.commands.send(UiCommand::ApplySettings);
                Ok(())
            }
            Action::SetDongleRadio { radio, on } => {
                let _ = self.asks.dongle.send((radio, on));
                Ok(())
            }
            Action::CheckUpdate => self.ask_update(UpdateAsk::Check),
            Action::DownloadUpdate => self.ask_update(UpdateAsk::Download),
            Action::InstallUpdate => self.ask_update(UpdateAsk::Install),
            Action::AbortUpdate => self.ask_update(UpdateAsk::Abort),
        }
    }
}

pub async fn serve(core: Arc<Core>, listener: UnixListener) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let core = core.clone();
                tokio::spawn(async move {
                    if let Err(e) = client(core, stream).await {
                        println!("[core] client gone: {e}");
                    }
                });
            }
            Err(e) => {
                eprintln!("[core] accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn send(wr: &mut OwnedWriteHalf, msg: &FromCore) -> io::Result<()> {
    let frame = encode(msg).map_err(io::Error::other)?;
    wr.write_all(&frame).await
}

async fn welcome(core: &Core, wr: &mut OwnedWriteHalf) -> io::Result<broadcast::Receiver<Frame>> {
    let (msg, patches) = core.hub.welcome();
    send(wr, &msg).await?;
    Ok(patches)
}

async fn next_spectrum(viewer: &mut Option<Viewer>) -> Frame {
    match viewer {
        Some(v) => v.next().await,
        None => std::future::pending().await,
    }
}

async fn client(core: Arc<Core>, stream: UnixStream) -> io::Result<()> {
    let peer = stream.peer_cred()?.uid();
    if peer != core.uid {
        println!("[core] refused a client of uid {peer}");
        return Ok(());
    }
    let (mut rd, mut wr) = stream.into_split();
    let mut dec = Decoder::new();
    let mut buf = vec![0u8; 8192];

    let hello = loop {
        if let Some(msg) = dec.next_message::<ToCore>() {
            break msg.map_err(io::Error::other)?;
        }
        let n = rd.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        dec.push(&buf[..n]);
    };
    let ToCore::Hello { protocol, client } = hello else {
        let reason = "the first message has to be hello".into();
        return send(&mut wr, &FromCore::Refused { reason }).await;
    };
    if protocol != PROTOCOL {
        let reason = format!("core speaks protocol {PROTOCOL}, not {protocol}");
        return send(&mut wr, &FromCore::Refused { reason }).await;
    }
    println!("[core] {client} connected");
    let mut pages = core.open_page.subscribe();
    let mut keys = core.asks.ui_keys.subscribe();
    let mut patches = welcome(&core, &mut wr).await?;
    let mut viewer: Option<Viewer> = None;
    let mut link_speed_viewer: Option<LinkSpeedViewer> = None;

    loop {
        tokio::select! {
            read = rd.read(&mut buf) => {
                let n = read?;
                if n == 0 {
                    break;
                }
                dec.push(&buf[..n]);
                while let Some(msg) = dec.next_message::<ToCore>() {
                    match msg {
                        Ok(ToCore::Resync) => patches = welcome(&core, &mut wr).await?,
                        Ok(ToCore::Action { id, action }) => {
                            let error = core.act(action).await.err();
                            send(&mut wr, &FromCore::Reply { id, error }).await?;
                        }
                        Ok(ToCore::Input { input }) => {
                            let _ = core.asks.input.send(input);
                        }
                        Ok(ToCore::Spectrum { on: true }) => {
                            viewer.get_or_insert_with(|| core.asks.spectrum.watch());
                        }
                        Ok(ToCore::Spectrum { on: false }) => viewer = None,
                        Ok(ToCore::LinkSpeed { on: true }) => {
                            link_speed_viewer.get_or_insert_with(|| {
                                LinkSpeedViewer::new(&core.asks.link_speed_viewers)
                            });
                        }
                        Ok(ToCore::LinkSpeed { on: false }) => link_speed_viewer = None,
                        Ok(ToCore::Blur(blur)) => {
                            let _ = core.asks.blur.send(blur);
                        }
                        Ok(ToCore::Path { path }) => {
                            core.ui_path.send_replace(path);
                        }
                        Ok(ToCore::Hello { .. }) => {}
                        Err(FrameError::Json(e)) => println!("[core] {client} sent a broken frame: {e}"),
                        Err(e @ FrameError::TooLarge(_)) => return Err(io::Error::other(e)),
                    }
                }
            }
            patch = patches.recv() => match patch {
                Ok(frame) => wr.write_all(&frame).await?,
                Err(broadcast::error::RecvError::Lagged(_)) => patches = welcome(&core, &mut wr).await?,
                Err(broadcast::error::RecvError::Closed) => break,
            },
            frame = next_spectrum(&mut viewer) => wr.write_all(&frame).await?,
            page = pages.recv() => match page {
                Ok(path) => send(&mut wr, &FromCore::OpenPage { path }).await?,
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
            key = keys.recv() => match key {
                Ok(name) => send(&mut wr, &FromCore::Key { name }).await?,
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
    println!("[core] {client} disconnected");
    Ok(())
}

fn music_url(app: &NowPlaying) -> Option<String> {
    let apple = app
        .app_bundle
        .as_deref()
        .and_then(|b| b.strip_prefix("com.apple."));
    let name = apple.or(app.app.as_deref())?;
    let scheme: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    (!scheme.is_empty()).then(|| format!("{scheme}:"))
}

#[cfg(test)]
pub(crate) mod tests {
    use livi_core_proto::patch::PatchOp;
    use livi_core_proto::state::{Front, PerScreen, State};
    use serde_json::json;

    use super::*;
    use crate::files::config_file::defaults;

    use crate::files::config_file::tests::TempDir;

    struct Peer {
        stream: UnixStream,
        dec: Decoder,
    }

    impl Peer {
        async fn connect(path: &std::path::Path) -> Self {
            Self {
                stream: UnixStream::connect(path).await.unwrap(),
                dec: Decoder::new(),
            }
        }

        async fn send(&mut self, msg: &ToCore) {
            self.stream.write_all(&encode(msg).unwrap()).await.unwrap();
        }

        async fn recv(&mut self) -> Option<FromCore> {
            let mut buf = [0u8; 4096];
            loop {
                if let Some(msg) = self.dec.next_message() {
                    return Some(msg.unwrap());
                }
                let read = self.stream.read(&mut buf);
                let n = tokio::time::timeout(Duration::from_secs(5), read)
                    .await
                    .unwrap()
                    .unwrap();
                if n == 0 {
                    return None;
                }
                self.dec.push(&buf[..n]);
            }
        }

        async fn hello(path: &std::path::Path) -> Self {
            let mut peer = Self::connect(path).await;
            peer.send(&ToCore::Hello {
                protocol: PROTOCOL,
                client: "test".into(),
            })
            .await;
            assert!(matches!(
                peer.recv().await,
                Some(FromCore::Welcome { rev: 0, .. })
            ));
            peer
        }
    }

    fn start(dir: &TempDir) -> (Arc<Core>, std::path::PathBuf) {
        let (core, path, _, _, _) = start_with_asks(dir);
        (core, path)
    }

    pub(crate) fn start_with_asks(
        dir: &TempDir,
    ) -> (
        Arc<Core>,
        std::path::PathBuf,
        crate::projection::UiAsks,
        crate::projection::DongleAsks,
        crate::projection::UpdateAsks,
    ) {
        let livi = PerScreen {
            main: Front::Livi,
            cluster: Front::Livi,
            aux: Front::Livi,
        };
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
            system: Default::default(),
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
            api_token: None,
            mfi: Default::default(),
            config: defaults(),
        });
        let file = ConfigFile::new(dir.0.join("config.json"), dir.0.join("backup.json"));
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let (senders, asks, dongle, update) = crate::projection::ui_channels(livi);
        let core = Arc::new(Core::new(hub, file, uid, Arc::new(Notify::new()), senders));
        let path = dir.0.join("core.sock");
        let listener = UnixListener::bind(&path).unwrap();
        tokio::spawn(serve(core.clone(), listener));
        (core, path, asks, dongle, update)
    }

    #[tokio::test]
    async fn leaving_the_radio_for_the_phone_plays_the_phone() {
        use livi_core_proto::message::MediaControl;

        let dir = TempDir::new();
        let (core, path, mut asks, _dongle, _update) = start_with_asks(&dir);
        let mut radio = asks.router.register(crate::media::Kind::Radio);
        let mut ui = Peer::hello(&path).await;
        core.hub.update(|s| s.dab.active = true);
        assert!(matches!(ui.recv().await, Some(FromCore::Patch { .. })));
        ui.send(&ToCore::Action {
            id: 1,
            action: Action::PhoneResume,
        })
        .await;
        assert_eq!(
            ui.recv().await,
            Some(FromCore::Reply { id: 1, error: None })
        );
        assert_eq!(radio.recv().await, Some(crate::media::Command::Stop));
        assert_eq!(
            asks.commands.recv().await,
            Some(UiCommand::Media(MediaControl::PlayPause))
        );
    }

    #[test]
    fn the_phone_app_opens_by_the_name_the_phone_reports() {
        let app = |name: &str, bundle: &str| NowPlaying {
            app: Some(name.into()),
            app_bundle: Some(bundle.into()),
            ..NowPlaying::default()
        };
        assert_eq!(
            music_url(&app("Spotify", "com.spotify.client")).as_deref(),
            Some("spotify:")
        );
        assert_eq!(
            music_url(&app("YouTube Music", "com.google.ios.youtubemusic")).as_deref(),
            Some("youtubemusic:")
        );
        assert_eq!(
            music_url(&app("Musik", "com.apple.Music")).as_deref(),
            Some("music:")
        );
        assert_eq!(music_url(&NowPlaying::default()), None);
    }

    #[tokio::test]
    async fn the_phone_page_steers_the_phone_while_the_radio_plays() {
        use livi_core_proto::message::MediaControl;

        let dir = TempDir::new();
        let (core, path, mut asks, _dongle, _update) = start_with_asks(&dir);
        let mut ui = Peer::hello(&path).await;
        core.hub.update(|s| {
            s.dab.active = true;
            s.dab.playing = true;
        });
        assert!(matches!(ui.recv().await, Some(FromCore::Patch { .. })));
        ui.send(&ToCore::Action {
            id: 1,
            action: Action::PhoneMedia {
                control: MediaControl::Next,
            },
        })
        .await;
        assert_eq!(
            ui.recv().await,
            Some(FromCore::Reply { id: 1, error: None })
        );
        assert_eq!(
            asks.commands.recv().await,
            Some(UiCommand::Media(MediaControl::Next))
        );
        assert!(asks.radio.as_mut().unwrap().try_recv().is_err());
    }

    #[tokio::test]
    async fn what_the_ui_asks_reaches_the_services() {
        use livi_core_proto::input::Input;
        use livi_core_proto::message::MediaControl;
        use livi_core_proto::state::Screen;

        let dir = TempDir::new();
        let (_core, path, mut asks, mut dongle, mut update) = start_with_asks(&dir);
        let mut ui = Peer::hello(&path).await;
        let show = Action::Show {
            screen: Screen::Main,
            front: Front::Projection,
        };
        ui.send(&ToCore::Action {
            id: 1,
            action: show,
        })
        .await;
        assert_eq!(
            ui.recv().await,
            Some(FromCore::Reply { id: 1, error: None })
        );
        assert_eq!(asks.wants.borrow().main, Front::Projection);
        let next = Action::Media {
            control: MediaControl::Next,
        };
        ui.send(&ToCore::Action {
            id: 2,
            action: next,
        })
        .await;
        assert_eq!(
            ui.recv().await,
            Some(FromCore::Reply { id: 2, error: None })
        );
        assert_eq!(
            asks.commands.recv().await,
            Some(UiCommand::Media(MediaControl::Next))
        );
        ui.send(&ToCore::Action {
            id: 3,
            action: Action::NextDevice,
        })
        .await;
        assert_eq!(
            ui.recv().await,
            Some(FromCore::Reply { id: 3, error: None })
        );
        assert_eq!(asks.commands.recv().await, Some(UiCommand::NextDevice));
        ui.send(&ToCore::Action {
            id: 9,
            action: Action::Seek { position_ms: 61000 },
        })
        .await;
        assert_eq!(
            ui.recv().await,
            Some(FromCore::Reply { id: 9, error: None })
        );
        assert_eq!(asks.commands.recv().await, Some(UiCommand::Seek(61000)));
        for (id, action, ask) in [
            (
                10,
                Action::SelectClusterLayout { layout: "a".into() },
                UiCommand::SelectClusterLayout("a".into()),
            ),
            (
                11,
                Action::StepClusterLayout { by: -1 },
                UiCommand::StepClusterLayout(-1),
            ),
            (
                12,
                Action::MoveClusterLayout {
                    layout: "a".into(),
                    by: 1,
                },
                UiCommand::MoveClusterLayout("a".into(), 1),
            ),
            (
                13,
                Action::ShowClusterLayout {
                    layout: "a".into(),
                    on: false,
                },
                UiCommand::ShowClusterLayout("a".into(), false),
            ),
        ] {
            ui.send(&ToCore::Action { id, action }).await;
            assert_eq!(ui.recv().await, Some(FromCore::Reply { id, error: None }));
            assert_eq!(asks.commands.recv().await, Some(ask));
        }
        let radio = Action::SetDongleRadio {
            radio: livi_core_proto::message::Radio::Bt,
            on: true,
        };
        ui.send(&ToCore::Action {
            id: 4,
            action: radio,
        })
        .await;
        assert_eq!(
            ui.recv().await,
            Some(FromCore::Reply { id: 4, error: None })
        );
        assert_eq!(
            dongle.radios.recv().await,
            Some((livi_core_proto::message::Radio::Bt, true))
        );
        for (id, action, ask) in [
            (5, Action::CheckUpdate, UpdateAsk::Check),
            (6, Action::DownloadUpdate, UpdateAsk::Download),
            (7, Action::InstallUpdate, UpdateAsk::Install),
            (8, Action::AbortUpdate, UpdateAsk::Abort),
        ] {
            ui.send(&ToCore::Action { id, action }).await;
            assert_eq!(ui.recv().await, Some(FromCore::Reply { id, error: None }));
            assert_eq!(update.recv().await, Some(ask));
        }
        let key = Input::Key {
            code: "KeyA".into(),
            down: true,
        };
        ui.send(&ToCore::Input { input: key.clone() }).await;
        ui.send(&ToCore::Path {
            path: "/media".into(),
        })
        .await;
        assert_eq!(asks.input.recv().await, Some(key));
    }

    #[tokio::test]
    async fn a_page_the_api_asked_for_reaches_every_client() {
        let dir = TempDir::new();
        let (core, path) = start(&dir);
        let mut main = Peer::hello(&path).await;
        let mut cluster = Peer::hello(&path).await;
        core.open_page.send("/media".into()).unwrap();
        let page = Some(FromCore::OpenPage {
            path: "/media".into(),
        });
        assert_eq!(main.recv().await, page);
        assert_eq!(cluster.recv().await, page);
    }

    async fn wait_for(done: impl Fn() -> bool) {
        for _ in 0..1000 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("never happened");
    }

    #[tokio::test]
    async fn a_client_gets_spectrum_frames_while_it_draws_them() {
        let dir = TempDir::new();
        let (core, path) = start(&dir);
        let feed = core.asks.spectrum.clone();
        let mut drawing = Peer::hello(&path).await;
        let mut other = Peer::hello(&path).await;
        drawing.send(&ToCore::Spectrum { on: true }).await;
        drawing.send(&ToCore::Spectrum { on: true }).await;
        wait_for(|| feed.viewing() == 1).await;
        feed.publish(vec![0.5]);
        assert_eq!(
            drawing.recv().await,
            Some(FromCore::Spectrum { bands: vec![0.5] })
        );

        drawing.send(&ToCore::Spectrum { on: false }).await;
        wait_for(|| feed.viewing() == 0).await;
        other.send(&ToCore::Spectrum { on: true }).await;
        wait_for(|| feed.viewing() == 1).await;
        drop(other);
        wait_for(|| feed.viewing() == 0).await;
    }

    #[tokio::test]
    async fn the_dongle_is_asked_for_rates_while_a_client_shows_the_link_speed() {
        let dir = TempDir::new();
        let (_core, path, _, dongle, _) = start_with_asks(&dir);
        let viewers = dongle.link_speed_viewers;
        let mut settings = Peer::hello(&path).await;
        let mut other = Peer::hello(&path).await;
        settings.send(&ToCore::LinkSpeed { on: true }).await;
        settings.send(&ToCore::LinkSpeed { on: true }).await;
        wait_for(|| *viewers.borrow() == 1).await;

        settings.send(&ToCore::LinkSpeed { on: false }).await;
        wait_for(|| *viewers.borrow() == 0).await;
        other.send(&ToCore::LinkSpeed { on: true }).await;
        wait_for(|| *viewers.borrow() == 1).await;
        drop(other);
        wait_for(|| *viewers.borrow() == 0).await;
    }

    #[tokio::test]
    async fn a_config_change_reaches_every_client_and_the_file() {
        let dir = TempDir::new();
        let (core, path) = start(&dir);
        let mut ui = Peer::hello(&path).await;
        let mut dash = Peer::hello(&path).await;

        let action = Action::SetConfig {
            patch: json!({ "huVolume": 0.5 }),
        };
        ui.send(&ToCore::Action { id: 1, action }).await;

        let set = PatchOp::Set {
            path: vec!["config".into(), "huVolume".into()],
            value: json!(0.5),
        };
        let patch = FromCore::Patch {
            rev: 1,
            ops: vec![set],
        };
        let first = ui.recv().await.unwrap();
        let second = ui.recv().await.unwrap();
        assert!([&first, &second].contains(&&patch));
        assert!([&first, &second].contains(&&FromCore::Reply { id: 1, error: None }));
        assert_eq!(dash.recv().await, Some(patch));

        core.flush_config();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.0.join("config.json")).unwrap())
                .unwrap();
        assert_eq!(saved["huVolume"], 0.5);
    }

    #[tokio::test]
    async fn a_setting_that_waits_for_apply_is_saved_once_applied() {
        use crate::files::config_file::HostFacts;

        let dir = TempDir::new();
        let (core, _path) = start(&dir);
        let on_disk = || {
            ConfigFile::new(dir.0.join("config.json"), dir.0.join("backup.json")).load(&HostFacts {
                car_name: None,
                panel: None,
            })
        };
        core.set_config(&json!({ "huVolume": 0.5, "screenWidthMm": { "main": 344 } }))
            .await
            .unwrap();
        core.flush_config();
        assert_eq!(on_disk().hu_volume, 0.5);
        assert_eq!(on_disk().screen_width_mm.main, 0);

        core.hub.apply(core.hub.config());
        core.flush_config();
        assert_eq!(on_disk().screen_width_mm.main, 344);
    }

    #[tokio::test]
    async fn a_bad_action_gets_an_error_and_changes_nothing() {
        let dir = TempDir::new();
        let (core, path) = start(&dir);
        let mut ui = Peer::hello(&path).await;

        let action = Action::SetConfig {
            patch: json!({ "huVolume": "loud" }),
        };
        ui.send(&ToCore::Action { id: 2, action }).await;
        assert!(matches!(
            ui.recv().await,
            Some(FromCore::Reply {
                id: 2,
                error: Some(_)
            })
        ));

        ui.send(&ToCore::Action {
            id: 3,
            action: Action::InstallUpdate,
        })
        .await;
        assert_eq!(
            ui.recv().await,
            Some(FromCore::Reply {
                id: 3,
                error: Some("updates are not available".into())
            })
        );
        assert_eq!(core.hub.config().hu_volume, 0.95);
    }

    #[tokio::test]
    async fn resync_sends_the_whole_state_again() {
        let dir = TempDir::new();
        let (core, path) = start(&dir);
        let mut ui = Peer::hello(&path).await;
        core.hub.update(|s| s.front.main = Front::Projection);
        assert!(matches!(
            ui.recv().await,
            Some(FromCore::Patch { rev: 1, .. })
        ));

        ui.send(&ToCore::Resync).await;
        match ui.recv().await {
            Some(FromCore::Welcome { rev, state, .. }) => {
                assert_eq!(rev, 1);
                assert_eq!(state.front.main, Front::Projection);
            }
            other => panic!("expected a welcome, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_client_on_another_protocol_is_refused() {
        let dir = TempDir::new();
        let (_core, path) = start(&dir);
        let mut old = Peer::connect(&path).await;
        old.send(&ToCore::Hello {
            protocol: PROTOCOL + 1,
            client: "old".into(),
        })
        .await;
        assert!(matches!(old.recv().await, Some(FromCore::Refused { .. })));
        assert_eq!(old.recv().await, None);

        let mut rude = Peer::connect(&path).await;
        rude.send(&ToCore::Resync).await;
        assert!(matches!(rude.recv().await, Some(FromCore::Refused { .. })));
    }

    #[tokio::test]
    async fn restart_is_a_quit_that_asks_to_come_back() {
        let dir = TempDir::new();
        let (core, path) = start(&dir);
        let mut ui = Peer::hello(&path).await;
        let quit = core.quit.notified();
        ui.send(&ToCore::Action {
            id: 4,
            action: Action::Restart,
        })
        .await;
        assert_eq!(
            ui.recv().await,
            Some(FromCore::Reply { id: 4, error: None })
        );
        tokio::time::timeout(Duration::from_secs(5), quit)
            .await
            .unwrap();
        assert!(core.restart.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn quit_is_answered_then_announced() {
        let dir = TempDir::new();
        let (core, path) = start(&dir);
        let mut ui = Peer::hello(&path).await;
        let quit = core.quit.notified();
        ui.send(&ToCore::Action {
            id: 9,
            action: Action::Quit,
        })
        .await;
        assert_eq!(
            ui.recv().await,
            Some(FromCore::Reply { id: 9, error: None })
        );
        tokio::time::timeout(Duration::from_secs(5), quit)
            .await
            .unwrap();
    }
}
