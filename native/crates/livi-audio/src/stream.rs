// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_crypto::{ChaCha, nonce64};
pub use livi_output_proto::audio::AudioCodec as Codec;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub const RTP_HEADER_LEN: usize = 12;
pub const TAIL_LEN: usize = 24;
const NONCE_LEN: usize = 8;
const RTP_VERSION: u8 = 2;
/// The first two header bytes of an audio packet, until the stream has shown its own.
const RTP_HEAD: [u8; 2] = [RTP_VERSION << 6, 0x60];
const RTP_MARKER: u8 = 0x80;

pub trait AudioSink {
    fn on_started(&mut self, first_sample: u32);
    fn on_rtp(&mut self, rtp: &[u8], sample: u32);
}

/// How a stream asks the phone to send lost packets again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resend {
    /// How long a missing packet is still worth asking for.
    pub window: Duration,
    /// The phone's control port from its SETUP, 0 when it named none.
    pub peer_control_port: u16,
}

impl Resend {
    const MIN_LATENCY_MS: u32 = 300;
    const MAX_WINDOW_MS: u32 = 700;

    /// Only buffered streams have the time for a resend to arrive before its playout.
    pub fn for_stream(latency_ms: u32, realtime: bool, peer_control_port: u16) -> Option<Self> {
        if realtime || latency_ms < Self::MIN_LATENCY_MS {
            return None;
        }
        let window = (latency_ms * 7 / 10).min(Self::MAX_WINDOW_MS);
        Some(Self {
            window: Duration::from_millis(u64::from(window)),
            peer_control_port,
        })
    }
}

/// A burst longer than this is a stream jump, not loss worth repairing.
const RESEND_MAX_BURST: i16 = 128;
const RESEND_MAX_PENDING: usize = 256;
const RESEND_RETRY: Duration = Duration::from_millis(90);
const RESEND_REPORT: Duration = Duration::from_secs(10);

struct Missing {
    seq: u16,
    since: Instant,
    asked: Option<Instant>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct ResendStats {
    pub lost: u32,
    pub asked: u32,
    pub recovered: u32,
    pub gave_up: u32,
}

pub struct AudioStream {
    key: ChaCha,
    started: bool,
    next_seq: Option<u16>,
    sink: Box<dyn AudioSink + Send>,
    head: [u8; 2],
    resend: Option<Resend>,
    missing: VecDeque<Missing>,
    stats: ResendStats,
    reported: Option<(Instant, ResendStats)>,
}

impl AudioStream {
    pub fn new(key: [u8; 32], sink: Box<dyn AudioSink + Send>) -> Self {
        Self {
            key: ChaCha::new(&key),
            started: false,
            next_seq: None,
            sink,
            head: RTP_HEAD,
            resend: None,
            missing: VecDeque::new(),
            stats: ResendStats::default(),
            reported: None,
        }
    }

    pub fn with_resend(mut self, resend: Option<Resend>) -> Self {
        self.resend = resend;
        self
    }

    pub fn resend(&self) -> Option<Resend> {
        self.resend
    }

    pub fn resend_stats(&self) -> ResendStats {
        self.stats
    }

    pub fn reset(&mut self) {
        self.started = false;
        self.next_seq = None;
        self.missing.clear();
    }

    /// The runs of missing packets to ask the phone for now, as (first, count).
    pub fn due_requests(&mut self, now: Instant) -> Vec<(u16, u16)> {
        let Some(resend) = self.resend else {
            return Vec::new();
        };
        let before = self.missing.len();
        self.missing
            .retain(|m| now.saturating_duration_since(m.since) < resend.window);
        self.stats.gave_up += (before - self.missing.len()) as u32;

        let mut runs: Vec<(u16, u16)> = Vec::new();
        for m in &mut self.missing {
            if m.asked
                .is_some_and(|at| now.saturating_duration_since(at) < RESEND_RETRY)
            {
                continue;
            }
            m.asked = Some(now);
            self.stats.asked += 1;
            match runs.last_mut() {
                Some((first, count)) if first.wrapping_add(*count) == m.seq => *count += 1,
                _ => runs.push((m.seq, 1)),
            }
        }
        self.report(now);
        runs
    }

