// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

mod disc;
#[cfg(feature = "net")]
mod musicbrainz;
mod names;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use livi_core_proto::message::MediaControl;
use livi_core_proto::picture::Picture;
use livi_core_proto::state::{Cd, MediaCaps, NowPlaying, State, VolumeKind};
use livi_media::output::{AudioCodec, Output};
use tokio::sync::mpsc;

use crate::hub::Hub;
use crate::media::{self, Command, Commands, Kind, Router};
use crate::queue::Queue;
use crate::radio::audio::{Audio, Format};
use disc::{Disc, PER_SECOND, SECTOR};
use names::Names;

type Found = (String, Names, Option<Vec<u8>>);

const FORMAT: Format = Format {
    codec: AudioCodec::PcmLe,
    key: [0; 32],
    rate: 44_100,
    channels: 2,
};

const TICK: Duration = Duration::from_millis(20);
const ASK_AGAIN: Duration = Duration::from_secs(120);
const RESTART: u64 = 3 * PER_SECOND;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Came {
    Inserted,
    Found,
}

fn came(was: (Option<&Path>, u32), now: (Option<&Path>, u32)) -> Option<Came> {
    if now.1 == 0 {
        None
    } else if now.0 != was.0 {
        Some(Came::Found)
    } else {
        (was.1 == 0).then_some(Came::Inserted)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CdAsk {
    Resume,
    Pause,
    Stop,
    Next,
    Prev,
    Track(u32),
    Seek(u32),
    Shuffle,
    Repeat,
    Eject,
    Duck { level: f64, ramp_ms: u32 },
}

pub type CdAsks = mpsc::UnboundedReceiver<CdAsk>;

fn from_command(cmd: Command, playing: bool) -> CdAsk {
    match cmd {
        Command::Media(MediaControl::Pause) => CdAsk::Pause,
        Command::Media(MediaControl::PlayPause) if playing => CdAsk::Pause,
        Command::Media(MediaControl::PlayPause | MediaControl::Play) => CdAsk::Resume,
        Command::Media(MediaControl::Next) => CdAsk::Next,
        Command::Media(MediaControl::Prev) => CdAsk::Prev,
        Command::Stop => CdAsk::Stop,
        Command::Duck { level, ramp_ms } => CdAsk::Duck { level, ramp_ms },
    }
}

fn key(disc: &Disc) -> String {
    disc.id
        .clone()
        .unwrap_or_else(|| format!("{}:{}", disc.album, disc.tracks.len()))
}

pub fn now(s: &State) -> Option<NowPlaying> {
    let cd = &s.cd;
    if !cd.active {
        return None;
    }
    let strings = livi_i18n::cached(&s.config.language);
    let disc = || strings.t("media.cdSource", "CD");
    let title = if !cd.title.is_empty() {
        cd.title.clone()
    } else if cd.track > 0 {
        strings.with(
            "media.cdTrack",
            "Track {{n}}",
            &[("n", &cd.track.to_string())],
        )
    } else {
        disc()
    };
    let artist = [&cd.artist, &cd.album]
        .into_iter()
        .find(|a| !a.is_empty())
        .cloned()
        .unwrap_or_else(disc);
    let album = (!cd.artist.is_empty() && !cd.album.is_empty()).then(|| cd.album.clone());
    Some(NowPlaying {
        title: Some(title),
        artist: Some(artist),
        album,
        artwork: cd.artwork.clone(),
        duration_ms: Some(f64::from(cd.duration_ms)),
        elapsed_ms: Some(f64::from(cd.elapsed_ms)),
        item: (!cd.disc.is_empty()).then(|| cd.disc.clone()),
        track: (cd.track > 0).then_some(cd.track),
        playing: Some(cd.playing),
        player: Some(livi_core_proto::state::Player::Cd),
        shuffle: Some(cd.shuffle),
        repeat: Some(cd.repeat),
        can: MediaCaps::ALL,
        ..Default::default()
    })
}

struct Feed {
    chunks: Receiver<Vec<u8>>,
    reading: std::thread::JoinHandle<()>,
    start: Instant,
    sent: u64,
    pending: Vec<u8>,
}

impl Feed {
    fn done(self) -> std::thread::JoinHandle<()> {
        self.reading
    }

    fn new(disc: Arc<Disc>, track: usize, from: u64) -> Option<Self> {
        let mut reader = disc.reader(track, from)?;
        let (tx, chunks) = sync_channel(8);
        let reading = std::thread::Builder::new()
            .name("cd-read".into())
            .spawn(move || {
                while let Some(pcm) = reader.next() {
                    if tx.send(pcm).is_err() {
                        return;
                    }
                }
            })
            .ok()?;
        Some(Self {
            chunks,
            reading,
            start: Instant::now(),
            sent: 0,
            pending: Vec::new(),
        })
    }

    fn due(&mut self) -> Option<Vec<u8>> {
        let due = (self.start.elapsed().as_secs_f64() * PER_SECOND as f64) as u64 & !3;
        let mut out = Vec::new();
        while self.sent + (out.len() as u64) < due {
            if self.pending.is_empty() {
                match self.chunks.try_recv() {
                    Ok(pcm) => self.pending = pcm,
                    Err(TryRecvError::Empty) => {
                        self.start = Instant::now()
                            - Duration::from_secs_f64(
                                (self.sent + out.len() as u64) as f64 / PER_SECOND as f64,
                            );
                        break;
                    }
                    Err(TryRecvError::Disconnected) if out.is_empty() => return None,
                    Err(TryRecvError::Disconnected) => break,
                }
            }
            let n = ((due - self.sent) as usize - out.len()).min(self.pending.len());
            out.extend(self.pending.drain(..n));
        }
        self.sent += out.len() as u64;
        Some(out)
    }
}

async fn tick(feeding: bool, timer: &mut tokio::time::Interval) {
    if feeding {
        timer.tick().await;
    } else {
        std::future::pending::<()>().await;
    }
}

struct Player {
    hub: Arc<Hub>,
    router: Arc<Router>,
    gst: Output,
    audio: Audio,
    path: Option<PathBuf>,
    tracks: u32,
    disc: Option<Arc<Disc>>,
    queue: Queue,
    pos: u64,
    feed: Option<Feed>,
    active: bool,
    names: Option<Names>,
    asked: Option<Instant>,
    asking: Option<tokio::task::AbortHandle>,
    known: PathBuf,
    named: mpsc::UnboundedSender<Found>,
    cover: Option<Picture>,
    resume: Option<NowPlaying>,
    wants: bool,
}

impl Player {
    fn track(&self) -> Option<usize> {
        self.queue.current()
    }

    fn show(&self) {
        let now = self.track().and_then(|t| self.disc.as_ref()?.tracks.get(t));
        let len = now.map_or(0, |t| t.len);
        let named = self
            .track()
            .and_then(|t| self.names.as_ref()?.tracks.get(t));
        let album = self
            .disc
            .as_ref()
            .map(|d| d.album.clone())
            .filter(|a| !a.is_empty())
            .or_else(|| self.names.as_ref().map(|n| n.album.clone()))
            .unwrap_or_default();
        let cd = Cd {
            active: self.active,
            playing: self.feed.is_some(),
            disc: self.disc.as_deref().map(key).unwrap_or_default(),
            track: self.track().map_or(0, |t| t as u32 + 1),
            title: now
                .map(|t| t.name.clone())
                .filter(|n| !n.is_empty())
                .or_else(|| named.map(|n| n.title.clone()))
                .unwrap_or_default(),
            artist: named.map(|n| n.artist.clone()).unwrap_or_default(),
            album,
            tracks: self
                .disc
                .as_ref()
                .map_or(self.tracks, |d| d.tracks.len() as u32),
            elapsed_ms: (self.pos / PER_SECOND * 1000) as u32,
            duration_ms: (len * 1000 / PER_SECOND) as u32,
            shuffle: self.queue.shuffle,
            repeat: self.queue.repeat,
            artwork: self.cover.clone().filter(|c| !c.is_empty()),
        };
        self.hub.update(|s| s.cd = cd);
    }

    fn pick_up(&mut self, saved: &NowPlaying) {
        if saved
            .track
            .is_some_and(|t| t > 0 && self.queue.pick(t as usize - 1))
        {
            let ms = saved.elapsed_ms.unwrap_or(0.0).max(0.0) as u64;
            self.pos = (ms * PER_SECOND / 1000) & !3;
            println!(
                "[cd] picks up track {} at {} s",
                saved.track.unwrap_or(0),
                ms / 1000
            );
        }
    }

    async fn follow(&mut self, s: &State) {
        if let Some(came) = self.follow_disc(s) {
            self.appeared(s, came).await;
        }
    }

    async fn appeared(&mut self, s: &State, came: Came) {
        let wants = std::mem::take(&mut self.wants);
        if !self.router.waits_for(Kind::Cd) {
            self.resume = None;
        }
        let Some(saved) = self.resume.clone() else {
            if came == Came::Inserted {
                self.play(s).await;
            }
            return;
        };
        let Some(disc) = self.load().await else {
            return;
        };
        if saved.item.as_deref() != Some(key(&disc).as_str()) {
            if came == Came::Inserted || wants {
                self.play(s).await;
            }
            return;
        }
        self.resume = None;
        self.pick_up(&saved);
        if saved.playing == Some(true) || wants {
            self.play(s).await;
        } else {
            self.active = true;
            self.show();
        }
    }

    async fn load(&mut self) -> Option<Arc<Disc>> {
        if let Some(d) = &self.disc {
            return Some(d.clone());
        }
        let path = self.path.clone()?;
        let disc = tokio::task::spawn_blocking(move || Disc::open(&path))
            .await
            .ok()
            .flatten()
            .map(Arc::new);
        let Some(disc) = disc else {
            eprintln!("[cd] the disc cannot be read");
            return None;
        };
        self.queue.load(disc.tracks.len(), 0);
        self.pos = 0;
        self.names = disc
            .id
            .as_deref()
            .and_then(|id| names::cached(&self.known, id));
        self.cover = disc
            .id
            .as_deref()
            .and_then(|id| names::cover(&self.known, id))
            .map(|c| encode(&c).into());
        self.disc = Some(disc.clone());
        Some(disc)
    }

    async fn play(&mut self, s: &State) {
        self.resume = None;
        self.router.started(Kind::Cd);
        let Some(disc) = self.load().await else {
            return;
        };
        let Some(track) = self.track() else { return };
        self.feed = None;
        if self.audio.stream.is_none() {
            self.audio.open(&self.gst, s, FORMAT).await;
        }
        self.ask_names(&disc, s.config.cd_online);
        self.feed = Feed::new(disc, track, self.pos);
        if self.feed.is_none() {
            self.audio.close(&self.gst);
        }
        self.active = true;
        self.show();
    }

    fn pause(&mut self) {
        self.wants = false;
        self.feed = None;
        self.audio.close(&self.gst);
        self.show();
    }

    fn stop(&mut self) {
        self.active = false;
        self.pause();
    }

    async fn restart(&mut self, s: &State) {
        self.pos = 0;
        self.play(s).await;
    }

    async fn ended(&mut self, s: &State) {
        if self.queue.ended() {
            return self.restart(s).await;
        }
        self.pos = 0;
        self.pause();
    }

    async fn step(&mut self, by: isize, s: &State) {
        if self.load().await.is_none() {
            return;
        }
        if by > 0 || self.pos <= RESTART {
            self.queue.step(by);
        }
        self.restart(s).await;
    }

    async fn pick(&mut self, number: u32, s: &State) {
        if self.load().await.is_none() {
            return;
        }
        if self.queue.pick(number.saturating_sub(1) as usize) {
            self.restart(s).await;
        }
    }

    async fn seek(&mut self, ms: u32, s: &State) {
        if self.disc.is_none() {
            return;
        }
        self.pos = u64::from(ms) * PER_SECOND / 1000 / SECTOR * SECTOR;
        if self.feed.is_some() {
            self.play(s).await;
        } else {
            self.show();
        }
    }

    fn ask_names(&mut self, disc: &Disc, online: bool) {
        let Some(id) = disc.id.clone().filter(|_| online) else {
            return;
        };
        if self.asking.as_ref().is_some_and(|a| !a.is_finished()) {
            return;
        }
        let pictured =
            self.cover.is_some() || self.names.as_ref().is_some_and(|n| n.release.is_empty());
        if (self.names.is_some() && pictured) || self.asked.is_some_and(|t| t.elapsed() < ASK_AGAIN)
        {
            return;
        }
        self.asked = Some(Instant::now());
        self.asking = lookup(
            id,
            disc.tracks.len(),
            self.known.clone(),
            self.names.clone(),
            self.named.clone(),
        );
    }

    fn named(&mut self, (id, names, cover): Found) {
        if self.disc.as_ref().and_then(|d| d.id.as_deref()) == Some(id.as_str()) {
            self.names = Some(names);
            if let Some(c) = cover {
                self.cover = Some(encode(&c).into());
            }
            self.show();
        }
    }

    fn forget(&mut self) {
        self.stop();
        self.disc = None;
        self.names = None;
        self.asked = None;
        if let Some(asking) = self.asking.take() {
            asking.abort();
        }
        self.cover = None;
        self.queue.clear();
        self.pos = 0;
    }

    async fn eject(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let disc = self.disc.clone();
        let reading = self.feed.take().map(Feed::done);
        self.forget();
        let _ = tokio::task::spawn_blocking(move || {
            if let Some(reading) = reading {
                let _ = reading.join();
            }
            match disc {
                Some(d) => d.eject(),
                None => {
                    if let Some(d) = Disc::open(&path) {
                        d.eject();
                    }
                }
            }
        })
        .await;
    }

    fn follow_disc(&mut self, s: &State) -> Option<Came> {
        let cd = s.library.volumes.iter().find(|v| v.kind == VolumeKind::Cd);
        if cd.is_some_and(|v| v.waking) {
            return None;
        }
        let path = cd.map(|v| PathBuf::from(&v.path));
        let tracks = cd.map_or(0, |v| v.tracks);
        if path == self.path && tracks == self.tracks {
            return None;
        }
        let came = came(
            (self.path.as_deref(), self.tracks),
            (path.as_deref(), tracks),
        );
        self.path = path;
        self.tracks = tracks;
        self.forget();
        came
    }

    fn push(&mut self) -> bool {
        let Some(feed) = &mut self.feed else {
            return false;
        };
        match feed.due() {
            Some(pcm) if pcm.is_empty() => {}
            Some(pcm) => {
                let second = self.pos / PER_SECOND;
                self.pos += pcm.len() as u64;
                self.audio.push(&self.gst, &[pcm]);
                if self.pos / PER_SECOND != second {
                    self.show();
                }
            }
            None => return true,
        }
        false
    }
}

fn encode(image: &[u8]) -> String {
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, image)
}

#[cfg(feature = "net")]
fn lookup(
    id: String,
    count: usize,
    known: PathBuf,
    had: Option<Names>,
    to: mpsc::UnboundedSender<Found>,
) -> Option<tokio::task::AbortHandle> {
    let task = tokio::spawn(async move {
        let n = match had {
            Some(n) => n,
            None => {
                let Some(n) =
                    musicbrainz::patiently(&id, "names", || musicbrainz::fetch(&id, count)).await
                else {
                    return;
                };
                println!(
                    "[cd] {id}: {}",
                    if n.tracks.is_empty() {
                        "unknown to musicbrainz"
                    } else {
                        &n.album
                    }
                );
                musicbrainz::keep(&known, &id, &n);
                n
            }
        };
        let cover = if n.release.is_empty() {
            None
        } else {
            musicbrainz::patiently(&id, "cover", || musicbrainz::fetch_cover(&n.release))
                .await
                .inspect(|c| musicbrainz::keep_cover(&known, &id, c))
        };
        let _ = to.send((id, n, cover));
    });
    Some(task.abort_handle())
}

#[cfg(not(feature = "net"))]
fn lookup(
    _: String,
    _: usize,
    _: PathBuf,
    _: Option<Names>,
    _: mpsc::UnboundedSender<Found>,
) -> Option<tokio::task::AbortHandle> {
    None
}

pub async fn run(
    hub: Arc<Hub>,
    gst: Output,
    mut asks: CdAsks,
    mut cmds: Commands,
    router: Arc<Router>,
    user_data: PathBuf,
    resume: Option<NowPlaying>,
) {
    let (named, mut names) = mpsc::unbounded_channel();
    let mut state = hub.watch();
    let mut timer = tokio::time::interval(TICK);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut p = Player {
        hub,
        router,
        gst,
        audio: Audio::default(),
        path: None,
        tracks: 0,
        disc: None,
        queue: Queue::default(),
        pos: 0,
        feed: None,
        active: false,
        names: None,
        asked: None,
        asking: None,
        known: user_data.join("cd"),
        named,
        cover: None,
        resume: resume.filter(|r| r.player == Some(livi_core_proto::state::Player::Cd)),
        wants: false,
    };
    let first = state.borrow_and_update().clone();
    p.follow(&first).await;
    loop {
        let playing = p.feed.is_some();
        tokio::select! {
            ask = media::next(&mut asks, &mut cmds, |c| Some(from_command(c, playing))) => {
                let Some(ask) = ask else { return };
                let s = state.borrow().clone();
                match ask {
                    CdAsk::Resume if p.tracks == 0 && p.resume.is_some() => p.wants = true,
                    CdAsk::Resume => p.play(&s).await,
                    CdAsk::Pause => p.pause(),
                    CdAsk::Stop => p.stop(),
                    CdAsk::Next => p.step(1, &s).await,
                    CdAsk::Prev => p.step(-1, &s).await,
                    CdAsk::Track(n) => p.pick(n, &s).await,
                    CdAsk::Seek(ms) => p.seek(ms, &s).await,
                    CdAsk::Shuffle => {
                        p.queue.toggle_shuffle();
                        p.show();
                    }
                    CdAsk::Repeat => {
                        p.queue.cycle_repeat();
                        p.show();
                    }
                    CdAsk::Eject => p.eject().await,
                    CdAsk::Duck { level, ramp_ms } => p.audio.duck(&p.gst, level, ramp_ms),
                }
            }
            () = tick(p.feed.is_some(), &mut timer) => {
                if p.push() {
                    let s = state.borrow().clone();
                    p.ended(&s).await;
                }
            }
            Some(found) = names.recv() => p.named(found),
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
                let s = state.borrow_and_update().clone();
                p.follow(&s).await;
                p.audio.follow(&p.gst, &s);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_tells_a_new_disc_from_one_found_at_the_start() {
        let drive = Some(Path::new("/dev/sr0"));
        assert_eq!(came((None, 0), (drive, 12)), Some(Came::Found));
        assert_eq!(came((drive, 0), (drive, 12)), Some(Came::Inserted));
        assert_eq!(came((drive, 12), (drive, 0)), None);
        assert_eq!(came((None, 0), (drive, 0)), None);
        assert_eq!(came((drive, 12), (drive, 14)), None);
        assert_eq!(came((drive, 12), (None, 0)), None);
    }

    #[test]
    fn the_router_commands_become_cd_asks() {
        let key = |c| Command::Media(c);
        assert_eq!(
            from_command(key(MediaControl::PlayPause), true),
            CdAsk::Pause
        );
        assert_eq!(
            from_command(key(MediaControl::PlayPause), false),
            CdAsk::Resume
        );
        assert_eq!(from_command(key(MediaControl::Next), true), CdAsk::Next);
        assert_eq!(from_command(Command::Stop, true), CdAsk::Stop);
    }
}
