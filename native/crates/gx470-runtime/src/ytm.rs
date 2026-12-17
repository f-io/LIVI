// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YtmTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration: String,
    #[serde(default)]
    pub duration_sec: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YtmPlaylist {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    #[serde(default)]
    pub track_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YtmNowPlaying {
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub playlist: String,
    #[serde(default)]
    pub artwork_url: String,
    pub playing: bool,
    #[serde(default)]
    pub elapsed_sec: u32,
    #[serde(default)]
    pub duration_sec: u32,
}

/// Complete YouTube Music state mirrored into `gx470-ui`'s native Media drawer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YtmSnapshot {
    pub connected: bool,
    pub now_playing: YtmNowPlaying,
    pub playlists: Vec<YtmPlaylist>,
    pub queue: Vec<YtmTrack>,
    pub active_queue_index: usize,
    pub search_results: Vec<YtmTrack>,
}

impl YtmSnapshot {
    pub fn demo_default() -> Self {
        let queue = vec![
            YtmTrack {
                id: "ytm-1".to_string(),
                title: "Midnight City".to_string(),
                artist: "M83".to_string(),
                duration: "4:03".to_string(),
                duration_sec: 243,
            },
            YtmTrack {
                id: "ytm-2".to_string(),
                title: "Nightcall".to_string(),
                artist: "Kavinsky".to_string(),
                duration: "4:18".to_string(),
                duration_sec: 258,
            },
            YtmTrack {
                id: "ytm-3".to_string(),
                title: "A Real Hero".to_string(),
                artist: "College & Electric Youth".to_string(),
                duration: "4:27".to_string(),
                duration_sec: 267,
            },
            YtmTrack {
                id: "ytm-4".to_string(),
                title: "Resonance".to_string(),
                artist: "HOME".to_string(),
                duration: "3:32".to_string(),
                duration_sec: 212,
            },
            YtmTrack {
                id: "ytm-5".to_string(),
                title: "Sunset".to_string(),
                artist: "The Midnight".to_string(),
                duration: "4:36".to_string(),
                duration_sec: 276,
            },
        ];

        Self {
            connected: false,
            now_playing: YtmNowPlaying {
                title: queue[0].title.clone(),
                artist: queue[0].artist.clone(),
                album: "Hurry Up, We're Dreaming".to_string(),
                playlist: "Late Night Drive".to_string(),
                artwork_url: String::new(),
                playing: false,
                elapsed_sec: 82,
                duration_sec: queue[0].duration_sec,
            },
            playlists: vec![
                YtmPlaylist {
                    id: "late-night-drive".to_string(),
                    title: "Late Night Drive".to_string(),
                    subtitle: "Synth & Electronic · 28 tracks".to_string(),
                    track_count: 28,
                },
                YtmPlaylist {
                    id: "overland-mix".to_string(),
                    title: "Overland Mix".to_string(),
                    subtitle: "Trail & Canyon · 42 tracks".to_string(),
                    track_count: 42,
                },
                YtmPlaylist {
                    id: "supermix".to_string(),
                    title: "Supermix".to_string(),
                    subtitle: "Your Daily Mix · 50 tracks".to_string(),
                    track_count: 50,
                },
                YtmPlaylist {
                    id: "liked-songs".to_string(),
                    title: "Liked Songs".to_string(),
                    subtitle: "Auto-synced Library · 140 tracks".to_string(),
                    track_count: 140,
                },
            ],
            queue,
            active_queue_index: 0,
            search_results: Vec::new(),
        }
    }

    pub fn format_clock(sec: u32) -> String {
        let m = sec / 60;
        let s = sec % 60;
        format!("{m}:{s:02}")
    }