    fn report(&mut self, now: Instant) {
        let (at, last) = *self.reported.get_or_insert((now, self.stats));
        if now.saturating_duration_since(at) < RESEND_REPORT {
            return;
        }
        if last != self.stats {
            let s = self.stats;
            eprintln!(
                "[cp_audio] resend: {} lost, {} asked, {} recovered, {} given up",
                s.lost, s.asked, s.recovered, s.gave_up
            );
        }
        self.reported = Some((now, self.stats));
    }

    pub fn push(&mut self, packet: &[u8]) {
        if packet.len() < RTP_HEADER_LEN + TAIL_LEN {
            return;
        }
        let end = packet.len();
        let aad = &packet[4..RTP_HEADER_LEN];
        let body = &packet[RTP_HEADER_LEN..end - TAIL_LEN];
        let tag = &packet[end - TAIL_LEN..end - NONCE_LEN];
        let counter = packet[end - NONCE_LEN..].try_into().map(u64::from_le_bytes);
        let Ok(counter) = counter else {
            return;
        };

        let Some(payload) = self.key.open_detached(&nonce64(counter), body, tag, aad) else {
            eprintln!("[cp_audio] packet failed authentication");
            return;
        };

        let sample = u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]);
        if !self.check_seq(u16::from_be_bytes([packet[2], packet[3]])) {
            return;
        }
        if !self.started {
            self.started = true;
            self.sink.on_started(sample);
        }

        let mut rtp = Vec::with_capacity(RTP_HEADER_LEN + payload.len());
        rtp.extend_from_slice(&packet[..RTP_HEADER_LEN]);
        // A resent packet comes with its first two header bytes zeroed, so it takes the stream's.
        if rtp[0] >> 6 == RTP_VERSION {
            self.head = [rtp[0], rtp[1] & !RTP_MARKER];
        } else {
            rtp[..2].copy_from_slice(&self.head);
        }
        rtp.extend_from_slice(&payload);
        self.sink.on_rtp(&rtp, sample);
    }

    /// False for a second copy of a packet that was already asked for and has arrived.
    fn check_seq(&mut self, seq: u16) -> bool {
        let Some(next) = self.next_seq else {
            self.next_seq = Some(seq.wrapping_add(1));
            return true;
        };
        let gap = seq.wrapping_sub(next) as i16;
        if gap < 0 {
            if self.resend.is_none() {
                eprintln!("[cp_audio] packet {seq} late by {}", -gap);
                return true;
            }
            return match self.missing.iter().position(|m| m.seq == seq) {
                Some(at) => {
                    self.missing.remove(at);
                    self.stats.recovered += 1;
                    true
                }
                None => false,
            };
        }
        if gap > 0 {
            if self.resend.is_none() {
                eprintln!("[cp_audio] {gap} packets lost before {seq}");
            } else if gap <= RESEND_MAX_BURST {
                self.stats.lost += gap as u32;
                let now = Instant::now();
                for i in 0..gap as u16 {
                    if self.missing.len() >= RESEND_MAX_PENDING {
                        self.missing.pop_front();
                        self.stats.gave_up += 1;
                    }
                    self.missing.push_back(Missing {
                        seq: next.wrapping_add(i),
                        since: now,
                        asked: None,
                    });
                }
            } else {
                eprintln!("[cp_audio] {gap} packets lost before {seq}, too many to ask for");
                self.missing.clear();
            }
        }
        self.next_seq = Some(seq.wrapping_add(1));
        true
    }
}

fn aac_freq_index(clock_rate: u32) -> u16 {
    match clock_rate {
        96000 => 0,
        88200 => 1,
        64000 => 2,
        48000 => 3,
        44100 => 4,
        32000 => 5,
        24000 => 6,
        22050 => 7,
        16000 => 8,
        _ => 3,
    }
}

pub fn lpcm_caps(codec: Codec, clock_rate: u32, channels: u8) -> String {
    let format = match codec {
        Codec::PcmLe => "S16LE",
        Codec::Pcm24 => "S24BE",
        _ => "S16BE",
    };
    format!("audio/x-raw,format={format},layout=interleaved,rate={clock_rate},channels={channels}")
}

