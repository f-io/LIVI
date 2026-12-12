// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_crypto::{ChaCha, TAG_LEN, nonce64};
use livi_video::nal::{CpCodec, detect_codec};

pub const HEADER_LEN: usize = 128;
const OP_VIDEO_FRAME: u8 = 0;
const OP_VIDEO_CONFIG: u8 = 1;
const MAX_BODY: usize = 8 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct Implausible(pub usize);

pub trait ScreenSink {
    fn on_config(&mut self, codec: CpCodec, atom: &[u8]);
    fn on_frame(&mut self, nal: &[u8]);
}

pub struct ScreenStream {
    key: ChaCha,
    counter: u64,
    acc: Vec<u8>,
    sink: Box<dyn ScreenSink>,
}

impl ScreenStream {
    pub fn new(key: [u8; 32], sink: Box<dyn ScreenSink>) -> Self {
        Self {
            key: ChaCha::new(&key),
            counter: 0,
            acc: Vec::new(),
            sink,
        }
    }

    pub fn reset(&mut self) {
        self.acc.clear();
        self.counter = 0;
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Implausible> {
        self.acc.extend_from_slice(chunk);
        let mut at = 0;
        let result = loop {
            let left = self.acc.len() - at;
            if left < HEADER_LEN {
                break Ok(());
            }
            let m = &self.acc[at..];
            let body_size = u32::from_le_bytes([m[0], m[1], m[2], m[3]]) as usize;
            if body_size > MAX_BODY {
                break Err(Implausible(body_size));
            }
            if left < HEADER_LEN + body_size {
                break Ok(());
            }
            self.handle(at, body_size);
            at += HEADER_LEN + body_size;
        };
        self.acc.drain(..at);
        result
    }

    fn handle(&mut self, at: usize, body_size: usize) {
        let opcode = self.acc[at + 4];
        let (header, rest) = self.acc[at..].split_at_mut(HEADER_LEN);
        let body = &mut rest[..body_size];

        if opcode == OP_VIDEO_CONFIG {
            let (codec, offset) = detect_codec(body);
            self.sink.on_config(codec, &body[offset..]);
            return;
        }
        if opcode != OP_VIDEO_FRAME {
            return;
        }

        let frame: &[u8] = if body.len() >= TAG_LEN {
            let Some(plain) = self.key.open_in_place(&nonce64(self.counter), body, header) else {
                eprintln!("[cp_screen] frame auth failed at counter {}", self.counter);
                return;
            };
            self.counter += 1;
            plain
        } else {
            body
        };

        self.sink.on_frame(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use livi_crypto::chacha_seal;

    const KEY: [u8; 32] = [7u8; 32];

    #[derive(Default)]
    struct Reports {
        configs: Vec<(CpCodec, Vec<u8>)>,
        frames: Vec<Vec<u8>>,
    }

    #[derive(Default, Clone)]
    struct Seen(std::rc::Rc<std::cell::RefCell<Reports>>);

    impl Seen {
        fn configs(&self) -> Vec<(CpCodec, Vec<u8>)> {
            self.0.borrow().configs.clone()
        }

        fn frames(&self) -> Vec<Vec<u8>> {
            self.0.borrow().frames.clone()
        }
    }

    impl ScreenSink for Seen {
        fn on_config(&mut self, codec: CpCodec, atom: &[u8]) {
            self.0.borrow_mut().configs.push((codec, atom.to_vec()));
        }

        fn on_frame(&mut self, nal: &[u8]) {
            self.0.borrow_mut().frames.push(nal.to_vec());
        }
    }

    fn stream(seen: &Seen) -> ScreenStream {
        ScreenStream::new(KEY, Box::new(seen.clone()))
    }

    fn message(opcode: u8, body: &[u8]) -> Vec<u8> {
        let mut m = vec![0u8; HEADER_LEN];
        m[..4].copy_from_slice(&(body.len() as u32).to_le_bytes());
        m[4] = opcode;
        m.extend_from_slice(body);
        m
    }

    fn sealed_frame(counter: u64, plain: &[u8]) -> Vec<u8> {
        let mut header = vec![0u8; HEADER_LEN];
        header[..4].copy_from_slice(&((plain.len() + TAG_LEN) as u32).to_le_bytes());
        header[4] = OP_VIDEO_FRAME;
        let body = chacha_seal(&KEY, &nonce64(counter), plain, &header);

        let mut msg = header;
        msg.extend_from_slice(&body);
        msg
    }

    #[test]
    fn a_config_message_reports_codec_and_atom() {
        let seen = Seen::default();
        let mut s = stream(&seen);
        let mut body = vec![0u8; 4];
        body.extend_from_slice(b"hvcC");
        body.extend_from_slice(&[1, 2, 3]);

        s.push(&message(OP_VIDEO_CONFIG, &body)).unwrap();

        assert_eq!(seen.configs(), vec![(CpCodec::H265, vec![1, 2, 3])]);
    }

    #[test]
    fn a_sealed_frame_arrives_decrypted() {
        let seen = Seen::default();
        let mut s = stream(&seen);

        s.push(&sealed_frame(0, b"first")).unwrap();
        s.push(&sealed_frame(1, b"second")).unwrap();

        assert_eq!(seen.frames(), vec![b"first".to_vec(), b"second".to_vec()]);
    }

    #[test]
    fn a_frame_that_fails_authentication_is_dropped_and_the_counter_stays() {
        let seen = Seen::default();
        let mut s = stream(&seen);
        let mut bad = sealed_frame(0, b"first");
        *bad.last_mut().unwrap() ^= 0xff;

        s.push(&bad).unwrap();
        assert!(seen.frames().is_empty());

        s.push(&sealed_frame(0, b"again")).unwrap();
        assert_eq!(seen.frames(), vec![b"again".to_vec()]);
    }

    #[test]
    fn a_body_too_short_for_a_tag_travels_in_the_clear() {
        let seen = Seen::default();
        let mut s = stream(&seen);

        s.push(&message(OP_VIDEO_FRAME, &[1, 2, 3])).unwrap();

        assert_eq!(seen.frames(), vec![vec![1, 2, 3]]);
    }

    #[test]
    fn a_message_split_across_chunks_is_reassembled() {
        let seen = Seen::default();
        let mut s = stream(&seen);
        let msg = sealed_frame(0, b"split me");

        for piece in msg.chunks(7) {
            s.push(piece).unwrap();
        }

        assert_eq!(seen.frames(), vec![b"split me".to_vec()]);
    }

    #[test]
    fn several_messages_in_one_chunk_are_all_reported() {
        let seen = Seen::default();
        let mut s = stream(&seen);
        let mut buf = sealed_frame(0, b"one");
        buf.extend(sealed_frame(1, b"two"));

        s.push(&buf).unwrap();

        assert_eq!(seen.frames(), vec![b"one".to_vec(), b"two".to_vec()]);
    }

    #[test]
    fn an_implausible_body_size_is_refused() {
        let seen = Seen::default();
        let mut s = stream(&seen);
        let mut m = vec![0u8; HEADER_LEN];
        m[..4].copy_from_slice(&(MAX_BODY as u32 + 1).to_le_bytes());

        assert_eq!(s.push(&m), Err(Implausible(MAX_BODY + 1)));
    }

    #[test]
    fn an_unknown_opcode_is_ignored() {
        let seen = Seen::default();
        let mut s = stream(&seen);

        s.push(&message(9, &[1, 2, 3])).unwrap();

        assert!(seen.frames().is_empty());
        assert!(seen.configs().is_empty());
    }

    #[test]
    fn reset_forgets_the_half_message_and_starts_the_counter_over() {
        let seen = Seen::default();
        let mut s = stream(&seen);
        let msg = sealed_frame(0, b"dropped");
        s.push(&msg[..40]).unwrap();

        s.reset();
        s.push(&sealed_frame(0, b"fresh")).unwrap();

        assert_eq!(seen.frames(), vec![b"fresh".to_vec()]);
    }
}

pub mod receiver {
    use super::{ScreenSink, ScreenStream};
    use glib::IOCondition;
    use livi_netstack::{SyncListener, SyncStream};
    use std::cell::RefCell;
    use std::io::Read;
    use std::os::fd::{AsRawFd, RawFd};
    use std::rc::Rc;

    const RETRY: std::time::Duration = std::time::Duration::from_secs(1);
    const RETRYING: RawFd = -1;

    #[derive(Clone)]
    struct Parts {
        listener: Rc<SyncListener>,
        sources: Rc<RefCell<Vec<(RawFd, glib::SourceId)>>>,
        client: Rc<RefCell<Option<SyncStream>>>,
        client_watch: Rc<RefCell<Option<glib::SourceId>>>,
        stream: Rc<RefCell<ScreenStream>>,
    }

    pub struct ScreenReceiver {
        parts: Parts,
    }

    impl ScreenReceiver {
        pub fn new(key: [u8; 32], sink: Box<dyn ScreenSink>) -> std::io::Result<(Self, u16)> {
            let listener = Rc::new(SyncListener::bind_any()?);
            let port = listener.port()?;

            let parts = Parts {
                listener,
                sources: Rc::default(),
                client: Rc::new(RefCell::new(None)),
                client_watch: Rc::new(RefCell::new(None)),
                stream: Rc::new(RefCell::new(ScreenStream::new(key, sink))),
            };
            for fd in parts.listener.fds() {
                parts.watch_listener(fd);
            }
            Ok((Self { parts }, port))
        }
    }

    impl Parts {
        fn retry(&self) {
            let parts = self.clone();
            let id = glib::timeout_add_local_once(RETRY, move || {
                parts.sources.borrow_mut().retain(|(w, _)| *w != RETRYING);
                match parts.listener.reopen() {
                    Ok(fd) => parts.watch_listener(fd),
                    Err(_) => parts.retry(),
                }
            });
            self.sources.borrow_mut().push((RETRYING, id));
        }

        fn watch_listener(&self, fd: RawFd) {
            let parts = self.clone();
            let cond = IOCondition::IN | IOCondition::HUP | IOCondition::ERR;
            let id = glib_unix::unix_fd_add_local(fd, cond, move |_, _| {
                let sock = match parts.listener.accept(fd) {
                    Ok(sock) => sock,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        return glib::ControlFlow::Continue;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                        parts
                            .sources
                            .borrow_mut()
                            .retain(|(watched, _)| *watched != fd);
                        parts.retry();
                        return glib::ControlFlow::Break;
                    }
                    Err(_) => return glib::ControlFlow::Continue,
                };
                if parts.client.borrow().is_some() {
                    return glib::ControlFlow::Continue;
                }
                let _ = sock.set_nodelay(true);
                let _ = sock.set_nonblocking(true);
                parts.stream.borrow_mut().reset();

                let cfd = sock.as_raw_fd();
                *parts.client.borrow_mut() = Some(sock);
                let id = watch_client(
                    cfd,
                    parts.client.clone(),
                    parts.client_watch.clone(),
                    parts.stream.clone(),
                );
                *parts.client_watch.borrow_mut() = Some(id);
                eprintln!("[cp_screen] video data connection accepted");
                glib::ControlFlow::Continue
            });
            self.sources.borrow_mut().push((fd, id));
        }
    }

    fn watch_client(
        fd: RawFd,
        client: Rc<RefCell<Option<SyncStream>>>,
        client_watch: Rc<RefCell<Option<glib::SourceId>>>,
        stream: Rc<RefCell<ScreenStream>>,
    ) -> glib::SourceId {
        let cond = IOCondition::IN | IOCondition::HUP | IOCondition::ERR;
        glib_unix::unix_fd_add_local(fd, cond, move |_, cond| {
            let drop_client = |stream: &Rc<RefCell<ScreenStream>>| {
                client_watch.borrow_mut().take();
                *client.borrow_mut() = None;
                stream.borrow_mut().reset();
                glib::ControlFlow::Break
            };
            if cond.contains(IOCondition::HUP) || cond.contains(IOCondition::ERR) {
                return drop_client(&stream);
            }

            let mut chunk = [0u8; 65536];
            let read = {
                let mut guard = client.borrow_mut();
                let Some(sock) = guard.as_mut() else {
                    client_watch.borrow_mut().take();
                    return glib::ControlFlow::Break;
                };
                sock.read(&mut chunk)
            };
            match read {
                Ok(0) | Err(_) => drop_client(&stream),
                Ok(n) => match stream.borrow_mut().push(&chunk[..n]) {
                    Ok(()) => glib::ControlFlow::Continue,
                    Err(super::Implausible(size)) => {
                        eprintln!("[cp_screen] implausible bodySize {size}, dropping connection");
                        drop_client(&stream)
                    }
                },
            }
        })
    }

    impl Drop for ScreenReceiver {
        fn drop(&mut self) {
            for (_, id) in self.parts.sources.borrow_mut().drain(..) {
                id.remove();
            }
            if let Some(id) = self.parts.client_watch.borrow_mut().take() {
                id.remove();
            }
            self.parts.client.borrow_mut().take();
        }
    }
}
