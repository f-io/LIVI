// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use livi_aa_stack::config::Codecs;
use livi_aa_stack::discovery::VideoCodec as AaCodec;
use livi_aa_stack::helper_sock::AaHelperSock;
use livi_aa_stack::manager::SessionId;
use livi_aa_stack::media::{AaMedia, AudioKind, AudioOutput};
use livi_core_proto::state::State;
use livi_media::output::{self, FeedTarget, Output};
use livi_media::planes::{ClusterPlanes, Crop, MainPlane, crop_for};
use livi_output_proto::{PLANE_CLUSTER_RECV, PLANE_MAIN, Probe, VideoCodec};
use tokio::sync::{broadcast, mpsc, watch};

use crate::devices::Shared;
use crate::projection::hands_free::{Back, Io};

const SCO_RATE: u32 = 8000;
const SCO_CHANNELS: u32 = 1;
const CALL_TAG: &str = "call";

pub fn codecs(probe: &Probe) -> Codecs {
    Codecs {
        hevc: crate::projection::carplay::offers_hevc(probe),
        vp9: probe.get(VideoCodec::Vp9).hw,
        av1: probe.get(VideoCodec::Av1).hw,
    }
}

fn codec(c: AaCodec) -> VideoCodec {
    match c {
        AaCodec::H264 => VideoCodec::H264,
        AaCodec::H265 => VideoCodec::H265,
        AaCodec::Vp9 => VideoCodec::Vp9,
        AaCodec::Av1 => VideoCodec::Av1,
    }
}

pub fn to_stream(x: f64, y: f64, crop: Option<&Crop>) -> (f64, f64) {
    match crop {
        Some(c) if c.tier_w > 0.0 && c.tier_h > 0.0 => (
            (c.crop_l + x * c.vis_w) / c.tier_w,
            (c.crop_t + y * c.vis_h) / c.tier_h,
        ),
        _ => (x, y),
    }
}

type OutputKey = (AudioKind, u32, u32, String);

fn lock(audio: &Mutex<Audio>) -> MutexGuard<'_, Audio> {
    audio.lock().unwrap_or_else(|e| e.into_inner())
}

fn config_level(state: &State, kind: AudioKind) -> f64 {
    let cfg = &state.config;
    match kind {
        AudioKind::Media => cfg.audio_volume,
        AudioKind::Alert => cfg.nav_volume,
        AudioKind::Speech => cfg.voice_assistant_volume,
        AudioKind::Call => cfg.call_volume,
    }
}

#[derive(Default)]
struct Audio {
    outputs: Vec<AudioOutput>,
    opening: Vec<OutputKey>,
    keys: HashMap<u32, OutputKey>,
    levels: HashMap<AudioKind, f64>,
    call_active: bool,
}

#[derive(Default)]
struct Feeds {
    active: bool,
    video: BTreeMap<bool, u32>,
    codecs: BTreeMap<bool, VideoCodec>,
    tiers: BTreeMap<bool, (u32, u32)>,
    audio: BTreeMap<u32, u32>,
}

#[derive(Default)]
struct Sessions {
    feeds: HashMap<SessionId, Feeds>,
    front: Option<SessionId>,
}

#[derive(Default)]
struct Call {
    up: bool,
    round: u64,
    tap: Option<u32>,
}

fn is_call(o: &AudioOutput) -> bool {
    o.tag.as_deref() == Some(CALL_TAG)
}

pub struct GstAaMedia {
    gst: Output,
    plane: Arc<MainPlane>,
    clusters: Arc<ClusterPlanes>,
    state: watch::Receiver<State>,
    audio: Arc<Mutex<Audio>>,
    opened: broadcast::Sender<AudioOutput>,
    crop: watch::Sender<Option<Crop>>,
    call: Mutex<Call>,
    sessions: Mutex<Sessions>,
    mic: PathBuf,
}

