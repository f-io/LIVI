// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub mod audio;
pub mod ctrl;
pub mod display;
pub mod eq;
pub mod feed;
pub mod ops;
pub mod profile;
pub mod tracks;
pub mod ui_planes;

pub use livi_base::frame::TooLarge;
use livi_base::frame::{self, Frames};

const HEAD_BYTES: usize = 5;

#[derive(Debug, PartialEq, Eq)]
pub struct Message {
    pub op: u8,
    pub id: u32,
    pub rest: Vec<u8>,
}

#[derive(Default)]
pub struct Framer {
    frames: Frames,
}

impl Framer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) {
        self.frames.push(chunk);
    }

    pub fn next_message(&mut self) -> Option<Result<Message, TooLarge>> {
        Some(self.next_ref()?.map(|m| Message {
            op: m.op,
            id: m.id,
            rest: m.rest.to_vec(),
        }))
    }

    pub fn next_ref(&mut self) -> Option<Result<MessageRef<'_>, TooLarge>> {
        let range = loop {
            match self.frames.next_range()? {
                Err(e) => return Some(Err(e)),
                Ok(r) if r.len() >= HEAD_BYTES => break r,
                Ok(_) => {}
            }
        };
        let body = self.frames.body(range);
        let (&[op, a, b, c, d], rest) = body.split_first_chunk::<HEAD_BYTES>()?;
        Some(Ok(MessageRef {
            op,
            id: u32::from_le_bytes([a, b, c, d]),
            rest,
        }))
    }
}

pub struct MessageRef<'a> {
    pub op: u8,
    pub id: u32,
    pub rest: &'a [u8],
}

pub fn encode_reply(op: u8, id: u32, rest: &[u8]) -> Vec<u8> {
    encode_reply_into(Vec::new(), op, id, rest)
}

pub fn encode_reply_into(out: Vec<u8>, op: u8, id: u32, rest: &[u8]) -> Vec<u8> {
    let mut out = frame::reopen(out, HEAD_BYTES + rest.len());
    out.push(op);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(rest);
    frame::seal(out)
}

pub const PLANE_MAIN: u32 = 0x7a00_0001;
pub const PLANE_VIDEO: u32 = 0x7a00_0002;
pub const PLANE_CAMERA: u32 = 0x7a00_0003;
pub const PLANE_AIRPLAY: u32 = 0x7a00_0004;
pub const PLANE_CAMERA_CLUSTER: u32 = 0x7a00_0005;
pub const PLANE_CAMERA_AUX: u32 = 0x7a00_0006;
pub const CAMERA_PLANES: [u32; 3] = [PLANE_CAMERA, PLANE_CAMERA_CLUSTER, PLANE_CAMERA_AUX];
pub const PLANE_CLUSTER_RECV: u32 = 0x7a00_0010;
pub const CLUSTER_RECV_ID: u32 = 0x7a00_0010;
pub const CLUSTER_PLANE_MIN: u32 = 0x7a00_0011;
pub const CLUSTER_PLANE_MAX: u32 = 0x7a00_0013;

/// `LIVI_VIDEO_DECODERS` caps the decoders, parked ones included. Unset or 0 parks none, with 1 the
/// main player stops while the cluster stream has the main screen.
pub fn video_decoders() -> usize {
    static CAP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        std::env::var("LIVI_VIDEO_DECODERS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0)
    })
}

pub fn is_cluster_plane(id: u32) -> bool {
    (CLUSTER_PLANE_MIN..=CLUSTER_PLANE_MAX).contains(&id)
}

pub fn feeder_of(plane_id: u32) -> u32 {
    if is_cluster_plane(plane_id) {
        CLUSTER_RECV_ID
    } else {
        plane_id
    }
}

pub const SCREENS: [&str; 3] = ["main", "cluster", "aux"];
pub const MAIN_TAG: &str = "main";
pub const VIDEO_TAG: &str = "video";
pub const CAMERA_TAG: &str = "camera";
pub const AIRPLAY_TAG: &str = "airplay";
pub const VIDEO_APP_ID: &str = "livi-video";

pub fn cluster_tag(screen: &str) -> String {
    format!("cluster-{screen}")
}

