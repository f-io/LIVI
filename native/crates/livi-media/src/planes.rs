// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::sync::{Arc, Mutex, MutexGuard};

use livi_core_proto::state::Screen;
use livi_output_proto::tracks::{Pick, TrackKind};
use livi_output_proto::{
    AIRPLAY_TAG, CAMERA_PLANES, CLUSTER_PLANE_MIN, CameraOrder, MAIN_TAG, PLANE_AIRPLAY,
    PLANE_MAIN, PLANE_VIDEO, SCREENS, VIDEO_TAG, camera_tag,
};
use tokio::sync::broadcast;

use crate::compositor::CompositorControl;
use crate::output::{Output, OutputEvent, VideoCodec};

const SCREEN: &str = SCREENS[0];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crop {
    pub crop_l: f64,
    pub crop_t: f64,
    pub vis_w: f64,
    pub vis_h: f64,
    pub tier_w: f64,
    pub tier_h: f64,
}

fn content_area(frame: (u32, u32), user: (u32, u32)) -> (f64, f64) {
    let ratio = |(w, h): (u32, u32)| f64::from(w.max(1)) / f64::from(h.max(1));
    let even = |v: f64| ((v.floor() as i64) & !1).max(2) as f64;
    let (user_ar, frame_ar) = (ratio(user), ratio(frame));
    if user_ar <= frame_ar {
        (even(f64::from(frame.1) * user_ar), f64::from(frame.1))
    } else {
        (f64::from(frame.0), even(f64::from(frame.0) / user_ar))
    }
}

pub fn crop_for(tier: (u32, u32), display: (u32, u32)) -> Option<Crop> {
    let (tw, th) = tier;
    if tw == 0 || th == 0 || display.0 == 0 || display.1 == 0 {
        return None;
    }
    let (cw, ch) = content_area(tier, display);
    Some(Crop {
        crop_l: ((f64::from(tw) - cw) / 2.0).max(0.0),
        crop_t: ((f64::from(th) - ch) / 2.0).max(0.0),
        vis_w: cw,
        vis_h: ch,
        tier_w: f64::from(tw),
        tier_h: f64::from(th),
    })
}

fn same_stream(codec: Option<VideoCodec>, data: &[u8], next: VideoCodec, atom: &[u8]) -> bool {
    codec == Some(next) && data == atom
}

fn single_decoder() -> bool {
    livi_output_proto::video_decoders() == 1
}

#[derive(Default)]
struct State {
    started: bool,
    give_way: bool,
    gave_way: bool,
    codec: Option<VideoCodec>,
    codec_data: Vec<u8>,
}

pub struct MainPlane {
    id: u32,
    tag: &'static str,
    gst: Output,
    comp: CompositorControl,
    state: Mutex<State>,
    created: broadcast::Sender<()>,
}

impl MainPlane {
    pub fn new(gst: Output, comp: CompositorControl) -> Arc<Self> {
        Self::on(PLANE_MAIN, MAIN_TAG, gst, comp)
    }

    pub fn airplay(gst: Output, comp: CompositorControl) -> Arc<Self> {
        Self::on(PLANE_AIRPLAY, AIRPLAY_TAG, gst, comp)
    }

