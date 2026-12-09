// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_crypto::{ChaCha, nonce64};
pub use livi_output_proto::audio::AudioCodec as Codec;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const RTP_HEADER_LEN: usize = 12;
pub const TAIL_LEN: usize = 24;
const NONCE_LEN: usize = 8;
const RESEND_MAX: u16 = 64;
const RESEND_TRIES: u8 = 3;
const RESEND_RETRY: Duration = Duration::from_millis(100);

pub trait AudioSink {
    fn on_started(&mut self, first_sample: u32);
    fn on_rtp(&mut self, rtp: &[u8], sample: u32);
}

pub struct AudioStream {
    key: ChaCha,
    started: bool,
    next_seq: Option<u16>,
    header: [u8; 2],
    pending: BTreeMap<u16, u8>,
    asked: Option<Instant>,
    sink: Box<dyn AudioSink + Send>,
}

impl AudioStream {
    pub fn new(key: [u8; 32], sink: Box<dyn AudioSink + Send>) -> Self {
        Self {
            key: ChaCha::new(&key),
            started: false,
            next_seq: None,
            header: [0; 2],
            pending: BTreeMap::new(),
            asked: None,
            sink,
        }
    }

    pub fn reset(&mut self) {
        self.started = false;
        self.next_seq = None;
        self.pending.clear();
        self.asked = None;
    }

    pub fn push(&mut self, packet: &[u8]) {
        self.take(packet, false);
    }

    pub fn push_resent(&mut self, packet: &[u8]) {
        if !self.started || packet.len() < 2 {
            return;
        }
        let mut packet = packet.to_vec();
        packet[..2].copy_from_slice(&self.header);
        self.take(&packet, true);
    }

    pub fn resend_requests(&mut self, now: Instant) -> Vec<(u16, u16)> {
        let retry = self
            .asked
            .is_none_or(|t| now.duration_since(t) >= RESEND_RETRY);
        self.pending
            .retain(|_, tries| *tries < RESEND_TRIES || !retry);
        let mut runs: Vec<(u16, u16)> = Vec::new();
        for (&seq, tries) in &mut self.pending {
            if *tries > 0 && !retry {
                continue;
            }
            *tries += 1;
            match runs.last_mut() {
                Some((first, count)) if first.wrapping_add(*count) == seq => *count += 1,
                _ => runs.push((seq, 1)),
            }
        }
        if !runs.is_empty() {
            self.asked = Some(now);
        }
        runs
    }

    fn take(&mut self, packet: &[u8], resent: bool) {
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
        let seq = u16::from_be_bytes([packet[2], packet[3]]);
        if !resent {
            self.check_seq(seq);
            self.header = [packet[0], packet[1]];
        }
        self.pending.remove(&seq);
        if !self.started {
            self.started = true;
            self.sink.on_started(sample);
        }

        let mut rtp = Vec::with_capacity(RTP_HEADER_LEN + payload.len());
        rtp.extend_from_slice(&packet[..RTP_HEADER_LEN]);
        rtp.extend_from_slice(&payload);
        self.sink.on_rtp(&rtp, sample);
    }