pub fn camera_tag(screen: &str) -> String {
    if screen == SCREENS[0] {
        CAMERA_TAG.into()
    } else {
        format!("{CAMERA_TAG}-{screen}")
    }
}

pub fn video_app_id(tag: &str) -> String {
    format!("{VIDEO_APP_ID}:{tag}")
}

pub fn video_tag(app_id: &str) -> Option<&str> {
    app_id.strip_prefix(VIDEO_APP_ID)?.strip_prefix(':')
}

pub fn plane_place(id: u32) -> Option<(String, &'static str)> {
    if id == PLANE_MAIN {
        return Some((MAIN_TAG.into(), SCREENS[0]));
    }
    if id == PLANE_VIDEO {
        return Some((VIDEO_TAG.into(), SCREENS[0]));
    }
    if let Some(i) = CAMERA_PLANES.iter().position(|&p| p == id) {
        return Some((camera_tag(SCREENS[i]), SCREENS[i]));
    }
    if id == PLANE_AIRPLAY {
        return Some((AIRPLAY_TAG.into(), SCREENS[0]));
    }
    let screen = SCREENS.get(id.checked_sub(CLUSTER_PLANE_MIN)? as usize)?;
    Some((cluster_tag(screen), screen))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    H264,
    H265,
    Vp9,
    Av1,
}

impl VideoCodec {
    pub const ALL: [VideoCodec; 4] = [Self::H264, Self::H265, Self::Vp9, Self::Av1];

    pub fn name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::H265 => "h265",
            Self::Vp9 => "vp9",
            Self::Av1 => "av1",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }
}

impl std::fmt::Display for VideoCodec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Decoders {
    pub hw: bool,
    pub sw: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Probe {
    decoders: [Decoders; 4],
    pub url: bool,
}

impl Probe {
    pub fn of(found: impl Fn(VideoCodec) -> Decoders) -> Self {
        Self {
            decoders: VideoCodec::ALL.map(found),
            url: false,
        }
    }

    pub fn get(&self, codec: VideoCodec) -> Decoders {
        self.decoders[codec as usize]
    }
}

impl std::fmt::Display for Probe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, codec) in VideoCodec::ALL.into_iter().enumerate() {
            let d = self.get(codec);
            let kinds = match (d.hw, d.sw) {
                (true, true) => "hw+sw",
                (true, false) => "hw",
                (false, true) => "sw",
                (false, false) => "-",
            };
            let gap = if i > 0 { " " } else { "" };
            write!(f, "{gap}{codec}={kinds}")?;
        }
        if self.url {
            f.write_str(" url")?;
        }
        Ok(())
    }
}

impl std::str::FromStr for Probe {
    type Err = String;

    fn from_str(line: &str) -> Result<Self, String> {
        let mut probe = Probe::default();
        for word in line.split_whitespace() {
            if word == "url" {
                probe.url = true;
                continue;
            }
            let (name, kinds) = word.split_once('=').ok_or(format!("no '=' in {word:?}"))?;
            let codec = VideoCodec::from_name(name).ok_or(format!("unknown codec {name:?}"))?;
            let d = &mut probe.decoders[codec as usize];
            for kind in kinds.split('+') {
                match kind {
                    "hw" => d.hw = true,
                    "sw" => d.sw = true,
                    "-" => {}
                    other => return Err(format!("unknown decoder kind {other:?}")),
                }
            }
        }
        Ok(probe)
    }
}

pub fn plane_body(codec: VideoCodec, codec_data: &[u8]) -> Vec<u8> {
    let codec = codec.name().as_bytes();
    let mut rest = Vec::with_capacity(1 + codec.len() + codec_data.len());
    rest.push(codec.len() as u8);
    rest.extend_from_slice(codec);
    rest.extend_from_slice(codec_data);
    rest
}

pub fn parse_plane_body(rest: &[u8]) -> Option<(VideoCodec, &[u8])> {
    let len = usize::from(*rest.first()?);
    let codec = std::str::from_utf8(rest.get(1..1 + len)?).ok()?;
    Some((VideoCodec::from_name(codec)?, &rest[1 + len..]))
}