const AOT_ESCAPE: u32 = 31;
const AOT_ER_AAC_ELD: u32 = 39;
const ALAC_FRAMES: u32 = 352;

fn eld_config(clock_rate: u32, channels: u8) -> String {
    let frame_length_480 = 1;
    let config = (AOT_ESCAPE << 27)
        | ((AOT_ER_AAC_ELD - 32) << 21)
        | (u32::from(aac_freq_index(clock_rate)) << 17)
        | (u32::from(channels) << 13)
        | (frame_length_480 << 12);
    format!("{config:08x}")
}

fn alac_cookie(clock_rate: u32, channels: u8, bits: u8) -> String {
    format!(
        "00000024616c616300000000{ALAC_FRAMES:08x}00{bits:02x}280a0e{channels:02x}00ff0000000000000000{clock_rate:08x}"
    )
}

pub fn alac_caps(clock_rate: u32, channels: u8, bits: u8) -> String {
    format!(
        "audio/x-alac,rate=(int){clock_rate},channels=(int){channels},samplesize=(int){bits},\
         codec_data=(buffer){}",
        alac_cookie(clock_rate, channels, bits)
    )
}

pub fn aac_raw_caps(asc: &[u8], clock_rate: u32, channels: u8) -> String {
    let hex = livi_base::hex::encode(asc);
    format!(
        "audio/mpeg,mpegversion=(int)4,stream-format=(string)raw,framed=(boolean)true,\
         rate=(int){clock_rate},channels=(int){channels},codec_data=(buffer){hex}"
    )
}

pub fn rtp_caps(codec: Codec, payload_type: u8, clock_rate: u32, channels: u8) -> String {
    if matches!(codec, Codec::Pcm | Codec::PcmLe | Codec::Pcm24) {
        return lpcm_caps(codec, clock_rate, channels);
    }
    if codec == Codec::Opus {
        let mut caps = String::from("application/x-rtp,media=audio");
        caps.push_str(&format!(",clock-rate={clock_rate}"));
        caps.push_str(",encoding-name=OPUS");
        caps.push_str(&format!(",payload={payload_type}"));
        return caps;
    }

    let config = if codec == Codec::AacEld {
        eld_config(clock_rate, channels)
    } else {
        let asc = (2u16 << 11) | (aac_freq_index(clock_rate) << 7) | ((channels as u16) << 3);
        format!("{asc:04x}")
    };
    let mut caps = String::from("application/x-rtp,media=(string)audio");
    caps.push_str(&format!(",clock-rate=(int){clock_rate}"));
    caps.push_str(",encoding-name=(string)MPEG4-GENERIC,mode=(string)AAC-hbr");
    caps.push_str(&format!(",config=(string){config}"));
    caps.push_str(",sizelength=(string)13,indexlength=(string)3,indexdeltalength=(string)3");
    caps.push_str(&format!(",payload=(int){payload_type}"));
    caps
}

