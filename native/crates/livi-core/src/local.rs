// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use livi_core_proto::message::MediaControl;
use livi_core_proto::picture::Picture;
use livi_core_proto::state::{
    self, Entry, Files, Folder, MediaCaps, NowPlaying, State, VolumeKind,
};
use livi_media::output::{AudioCodec, Output, OutputEvent};
use livi_media::planes::{VideoFrom, VideoPlane};
use livi_output_proto::audio::FileTags;
use livi_output_proto::{PLANE_VIDEO, UrlStatus};
use tokio::sync::{broadcast, mpsc};

use crate::hub::Hub;
use crate::media::{self, Command, Commands, Kind, Router};
use crate::queue::Queue;
use crate::radio::audio::{Audio, Format};

const FORMAT: Format = Format {
    codec: AudioCodec::PcmLe,
    key: [0; 32],
    rate: 48_000,
    channels: 2,
};

const RESTART_MS: u32 = 3000;
const STILL_WAITS: u8 = 4;

#[derive(Debug, Clone, PartialEq)]
pub enum FilesAsk {
    Open(String),
    Play(String),
    Resume,
    Pause,
    Stop,
    Close,
    Next,
    Prev,
    Seek(u32),
    Shuffle,
    Repeat,
    Duck { level: f64, ramp_ms: u32 },
}

pub type FilesAsks = mpsc::UnboundedReceiver<FilesAsk>;

fn from_command(cmd: Command, playing: bool) -> FilesAsk {
    match cmd {
        Command::Media(MediaControl::Pause) => FilesAsk::Pause,
        Command::Media(MediaControl::PlayPause) if playing => FilesAsk::Pause,
        Command::Media(MediaControl::PlayPause | MediaControl::Play) => FilesAsk::Resume,
        Command::Media(MediaControl::Next) => FilesAsk::Next,
        Command::Media(MediaControl::Prev) => FilesAsk::Prev,
        Command::Stop => FilesAsk::Stop,
        Command::Duck { level, ramp_ms } => FilesAsk::Duck { level, ramp_ms },
    }
}

fn roots(s: &State) -> Vec<(PathBuf, VolumeKind)> {
    s.library
        .volumes
        .iter()
        .filter(|v| matches!(v.kind, VolumeKind::Local | VolumeKind::Removable))
        .filter_map(|v| Some((crate::removable::canonical(Path::new(&v.path))?, v.kind)))
        .collect()
}

fn root_of(path: &Path, roots: &[(PathBuf, VolumeKind)]) -> Option<(PathBuf, VolumeKind)> {
    roots.iter().find(|(r, _)| path.starts_with(r)).cloned()
}

fn hidden(name: &str) -> bool {
    name.starts_with('.')
}

pub(crate) fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            url.push(char::from(b));
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

fn by_name(a: &Entry, b: &Entry) -> std::cmp::Ordering {
    b.folder
        .cmp(&a.folder)
        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
}

fn list(dir: &Path) -> Vec<Entry> {
    let Some(read) = crate::removable::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<Entry> = read
        .into_iter()
        .filter_map(|(name, folder)| {
            let path = dir.join(&name);
            (!hidden(&name) && (folder || crate::library::playable(&path))).then(|| Entry {
                name,
                video: crate::library::watchable(&path),
                path: path.to_string_lossy().into_owned(),
                folder,
            })
        })
        .collect();
    out.sort_by(by_name);
    out
}

fn tracks(dir: &Path) -> Vec<PathBuf> {
    list(dir)
        .into_iter()
        .filter(|e| !e.folder)
        .map(|e| PathBuf::from(e.path))
        .collect()
}

fn heading(dir: &Path, s: &State) -> String {
    s.library
        .volumes
        .iter()
        .filter(|v| !v.name.is_empty())
        .find(|v| crate::removable::canonical(Path::new(&v.path)).as_deref() == Some(dir))
        .map_or_else(|| crate::library::name(dir), |v| v.name.clone())
}