pub fn url_body(url: &str, audio_device: &str) -> Vec<u8> {
    let device = &audio_device.as_bytes()[..audio_device.len().min(usize::from(u16::MAX))];
    let mut rest = Vec::with_capacity(2 + device.len() + url.len());
    rest.extend_from_slice(&(device.len() as u16).to_le_bytes());
    rest.extend_from_slice(device);
    rest.extend_from_slice(url.as_bytes());
    rest
}

pub fn parse_url_body(rest: &[u8]) -> Option<(String, String)> {
    let len = usize::from(u16::from_le_bytes([*rest.first()?, *rest.get(1)?]));
    let device = core::str::from_utf8(rest.get(2..2 + len)?).ok()?;
    let url = core::str::from_utf8(&rest[2 + len..])
        .ok()
        .filter(|u| !u.is_empty())?;
    Some((url.to_owned(), device.to_owned()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraOrder {
    pub device: String,
    pub rotation: u16,
    pub mirror: bool,
}

pub fn camera_body(order: &CameraOrder) -> Vec<u8> {
    let mut rest = Vec::with_capacity(3 + order.device.len());
    rest.extend_from_slice(&order.rotation.to_le_bytes());
    rest.push(u8::from(order.mirror));
    rest.extend_from_slice(order.device.as_bytes());
    rest
}

pub fn parse_camera_body(rest: &[u8]) -> Option<CameraOrder> {
    let rotation = u16::from_le_bytes([*rest.first()?, *rest.get(1)?]);
    let mirror = *rest.get(2)? != 0;
    let device = core::str::from_utf8(&rest[3..]).ok()?.to_owned();
    Some(CameraOrder {
        device,
        rotation,
        mirror,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraSeen {
    pub id: String,
    pub name: String,
}

pub fn cameras_body(cameras: &[CameraSeen]) -> Vec<u8> {
    let clean = |s: &str| s.replace(['\t', '\n'], " ");
    cameras
        .iter()
        .map(|c| format!("{}\t{}\n", clean(&c.id), clean(&c.name)))
        .collect::<String>()
        .into_bytes()
}

pub fn parse_cameras_body(rest: &[u8]) -> Vec<CameraSeen> {
    String::from_utf8_lossy(rest)
        .lines()
        .filter_map(|line| {
            let (id, name) = line.split_once('\t')?;
            Some(CameraSeen {
                id: id.to_owned(),
                name: name.to_owned(),
            })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UrlStatus {
    pub position: Option<f64>,
    pub duration: Option<f64>,
    pub seekable: Option<(f64, f64)>,
    pub playing: bool,
    pub ready: bool,
    pub buffered_percent: Option<u8>,
    pub ended: bool,
    pub failed: bool,
}

const STATUS_PLAYING: u8 = 1;
const STATUS_READY: u8 = 2;
const STATUS_ENDED: u8 = 4;
const STATUS_FAILED: u8 = 8;
const STATUS_BUFFERING: u8 = 16;

pub fn url_status_body(s: &UrlStatus) -> Vec<u8> {
    let flag = |on: bool, bit: u8| if on { bit } else { 0 };
    let flags = flag(s.playing, STATUS_PLAYING)
        | flag(s.ready, STATUS_READY)
        | flag(s.ended, STATUS_ENDED)
        | flag(s.failed, STATUS_FAILED)
        | flag(s.buffered_percent.is_some(), STATUS_BUFFERING);
    let mut rest = vec![flags, s.buffered_percent.unwrap_or(0)];
    let (start, end) = s.seekable.unzip();
    for t in [s.position, s.duration, start, end] {
        rest.extend_from_slice(&t.unwrap_or(f64::NAN).to_le_bytes());
    }
    rest
}

pub fn parse_url_status(rest: &[u8]) -> Option<UrlStatus> {
    let (&flags, rest) = rest.split_first()?;
    let (&percent, rest) = rest.split_first()?;
    let (times, _) = rest.as_chunks::<8>();
    if times.len() < 4 {
        return None;
    }
    let time = |i: usize| Some(f64::from_le_bytes(times[i])).filter(|t| !t.is_nan());
    Some(UrlStatus {
        position: time(0),
        duration: time(1),
        seekable: time(2).zip(time(3)),
        playing: flags & STATUS_PLAYING != 0,
        ready: flags & STATUS_READY != 0,
        buffered_percent: (flags & STATUS_BUFFERING != 0).then_some(percent),
        ended: flags & STATUS_ENDED != 0,
        failed: flags & STATUS_FAILED != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(op: u8, id: u32, rest: &[u8]) -> Vec<u8> {
        encode_reply(op, id, rest)
    }

    #[test]
    fn a_whole_message_comes_back_out() {
        let mut f = Framer::new();
        f.push(&frame(2, 0x7a00_0001, &[1, 2, 3]));

        assert_eq!(
            f.next_message(),
            Some(Ok(Message {
                op: 2,
                id: 0x7a00_0001,
                rest: vec![1, 2, 3]
            }))
        );
        assert_eq!(f.next_message(), None);
    }

    #[test]
    fn a_message_split_across_chunks_is_reassembled() {
        let msg = frame(3, 7, &[9; 40]);
        let mut f = Framer::new();

        for piece in msg.chunks(6) {
            f.push(piece);
        }

        assert_eq!(f.next_message().unwrap().unwrap().rest.len(), 40);
    }

    #[test]
    fn several_messages_in_one_chunk_come_out_in_order() {
        let mut buf = frame(1, 10, b"a");
        buf.extend(frame(2, 20, b"bb"));
        let mut f = Framer::new();
        f.push(&buf);

        assert_eq!(f.next_message().unwrap().unwrap().id, 10);
        assert_eq!(f.next_message().unwrap().unwrap().id, 20);
        assert_eq!(f.next_message(), None);
    }

    #[test]
    fn a_payload_too_short_for_a_header_is_skipped() {
        let mut buf = 3u32.to_le_bytes().to_vec();
        buf.extend_from_slice(&[9, 9, 9]);
        buf.extend(frame(4, 5, b"ok"));
        let mut f = Framer::new();
        f.push(&buf);

        assert_eq!(f.next_message().unwrap().unwrap().id, 5);
    }

    #[test]
    fn a_message_with_no_rest_is_still_a_message() {
        let mut f = Framer::new();
        f.push(&frame(3, 99, &[]));

        assert_eq!(
            f.next_message(),
            Some(Ok(Message {
                op: 3,
                id: 99,
                rest: vec![]
            }))
        );
    }

    #[test]
    fn nothing_comes_out_of_nothing() {
        let mut f = Framer::new();
        assert_eq!(f.next_message(), None);
        f.push(&[1, 2, 3]);
        assert_eq!(f.next_message(), None);
    }

    #[test]
    fn every_plane_has_its_tag_and_screen() {
        assert_eq!(plane_place(PLANE_MAIN), Some(("main".into(), "main")));
        assert_eq!(plane_place(PLANE_VIDEO), Some(("video".into(), "main")));
        assert_eq!(plane_place(PLANE_CAMERA), Some(("camera".into(), "main")));
        assert_eq!(plane_place(PLANE_AIRPLAY), Some(("airplay".into(), "main")));
        assert_eq!(
            plane_place(PLANE_CAMERA_CLUSTER),
            Some(("camera-cluster".into(), "cluster"))
        );
        assert_eq!(
            plane_place(PLANE_CAMERA_AUX),
            Some(("camera-aux".into(), "aux"))
        );
        assert_eq!(
            plane_place(CLUSTER_PLANE_MIN + 1),
            Some(("cluster-cluster".into(), "cluster"))
        );
        assert_eq!(
            plane_place(CLUSTER_PLANE_MAX),
            Some(("cluster-aux".into(), "aux"))
        );
        assert_eq!(plane_place(PLANE_CLUSTER_RECV), None);
        assert_eq!(plane_place(CLUSTER_PLANE_MAX + 1), None);
    }

    #[test]
    fn a_video_window_names_its_plane() {
        assert_eq!(video_app_id("cluster-main"), "livi-video:cluster-main");
        assert_eq!(video_tag("livi-video:cluster-main"), Some("cluster-main"));
        assert_eq!(video_tag("livi-video"), None);
        assert_eq!(video_tag("livi-videos:main"), None);
    }

    #[test]
    fn a_camera_order_and_the_camera_list_come_back_apart() {
        let order = CameraOrder {
            device: "/dev/video0".into(),
            rotation: 270,
            mirror: true,
        };
        assert_eq!(parse_camera_body(&camera_body(&order)), Some(order));
        assert_eq!(parse_camera_body(&[1]), None);
        let seen = vec![
            CameraSeen {
                id: "/dev/video0".into(),
                name: "USB\tCam".into(),
            },
            CameraSeen {
                id: "0x1420000".into(),
                name: "FaceTime HD".into(),
            },
        ];
        let back = parse_cameras_body(&cameras_body(&seen));
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].name, "USB Cam");
        assert_eq!(back[1], seen[1]);
        assert!(parse_cameras_body(&[]).is_empty());
    }

    #[test]
    fn a_plane_body_comes_back_apart() {
        let body = plane_body(VideoCodec::H265, &[1, 2]);
        assert_eq!(body, [&[4u8][..], b"h265", &[1, 2]].concat());
        assert_eq!(
            parse_plane_body(&body),
            Some((VideoCodec::H265, &[1u8, 2][..]))
        );
        assert_eq!(parse_plane_body(&[4, b'h', b'2']), None);
        assert_eq!(parse_plane_body(&[4, b'h', b'2', b'6', b'6']), None);
        assert_eq!(parse_plane_body(&[]), None);
    }

    #[test]
    fn a_probe_reads_back_what_it_printed() {
        let probe = Probe::of(|c| Decoders {
            hw: c == VideoCodec::H264,
            sw: c != VideoCodec::Av1,
        });
        let line = probe.to_string();
        assert_eq!(line, "h264=hw+sw h265=sw vp9=sw av1=-");
        assert_eq!(line.parse::<Probe>(), Ok(probe));
        let urls = Probe { url: true, ..probe };
        assert_eq!(urls.to_string(), "h264=hw+sw h265=sw vp9=sw av1=- url");
        assert_eq!(urls.to_string().parse::<Probe>(), Ok(urls));
        assert!("h266=hw".parse::<Probe>().is_err());
        assert_eq!("".parse::<Probe>(), Ok(Probe::default()));
    }

    #[test]
    fn a_url_body_comes_back_apart() {
        let body = url_body("http://127.0.0.1:9/a.m3u8", "speakers");
        assert_eq!(&body[..2], &[8, 0]);
        assert_eq!(
            parse_url_body(&body),
            Some(("http://127.0.0.1:9/a.m3u8".into(), "speakers".into()))
        );
        assert_eq!(
            parse_url_body(&url_body("http://x/", "")),
            Some(("http://x/".into(), "".into()))
        );
    }

    #[test]
    fn a_url_body_without_its_url_is_nothing() {
        assert_eq!(parse_url_body(&url_body("", "speakers")), None);
        assert_eq!(parse_url_body(&[9, 0, b's']), None);
        assert_eq!(parse_url_body(&[1]), None);
        assert_eq!(parse_url_body(&[0, 0, 0xff]), None);
    }

    #[test]
    fn a_reply_carries_its_length_ahead_of_the_header() {
        let out = encode_reply(2, 0x0102_0304, &[7, 8]);

        assert_eq!(out.len(), 4 + 5 + 2);
        assert_eq!(&out[..4], &[7, 0, 0, 0]);
        assert_eq!(out[4], 2);
        assert_eq!(&out[5..9], &[4, 3, 2, 1]);
        assert_eq!(&out[9..], &[7, 8]);
    }

    #[test]
    fn a_url_status_comes_back_apart() {
        let full = UrlStatus {
            position: Some(12.5),
            duration: Some(600.0),
            seekable: Some((0.0, 600.0)),
            playing: true,
            ready: true,
            buffered_percent: Some(40),
            ended: true,
            failed: true,
        };
        assert_eq!(parse_url_status(&url_status_body(&full)), Some(full));
        let live = UrlStatus {
            position: Some(3.0),
            ready: true,
            ..Default::default()
        };
        assert_eq!(parse_url_status(&url_status_body(&live)), Some(live));
        assert_eq!(parse_url_status(&url_status_body(&live)[..20]), None);
        assert_eq!(parse_url_status(&[1]), None);
        assert_eq!(parse_url_status(&[]), None);
    }
}