pub fn reframe_aac(rtp: &[u8], payload_type: u8) -> Vec<u8> {
    if rtp.len() < RTP_HEADER_LEN {
        return rtp.to_vec();
    }
    let au = &rtp[RTP_HEADER_LEN..];
    let au_header = ((au.len() << 3) & 0xffff) as u16;

    let mut out = Vec::with_capacity(rtp.len() + 4);
    out.extend_from_slice(&rtp[..RTP_HEADER_LEN]);
    out.extend_from_slice(&[0x00, 0x10, (au_header >> 8) as u8, au_header as u8]);
    out.extend_from_slice(au);
    out[1] = 0x80 | (payload_type & 0x7f);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn airplay_decoder_configs_follow_the_sample_rate() {
        assert_eq!(eld_config(44100, 2), "f8e85000");
        assert_eq!(eld_config(48000, 2), "f8e65000");
        assert_eq!(
            alac_cookie(44100, 2, 16),
            "00000024616c616300000000000001600010280a0e0200ff00000000000000000000ac44"
        );
        assert!(alac_cookie(48000, 2, 16).ends_with("0000bb80"));
        assert!(alac_cookie(44100, 2, 24).starts_with("00000024616c61630000000000000160001828"));
    }

    use super::*;
    use livi_crypto::chacha_seal;
    use std::sync::{Arc, Mutex};

    const KEY: [u8; 32] = [9u8; 32];

    #[derive(Default)]
    struct Reports {
        started: Vec<u32>,
        rtp: Vec<(Vec<u8>, u32)>,
    }

    #[derive(Default, Clone)]
    struct Seen(Arc<Mutex<Reports>>);

    impl Seen {
        fn started(&self) -> Vec<u32> {
            self.0.lock().unwrap().started.clone()
        }

        fn payloads(&self) -> Vec<(Vec<u8>, u32)> {
            self.0
                .lock()
                .unwrap()
                .rtp
                .iter()
                .map(|(p, s)| (p[RTP_HEADER_LEN..].to_vec(), *s))
                .collect()
        }
    }

    impl AudioSink for Seen {
        fn on_started(&mut self, first_sample: u32) {
            self.0.lock().unwrap().started.push(first_sample);
        }

        fn on_rtp(&mut self, rtp: &[u8], sample: u32) {
            self.0.lock().unwrap().rtp.push((rtp.to_vec(), sample));
        }
    }

    fn stream(seen: &Seen) -> AudioStream {
        AudioStream::new(KEY, Box::new(seen.clone()))
    }

    fn packet(sample: u32, nonce_counter: u64, plain: &[u8]) -> Vec<u8> {
        let mut header = vec![0x80, 0x60, 0x00, 0x00];
        header.extend_from_slice(&sample.to_be_bytes());
        header.extend_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd]);

        let sealed = chacha_seal(&KEY, &nonce64(nonce_counter), plain, &header[4..]);

        let mut pkt = header;
        pkt.extend_from_slice(&sealed);
        pkt.extend_from_slice(&nonce_counter.to_le_bytes());
        pkt
    }

    #[test]
    fn a_packet_arrives_decrypted_and_carries_its_sample_position() {
        let seen = Seen::default();
        let mut s = stream(&seen);

        s.push(&packet(4242, 0, b"first"));

        assert_eq!(seen.payloads(), vec![(b"first".to_vec(), 4242)]);
    }

    #[test]
    fn the_start_is_announced_once_with_the_first_sample_position() {
        let seen = Seen::default();
        let mut s = stream(&seen);

        s.push(&packet(100, 0, b"one"));
        s.push(&packet(200, 1, b"two"));

        assert_eq!(seen.started(), vec![100]);
        assert_eq!(seen.payloads().len(), 2);
    }

    #[test]
    fn a_packet_that_fails_authentication_is_dropped() {
        let seen = Seen::default();
        let mut s = stream(&seen);
        let mut bad = packet(1, 0, b"tampered");
        bad[RTP_HEADER_LEN] ^= 0xff;

        s.push(&bad);

        assert!(seen.payloads().is_empty());
        assert!(seen.started().is_empty());
    }

    #[test]
    fn a_datagram_too_short_for_header_and_tail_is_ignored() {
        let seen = Seen::default();
        let mut s = stream(&seen);

        s.push(&[0u8; RTP_HEADER_LEN + TAIL_LEN - 1]);

        assert!(seen.payloads().is_empty());
    }

    #[test]
    fn an_empty_payload_still_reports() {
        let seen = Seen::default();
        let mut s = stream(&seen);

        s.push(&packet(7, 0, b""));

        assert_eq!(seen.payloads(), vec![(Vec::new(), 7)]);
    }

    #[test]
    fn reset_makes_the_next_packet_the_first_again() {
        let seen = Seen::default();
        let mut s = stream(&seen);
        s.push(&packet(10, 0, b"one"));

        s.reset();
        s.push(&packet(20, 1, b"two"));

        assert_eq!(seen.started(), vec![10, 20]);
    }
}

#[cfg(test)]
mod wire {
    use super::*;

    #[test]
    fn opus_caps_name_the_clock_rate_and_payload_type() {
        let caps = rtp_caps(Codec::Opus, 97, 48000, 1);

        assert_eq!(
            caps,
            "application/x-rtp,media=audio,clock-rate=48000,encoding-name=OPUS,payload=97"
        );
    }