impl GstAaMedia {
    pub fn new(
        gst: Output,
        plane: Arc<MainPlane>,
        clusters: Arc<ClusterPlanes>,
        state: watch::Receiver<State>,
        mic: PathBuf,
    ) -> Arc<Self> {
        Arc::new(Self {
            mic,
            gst,
            plane,
            clusters,
            state,
            audio: Arc::new(Mutex::new(Audio {
                call_active: true,
                ..Default::default()
            })),
            opened: broadcast::channel(16).0,
            crop: watch::channel(None).0,
            call: Mutex::new(Call::default()),
            sessions: Mutex::new(Sessions::default()),
        })
    }

    fn sessions(&self) -> MutexGuard<'_, Sessions> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn feed(&self, session: SessionId, target: FeedTarget) -> u32 {
        let mut sessions = self.sessions();
        let feeds = sessions.feeds.entry(session).or_default();
        let known = match target {
            FeedTarget::Plane(plane) => feeds.video.get(&(plane == PLANE_CLUSTER_RECV)),
            FeedTarget::Audio(stream) => feeds.audio.get(&stream),
        };
        if let Some(id) = known {
            return *id;
        }
        let id = self.gst.open_feed_route(target, feeds.active);
        match target {
            FeedTarget::Plane(plane) => feeds.video.insert(plane == PLANE_CLUSTER_RECV, id),
            FeedTarget::Audio(stream) => feeds.audio.insert(stream, id),
        };
        id
    }

    fn set_call_active(&self, active: bool) {
        let streams: Vec<u32> = {
            let mut a = self.audio();
            a.call_active = active;
            a.outputs
                .iter()
                .filter(|o| is_call(o))
                .map(|o| o.stream)
                .collect()
        };
        for stream in streams {
            self.gst.set_audio_active(stream, active);
        }
    }

    pub fn crop(&self) -> watch::Receiver<Option<Crop>> {
        self.crop.subscribe()
    }

    fn call(&self) -> MutexGuard<'_, Call> {
        self.call.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn start_call(self: &Arc<Self>, helper: &AaHelperSock) {
        let round = {
            let mut call = self.call();
            if call.up {
                return;
            }
            call.up = true;
            call.round += 1;
            call.round
        };
        println!("[core] call audio up");
        let mut opened = self.opened.subscribe();
        let open = self
            .audio()
            .outputs
            .iter()
            .find(|o| is_call(o))
            .map(|o| o.stream);
        let (me, helper) = (self.clone(), helper.clone());
        tokio::spawn(async move {
            let stream = match open {
                Some(stream) => stream,
                None => loop {
                    match opened.recv().await {
                        Ok(o) if is_call(&o) => break o.stream,
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => return,
                    }
                },
            };
            let feed = me.feed_path().await;
            if !me.call_is(round) {
                return;
            }
            if feed.is_empty() {
                eprintln!("[core] host has no media feed, the caller stays silent");
                return;
            }
            if let Err(e) = helper.set_sco_sink(Some((&feed, stream))).await {
                eprintln!("[core] helper did not take the call sink: {e}");
            }
        });
        if open.is_none() {
            self.prime_audio(AudioKind::Call, SCO_RATE, SCO_CHANNELS, CALL_TAG);
        }
        let device = self
            .state
            .borrow()
            .config
            .audio_input_device
            .clone()
            .unwrap_or_default();
        let tap = self.open_mic_tap(&self.mic.to_string_lossy(), SCO_RATE, SCO_CHANNELS, &device);
        if tap.is_none() {
            eprintln!("[core] no microphone tap, the caller hears nothing");
        }
        self.call().tap = tap;
    }

    pub fn stop_call(&self, helper: &AaHelperSock) {
        let tap = {
            let mut call = self.call();
            if !call.up {
                return;
            }
            call.up = false;
            call.tap.take()
        };
        println!("[core] call audio down");
        if let Some(tap) = tap {
            self.close_mic_tap(tap);
        }
        let helper = helper.clone();
        tokio::spawn(async move {
            let _ = helper.set_sco_sink(None).await;
        });
        let streams: Vec<u32> = {
            let mut a = self.audio();
            let gone: Vec<u32> = a
                .outputs
                .iter()
                .filter(|o| is_call(o))
                .map(|o| o.stream)
                .collect();
            a.outputs.retain(|o| !is_call(o));
            a.keys.retain(|stream, _| !gone.contains(stream));
            gone
        };
        for stream in streams {
            self.gst.close_audio(stream);
        }
    }

    fn call_is(&self, round: u64) -> bool {
        let call = self.call();
        call.up && call.round == round
    }

    fn audio(&self) -> MutexGuard<'_, Audio> {
        lock(&self.audio)
    }

    fn prepare(&self, cluster: bool, codec: VideoCodec) {
        if cluster {
            self.clusters.prepare(codec, Vec::new());
        } else {
            self.plane.prepare(codec, Vec::new());
        }
    }

    fn place(&self, cluster: bool, tier: (u32, u32)) {
        if cluster {
            self.place_cluster(tier);
        } else {
            self.place_main(tier);
        }
    }

    fn place_cluster(&self, tier: (u32, u32)) {
        let cfg = self.state.borrow().config.clone();
        if crate::projection::carplay::cluster_displayed(&cfg) {
            self.clusters
                .set_crop(crop_for(tier, (cfg.cluster_width, cfg.cluster_height)));
        }
    }

    fn place_main(&self, tier: (u32, u32)) {
        let cfg = self.state.borrow().config.clone();
        let crop = crop_for(tier, (cfg.projection_width, cfg.projection_height));
        self.plane.set_crop(crop);
        self.crop.send_replace(crop.or(Some(Crop {
            crop_l: 0.0,
            crop_t: 0.0,
            vis_w: f64::from(tier.0),
            vis_h: f64::from(tier.1),
            tier_w: f64::from(tier.0),
            tier_h: f64::from(tier.1),
        })));
    }
}