    fn check_seq(&mut self, seq: u16) {
        let gap = self
            .next_seq
            .map_or(0, |next| seq.wrapping_sub(next) as i16);
        if gap > 0 {
            eprintln!("[cp_audio] {gap} packets lost before {seq}");
            let first = seq.wrapping_sub((gap as u16).min(RESEND_MAX));
            for i in 0..(gap as u16).min(RESEND_MAX) {
                self.pending.insert(first.wrapping_add(i), 0);
            }
        } else if gap < 0 {
            eprintln!("[cp_audio] packet {seq} late by {}", -gap);
            return;
        }
        self.next_seq = Some(seq.wrapping_add(1));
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

    fn numbered(seq: u16, nonce_counter: u64, plain: &[u8]) -> Vec<u8> {
        let mut pkt = packet(u32::from(seq) * 1024, nonce_counter, plain);
        pkt[2..4].copy_from_slice(&seq.to_be_bytes());
        pkt
    }

    #[test]
    fn a_gap_is_asked_for_at_once_and_again_until_the_tries_run_out() {
        let seen = Seen::default();
        let mut s = stream(&seen);
        let t = Instant::now();
        s.push(&numbered(65534, 0, b"a"));
        assert!(s.resend_requests(t).is_empty());

        s.push(&numbered(2, 1, b"b"));

        assert_eq!(s.resend_requests(t), vec![(0, 2), (65535, 1)]);
        assert!(s.resend_requests(t + RESEND_RETRY / 2).is_empty());
        assert_eq!(s.resend_requests(t + RESEND_RETRY).len(), 2);
        assert_eq!(s.resend_requests(t + RESEND_RETRY * 2).len(), 2);
        assert!(s.resend_requests(t + RESEND_RETRY * 3).is_empty());
    }

    #[test]
    fn a_resent_packet_gets_the_stream_header_back_and_fills_the_gap() {
        let seen = Seen::default();
        let mut s = stream(&seen);
        s.push(&numbered(1, 0, b"one"));
        s.push(&numbered(3, 2, b"three"));
        assert_eq!(s.resend_requests(Instant::now()), vec![(2, 1)]);
        let mut resent = numbered(2, 1, b"two");
        resent[..2].copy_from_slice(&[0, 0]);

        s.push_resent(&resent);

        let rtp = seen.0.lock().unwrap().rtp.clone();
        assert_eq!(rtp[2].0[..4], [0x80, 0x60, 0, 2]);
        assert_eq!(seen.payloads()[2], (b"two".to_vec(), 2048));
        s.push(&numbered(4, 3, b"four"));
        assert!(s.resend_requests(Instant::now() + RESEND_RETRY).is_empty());
    }

    #[test]
    fn nothing_is_resent_before_the_stream_started() {
        let seen = Seen::default();
        let mut s = stream(&seen);

        s.push_resent(&numbered(2, 1, b"two"));

        assert!(seen.payloads().is_empty());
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
    use std::net::{IpAddr, SocketAddr, UdpSocket};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    const DATAGRAM: usize = 4096;
    const POLL: Duration = Duration::from_millis(200);
    const RESEND_TICK: Duration = Duration::from_millis(50);
    const RESEND_REQUEST: u8 = 0xD5;
    const RESEND_REPLY: u8 = 0xD6;

    fn resend_request(first: u16, count: u16) -> [u8; 8] {
        let [s0, s1] = first.to_be_bytes();
        let [c0, c1] = count.to_be_bytes();
        [0x80, RESEND_REQUEST, 0, 1, s0, s1, c0, c1]
    }

    fn resent_packet(reply: &[u8]) -> Option<&[u8]> {
        (reply.len() > 4 + super::RTP_HEADER_LEN + super::TAIL_LEN && reply[1] == RESEND_REPLY)
            .then(|| &reply[4..])
    }

    struct Shared {
        stream: AudioStream,
        phone: Option<IpAddr>,
    }

    fn ask(shared: &mut Shared, socket: &UdpSocket, port: u16) {
        let runs = shared.stream.resend_requests(Instant::now());
        let Some(phone) = shared.phone.filter(|_| port != 0) else {
            return;
        };
        let to = SocketAddr::new(phone, port);
        for (first, count) in runs {
            let _ = socket.send_to(&resend_request(first, count), to);
        }
    }

    pub struct AudioReceiver {
        stop: Arc<AtomicBool>,
        threads: Vec<JoinHandle<()>>,
    }

    fn bind_any_port() -> std::io::Result<UdpSocket> {
        let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_only_v6(false)?;
        socket.bind(&"[::]:0".parse::<std::net::SocketAddr>().unwrap().into())?;
        let sock: UdpSocket = socket.into();
        sock.set_read_timeout(Some(POLL))?;
        Ok(sock)
    }

    impl AudioReceiver {
        pub fn new(stream: AudioStream, resend_port: u16) -> std::io::Result<(Self, u16, u16)> {
            let data = bind_any_port()?;
            let control = bind_any_port()?;
            control.set_read_timeout(Some(RESEND_TICK))?;
            let data_port = data.local_addr()?.port();
            let control_port = control.local_addr()?.port();
            let requests = control.try_clone()?;

            let stop = Arc::new(AtomicBool::new(false));
            let shared = Arc::new(Mutex::new(Shared {
                stream,
                phone: None,
            }));
            let mut threads = Vec::new();

            let data_stop = stop.clone();
            let data_shared = shared.clone();
            threads.push(
                std::thread::Builder::new()
                    .name("cp-audio-rx".into())
                    .spawn(move || {
                        crate::realtime::promote("cp-audio-rx");
                        let mut buf = [0u8; DATAGRAM];
                        while !data_stop.load(Ordering::Relaxed) {
                            let Ok((n, from)) = data.recv_from(&mut buf) else {
                                continue;
                            };
                            if let Ok(mut s) = data_shared.lock() {
                                s.phone = Some(from.ip());
                                s.stream.push(&buf[..n]);
                                ask(&mut s, &requests, resend_port);
                            }
                        }
                    })?,
            );

            let control_stop = stop.clone();
            threads.push(
                std::thread::Builder::new()
                    .name("cp-audio-rtcp".into())
                    .spawn(move || {
                        let mut buf = [0u8; DATAGRAM];
                        while !control_stop.load(Ordering::Relaxed) {
                            let got = control.recv(&mut buf).ok();
                            let Ok(mut s) = shared.lock() else {
                                continue;
                            };
                            if let Some(packet) = got.and_then(|n| resent_packet(&buf[..n])) {
                                s.stream.push_resent(packet);
                            }
                            ask(&mut s, &control, resend_port);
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

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_request_names_the_first_missing_packet_and_how_many() {
            assert_eq!(
                resend_request(0xfffe, 3),
                [0x80, 0xD5, 0, 1, 0xff, 0xfe, 0, 3]
            );
        }

        #[test]
        fn only_a_reply_that_carries_a_packet_is_taken() {
            let mut reply = vec![0x80, RESEND_REPLY, 0, 0];
            reply
                .extend_from_slice(&[9; super::super::RTP_HEADER_LEN + super::super::TAIL_LEN + 1]);
            assert_eq!(resent_packet(&reply), Some(&reply[4..]));
            assert_eq!(resent_packet(&reply[..8]), None);
            reply[1] = RESEND_REQUEST;
            assert_eq!(resent_packet(&reply), None);
        }
    }
}