    #[test]
    fn aac_caps_carry_the_rfc_3640_fields_as_strings() {
        let caps = rtp_caps(Codec::AacLc, 96, 44100, 2);

        assert!(caps.contains("clock-rate=(int)44100"));
        assert!(caps.contains("mode=(string)AAC-hbr"));
        assert!(caps.contains("sizelength=(string)13"));
        assert!(caps.contains("payload=(int)96"));
    }

    #[test]
    fn the_aac_config_holds_object_type_frequency_index_and_channels() {
        let caps = rtp_caps(Codec::AacLc, 96, 44100, 2);
        let asc = (2u16 << 11) | (4u16 << 7) | (2u16 << 3);

        assert!(caps.contains(&format!("config=(string){asc:04x}")));
    }

    #[test]
    fn an_unknown_rate_falls_back_to_the_48k_index() {
        assert_eq!(aac_freq_index(11025), aac_freq_index(48000));
    }

    #[test]
    fn carplay_samples_are_big_endian_and_handed_over_ones_are_not() {
        assert!(rtp_caps(Codec::Pcm, 0, 44100, 2).contains("format=S16BE"));
        assert!(rtp_caps(Codec::PcmLe, 0, 44100, 2).contains("format=S16LE"));
        assert!(rtp_caps(Codec::Pcm24, 0, 48000, 2).contains("format=S24BE"));
    }

    #[test]
    fn the_reframe_inserts_the_au_header_and_sets_marker_and_payload_type() {
        let mut rtp = vec![0x80, 0x60, 0, 0, 0, 0, 0, 1, 1, 2, 3, 4];
        rtp.extend_from_slice(&[0xaa; 5]);

        let out = reframe_aac(&rtp, 96);

        assert_eq!(out.len(), rtp.len() + 4);
        assert_eq!(out[1], 0x80 | 96);
        assert_eq!(&out[12..16], &[0x00, 0x10, 0x00, (5 << 3) as u8]);
        assert_eq!(&out[16..], &[0xaa; 5]);
    }

    #[test]
    fn a_packet_without_a_header_is_left_alone() {
        assert_eq!(reframe_aac(&[1, 2, 3], 96), vec![1, 2, 3]);
    }
}

pub mod receiver {
    use super::AudioStream;
    use socket2::{Domain, Protocol, Socket, Type};
    use std::net::{SocketAddr, UdpSocket};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    const DATAGRAM: usize = 4096;
    const POLL: Duration = Duration::from_millis(50);
    /// Room for a burst that arrives while the reader is not scheduled.
    const RECEIVE_BUFFER: usize = 1 << 20;

    const RTCP_VERSION: u8 = 0x80;
    const RTCP_RESEND_REQUEST: u8 = 0xd5;
    const RTCP_RESEND_RESPONSE: u8 = 0x56;
    const RTCP_HEADER_LEN: usize = 4;

    pub fn resend_request(first: u16, count: u16) -> [u8; 8] {
        let f = first.to_be_bytes();
        let c = count.to_be_bytes();
        [
            RTCP_VERSION,
            RTCP_RESEND_REQUEST,
            0,
            1,
            f[0],
            f[1],
            c[0],
            c[1],
        ]
    }

    /// The audio packet inside a resend response, None for anything else on the control port.
    pub fn resent_packet(datagram: &[u8]) -> Option<&[u8]> {
        if datagram.len() <= RTCP_HEADER_LEN || datagram[1] & 0x7f != RTCP_RESEND_RESPONSE {
            return None;
        }
        Some(&datagram[RTCP_HEADER_LEN..])
    }

    /// Where the phone listens for resend requests, once enough is known.
    #[derive(Default)]
    struct Peer {
        data_from: Option<SocketAddr>,
        control_from: Option<SocketAddr>,
    }

    impl Peer {
        fn control(&self, named_port: u16) -> Option<SocketAddr> {
            if named_port > 0 {
                let mut addr = self.data_from?;
                addr.set_port(named_port);
                return Some(addr);
            }
            self.control_from
        }
    }

    pub struct AudioReceiver {
        stop: Arc<AtomicBool>,
        threads: Vec<JoinHandle<()>>,
    }