impl AaMedia for GstAaMedia {
    async fn feed_path(&self) -> String {
        self.gst.open_feed().await
    }

    fn video_feed(&self, session: SessionId, cluster: bool) -> u32 {
        self.feed(
            session,
            FeedTarget::Plane(if cluster {
                PLANE_CLUSTER_RECV
            } else {
                PLANE_MAIN
            }),
        )
    }

    fn prime_video(&self, session: SessionId, cluster: bool, video: AaCodec) {
        let active = {
            let mut sessions = self.sessions();
            let feeds = sessions.feeds.entry(session).or_default();
            feeds.codecs.insert(cluster, codec(video));
            feeds.active
        };
        if active {
            self.prepare(cluster, codec(video));
        }
    }

    fn video_started(&self, session: SessionId, cluster: bool, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        let active = {
            let mut sessions = self.sessions();
            let feeds = sessions.feeds.entry(session).or_default();
            feeds.tiers.insert(cluster, (width, height));
            feeds.active
        };
        if active {
            self.place(cluster, (width, height));
        }
    }

    fn audio_feed(&self, session: SessionId, stream: u32) -> u32 {
        self.feed(session, FeedTarget::Audio(stream))
    }

    fn set_active(&self, session: SessionId, active: bool) {
        let (feeds, codecs, tiers, front) = {
            let mut sessions = self.sessions();
            let feeds = sessions.feeds.entry(session).or_default();
            feeds.active = active;
            let ids: Vec<u32> = feeds
                .video
                .values()
                .chain(feeds.audio.values())
                .copied()
                .collect();
            let codecs = feeds.codecs.clone();
            let tiers = feeds.tiers.clone();
            if active {
                sessions.front = Some(session);
            } else if sessions.front == Some(session) {
                sessions.front = None;
            }
            (ids, codecs, tiers, sessions.front.is_some())
        };
        for feed in feeds {
            self.gst.set_active_feeder(feed, active);
        }
        self.set_call_active(front);
        if !active {
            return;
        }
        for (cluster, codec) in codecs {
            self.prepare(cluster, codec);
        }
        for (cluster, tier) in tiers {
            self.place(cluster, tier);
        }
    }