fn folder(path: &str, s: &State) -> Option<Folder> {
    let roots = roots(s);
    let locals: Vec<_> = roots
        .iter()
        .filter(|(_, k)| *k == VolumeKind::Local)
        .collect();
    if path.is_empty() {
        let mut entries: Vec<Entry> = locals
            .iter()
            .map(|(r, _)| Entry {
                name: crate::library::name(r),
                path: r.to_string_lossy().into_owned(),
                folder: true,
                video: false,
            })
            .collect();
        entries.sort_by(by_name);
        return Some(Folder {
            entries,
            ..Folder::default()
        });
    }
    let dir = crate::removable::canonical(Path::new(path))?;
    let (root, kind) = root_of(&dir, &roots)?;
    let parent = if dir == root {
        (kind == VolumeKind::Local && locals.len() > 1).then(String::new)
    } else {
        dir.parent().map(|p| p.to_string_lossy().into_owned())
    };
    Some(Folder {
        path: dir.to_string_lossy().into_owned(),
        name: heading(&dir, s),
        parent,
        entries: list(&dir),
    })
}

#[derive(Default)]
struct Heard {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    artwork: Option<Picture>,
}

impl Heard {
    fn take(&mut self, t: FileTags) {
        self.title = t.title.or(self.title.take());
        self.artist = t.artist.or(self.artist.take());
        self.album = t.album.or(self.album.take());
        if let Some(image) = t.image {
            self.artwork = Some(
                base64::engine::general_purpose::STANDARD
                    .encode(image)
                    .into(),
            );
        }
    }
}

struct Player {
    hub: Arc<Hub>,
    router: Arc<Router>,
    gst: Output,
    audio: Audio,
    plane: Arc<VideoPlane>,
    video: Option<u64>,
    held: Option<crate::removable::Opened>,
    closing: Option<u8>,
    files: Vec<PathBuf>,
    queue: Queue,
    removable: bool,
    pos_ms: u32,
    duration_ms: u32,
    playing: bool,
    active: bool,
    opened: bool,
    failed: usize,
    heard: Heard,
    folder: Option<Folder>,
    resume: Option<NowPlaying>,
    wants: bool,
}

impl Player {
    fn file(&self) -> Option<&PathBuf> {
        self.files.get(self.queue.current()?)
    }