    fn on(id: u32, tag: &'static str, gst: Output, comp: CompositorControl) -> Arc<Self> {
        let (created, _) = broadcast::channel(8);
        Arc::new(Self {
            id,
            tag,
            gst,
            comp,
            state: Mutex::new(State::default()),
            created,
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn player_created(&self) -> broadcast::Receiver<()> {
        self.created.subscribe()
    }

    pub fn host_events(&self) -> broadcast::Receiver<OutputEvent> {
        self.gst.subscribe()
    }

    pub fn prepare(&self, codec: VideoCodec, atom: Vec<u8>) {
        let data = {
            let st = self.state();
            if st.started && same_stream(st.codec, &st.codec_data, codec, &atom) {
                return;
            }
            drop(st);
            self.dispose();
            let mut st = self.state();
            st.started = true;
            st.codec = Some(codec);
            st.codec_data = atom;
            if single_decoder() && st.give_way {
                st.gave_way = true;
                return;
            }
            st.codec_data.clone()
        };
        self.gst.create_player(self.id, codec, &data);
        let _ = self.created.send(());
    }

    pub fn set_crop(&self, crop: Option<Crop>) {
        let c = crop.unwrap_or(Crop {
            crop_l: 0.0,
            crop_t: 0.0,
            vis_w: 0.0,
            vis_h: 0.0,
            tier_w: 0.0,
            tier_h: 0.0,
        });
        self.comp.videocfg(
            self.tag, SCREEN, c.crop_l, c.crop_t, c.vis_w, c.vis_h, c.tier_w, c.tier_h,
        );
    }

    pub fn set_visible(&self, visible: bool) {
        self.comp.videoshow(self.tag, visible);
    }

    pub fn give_way(&self, give: bool) {
        if !single_decoder() {
            return;
        }
        let create = {
            let mut st = self.state();
            st.give_way = give;
            if !st.started || st.gave_way == give {
                return;
            }
            st.gave_way = give;
            (!give).then(|| (st.codec, st.codec_data.clone()))
        };
        match create {
            Some((Some(codec), data)) => {
                self.gst.create_player(self.id, codec, &data);
                let _ = self.created.send(());
            }
            Some((None, _)) => {}
            None => self.gst.stop(self.id),
        }
    }

    pub fn dispose(&self) {
        let started = {
            let mut st = self.state();
            st.codec = None;
            st.gave_way = false;
            std::mem::take(&mut st.started)
        };
        if started {
            self.gst.stop(self.id);
        }
    }

    pub fn refresh(&self) {
        let create = {
            let st = self.state();
            (st.started && !st.gave_way).then(|| (st.codec, st.codec_data.clone()))
        };
        if let Some((Some(codec), data)) = create {
            self.gst.create_player(self.id, codec, &data);
            let _ = self.created.send(());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoFrom {
    Local,
    Phone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VideoRoom {
    pub local: bool,
    pub phone: bool,
}

struct VideoState {
    turn: u64,
    from: Option<VideoFrom>,
    url: String,
    picks: Vec<(TrackKind, Pick)>,
    room: VideoRoom,
    phone_shows: bool,
}

impl VideoState {
    fn on_screen(&self) -> bool {
        match self.from {
            Some(VideoFrom::Local) => self.room.local,
            Some(VideoFrom::Phone) => self.room.phone && self.phone_shows,
            None => false,
        }
    }
}

pub struct VideoPlane {
    gst: Output,
    comp: CompositorControl,
    state: Mutex<VideoState>,
}

impl VideoPlane {
    pub fn new(gst: Output, comp: CompositorControl) -> Arc<Self> {
        Arc::new(Self {
            gst,
            comp,
            state: Mutex::new(VideoState {
                turn: 0,
                from: None,
                url: String::new(),
                picks: Vec::new(),
                room: VideoRoom::default(),
                phone_shows: true,
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, VideoState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn turn(&self) -> u64 {
        self.state().turn
    }

    pub fn play(&self, from: VideoFrom, turn: u64, url: &str, audio_device: &str) -> Option<u64> {
        let mut st = self.state();
        if st.turn != turn {
            return None;
        }
        st.turn += 1;
        st.from = Some(from);
        self.comp
            .videocfg(VIDEO_TAG, SCREEN, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        self.comp.videoshow(VIDEO_TAG, st.on_screen());
        self.gst.play_url(PLANE_VIDEO, url, audio_device);
        if st.url == url {
            for (kind, pick) in &st.picks {
                self.gst.pick_track(PLANE_VIDEO, *kind, pick);
            }
        } else {
            st.url = url.to_owned();
            st.picks.clear();
        }
        Some(st.turn)
    }

    pub fn set_rate(&self, rate: f64) {
        self.gst.set_play_rate(PLANE_VIDEO, rate);
    }

    pub fn seek(&self, seconds: f64) {
        self.gst.seek(PLANE_VIDEO, seconds);
    }

    pub fn pick_track(&self, kind: TrackKind, pick: Pick) {
        let mut st = self.state();
        self.gst.pick_track(PLANE_VIDEO, kind, &pick);
        st.picks.retain(|(k, _)| *k != kind);
        st.picks.push((kind, pick));
    }

    pub fn set_muted(&self, muted: bool) {
        self.gst.set_play_muted(PLANE_VIDEO, muted);
    }

    pub fn set_phone_shows(&self, shows: bool) {
        let mut st = self.state();
        st.phone_shows = shows;
        self.comp.videoshow(VIDEO_TAG, st.on_screen());
    }

    pub fn set_room(&self, room: VideoRoom) {
        let mut st = self.state();
        st.room = room;
        self.comp.videoshow(VIDEO_TAG, st.on_screen());
    }

    pub fn stop(&self) {
        let mut st = self.state();
        st.turn += 1;
        st.from = None;
        st.url.clear();
        st.picks.clear();
        self.comp.videoshow(VIDEO_TAG, false);
        self.gst.stop(PLANE_VIDEO);
    }
}

pub struct CameraPlane {
    gst: Output,
    comp: CompositorControl,
}

impl CameraPlane {
    pub fn new(gst: Output, comp: CompositorControl) -> Arc<Self> {
        Arc::new(Self { gst, comp })
    }

    pub fn open(&self, screen: Screen, order: &CameraOrder) {
        let i = screen as usize;
        let tag = camera_tag(SCREENS[i]);
        self.comp
            .videocfg(&tag, SCREENS[i], 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        self.comp.videoshow(&tag, true);
        self.gst.open_camera(CAMERA_PLANES[i], order);
    }

    pub fn close(&self, screen: Screen) {
        let i = screen as usize;
        self.comp.videoshow(&camera_tag(SCREENS[i]), false);
        self.gst.stop(CAMERA_PLANES[i]);
    }
}

const CLUSTER_SCREENS: [&str; 3] = SCREENS;

fn cluster_tag(i: usize) -> String {
    livi_output_proto::cluster_tag(CLUSTER_SCREENS[i])
}

fn cluster_plane(i: usize) -> u32 {
    CLUSTER_PLANE_MIN + i as u32
}

#[derive(Default)]
struct Slot {
    shown: bool,
    started: bool,
}

#[derive(Default)]
struct ClusterState {
    codec: Option<VideoCodec>,
    codec_data: Vec<u8>,
    crop: Option<Crop>,
    slots: [Slot; 3],
}

pub struct ClusterPlanes {
    gst: Output,
    comp: CompositorControl,
    state: Mutex<ClusterState>,
    created: broadcast::Sender<()>,
}

impl ClusterPlanes {
    pub fn new(gst: Output, comp: CompositorControl) -> Arc<Self> {
        let (created, _) = broadcast::channel(8);
        Arc::new(Self {
            gst,
            comp,
            state: Mutex::new(ClusterState::default()),
            created,
        })
    }

    fn state(&self) -> MutexGuard<'_, ClusterState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn player_created(&self) -> broadcast::Receiver<()> {
        self.created.subscribe()
    }

    pub fn prepare(&self, codec: VideoCodec, atom: Vec<u8>) {
        let restart = {
            let mut st = self.state();
            let same = same_stream(st.codec, &st.codec_data, codec, &atom);
            st.codec = Some(codec);
            st.codec_data = atom;
            !same
        };
        for i in 0..CLUSTER_SCREENS.len() {
            if restart {
                self.stop(i);
            }
            self.start(i);
        }
    }

    pub fn show_on(&self, shown: [bool; 3]) {
        for (i, on) in shown.into_iter().enumerate() {
            let was = std::mem::replace(&mut self.state().slots[i].shown, on);
            if on && !was {
                self.start(i);
            } else if !on && was {
                self.stop(i);
            }
        }
    }

    pub fn set_crop(&self, crop: Option<Crop>) {
        let started: Vec<usize> = {
            let mut st = self.state();
            st.crop = crop;
            (0..CLUSTER_SCREENS.len())
                .filter(|&i| st.slots[i].started)
                .collect()
        };
        for i in started {
            self.place(i, crop);
        }
    }

    pub fn dispose(&self) {
        self.state().codec = None;
        for i in 0..CLUSTER_SCREENS.len() {
            self.stop(i);
        }
    }

    pub fn refresh(&self) {
        let jobs: Vec<(usize, VideoCodec, Vec<u8>)> = {
            let st = self.state();
            match st.codec {
                Some(codec) => (0..CLUSTER_SCREENS.len())
                    .filter(|&i| st.slots[i].started)
                    .map(|i| (i, codec, st.codec_data.clone()))
                    .collect(),
                None => return,
            }
        };
        if jobs.is_empty() {
            return;
        }
        for (i, codec, data) in jobs {
            self.gst.create_player(cluster_plane(i), codec, &data);
        }
        let _ = self.created.send(());
    }

    fn start(&self, i: usize) {
        let (codec, data, crop) = {
            let mut st = self.state();
            let Some(codec) = st.codec else { return };
            let slot = &mut st.slots[i];
            if !slot.shown || slot.started {
                return;
            }
            slot.started = true;
            (codec, st.codec_data.clone(), st.crop)
        };
        self.place(i, crop);
        self.comp.videoshow(&cluster_tag(i), true);
        self.gst.create_player(cluster_plane(i), codec, &data);
        let _ = self.created.send(());
    }

    fn stop(&self, i: usize) {
        let started = std::mem::take(&mut self.state().slots[i].started);
        if started {
            self.comp.videoshow(&cluster_tag(i), false);
            self.gst.stop(cluster_plane(i));
        }
    }

    fn place(&self, i: usize, crop: Option<Crop>) {
        let c = crop.unwrap_or(Crop {
            crop_l: 0.0,
            crop_t: 0.0,
            vis_w: 0.0,
            vis_h: 0.0,
            tier_w: 0.0,
            tier_h: 0.0,
        });
        self.comp.videocfg(
            &cluster_tag(i),
            CLUSTER_SCREENS[i],
            c.crop_l,
            c.crop_t,
            c.vis_w,
            c.vis_h,
            c.tier_w,
            c.tier_h,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};

    use super::*;
    use crate::test_dir::TempDir;

    #[test]
    fn carplay_streams_at_the_display_size_need_no_crop() {
        let c = crop_for((1280, 720), (1280, 720)).unwrap();
        assert_eq!(
            (c.crop_l, c.crop_t, c.vis_w, c.vis_h),
            (0.0, 0.0, 1280.0, 720.0)
        );
        assert_eq!(crop_for((0, 720), (1280, 720)), None);
    }

    #[test]
    fn a_wider_display_crops_the_frame_top_and_bottom() {
        let c = crop_for((1280, 720), (1280, 480)).unwrap();
        assert_eq!((c.vis_w, c.vis_h), (1280.0, 480.0));
        assert_eq!(c.crop_t, 120.0);
        let c = crop_for((1280, 720), (800, 600)).unwrap();
        assert_eq!((c.vis_w, c.vis_h, c.crop_l), (960.0, 720.0, 160.0));
    }

    #[test]
    fn only_the_same_stream_keeps_the_running_player() {
        assert!(same_stream(
            Some(VideoCodec::H265),
            &[1, 2],
            VideoCodec::H265,
            &[1, 2]
        ));
        assert!(!same_stream(
            Some(VideoCodec::H265),
            &[1, 2],
            VideoCodec::H265,
            &[]
        ));
        assert!(!same_stream(
            Some(VideoCodec::H265),
            &[1, 2],
            VideoCodec::H265,
            &[3, 4]
        ));
        assert!(!same_stream(
            Some(VideoCodec::H264),
            &[],
            VideoCodec::H265,
            &[]
        ));
        assert!(!same_stream(None, &[], VideoCodec::H265, &[]));
    }

    #[tokio::test]
    async fn the_player_is_created_only_once() {
        let dir = TempDir::new();
        let comp_listener = UnixListener::bind(dir.0.join("ctrl")).unwrap();
        let gst = Output::new(dir.0.join("gst.sock"));
        let plane = MainPlane::new(gst.clone(), CompositorControl::connect(dir.0.join("ctrl")));
        let mut created = plane.player_created();

        plane.set_visible(true);
        plane.prepare(VideoCodec::H264, vec![1, 2]);
        plane.prepare(VideoCodec::H264, vec![1, 2]);
        tokio::time::timeout(Duration::from_secs(5), created.recv())
            .await
            .unwrap()
            .unwrap();

        let (ctrl, _) = tokio::time::timeout(Duration::from_secs(5), comp_listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut lines = BufReader::new(ctrl).lines();
        assert_eq!(next_line(&mut lines).await, "videoshow main 1");

        let mut host = UnixStream::connect(dir.0.join("gst.sock")).await.unwrap();
        let mut buf = vec![0u8; 64];
        let n = tokio::time::timeout(Duration::from_secs(5), host.read(&mut buf))
            .await
            .unwrap()
            .unwrap();
        let mut framer = livi_output_proto::Framer::new();
        framer.push(&buf[..n]);
        let msg = framer.next_message().unwrap().unwrap();
        assert_eq!((msg.op, msg.id), (1, PLANE_MAIN));
        assert_eq!(msg.rest, [&[4u8][..], b"h264", &[1, 2]].concat());
        assert!(created.try_recv().is_err());
    }

    async fn next_line(lines: &mut tokio::io::Lines<BufReader<UnixStream>>) -> String {
        tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    }

    async fn next_msg(
        host: &mut UnixStream,
        framer: &mut livi_output_proto::Framer,
    ) -> livi_output_proto::Message {
        loop {
            if let Some(msg) = framer.next_message() {
                return msg.unwrap();
            }
            let mut buf = vec![0u8; 64];
            let n = tokio::time::timeout(Duration::from_secs(5), host.read(&mut buf))
                .await
                .unwrap()
                .unwrap();
            framer.push(&buf[..n]);
        }
    }

    #[tokio::test]
    async fn a_cluster_player_runs_on_each_screen_that_shows_it() {
        let dir = TempDir::new();
        let comp_listener = UnixListener::bind(dir.0.join("ctrl")).unwrap();
        let gst = Output::new(dir.0.join("gst.sock"));
        let planes =
            ClusterPlanes::new(gst.clone(), CompositorControl::connect(dir.0.join("ctrl")));
        let mut created = planes.player_created();

        planes.show_on([false, true, false]);
        planes.set_crop(None);
        planes.prepare(VideoCodec::H264, vec![7]);
        tokio::time::timeout(Duration::from_secs(5), created.recv())
            .await
            .unwrap()
            .unwrap();

        let (ctrl, _) = tokio::time::timeout(Duration::from_secs(5), comp_listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut lines = BufReader::new(ctrl).lines();
        let mut seen = Vec::new();
        for _ in 0..2 {
            seen.push(next_line(&mut lines).await);
        }
        assert!(seen.contains(&"videocfg cluster-cluster cluster 0 0 0 0 0 0".to_string()));
        assert!(seen.contains(&"videoshow cluster-cluster 1".to_string()));

        let mut host = UnixStream::connect(dir.0.join("gst.sock")).await.unwrap();
        let mut framer = livi_output_proto::Framer::new();
        let msg = next_msg(&mut host, &mut framer).await;
        assert_eq!((msg.op, msg.id), (1, CLUSTER_PLANE_MIN + 1));

        planes.show_on([false, false, false]);
        let mut after = Vec::new();
        while !after.contains(&"videoshow cluster-cluster 0".to_string()) {
            after.push(next_line(&mut lines).await);
        }
        let msg = next_msg(&mut host, &mut framer).await;
        assert_eq!(msg.id, CLUSTER_PLANE_MIN + 1);
        assert_ne!(msg.op, 1);
        assert!(created.try_recv().is_err());
    }

    #[tokio::test]
    async fn the_video_plane_lies_over_the_main_screen_until_it_stops() {
        let dir = TempDir::new();
        let comp_listener = UnixListener::bind(dir.0.join("ctrl")).unwrap();
        let gst = Output::new(dir.0.join("gst.sock"));
        let plane = VideoPlane::new(gst.clone(), CompositorControl::connect(dir.0.join("ctrl")));
        plane.set_room(VideoRoom {
            local: false,
            phone: true,
        });

        assert!(
            plane
                .play(
                    VideoFrom::Phone,
                    plane.turn(),
                    "http://127.0.0.1:9/i.m3u8",
                    "car"
                )
                .is_some()
        );
        let (ctrl, _) = tokio::time::timeout(Duration::from_secs(5), comp_listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut lines = BufReader::new(ctrl).lines();
        let mut seen = Vec::new();
        for _ in 0..2 {
            seen.push(next_line(&mut lines).await);
        }
        assert!(seen.contains(&"videocfg video main 0 0 0 0 0 0".to_string()));
        assert!(seen.contains(&"videoshow video 1".to_string()));

        let mut host = UnixStream::connect(dir.0.join("gst.sock")).await.unwrap();
        let mut framer = livi_output_proto::Framer::new();
        let msg = next_msg(&mut host, &mut framer).await;
        assert_eq!((msg.op, msg.id), (22, PLANE_VIDEO));
        assert_eq!(
            livi_output_proto::parse_url_body(&msg.rest),
            Some(("http://127.0.0.1:9/i.m3u8".into(), "car".into()))
        );

        plane.set_rate(0.0);
        plane.seek(3.5);
        plane.set_muted(true);
        let rate = next_msg(&mut host, &mut framer).await;
        assert_eq!((rate.op, rate.rest), (23, 0.0f64.to_le_bytes().to_vec()));
        let seek = next_msg(&mut host, &mut framer).await;
        assert_eq!((seek.op, seek.rest), (24, 3.5f64.to_le_bytes().to_vec()));
        let mute = next_msg(&mut host, &mut framer).await;
        assert_eq!((mute.op, mute.rest), (25, vec![1]));

        plane.stop();
        let mut after = Vec::new();
        while !after.contains(&"videoshow video 0".to_string()) {
            after.push(next_line(&mut lines).await);
        }
        let msg = next_msg(&mut host, &mut framer).await;
        assert_eq!((msg.op, msg.id), (3, PLANE_VIDEO));

        let turn = plane.turn();
        plane.stop();
        assert!(
            plane
                .play(VideoFrom::Phone, turn, "http://127.0.0.1:9/i.m3u8", "car")
                .is_none(),
            "stopped first"
        );
        let msg = next_msg(&mut host, &mut framer).await;
        assert_eq!(
            (msg.op, msg.id),
            (3, PLANE_VIDEO),
            "no play behind the stop"
        );
    }

    #[tokio::test]
    async fn a_hidden_video_plane_stays_hidden_for_the_next_play() {
        let dir = TempDir::new();
        let comp_listener = UnixListener::bind(dir.0.join("ctrl")).unwrap();
        let gst = Output::new(dir.0.join("gst.sock"));
        let plane = VideoPlane::new(gst.clone(), CompositorControl::connect(dir.0.join("ctrl")));

        let (ctrl, _) = tokio::time::timeout(Duration::from_secs(5), comp_listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut lines = BufReader::new(ctrl).lines();
        plane.set_room(VideoRoom {
            local: false,
            phone: true,
        });
        plane.set_phone_shows(false);
        assert!(
            plane
                .play(
                    VideoFrom::Phone,
                    plane.turn(),
                    "http://127.0.0.1:9/i.m3u8",
                    ""
                )
                .is_some()
        );
        plane.set_phone_shows(true);
        let mut seen = Vec::new();
        while !seen.contains(&"videoshow video 1".to_string()) {
            seen.push(next_line(&mut lines).await);
        }
        let shows: Vec<&str> = seen
            .iter()
            .map(String::as_str)
            .filter(|l| l.starts_with("videoshow"))
            .collect();
        let (last, before) = shows.split_last().unwrap();
        assert_eq!(*last, "videoshow video 1");
        assert!(!before.is_empty() && before.iter().all(|l| *l == "videoshow video 0"));
    }

    #[test]
    fn a_video_shows_only_where_its_source_has_room() {
        for from in [None, Some(VideoFrom::Local), Some(VideoFrom::Phone)] {
            for bits in 0..8 {
                let (local, phone, phone_shows) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
                let st = VideoState {
                    turn: 0,
                    from,
                    url: String::new(),
                    picks: Vec::new(),
                    room: VideoRoom { local, phone },
                    phone_shows,
                };
                let wanted = match from {
                    None => false,
                    Some(VideoFrom::Local) => local,
                    Some(VideoFrom::Phone) => phone && phone_shows,
                };
                assert_eq!(st.on_screen(), wanted, "{from:?} {bits:03b}");
            }
        }
    }

    #[tokio::test]
    async fn a_track_choice_stays_until_another_video_or_a_stop() {
        let dir = TempDir::new();
        let plane = VideoPlane::new(
            Output::new(dir.0.join("gst.sock")),
            CompositorControl::connect(dir.0.join("ctrl")),
        );
        let play = |url| plane.play(VideoFrom::Phone, plane.turn(), url, "");
        let picks = || plane.state().picks.clone();

        play("http://127.0.0.1:9/a");
        plane.pick_track(TrackKind::Audio, Pick::At(0));
        plane.pick_track(TrackKind::Subtitles, Pick::Off);
        plane.pick_track(TrackKind::Audio, Pick::At(1));
        play("http://127.0.0.1:9/a");
        assert_eq!(
            picks(),
            [
                (TrackKind::Subtitles, Pick::Off),
                (TrackKind::Audio, Pick::At(1))
            ]
        );
        play("http://127.0.0.1:9/b");
        assert_eq!(picks(), []);
        plane.pick_track(TrackKind::Audio, Pick::At(1));
        plane.stop();
        assert_eq!(picks(), []);
    }

    #[tokio::test]
    async fn a_phone_video_takes_the_plane_from_a_local_one_at_once() {
        let dir = TempDir::new();
        let plane = VideoPlane::new(
            Output::new(dir.0.join("gst.sock")),
            CompositorControl::connect(dir.0.join("ctrl")),
        );
        plane.set_room(VideoRoom {
            local: false,
            phone: true,
        });
        let url = "http://127.0.0.1:9/i.m3u8";
        assert!(
            plane
                .play(VideoFrom::Local, plane.turn(), url, "")
                .is_some()
        );
        assert!(!plane.state().on_screen());
        assert!(
            plane
                .play(VideoFrom::Phone, plane.turn(), url, "")
                .is_some()
        );
        assert!(plane.state().on_screen());
        plane.stop();
        assert!(!plane.state().on_screen());
    }
}