    fn bind_any_port() -> std::io::Result<UdpSocket> {
        let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_only_v6(false)?;
        let _ = socket.set_recv_buffer_size(RECEIVE_BUFFER);
        socket.bind(&"[::]:0".parse::<std::net::SocketAddr>().unwrap().into())?;
        let sock: UdpSocket = socket.into();
        sock.set_read_timeout(Some(POLL))?;
        Ok(sock)
    }

    fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    impl AudioReceiver {
        pub fn new(stream: AudioStream) -> std::io::Result<(Self, u16, u16)> {
            let data = bind_any_port()?;
            let control = bind_any_port()?;
            let data_port = data.local_addr()?.port();
            let control_port = control.local_addr()?.port();
            let resend = stream.resend();
            let named_port = resend.map_or(0, |r| r.peer_control_port);
            let asker = control.try_clone()?;
            let stream = Arc::new(Mutex::new(stream));
            let peer = Arc::new(Mutex::new(Peer::default()));

            let stop = Arc::new(AtomicBool::new(false));
            let mut threads = Vec::new();

            let data_stop = stop.clone();
            let data_stream = stream.clone();
            let data_peer = peer.clone();
            threads.push(
                std::thread::Builder::new()
                    .name("cp-audio-rx".into())
                    .spawn(move || {
                        crate::realtime::promote("cp-audio-rx");
                        let mut buf = [0u8; DATAGRAM];
                        let mut told = false;
                        while !data_stop.load(Ordering::Relaxed) {
                            let got = data.recv_from(&mut buf).ok();
                            let due = {
                                let mut stream = lock(&data_stream);
                                if let Some((n, _)) = got {
                                    stream.push(&buf[..n]);
                                }
                                stream.due_requests(Instant::now())
                            };
                            if resend.is_none() {
                                continue;
                            }
                            let to = {
                                let mut peer = lock(&data_peer);
                                if let Some((_, from)) = got {
                                    peer.data_from = Some(from);
                                }
                                peer.control(named_port)
                            };
                            if due.is_empty() {
                                continue;
                            }
                            let Some(to) = to else {
                                if !told {
                                    told = true;
                                    eprintln!(
                                        "[cp_audio] resend: the phone named no control port, lost packets stay lost"
                                    );
                                }
                                continue;
                            };
                            if !told {
                                told = true;
                                println!("[cp_audio] resend: asking {to} for lost packets");
                            }
                            for (first, count) in due {
                                let _ = asker.send_to(&resend_request(first, count), to);
                            }
                        }
                    })?,
            );

            let control_stop = stop.clone();
            threads.push(
                std::thread::Builder::new()
                    .name("cp-audio-rtcp".into())
                    .spawn(move || {
                        crate::realtime::promote("cp-audio-rtcp");
                        let mut buf = [0u8; DATAGRAM];
                        while !control_stop.load(Ordering::Relaxed) {
                            let Ok((n, from)) = control.recv_from(&mut buf) else {
                                continue;
                            };
                            lock(&peer).control_from = Some(from);
                            if let Some(packet) = resent_packet(&buf[..n]) {
                                lock(&stream).push(packet);
                            }
                        }
                    })?,
            );

            Ok((Self { stop, threads }, data_port, control_port))
        }
    }

    impl Drop for AudioReceiver {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            for t in self.threads.drain(..) {
                let _ = t.join();
            }
        }
    }
}

#[cfg(test)]
mod resend_tests {
    use super::receiver::{AudioReceiver, resend_request, resent_packet};
    use super::*;
    use livi_crypto::chacha_seal;
    use std::net::UdpSocket;
    use std::sync::{Arc, Mutex};

    const KEY: [u8; 32] = [9u8; 32];
    const WINDOW: Duration = Duration::from_millis(700);

    #[derive(Default, Clone)]
    struct Seen(Arc<Mutex<Vec<u16>>>, Arc<Mutex<Vec<[u8; 2]>>>);

    impl Seen {
        fn seqs(&self) -> Vec<u16> {
            self.0.lock().unwrap().clone()
        }

        fn heads(&self) -> Vec<[u8; 2]> {
            self.1.lock().unwrap().clone()
        }
    }

    /// The copy the phone sends back: the same packet with version and payload type zeroed.
    fn resent(seq: u16) -> Vec<u8> {
        let mut pkt = packet(seq);
        pkt[0] = 0;
        pkt[1] = 0;
        pkt
    }