    fn title(&self) -> String {
        self.heard.title.clone().unwrap_or_else(|| {
            self.file()
                .and_then(|f| f.file_stem())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
    }

    fn now(&self) -> Option<NowPlaying> {
        self.active.then(|| NowPlaying {
            title: Some(self.title()),
            artist: self.heard.artist.clone(),
            album: self.heard.album.clone(),
            artwork: self.heard.artwork.clone(),
            duration_ms: Some(f64::from(self.duration_ms)),
            elapsed_ms: Some(f64::from(self.pos_ms)),
            playing: Some(self.playing),
            item: self.file().map(|f| f.to_string_lossy().into_owned()),
            player: Some(state::Player::Files),
            shuffle: Some(self.queue.shuffle),
            repeat: Some(self.queue.repeat),
            can: MediaCaps::ALL,
            ..Default::default()
        })
    }

    fn show(&self) {
        let files = Files {
            active: self.active,
            playing: self.playing,
            file: self.file().map(|f| f.to_string_lossy().into_owned()),
            track: self.queue.current().map_or(0, |t| t as u32 + 1),
            tracks: self.files.len() as u32,
            title: self.title(),
            artist: self.heard.artist.clone().unwrap_or_default(),
            album: self.heard.album.clone().unwrap_or_default(),
            elapsed_ms: self.pos_ms,
            duration_ms: self.duration_ms,
            shuffle: self.queue.shuffle,
            repeat: self.queue.repeat,
            removable: self.removable,
            folder: self.folder.clone(),
            video: self.video.is_some(),
        };
        self.hub.update(|s| s.files = files);
        self.router.report(Kind::Files, self.now());
    }

    fn open(&mut self, path: &str, s: &State) {
        self.folder = folder(path, s);
        self.show();
    }

    async fn play(&mut self, path: &str, s: &State) {
        self.resume = None;
        let Some(file) = crate::removable::canonical(Path::new(path)) else {
            return;
        };
        if let Some((_, kind)) = root_of(&file, &roots(s))
            && self.load(&file, kind)
        {
            self.go(s).await;
        }
    }

    fn load(&mut self, file: &Path, kind: VolumeKind) -> bool {
        let files = file.parent().map(tracks).unwrap_or_default();
        let Some(at) = files.iter().position(|f| f == file) else {
            return false;
        };
        self.queue.load(files.len(), at);
        self.files = files;
        self.removable = kind == VolumeKind::Removable;
        self.failed = 0;
        true
    }

    async fn pick_up(&mut self, s: &State) {
        let Some(file) = self
            .resume
            .as_ref()
            .and_then(|r| r.item.clone())
            .map(PathBuf::from)
        else {
            return;
        };
        if !self.router.waits_for(Kind::Files) {
            self.resume = None;
            return;
        }
        let Some((_, kind)) = root_of(&file, &roots(s)) else {
            return;
        };
        if !self.load(&file, kind) {
            return;
        }
        let Some(r) = self.resume.take() else { return };
        self.pos_ms = r.elapsed_ms.unwrap_or(0.0).max(0.0) as u32;
        self.duration_ms = r.duration_ms.unwrap_or(0.0).max(0.0) as u32;
        self.heard = Heard {
            title: r.title,
            artist: r.artist,
            album: r.album,
            artwork: r.artwork,
        };
        self.folder = folder(&file.to_string_lossy(), s);
        self.active = true;
        println!(
            "[files] picks up {} at {} s",
            file.display(),
            self.pos_ms / 1000
        );
        if r.playing == Some(true) || std::mem::take(&mut self.wants) {
            self.start(s).await;
        } else {
            self.show();
        }
    }

    async fn go(&mut self, s: &State) {
        self.pos_ms = 0;
        self.duration_ms = 0;
        self.heard = Heard::default();
        self.start(s).await;
    }

    async fn start(&mut self, s: &State) {
        let Some(file) = self.file().cloned() else {
            return;
        };
        self.router.started(Kind::Files);
        if crate::library::watchable(&file) {
            return self.watch(&file, s);
        }
        self.leave_plane();
        if self.audio.stream.is_none() {
            self.audio.open(&self.gst, s, FORMAT).await;
        }
        let Some(id) = self.audio.stream else {
            return;
        };
        let Some(opened) = crate::removable::open(&file) else {
            return;
        };
        self.gst
            .play_file(id, &opened.uri, f64::from(self.pos_ms) / 1000.0);
        self.held = Some(opened);
        self.started();
    }

    fn watch(&mut self, file: &Path, s: &State) {
        self.audio.close(&self.gst);
        self.release();
        let device = s.config.audio_output_device.clone().unwrap_or_default();
        let from = self.pos_ms;
        let Some(opened) = crate::removable::open(file) else {
            return;
        };
        self.video = self
            .plane
            .play(VideoFrom::Local, self.plane.turn(), &opened.uri, &device);
        self.held = Some(opened);
        if self.video.is_none() {
            return;
        }
        if from > 0 {
            self.plane.seek(f64::from(from) / 1000.0);
        }
        self.started();
    }

    fn started(&mut self) {
        self.opened = true;
        self.playing = true;
        self.active = true;
        self.show();
    }

    fn owns_plane(&self) -> bool {
        self.video == Some(self.plane.turn())
    }

    fn leave_plane(&mut self) {
        self.closing = None;
        if self.owns_plane() {
            self.plane.stop();
        }
        self.video = None;
        self.release();
    }

    fn release(&mut self) {
        if let Some(opened) = self.held.take() {
            opened.release();
        }
    }

    fn pause(&mut self) {
        self.wants = false;
        if self.owns_plane() {
            self.plane.set_rate(0.0);
        } else {
            self.audio.close(&self.gst);
            self.release();
        }
        self.playing = false;
        self.show();
    }

    fn close(&mut self) {
        if self.held.as_ref().is_some_and(|o| o.lent()) {
            self.leave_plane();
        } else if self.owns_plane() && self.closing.is_none() {
            self.plane.set_rate(0.0);
            self.closing = Some(0);
        }
        self.playing = false;
        self.show();
    }

    fn closed(&mut self, st: &UrlStatus) {
        let Some(waited) = self.closing else { return };
        if st.playing {
            return;
        }
        if waited < STILL_WAITS {
            self.closing = Some(waited + 1);
            return;
        }
        self.leave_plane();
        self.show();
    }

    fn stop(&mut self) {
        self.wants = false;
        self.leave_plane();
        self.audio.close(&self.gst);
        self.playing = false;
        self.active = false;
        self.show();
    }

    async fn resume(&mut self, s: &State) {
        if self.playing {
            return;
        }
        if self.owns_plane() {
            self.router.started(Kind::Files);
            self.plane.set_rate(1.0);
            self.playing = true;
            return self.show();
        }
        self.start(s).await;
    }

    async fn step(&mut self, by: isize, s: &State) {
        if self.files.is_empty() {
            return;
        }
        if by > 0 || self.pos_ms <= RESTART_MS {
            self.queue.step(by);
        }
        self.go(s).await;
    }

    async fn seek(&mut self, ms: u32, s: &State) {
        if self.file().is_none() {
            return;
        }
        self.pos_ms = ms;
        if self.owns_plane() {
            self.plane.seek(f64::from(ms) / 1000.0);
            self.show();
        } else if self.playing {
            self.start(s).await;
        } else {
            self.show();
        }
    }

    async fn ended(&mut self, s: &State) {
        if self.queue.ended() {
            return self.go(s).await;
        }
        self.pos_ms = 0;
        self.leave_plane();
        self.pause();
    }

    fn lost_plane(&mut self) {
        self.video = None;
        self.release();
        self.playing = false;
        self.active = false;
        self.show();
    }

    async fn status(&mut self, st: UrlStatus, s: &State) {
        if self.opened && st.ready && st.ended {
            return;
        }
        self.opened = false;
        if st.failed {
            eprintln!("[files] cannot play {:?}", self.file());
            self.failed += 1;
            if self.failed >= self.files.len() {
                return self.stop();
            }
            self.queue.step(1);
            return self.go(s).await;
        }
        if st.ended {
            return self.ended(s).await;
        }
        if !st.ready {
            return;
        }
        self.failed = 0;
        let pos = st.position.map_or(self.pos_ms, |p| (p * 1000.0) as u32);
        let duration = st
            .duration
            .map_or(self.duration_ms, |d| (d * 1000.0) as u32);
        let tick = pos / 1000 != self.pos_ms / 1000 || duration != self.duration_ms;
        self.pos_ms = pos;
        self.duration_ms = duration;
        if tick {
            self.show();
        }
    }

    fn follow_volumes(&mut self, s: &State) {
        let roots = roots(s);
        if let Some(file) = self.file()
            && root_of(file, &roots).is_none()
        {
            self.stop();
            self.files.clear();
            self.queue.clear();
            self.heard = Heard::default();
            self.show();
        }
        let gone = self
            .folder
            .as_ref()
            .is_some_and(|f| !f.path.is_empty() && root_of(Path::new(&f.path), &roots).is_none());
        if gone {
            self.folder = None;
            self.show();
        }
    }
}

pub async fn run(
    hub: Arc<Hub>,
    gst: Output,
    plane: Arc<VideoPlane>,
    mut asks: FilesAsks,
    mut cmds: Commands,
    router: Arc<Router>,
    resume: Option<NowPlaying>,
) {
    let mut state = hub.watch();
    let mut events = gst.subscribe();
    let mut p = Player {
        hub,
        router,
        gst,
        audio: Audio::default(),
        plane,
        video: None,
        closing: None,
        files: Vec::new(),
        queue: Queue::default(),
        removable: false,
        pos_ms: 0,
        duration_ms: 0,
        playing: false,
        active: false,
        opened: false,
        failed: 0,
        heard: Heard::default(),
        folder: None,
        resume: resume.filter(|r| r.player == Some(state::Player::Files)),
        wants: false,
        held: None,
    };
    let mut volumes = Vec::new();
    if p.resume.is_some() {
        let first = state.borrow_and_update().clone();
        volumes.clone_from(&first.library.volumes);
        p.pick_up(&first).await;
    }
    loop {
        let playing = p.playing;
        tokio::select! {
            ask = media::next(&mut asks, &mut cmds, |c| Some(from_command(c, playing))) => {
                let Some(ask) = ask else { return };
                let s = state.borrow().clone();
                match ask {
                    FilesAsk::Open(path) => p.open(&path, &s),
                    FilesAsk::Play(path) => p.play(&path, &s).await,
                    FilesAsk::Resume if p.files.is_empty() && p.resume.is_some() => p.wants = true,
                    FilesAsk::Resume => p.resume(&s).await,
                    FilesAsk::Pause => p.pause(),
                    FilesAsk::Stop => p.stop(),
                    FilesAsk::Close => p.close(),
                    FilesAsk::Next => p.step(1, &s).await,
                    FilesAsk::Prev => p.step(-1, &s).await,
                    FilesAsk::Seek(ms) => p.seek(ms, &s).await,
                    FilesAsk::Shuffle => {
                        p.queue.toggle_shuffle();
                        p.show();
                    }
                    FilesAsk::Repeat => {
                        p.queue.cycle_repeat();
                        p.show();
                    }
                    FilesAsk::Duck { level, ramp_ms } => p.audio.duck(&p.gst, level, ramp_ms),
                }
            }
            event = events.recv() => match event {
                Ok(OutputEvent::UrlStatus { plane, status }) if Some(plane) == p.audio.stream => {
                    let s = state.borrow().clone();
                    p.status(status, &s).await;
                }
                Ok(OutputEvent::UrlStatus { plane: PLANE_VIDEO, status }) if p.video.is_some() => {
                    if p.owns_plane() && p.closing.is_some() {
                        p.closed(&status);
                    } else if p.owns_plane() {
                        let s = state.borrow().clone();
                        p.status(status, &s).await;
                    } else {
                        p.lost_plane();
                    }
                }
                Ok(OutputEvent::FileTags { stream: PLANE_VIDEO, tags }) if p.owns_plane() => {
                    let still = tags.image.is_some();
                    p.heard.take(tags);
                    if still && p.closing.is_some() {
                        p.leave_plane();
                    }
                    p.show();
                }
                Ok(OutputEvent::FileTags { stream, tags }) if Some(stream) == p.audio.stream => {
                    p.heard.take(tags);
                    p.show();
                }
                Err(broadcast::error::RecvError::Closed) => return,
                _ => {}
            },
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
                let s = state.borrow_and_update().clone();
                if p.resume.is_some() && s.library.volumes != volumes {
                    volumes.clone_from(&s.library.volumes);
                    p.pick_up(&s).await;
                }
                p.follow_volumes(&s);
                p.audio.follow(&p.gst, &s);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("livi-local-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Artist/Album")).unwrap();
        for f in ["b.flac", "A.mp3", "._A.mp3", "cover.jpg", ".hidden.flac"] {
            std::fs::write(dir.join("Artist/Album").join(f), b"").unwrap();
        }
        std::fs::create_dir_all(dir.join("Artist/.Trashes")).unwrap();
        dir
    }

    #[test]
    fn a_file_url_escapes_what_a_uri_cannot_hold() {
        assert_eq!(
            file_url(Path::new("/Musik/Ärzte & Co/a b#1.mp4")),
            "file:///Musik/%C3%84rzte%20%26%20Co/a%20b%231.mp4"
        );
    }

    #[cfg(feature = "video-files")]
    #[test]
    fn a_folder_marks_its_videos() {
        let dir = tree("video");
        std::fs::write(dir.join("Artist/Album/clip.mp4"), b"").unwrap();
        let seen: Vec<_> = list(&dir.join("Artist/Album"))
            .into_iter()
            .map(|e| (e.name, e.video))
            .collect();
        assert_eq!(
            seen,
            [
                ("A.mp3".to_string(), false),
                ("b.flac".to_string(), false),
                ("clip.mp4".to_string(), true)
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_folder_lists_folders_first_then_its_audio() {
        let dir = tree("list");
        let names = |d: &Path| list(d).into_iter().map(|e| e.name).collect::<Vec<_>>();
        assert_eq!(names(&dir.join("Artist")), ["Album"]);
        assert_eq!(names(&dir.join("Artist/Album")), ["A.mp3", "b.flac"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_paths_inside_a_volume_open() {
        let dir = tree("open");
        let mut s = State::default();
        s.library.volumes.push(livi_core_proto::state::Volume {
            kind: VolumeKind::Removable,
            name: "MUSIC".into(),
            path: dir.to_string_lossy().into_owned(),
            tracks: 0,
            waking: false,
        });
        let album = folder(&dir.join("Artist/Album").to_string_lossy(), &s).unwrap();
        assert_eq!(album.name, "Album");
        assert_eq!(album.entries.len(), 2);
        let root = folder(&dir.to_string_lossy(), &s).unwrap();
        assert_eq!(root.parent, None, "the volume is the top");
        assert_eq!(root.name, "MUSIC");
        assert!(folder(&dir.join("Artist/..").join("..").to_string_lossy(), &s).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_router_commands_become_files_asks() {
        let key = |c| Command::Media(c);
        assert_eq!(
            from_command(key(MediaControl::PlayPause), true),
            FilesAsk::Pause
        );
        assert_eq!(
            from_command(key(MediaControl::PlayPause), false),
            FilesAsk::Resume
        );
        assert_eq!(from_command(Command::Stop, true), FilesAsk::Stop);
    }
}
