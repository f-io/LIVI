// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::{Path, PathBuf};
use std::sync::Arc;

use livi_core_proto::message::MediaControl;
use livi_core_proto::state::{MediaCaps, NowPlaying, State};
use livi_media::output::{AudioCodec, Output};
use livi_output_proto::feed::Framer;
use tokio::io::AsyncReadExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;

use crate::hub::Hub;
use crate::media::{self, Command, Commands, Kind, Router};
use crate::radio::audio::{Audio, Format};

const HUSH: std::time::Duration = std::time::Duration::from_millis(150);

const FORMAT: Format = Format {
    codec: AudioCodec::PcmLe,
    key: [0; 32],
    rate: 48_000,
    channels: 2,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineAsk {
    Resume,
    Pause,
    Stop,
    Duck { level: f64, ramp_ms: u32 },
}

pub type LineAsks = mpsc::UnboundedReceiver<LineAsk>;

pub fn now(s: &State) -> Option<NowPlaying> {
    s.line.active.then(|| NowPlaying {
        title: Some(livi_i18n::cached(&s.config.language).t("media.lineSource", "AUX")),
        playing: Some(s.line.playing),
        player: Some(livi_core_proto::state::Player::Line),
        can: MediaCaps {
            pause: true,
            ..Default::default()
        },
        ..Default::default()
    })
}

fn device(s: &State) -> Option<String> {
    s.config
        .line_in_device
        .clone()
        .filter(|d| s.config.line_in && !d.is_empty())
}

fn from_command(cmd: Command, playing: bool) -> Option<LineAsk> {
    match cmd {
        Command::Media(MediaControl::Pause) => Some(LineAsk::Pause),
        Command::Media(MediaControl::PlayPause) if playing => Some(LineAsk::Pause),
        Command::Media(MediaControl::PlayPause | MediaControl::Play) => Some(LineAsk::Resume),
        Command::Media(MediaControl::Next | MediaControl::Prev) => None,
        Command::Stop => Some(LineAsk::Stop),
        Command::Duck { level, ramp_ms } => Some(LineAsk::Duck { level, ramp_ms }),
    }
}

struct Capture {
    tap: u32,
    path: PathBuf,
    listener: UnixListener,
    conn: Option<UnixStream>,
    framer: Framer,
}

impl Capture {
    fn open(gst: &Output, path: &Path, device: &str) -> Option<Self> {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)
            .inspect_err(|e| eprintln!("[line] cannot listen on {}: {e}", path.display()))
            .ok()?;
        let tap = gst.open_mic_tap(
            &path.to_string_lossy(),
            FORMAT.rate,
            FORMAT.channels,
            device,
        );
        Some(Self {
            tap,
            path: path.to_path_buf(),
            listener,
            conn: None,
            framer: Framer::new(),
        })
    }

    async fn next(&mut self) -> Option<Vec<Vec<u8>>> {
        let Some(conn) = &mut self.conn else {
            self.conn = Some(self.listener.accept().await.ok()?.0);
            return Some(Vec::new());
        };
        let mut chunk = [0u8; 16384];
        let n = conn.read(&mut chunk).await.ok().filter(|n| *n > 0)?;
        self.framer.push(&chunk[..n]);
        let mut pcm = Vec::new();
        while let Some(record) = self.framer.next_record() {
            pcm.push(record.ok()?.payload);
        }
        Some(pcm)
    }

    fn close(self, gst: &Output) {
        gst.close_mic_tap(self.tap);
        let _ = std::fs::remove_file(&self.path);
    }
}

async fn next(capture: &mut Option<Capture>) -> Option<Vec<Vec<u8>>> {
    match capture {
        Some(c) => c.next().await,
        None => std::future::pending().await,
    }
}

struct Player {
    hub: Arc<Hub>,
    router: Arc<Router>,
    gst: Output,
    device: Option<String>,
    path: PathBuf,
    audio: Audio,
    capture: Option<Capture>,
}