    /// Updates local state immediately in preview/offline mode when Chromium is not attached.
    pub fn apply_local_command(&mut self, cmd: &YtmCommand) {
        match cmd {
            YtmCommand::PlayPause => {
                self.now_playing.playing = !self.now_playing.playing;
            }
            YtmCommand::Next => {
                if !self.queue.is_empty() {
                    self.active_queue_index = (self.active_queue_index + 1) % self.queue.len();
                    self.select_queue_track(self.active_queue_index, true);
                }
            }
            YtmCommand::Prev => {
                if !self.queue.is_empty() {
                    self.active_queue_index = if self.active_queue_index == 0 {
                        self.queue.len() - 1
                    } else {
                        self.active_queue_index - 1
                    };
                    self.select_queue_track(self.active_queue_index, true);
                }
            }
            YtmCommand::Seek { fraction } => {
                let f = f64::from(fraction.clamp(0.0, 1.0));
                self.now_playing.elapsed_sec =
                    (f64::from(self.now_playing.duration_sec) * f).round() as u32;
            }
            YtmCommand::PlayQueueIndex { index } => {
                if *index < self.queue.len() {
                    self.active_queue_index = *index;
                    self.select_queue_track(*index, true);
                }
            }
            YtmCommand::PlayPlaylist { id } => {
                if let Some(pl) = self.playlists.iter().find(|p| &p.id == id).cloned() {
                    self.now_playing.playlist = pl.title;
                    let idx = match id.as_str() {
                        "overland-mix" => 3.min(self.queue.len().saturating_sub(1)),
                        "supermix" => 1.min(self.queue.len().saturating_sub(1)),
                        "liked-songs" => 4.min(self.queue.len().saturating_sub(1)),
                        _ => 0,
                    };
                    if !self.queue.is_empty() {
                        self.active_queue_index = idx;
                        self.select_queue_track(idx, true);
                    }
                }
            }
            YtmCommand::Search { query } => {
                let q = query.trim().to_ascii_lowercase();
                if q.is_empty() {
                    self.search_results.clear();
                } else {
                    let mut matches: Vec<YtmTrack> = self
                        .queue
                        .iter()
                        .filter(|t| {
                            t.title.to_ascii_lowercase().contains(&q)
                                || t.artist.to_ascii_lowercase().contains(&q)
                        })
                        .cloned()
                        .collect();
                    if matches.is_empty() {
                        matches.push(YtmTrack {
                            id: format!("search-{q}"),
                            title: query.trim().to_string(),
                            artist: "YouTube Music Catalog (Offline Preview)".to_string(),
                            duration: "3:45".to_string(),
                            duration_sec: 225,
                        });
                    }
                    self.search_results = matches;
                }
            }
            YtmCommand::PlayTrack { id } => {
                if let Some(track) = self
                    .search_results
                    .iter()
                    .chain(self.queue.iter())
                    .find(|t| &t.id == id)
                    .cloned()
                {
                    self.now_playing.title = track.title;
                    self.now_playing.artist = track.artist;
                    self.now_playing.duration_sec = track.duration_sec.max(1);
                    self.now_playing.elapsed_sec = 0;
                    self.now_playing.playing = true;
                }
            }
            YtmCommand::RequestSync => {}
        }
    }

    fn select_queue_track(&mut self, idx: usize, playing: bool) {
        if let Some(track) = self.queue.get(idx).cloned() {
            self.now_playing.title = track.title;
            self.now_playing.artist = track.artist;
            self.now_playing.duration_sec = track.duration_sec;
            self.now_playing.elapsed_sec = 0;
            self.now_playing.playing = playing;
        }
    }
}

/// Commands sent from `gx470-ui` to the hidden YouTube Music Chromium tab over `/ws/ytm`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum YtmCommand {
    PlayPause,
    Next,
    Prev,
    Seek { fraction: f32 },
    PlayPlaylist { id: String },
    PlayQueueIndex { index: usize },
    Search { query: String },
    PlayTrack { id: String },
    RequestSync,
}

/// Events emitted by the `ytm-bridge` Chromium extension over `/ws/ytm`.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum YtmExtensionEvent {
    #[serde(rename_all = "camelCase")]
    StateSync {
        now_playing: YtmNowPlaying,
        #[serde(default)]
        playlists: Vec<YtmPlaylist>,
        #[serde(default)]
        queue: Vec<YtmTrack>,
        #[serde(default)]
        active_queue_index: usize,
        #[serde(default)]
        search_results: Option<Vec<YtmTrack>>,
    },
    #[serde(rename_all = "camelCase")]
    PlaybackTick {
        now_playing: YtmNowPlaying,
        #[serde(default)]
        playlists: Option<Vec<YtmPlaylist>>,
        #[serde(default)]
        queue: Option<Vec<YtmTrack>>,
        #[serde(default)]
        active_queue_index: Option<usize>,
        #[serde(default)]
        search_results: Option<Vec<YtmTrack>>,
    },
}
