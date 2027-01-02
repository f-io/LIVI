// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::sync::{Arc, Mutex, MutexGuard};

use livi_core_proto::PROTOCOL;
use livi_core_proto::config::Config;
use livi_core_proto::frame::encode;
use livi_core_proto::message::FromCore;
use livi_core_proto::patch::{PatchOp, diff};
use livi_core_proto::state::State;
use serde_json::{Map, Value};
use tokio::sync::{broadcast, watch};

const BACKLOG: usize = 256;
const NOW_PLAYING: &str = "nowPlaying";
const ARTWORK: &str = "artwork";

pub type Frame = Arc<Vec<u8>>;

pub struct Hub {
    inner: Mutex<Inner>,
    patches: broadcast::Sender<Frame>,
    current: watch::Sender<State>,
    applied: watch::Sender<Config>,
}

struct Inner {
    state: State,
    value: Map<String, Value>,
    rev: u64,
}

impl Hub {
    pub fn new(state: State) -> Self {
        let value = match serde_json::to_value(&state) {
            Ok(Value::Object(value)) => value,
            _ => Map::new(),
        };
        let (patches, _) = broadcast::channel(BACKLOG);
        let (current, _) = watch::channel(state.clone());
        let (applied, _) = watch::channel(state.config.clone());
        Self {
            inner: Mutex::new(Inner {
                state,
                value,
                rev: 0,
            }),
            patches,
            current,
            applied,
        }
    }

    pub fn watch(&self) -> watch::Receiver<State> {
        self.current.subscribe()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn welcome(&self) -> (FromCore, broadcast::Receiver<Frame>) {
        let inner = self.lock();
        let msg = FromCore::Welcome {
            protocol: PROTOCOL,
            version: env!("CARGO_PKG_VERSION").into(),
            rev: inner.rev,
            state: Box::new(inner.state.clone()),
        };
        (msg, self.patches.subscribe())
    }

    pub fn config(&self) -> Config {
        self.lock().state.config.clone()
    }

    pub fn applied(&self) -> watch::Receiver<Config> {
        self.applied.subscribe()
    }

    #[cfg(test)]
    pub fn apply_pending(&self) -> bool {
        *self.applied.borrow() != self.config()
    }

    pub fn applied_config(&self) -> Config {
        self.applied.borrow().clone()
    }

    pub fn apply(&self, next: Config) -> Option<(Config, Config)> {
        let before = self.applied.borrow().clone();
        if before == next {
            return None;
        }
        self.applied.send_replace(next.clone());
        Some((before, next))
    }

    pub fn update(&self, change: impl FnOnce(&mut State)) {
        let mut inner = self.lock();
        change(&mut inner.state);
        let mut changed = Vec::new();
        let mut artwork = None;
        let state = &mut inner.state;
        self.current.send_if_modified(|shown| {
            let (was, is) = (
                &mut shown.now_playing.artwork,
                &mut state.now_playing.artwork,
            );
            if was == is {
                *was = None;
                artwork = is.take();
            }
            changed = take_changes(shown, state);
            if artwork.is_some() {
                shown.now_playing.artwork.clone_from(&artwork);
                state.now_playing.artwork.clone_from(&artwork);
            }
            !changed.is_empty()
        });
        let mut ops = Vec::new();
        for (key, value) in changed {
            let slot = inner.value.entry(key).or_insert(Value::Null);
            let sent = (key == NOW_PLAYING && artwork.is_some())
                .then(|| slot.get_mut(ARTWORK).map(Value::take))
                .flatten();
            ops.extend(diff(slot, &value).into_iter().map(|op| under(key, op)));
            *slot = value;
            if let Some(sent) = sent {
                slot[ARTWORK] = sent;
            }
        }
        if ops.is_empty() {
            return;
        }
        inner.rev += 1;
        match encode(&FromCore::Patch {
            rev: inner.rev,
            ops,
        }) {
            Ok(frame) => {
                let _ = self.patches.send(Arc::new(frame));
            }
            Err(e) => eprintln!("[core] patch {} not sent: {e}", inner.rev),
        }
    }
}

macro_rules! sections {
    ($then:ident) => {
        $then!(
            api_token "apiToken",
            audio "audio",
            cameras "cameras",
            cd "cd",
            cluster "cluster",
            config "config",
            dab "dab",
            devices "devices",
            files "files",
            fm "fm",
            front "front",
            gnss "gnss",
            interaction "interaction",
            library "library",
            line "line",
            mfi "mfi",
            navigation "navigation",
            now_playing "nowPlaying",
            route "route",
            sessions "sessions",
            signals "signals",
            system "system",
            update "update",
            video_caption "videoCaption",
            video_playback "videoPlayback",
            video_tracks "videoTracks"
        )
    };
}

fn take_changes(shown: &mut State, state: &State) -> Vec<(&'static str, Value)> {
    let mut changed = Vec::new();
    macro_rules! compare {
        ($($field:ident $key:literal),*) => {$(
            if shown.$field != state.$field {
                shown.$field = state.$field.clone();
                changed.push(($key, serde_json::to_value(&state.$field).unwrap_or(Value::Null)));
            }
        )*};
    }
    sections!(compare);
    changed
}

fn under(key: &str, op: PatchOp) -> PatchOp {
    let nest = |mut path: Vec<String>| {
        path.insert(0, key.to_string());
        path
    };
    match op {
        PatchOp::Set { path, value } => PatchOp::Set {
            path: nest(path),
            value,
        },
        PatchOp::Remove { path } => PatchOp::Remove { path: nest(path) },
    }
}

#[cfg(test)]
mod tests {
    use livi_core_proto::frame::Decoder;
    use livi_core_proto::patch::PatchOp;
    use livi_core_proto::state::{Front, PerScreen};
    use livi_core_proto::vss::paths as p;
    use serde_json::json;