    fn release(&self, session: SessionId) {
        let feeds = {
            let mut sessions = self.sessions();
            if sessions.front == Some(session) {
                sessions.front = None;
            }
            sessions.feeds.remove(&session)
        };
        for feed in feeds
            .into_iter()
            .flat_map(|f| f.video.into_values().chain(f.audio.into_values()))
        {
            self.gst.close_feed_route(feed);
        }
    }

    fn audio_outputs(&self) -> Vec<AudioOutput> {
        self.audio().outputs.clone()
    }

    fn audio_output_opened(&self) -> broadcast::Receiver<AudioOutput> {
        self.opened.subscribe()
    }

    fn prime_audio(&self, kind: AudioKind, sample_rate: u32, channels: u32, tag: &str) {
        if sample_rate == 0 || channels == 0 {
            return;
        }
        let key: OutputKey = (kind, sample_rate, channels, tag.to_string());
        {
            let mut a = self.audio();
            if a.opening.contains(&key) || a.keys.values().any(|k| *k == key) {
                return;
            }
            a.opening.push(key.clone());
        }
        let opts = output::AudioOpts {
            codec: output::AudioCodec::PcmLe,
            payload_type: 0,
            clock_rate: sample_rate,
            channels: channels.min(u32::from(u8::MAX)) as u8,
            latency_ms: 0,
            realtime: None,
            fed: true,
            paced: false,
            device: self
                .state
                .borrow()
                .config
                .audio_output_device
                .clone()
                .unwrap_or_default(),
            resend_port: 0,
        };
        let fallback = config_level(&self.state.borrow(), kind);
        let (gst, audio, opened) = (self.gst.clone(), self.audio.clone(), self.opened.clone());
        tokio::spawn(async move {
            let (stream, _, _) = gst.open_audio(&[0; 32], &opts).await;
            let (output, level, active) = {
                let mut a = lock(&audio);
                a.opening.retain(|k| *k != key);
                if stream == 0 {
                    return;
                }
                let output = AudioOutput {
                    kind,
                    stream,
                    tag: Some(key.3.clone()),
                };
                let active = !is_call(&output) || a.call_active;
                a.keys.insert(stream, key);
                a.outputs.push(output.clone());
                (
                    output,
                    a.levels.get(&kind).copied().unwrap_or(fallback),
                    active,
                )
            };
            gst.set_audio_active(stream, active);
            gst.set_audio_volume(stream, level, 0);
            let _ = opened.send(output);
        });
    }

    fn set_host_volume(&self, kind: AudioKind, level: f64, ramp_ms: u32) {
        let streams: Vec<u32> = {
            let mut a = self.audio();
            a.levels.insert(kind, level);
            a.outputs
                .iter()
                .filter(|o| o.kind == kind)
                .map(|o| o.stream)
                .collect()
        };
        for stream in streams {
            self.gst.set_audio_volume(stream, level, ramp_ms);
        }
    }

    fn open_mic_tap(
        &self,
        path: &str,
        sample_rate: u32,
        channels: u32,
        device: &str,
    ) -> Option<u32> {
        let channels = channels.min(u32::from(u8::MAX)) as u8;
        Some(self.gst.open_mic_tap(path, sample_rate, channels, device))
    }

    fn close_mic_tap(&self, id: u32) {
        self.gst.close_mic_tap(id);
    }
}