impl Player {
    async fn hush(&mut self, on: bool) {
        self.hub.update(|s| s.system.hushed = on);
        if on {
            self.pump(HUSH).await;
        }
    }

    async fn pump(&mut self, time: std::time::Duration) {
        let until = tokio::time::Instant::now() + time;
        while let Ok(Some(pcm)) = tokio::time::timeout_at(until, next(&mut self.capture)).await {
            self.audio.push(&self.gst, &pcm);
        }
    }

    async fn play(&mut self, s: &State) {
        let Some(device) = self.device.clone() else {
            return;
        };
        if self.capture.is_some() {
            return;
        }
        self.router.started(Kind::Line);
        self.hush(true).await;
        self.audio.open(&self.gst, s, FORMAT).await;
        self.capture = Capture::open(&self.gst, &self.path, &device);
        let playing = self.capture.is_some();
        if !playing {
            self.audio.close(&self.gst);
        }
        self.pump(HUSH).await;
        self.hush(false).await;
        self.hub.update(|s| {
            s.line.active = true;
            s.line.playing = playing;
        });
    }

    async fn pause(&mut self) {
        let open = self.capture.is_some();
        if open {
            self.hush(true).await;
        }
        if let Some(c) = self.capture.take() {
            c.close(&self.gst);
        }
        self.audio.close(&self.gst);
        if open {
            tokio::time::sleep(HUSH).await;
            self.hush(false).await;
        }
        self.hub.update(|s| s.line.playing = false);
    }

    async fn stop(&mut self) {
        self.pause().await;
        self.hub.update(|s| s.line.active = false);
    }

    async fn follow_device(&mut self, s: &State) -> bool {
        let now = device(s);
        if now == self.device {
            return false;
        }
        let was = self.capture.is_some();
        self.stop().await;
        self.device = now;
        let available = self.device.is_some();
        self.hub.update(|s| s.line.available = available);
        if was {
            self.play(s).await;
        }
        true
    }
}

pub async fn run(
    hub: Arc<Hub>,
    gst: Output,
    mut asks: LineAsks,
    mut cmds: Commands,
    router: Arc<Router>,
    path: PathBuf,
) {
    let mut state = hub.watch();
    let mut p = Player {
        hub,
        router,
        gst,
        device: None,
        path,
        audio: Audio::default(),
        capture: None,
    };
    let first = state.borrow_and_update().clone();
    p.follow_device(&first).await;
    loop {
        let playing = p.capture.is_some();
        tokio::select! {
            ask = media::next(&mut asks, &mut cmds, |c| from_command(c, playing)) => {
                let Some(ask) = ask else { return };
                match ask {
                    LineAsk::Resume => {
                        let s = state.borrow().clone();
                        p.play(&s).await;
                    }
                    LineAsk::Pause => p.pause().await,
                    LineAsk::Stop => p.stop().await,
                    LineAsk::Duck { level, ramp_ms } => p.audio.duck(&p.gst, level, ramp_ms),
                }
            }
            pcm = next(&mut p.capture) => match pcm {
                Some(pcm) => p.audio.push(&p.gst, &pcm),
                None => {
                    eprintln!("[line] the capture ended");
                    p.pause().await;
                }
            },
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
                let s = state.borrow_and_update().clone();
                if !p.follow_device(&s).await {
                    p.audio.follow(&p.gst, &s);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_router_commands_become_line_asks() {
        let key = |c| Command::Media(c);
        assert_eq!(
            from_command(key(MediaControl::PlayPause), true),
            Some(LineAsk::Pause)
        );
        assert_eq!(
            from_command(key(MediaControl::PlayPause), false),
            Some(LineAsk::Resume)
        );
        assert_eq!(from_command(key(MediaControl::Next), true), None);
        assert_eq!(from_command(Command::Stop, true), Some(LineAsk::Stop));
    }
}