    impl AudioSink for Seen {
        fn on_started(&mut self, _first_sample: u32) {}

        fn on_rtp(&mut self, rtp: &[u8], _sample: u32) {
            self.0
                .lock()
                .unwrap()
                .push(u16::from_be_bytes([rtp[2], rtp[3]]));
            self.1.lock().unwrap().push([rtp[0], rtp[1]]);
        }
    }

    fn packet(seq: u16) -> Vec<u8> {
        let s = seq.to_be_bytes();
        let mut header = vec![0x80, 0x60, s[0], s[1]];
        header.extend_from_slice(&(u32::from(seq) * 1024).to_be_bytes());
        header.extend_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd]);
        let counter = u64::from(seq);
        let sealed = chacha_seal(&KEY, &nonce64(counter), b"audio", &header[4..]);
        let mut pkt = header;
        pkt.extend_from_slice(&sealed);
        pkt.extend_from_slice(&counter.to_le_bytes());
        pkt
    }

    fn buffered(seen: &Seen) -> AudioStream {
        AudioStream::new(KEY, Box::new(seen.clone())).with_resend(Some(Resend {
            window: WINDOW,
            peer_control_port: 0,
        }))
    }

    #[test]
    fn only_buffered_streams_ask_for_resends() {
        assert_eq!(Resend::for_stream(80, true, 6000), None);
        assert_eq!(Resend::for_stream(1000, true, 6000), None);
        assert_eq!(Resend::for_stream(100, false, 6000), None);
        assert_eq!(
            Resend::for_stream(1000, false, 6000),
            Some(Resend {
                window: Duration::from_millis(700),
                peer_control_port: 6000,
            })
        );
        assert_eq!(
            Resend::for_stream(400, false, 0).map(|r| r.window),
            Some(Duration::from_millis(280))
        );
    }

    #[test]
    fn a_gap_is_asked_for_as_one_run() {
        let seen = Seen::default();
        let mut s = buffered(&seen);
        s.push(&packet(10));
        s.push(&packet(14));
        s.push(&packet(16));

        assert_eq!(s.due_requests(Instant::now()), vec![(11, 3), (15, 1)]);
        assert_eq!(s.resend_stats().lost, 4);
    }

    #[test]
    fn a_stream_without_resend_asks_for_nothing() {
        let seen = Seen::default();
        let mut s = AudioStream::new(KEY, Box::new(seen.clone()));
        s.push(&packet(1));
        s.push(&packet(5));

        assert!(s.due_requests(Instant::now()).is_empty());
        assert_eq!(seen.seqs(), vec![1, 5]);
    }

    #[test]
    fn a_resent_packet_fills_the_gap_and_its_second_copy_is_dropped() {
        let seen = Seen::default();
        let mut s = buffered(&seen);
        s.push(&packet(1));
        s.push(&packet(3));
        let _ = s.due_requests(Instant::now());

        s.push(&resent(2));
        s.push(&resent(2));

        assert_eq!(seen.seqs(), vec![1, 3, 2]);
        assert_eq!(seen.heads(), vec![[0x80, 0x60]; 3]);
        assert_eq!(s.resend_stats().recovered, 1);
        assert!(
            s.due_requests(Instant::now() + Duration::from_millis(200))
                .is_empty()
        );
    }

    #[test]
    fn a_resent_packet_takes_the_payload_type_of_its_stream() {
        let seen = Seen::default();
        let mut s = buffered(&seen);
        let typed = |seq: u16, second: u8| {
            let mut pkt = packet(seq);
            pkt[1] = second;
            pkt
        };
        s.push(&typed(1, 0xe1));
        s.push(&typed(3, 0x61));

        s.push(&resent(2));

        assert_eq!(seen.heads(), vec![[0x80, 0xe1], [0x80, 0x61], [0x80, 0x61]]);
    }

    #[test]
    fn a_request_is_repeated_after_a_pause_and_dropped_after_the_window() {
        let seen = Seen::default();
        let mut s = buffered(&seen);
        s.push(&packet(1));
        s.push(&packet(3));
        let t0 = Instant::now();

        assert_eq!(s.due_requests(t0), vec![(2, 1)]);
        assert!(s.due_requests(t0 + Duration::from_millis(20)).is_empty());
        assert_eq!(
            s.due_requests(t0 + Duration::from_millis(120)),
            vec![(2, 1)]
        );
        assert!(s.due_requests(t0 + Duration::from_millis(900)).is_empty());
        assert_eq!(s.resend_stats().gave_up, 1);
        assert_eq!(s.resend_stats().asked, 2);
    }

    #[test]
    fn the_sequence_wraps_without_a_false_gap() {
        let seen = Seen::default();
        let mut s = buffered(&seen);
        s.push(&packet(65534));
        s.push(&packet(0));

        assert_eq!(s.due_requests(Instant::now()), vec![(65535, 1)]);
    }

    #[test]
    fn a_jump_too_long_to_repair_is_not_asked_for() {
        let seen = Seen::default();
        let mut s = buffered(&seen);
        s.push(&packet(1));
        s.push(&packet(1000));

        assert!(s.due_requests(Instant::now()).is_empty());
        assert_eq!(seen.seqs(), vec![1, 1000]);
    }

    #[test]
    fn the_request_names_first_and_count_big_endian() {
        assert_eq!(
            resend_request(0x1234, 3),
            [0x80, 0xd5, 0x00, 0x01, 0x12, 0x34, 0x00, 0x03]
        );
    }

    #[test]
    fn only_a_resend_response_with_a_packet_is_unwrapped() {
        assert_eq!(
            resent_packet(&[0x80, 0xd6, 0, 1, 7, 8, 9]),
            Some(&[7u8, 8, 9][..])
        );
        assert_eq!(resent_packet(&[0x80, 0xd6, 0, 1]), None);
        assert_eq!(resent_packet(&[0x80, 0xd4, 0, 1, 7, 8, 9]), None);
    }

    fn wait_for(seen: &Seen, count: usize) -> Vec<u16> {
        let until = Instant::now() + Duration::from_secs(3);
        while seen.seqs().len() < count && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        seen.seqs()
    }

    #[test]
    fn the_receiver_asks_the_phone_and_plays_what_comes_back() {
        let seen = Seen::default();
        let phone_data = UdpSocket::bind("[::1]:0").unwrap();
        let phone_control = UdpSocket::bind("[::1]:0").unwrap();
        phone_control
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let stream = AudioStream::new(KEY, Box::new(seen.clone())).with_resend(Some(Resend {
            window: WINDOW,
            peer_control_port: phone_control.local_addr().unwrap().port(),
        }));
        let (_receiver, data_port, control_port) = AudioReceiver::new(stream).unwrap();

        for seq in [1u16, 2, 4] {
            phone_data
                .send_to(&packet(seq), ("::1", data_port))
                .unwrap();
        }
        let mut buf = [0u8; 64];
        let (n, from) = phone_control.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], &resend_request(3, 1));
        assert_eq!(from.port(), control_port);

        let mut answer = vec![0x80, 0xd6, 0x00, 0x01];
        answer.extend_from_slice(&resent(3));
        phone_control.send_to(&answer, from).unwrap();

        assert_eq!(wait_for(&seen, 4), vec![1, 2, 4, 3]);
        assert_eq!(seen.heads(), vec![[0x80, 0x60]; 4]);
    }

    #[test]
    fn the_receiver_learns_the_control_port_when_the_phone_named_none() {
        let seen = Seen::default();
        let phone_data = UdpSocket::bind("[::1]:0").unwrap();
        let phone_control = UdpSocket::bind("[::1]:0").unwrap();
        phone_control
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let stream = AudioStream::new(KEY, Box::new(seen.clone())).with_resend(Some(Resend {
            window: WINDOW,
            peer_control_port: 0,
        }));
        let (_receiver, data_port, control_port) = AudioReceiver::new(stream).unwrap();

        phone_control
            .send_to(&[0x80, 0xd4, 0, 1, 0, 0, 0, 0], ("::1", control_port))
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        for seq in [1u16, 3] {
            phone_data
                .send_to(&packet(seq), ("::1", data_port))
                .unwrap();
        }

        let mut buf = [0u8; 64];
        let (n, _) = phone_control.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], &resend_request(2, 1));
    }
}