pub async fn hands_free_io(
    mut asks: mpsc::UnboundedReceiver<Io>,
    media: Arc<GstAaMedia>,
    helper: AaHelperSock,
    shared: Shared,
    back: mpsc::UnboundedSender<Back>,
) {
    while let Some(ask) = asks.recv().await {
        match ask {
            Io::Call(true) => media.start_call(&helper),
            Io::Call(false) => media.stop_call(&helper),
            Io::WiredPhones(ids) => {
                let helper = helper.clone();
                tokio::spawn(async move {
                    if let Err(e) = helper.set_wired_phones(&ids).await {
                        eprintln!("[core] wired phones not sent: {e}");
                    }
                });
            }
            Io::Nudge(mac) => {
                tokio::spawn(shared.clone().nudge_hfp(mac));
            }
            Io::FindPhones => {
                let (back, shared) = (back.clone(), shared.clone());
                tokio::spawn(async move {
                    let _ = back.send(Back::Phones(shared.connected_phones().await));
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use livi_core_proto::state::{Front, PerScreen};
    use livi_media::compositor::CompositorControl;
    use livi_output_proto::{Framer, encode_reply};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;

    use livi_output_proto::ops::{
        OP_AUDIO_ACTIVE, OP_AUDIO_OPEN, OP_AUDIO_STOP, OP_AUDIO_VOLUME, OP_CREATE, OP_FEED_CLOSE,
        OP_FEED_OPEN, OP_FEED_ROUTE, OP_SET_ACTIVE, OP_TAP_OPEN, OP_TAP_STOP, REPLY_AUDIO_PORTS,
        REPLY_FEED,
    };

    use super::*;
    use crate::files::config_file::defaults;
    use crate::files::config_file::tests::TempDir;

    fn route(kind: u8, target: u32, active: bool) -> Vec<u8> {
        let mut v = vec![kind];
        v.extend_from_slice(&target.to_le_bytes());
        v.push(u8::from(active));
        v
    }

    struct FakeHost {
        stream: UnixStream,
        framer: Framer,
    }

    impl FakeHost {
        async fn connect(sock: &std::path::Path) -> Self {
            for _ in 0..200 {
                if let Ok(stream) = UnixStream::connect(sock).await {
                    return Self {
                        stream,
                        framer: Framer::new(),
                    };
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("core never opened the output socket");
        }

        async fn next(&mut self) -> (u8, u32, Vec<u8>) {
            let mut buf = [0u8; 512];
            loop {
                if let Some(m) = self.framer.next_message().map(Result::unwrap) {
                    return (m.op, m.id, m.rest);
                }
                let n = tokio::time::timeout(Duration::from_secs(5), self.stream.read(&mut buf))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(n > 0, "core closed the socket");
                self.framer.push(&buf[..n]);
            }
        }
    }

    fn state() -> State {
        let mut config = defaults();
        config.projection_width = 1280;
        config.projection_height = 600;
        config.voice_assistant_volume = 0.5;
        State {
            front: PerScreen {
                main: Front::Livi,
                cluster: Front::Livi,
                aux: Front::Livi,
            },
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
            config,
        }
    }

    fn volume(level: f64, ramp_ms: u32) -> Vec<u8> {
        let mut v = level.to_le_bytes().to_vec();
        v.extend_from_slice(&ramp_ms.to_le_bytes());
        v
    }

    #[test]
    fn a_screen_point_lands_on_the_stream_inside_its_margins() {
        let crop = Crop {
            crop_l: 40.0,
            crop_t: 60.0,
            vis_w: 1200.0,
            vis_h: 600.0,
            tier_w: 1280.0,
            tier_h: 720.0,
        };
        assert_eq!(
            to_stream(0.0, 0.0, Some(&crop)),
            (40.0 / 1280.0, 60.0 / 720.0)
        );
        assert_eq!(
            to_stream(1.0, 1.0, Some(&crop)),
            (1240.0 / 1280.0, 660.0 / 720.0)
        );
        assert_eq!(to_stream(0.3, 0.6, None), (0.3, 0.6));
        let empty = Crop {
            tier_w: 0.0,
            ..crop
        };
        assert_eq!(to_stream(0.3, 0.6, Some(&empty)), (0.3, 0.6));
    }

    #[test]
    fn the_phone_is_offered_what_the_host_decodes() {
        let probe: Probe = "h264=hw+sw h265=sw vp9=hw+sw av1=sw".parse().unwrap();
        assert_eq!(
            codecs(&probe),
            Codecs {
                hevc: false,
                vp9: true,
                av1: false
            }
        );
        assert_eq!(codecs(&Probe::default()), Codecs::default());
    }

    #[tokio::test]
    async fn a_channel_opens_one_fed_stream_at_its_level_and_follows_the_session() {
        let dir = TempDir::new();
        let sock = dir.0.join("gst.sock");
        let gst = Output::new(sock.clone());
        let ctrl = CompositorControl::connect(dir.0.join("ctrl"));
        let plane = MainPlane::new(gst.clone(), ctrl.clone());
        let clusters = ClusterPlanes::new(gst.clone(), ctrl);
        let (_state_tx, state_rx) = watch::channel(state());
        let media = GstAaMedia::new(gst, plane, clusters, state_rx, dir.0.join("aa-sco.mic"));
        let mut opened = media.audio_output_opened();

        media.prime_audio(AudioKind::Speech, 16000, 1, "speech");
        media.prime_audio(AudioKind::Speech, 16000, 1, "speech");
        media.prime_audio(AudioKind::Media, 0, 2, "media");
        let mut host = FakeHost::connect(&sock).await;
        let (op, id, _) = host.next().await;
        assert_eq!(op, OP_AUDIO_OPEN);
        host.stream
            .write_all(&encode_reply(REPLY_AUDIO_PORTS, id, &[0, 0, 0, 0]))
            .await
            .unwrap();
        assert_eq!(host.next().await, (OP_AUDIO_ACTIVE, id, vec![1]));
        assert_eq!(host.next().await, (OP_AUDIO_VOLUME, id, volume(0.5, 0)));
        let output = tokio::time::timeout(Duration::from_secs(5), opened.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            output,
            AudioOutput {
                kind: AudioKind::Speech,
                stream: id,
                tag: Some("speech".into())
            }
        );
        assert_eq!(media.audio_outputs(), [output]);

        media.set_host_volume(AudioKind::Speech, 0.3, 200);
        media.set_host_volume(AudioKind::Media, 0.9, 0);
        assert_eq!(host.next().await, (OP_AUDIO_VOLUME, id, volume(0.3, 200)));
        let crop = media.crop();
        media.set_active(1, true);
        media.video_started(1, false, 0, 720);
        assert!(crop.borrow().is_none());
        media.video_started(1, false, 1280, 720);
        assert_eq!(*crop.borrow(), crop_for((1280, 720), (1280, 600)));
        assert!(media.open_mic_tap("/tmp/mic", 16000, 1, "").is_some());
    }

    #[tokio::test]
    async fn every_session_switches_only_its_own_feeds() {
        let dir = TempDir::new();
        let sock = dir.0.join("gst.sock");
        let gst = Output::new(sock.clone());
        let ctrl = CompositorControl::connect(dir.0.join("ctrl"));
        let plane = MainPlane::new(gst.clone(), ctrl.clone());
        let clusters = ClusterPlanes::new(gst.clone(), ctrl);
        let (_state_tx, state_rx) = watch::channel(state());
        let media = GstAaMedia::new(gst, plane, clusters, state_rx, dir.0.join("aa-sco.mic"));

        let wifi = media.video_feed(1, false);
        let mut host = FakeHost::connect(&sock).await;
        assert_eq!(
            host.next().await,
            (OP_FEED_ROUTE, wifi, route(0, PLANE_MAIN, false))
        );
        let wifi_speech = media.audio_feed(1, 0x7b00_0040);
        assert_eq!(
            host.next().await,
            (OP_FEED_ROUTE, wifi_speech, route(1, 0x7b00_0040, false))
        );
        assert_eq!(media.video_feed(1, false), wifi);
        media.set_active(1, true);
        assert_eq!(host.next().await, (OP_SET_ACTIVE, wifi, vec![1]));
        assert_eq!(host.next().await, (OP_SET_ACTIVE, wifi_speech, vec![1]));

        media.set_active(2, true);
        let usb = media.video_feed(2, false);
        assert_eq!(
            host.next().await,
            (OP_FEED_ROUTE, usb, route(0, PLANE_MAIN, true))
        );
        let usb_cluster = media.video_feed(2, true);
        assert_eq!(
            host.next().await,
            (
                OP_FEED_ROUTE,
                usb_cluster,
                route(0, PLANE_CLUSTER_RECV, true)
            )
        );

        media.set_active(1, false);
        assert_eq!(host.next().await, (OP_SET_ACTIVE, wifi, vec![0]));
        assert_eq!(host.next().await, (OP_SET_ACTIVE, wifi_speech, vec![0]));
        media.release(1);
        assert_eq!(host.next().await, (OP_FEED_CLOSE, wifi, vec![]));
        assert_eq!(host.next().await, (OP_FEED_CLOSE, wifi_speech, vec![]));
        media.release(1);
        media.release(2);
        assert_eq!(host.next().await, (OP_FEED_CLOSE, usb, vec![]));
        assert_eq!(host.next().await, (OP_FEED_CLOSE, usb_cluster, vec![]));
    }

    #[tokio::test]
    async fn the_cluster_gets_its_crop_back_when_the_phone_returns() {
        let dir = TempDir::new();
        let listener = tokio::net::UnixListener::bind(dir.0.join("ctrl")).unwrap();
        let gst = Output::new(dir.0.join("gst.sock"));
        let ctrl = CompositorControl::connect(dir.0.join("ctrl"));
        let plane = MainPlane::new(gst.clone(), ctrl.clone());
        let clusters = ClusterPlanes::new(gst.clone(), ctrl);
        let mut wide = state();
        wide.config.cluster_width = 1920;
        wide.config.cluster_height = 720;
        wide.config.dashboard.cluster = true;
        let (_state_tx, state_rx) = watch::channel(wide);
        let mic = dir.0.join("aa-sco.mic");
        let media = GstAaMedia::new(gst, plane, clusters.clone(), state_rx, mic);
        let (sock, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut lines = tokio::io::AsyncBufReadExt::lines(tokio::io::BufReader::new(sock));
        let mut placed = async |region: &str| {
            let want = format!("videocfg cluster-cluster cluster {region}");
            tokio::time::timeout(Duration::from_secs(5), async {
                while lines.next_line().await.unwrap().unwrap() != want {}
            })
            .await
            .unwrap();
        };

        clusters.show_on([false, true, false]);
        media.set_active(1, true);
        media.prime_video(1, true, AaCodec::H265);
        media.video_started(1, true, 1920, 1080);
        placed("0 180 1920 720 1920 1080").await;

        media.set_active(1, false);
        clusters.set_crop(crop_for((1920, 720), (1920, 720)));
        placed("0 0 1920 720 1920 720").await;

        media.set_active(1, true);
        placed("0 180 1920 720 1920 1080").await;
    }

    #[tokio::test]
    async fn a_session_in_the_background_leaves_the_plane_to_the_front() {
        let dir = TempDir::new();
        let sock = dir.0.join("gst.sock");
        let gst = Output::new(sock.clone());
        let ctrl = CompositorControl::connect(dir.0.join("ctrl"));
        let plane = MainPlane::new(gst.clone(), ctrl.clone());
        let clusters = ClusterPlanes::new(gst.clone(), ctrl);
        let (_state_tx, state_rx) = watch::channel(state());
        let media = GstAaMedia::new(gst, plane, clusters, state_rx, dir.0.join("aa-sco.mic"));

        let back = media.video_feed(2, false);
        let mut host = FakeHost::connect(&sock).await;
        assert_eq!(
            host.next().await,
            (OP_FEED_ROUTE, back, route(0, PLANE_MAIN, false))
        );
        media.prime_video(2, false, AaCodec::H265);
        tokio::time::sleep(Duration::from_millis(100)).await;
        media.release(2);
        assert_eq!(host.next().await, (OP_FEED_CLOSE, back, vec![]));

        media.set_active(3, true);
        media.prime_video(3, false, AaCodec::H265);
        let (op, id, rest) = host.next().await;
        assert_eq!((op, id), (OP_CREATE, PLANE_MAIN));
        assert_eq!(rest, [&[4u8][..], b"h265"].concat());
    }

    async fn helper_line(listener: &tokio::net::UnixListener) -> String {
        let (sock, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let (read, mut write) = sock.into_split();
        let mut line = String::new();
        tokio::io::AsyncBufReadExt::read_line(&mut tokio::io::BufReader::new(read), &mut line)
            .await
            .unwrap();
        write.write_all(b"{\"ok\":true}\n").await.unwrap();
        line.trim_end().to_string()
    }

    #[tokio::test]
    async fn a_call_gets_a_stream_the_helper_feeds_and_a_microphone_tap() {
        let dir = TempDir::new();
        let sock = dir.0.join("gst.sock");
        let gst = Output::new(sock.clone());
        let ctrl = CompositorControl::connect(dir.0.join("ctrl"));
        let plane = MainPlane::new(gst.clone(), ctrl.clone());
        let clusters = ClusterPlanes::new(gst.clone(), ctrl);
        let mut with_mic = state();
        with_mic.config.audio_input_device = Some("mic1".into());
        let (_state_tx, state_rx) = watch::channel(with_mic);
        let mic = dir.0.join("aa-sco.mic");
        let media = GstAaMedia::new(gst, plane, clusters, state_rx, mic.clone());
        let helper_path = dir.0.join("aa.sock");
        let listener = tokio::net::UnixListener::bind(&helper_path).unwrap();
        let helper = AaHelperSock::new(&helper_path);

        media.start_call(&helper);
        media.start_call(&helper);
        let mut host = FakeHost::connect(&sock).await;
        let mut first = vec![host.next().await, host.next().await];
        first.sort_by_key(|(op, _, _)| *op);
        let [(open, stream, _), (tap_op, tap, tap_body)] = first.as_slice() else {
            panic!()
        };
        assert_eq!((*open, *tap_op), (OP_AUDIO_OPEN, OP_TAP_OPEN));
        assert!(tap_body.ends_with(format!("mic1{}", mic.display()).as_bytes()));
        let stream = *stream;
        host.stream
            .write_all(&encode_reply(REPLY_AUDIO_PORTS, stream, &[0; 4]))
            .await
            .unwrap();
        assert_eq!(host.next().await, (OP_AUDIO_ACTIVE, stream, vec![1]));
        assert_eq!(host.next().await.0, OP_AUDIO_VOLUME);
        let (op, _, _) = host.next().await;
        assert_eq!(op, OP_FEED_OPEN);
        host.stream
            .write_all(&encode_reply(REPLY_FEED, 0, b"/run/feed"))
            .await
            .unwrap();
        assert_eq!(
            helper_line(&listener).await,
            format!("sco-sink /run/feed {stream}")
        );

        media.set_active(1, true);
        media.set_active(2, true);
        media.set_active(1, false);
        for _ in 0..3 {
            assert_eq!(host.next().await, (OP_AUDIO_ACTIVE, stream, vec![1]));
        }
        media.set_active(2, false);
        assert_eq!(host.next().await, (OP_AUDIO_ACTIVE, stream, vec![0]));

        media.stop_call(&helper);
        media.stop_call(&helper);
        assert_eq!(host.next().await, (OP_TAP_STOP, *tap, vec![]));
        assert_eq!(host.next().await, (OP_AUDIO_STOP, stream, vec![]));
        assert_eq!(helper_line(&listener).await, "sco-sink");
        assert!(media.audio_outputs().is_empty());
    }
}