    use super::*;
    use crate::files::config_file::defaults;

    fn hub() -> Hub {
        let livi = PerScreen {
            main: Front::Livi,
            cluster: Front::Livi,
            aux: Front::Livi,
        };
        Hub::new(State {
            front: livi,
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
            config: defaults(),
        })
    }

    fn decode(frame: &[u8]) -> FromCore {
        let mut dec = Decoder::new();
        dec.push(frame);
        dec.next_message().unwrap().unwrap()
    }

    #[test]
    fn a_change_goes_out_as_the_next_revision() {
        let hub = hub();
        let (welcome, mut patches) = hub.welcome();
        assert!(matches!(welcome, FromCore::Welcome { rev: 0, .. }));

        hub.update(|s| s.front.main = Front::Projection);
        let patch = decode(&patches.try_recv().unwrap());
        assert_eq!(
            patch,
            FromCore::Patch {
                rev: 1,
                ops: vec![PatchOp::Set {
                    path: vec!["front".into(), "main".into()],
                    value: json!("projection")
                }]
            }
        );
        let (later, _) = hub.welcome();
        assert!(matches!(later, FromCore::Welcome { rev: 1, .. }));
    }

    #[test]
    fn no_change_sends_nothing() {
        let hub = hub();
        let (_, mut patches) = hub.welcome();
        hub.update(|s| s.front.main = Front::Livi);
        assert!(patches.try_recv().is_err());
    }

    #[test]
    fn every_section_goes_out_under_its_wire_name() {
        macro_rules! names {
            ($($field:ident $key:literal),*) => {
                vec![$($key),*]
            };
        }
        let listed: Vec<&str> = sections!(names);
        let whole = serde_json::to_value(&hub().lock().state).unwrap();
        let wire: Vec<&str> = whole
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(listed, wire);
    }

    #[test]
    fn a_nested_change_patches_only_its_leaf() {
        let hub = hub();
        let (_, mut patches) = hub.welcome();
        hub.update(|s| {
            s.signals.insert(p::Speed.into(), json!(50));
            s.dab.active = true;
        });
        let FromCore::Patch { rev, ops } = decode(&patches.try_recv().unwrap()) else {
            panic!("a patch");
        };
        assert_eq!(rev, 1);
        assert_eq!(
            ops,
            vec![
                PatchOp::Set {
                    path: vec!["dab".into(), "active".into()],
                    value: json!(true)
                },
                PatchOp::Set {
                    path: vec!["signals".into(), p::Speed.into()],
                    value: json!(50)
                },
            ]
        );
        assert_eq!(*hub.watch().borrow(), hub.lock().state);
    }

    #[test]
    fn a_new_position_goes_out_without_the_cover() {
        let hub = hub();
        hub.update(|s| s.now_playing.artwork = Some("AAAA".into()));
        let (_, mut patches) = hub.welcome();
        hub.update(|s| s.now_playing.elapsed_ms = Some(2000.0));
        let set = |key: &str, value| PatchOp::Set {
            path: vec!["nowPlaying".into(), key.into()],
            value,
        };
        let mut sent = || match decode(&patches.try_recv().unwrap()) {
            FromCore::Patch { ops, .. } => ops,
            other => panic!("not a patch: {other:?}"),
        };
        assert_eq!(sent(), [set("elapsedMs", json!(2000.0))]);
        let same = |hub: &Hub, cover: Option<&str>| {
            let shown = hub.watch().borrow().now_playing.clone();
            assert_eq!(shown.artwork.as_deref(), cover);
            assert_eq!(shown, hub.lock().state.now_playing);
            assert_eq!(hub.lock().value["nowPlaying"]["artwork"], json!(cover));
        };
        same(&hub, Some("AAAA"));
        hub.update(|s| s.now_playing.artwork = Some("BBBB".into()));
        assert_eq!(sent(), [set("artwork", json!("BBBB"))]);
        same(&hub, Some("BBBB"));
        hub.update(|s| s.now_playing.artwork = None);
        assert_eq!(sent(), [set("artwork", json!(null))]);
        same(&hub, None);
    }

    #[test]
    fn config_reads_the_current_state() {
        let hub = hub();
        hub.update(|s| s.config.hu_volume = 0.25);
        assert_eq!(hub.config().hu_volume, 0.25);
    }
}
