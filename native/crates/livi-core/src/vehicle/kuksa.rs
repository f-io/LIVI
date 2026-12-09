// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use livi_core_proto::config::Config;
use livi_core_proto::signals::{GNSS, REPORTED, WRITABLE};
use livi_core_proto::state::State;
use livi_kuksa::{Setup, Signals, session};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep};

use crate::server::Core;

const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(30);
const TOKEN: &str = "token";
const CA: &str = "ca.pem";

#[derive(Clone, PartialEq)]
struct Wanted {
    uri: String,
    signals: BTreeMap<String, String>,
    own_gps: bool,
}

impl Wanted {
    fn of(cfg: &Config) -> Option<Self> {
        let uri = cfg.kuksa_uri.trim();
        (!uri.is_empty()).then(|| Self {
            uri: uri.into(),
            signals: cfg.kuksa_signals.clone(),
            own_gps: cfg.gps_enabled,
        })
    }

    fn signals(&self) -> Signals {
        let gps: &[&str] = if self.own_gps { &GNSS } else { &[] };
        let reported: Vec<&str> = REPORTED.iter().chain(gps).copied().collect();
        Signals::new(&self.signals, &reported, &WRITABLE)
    }
}

fn setup(dir: &Path, uri: &str) -> Setup {
    let token = std::fs::read_to_string(dir.join(TOKEN))
        .map(|t| t.trim().to_string())
        .ok()
        .filter(|t| !t.is_empty());
    Setup {
        uri: uri.into(),
        token,
        ca: std::fs::read(dir.join(CA)).ok(),
    }
}

async fn changed(state: &mut watch::Receiver<State>, wanted: &mut Option<Wanted>) -> bool {
    loop {
        if state.changed().await.is_err() {
            return false;
        }
        let next = Wanted::of(&state.borrow_and_update().config);
        if next != *wanted {
            *wanted = next;
            return true;
        }
    }
}

pub async fn run(core: Arc<Core>, dir: PathBuf, car_data: mpsc::UnboundedSender<Value>) {
    let mut state = core.hub.watch();
    let mut wanted = Wanted::of(&state.borrow_and_update().config);
    loop {
        let Some(now) = wanted.clone() else {
            if !changed(&mut state, &mut wanted).await {
                return;
            }
            continue;
        };
        let mut signals = now.signals();
        let mut retry = FIRST_RETRY;
        let mut last = None;
        loop {
            let setup = setup(&dir, &now.uri);
            let started = Instant::now();
            let fault = tokio::select! {
                fault = session(&setup, &mut signals, core.hub.watch(), core.to_car.subscribe(), |patch| {
                    let _ = car_data.send(Value::Object(patch));
                }) => fault,
                alive = changed(&mut state, &mut wanted) => {
                    if !alive {
                        return;
                    }
                    break;
                }
            };
            if started.elapsed() > LAST_RETRY {
                retry = FIRST_RETRY;
                last = None;
            }
            if last.as_ref() != Some(&fault) {
                eprintln!("[kuksa] {fault}, trying again");
                last = Some(fault);
            }
            tokio::select! {
                _ = sleep(retry) => {}
                alive = changed(&mut state, &mut wanted) => {
                    if !alive {
                        return;
                    }
                    break;
                }
            }
            retry = (retry * 2).min(LAST_RETRY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::config_file::defaults;
    use crate::files::config_file::tests::TempDir;

    #[test]
    fn an_empty_address_switches_kuksa_off() {
        let mut cfg = defaults();
        assert!(Wanted::of(&cfg).is_none());
        cfg.kuksa_uri = " 127.0.0.1:55555 ".into();
        assert_eq!(Wanted::of(&cfg).unwrap().uri, "127.0.0.1:55555");
    }

    #[test]
    fn livi_owns_the_position_only_with_its_own_gps() {
        let mut cfg = defaults();
        cfg.kuksa_uri = "127.0.0.1:55555".into();
        let latitude = GNSS[0].to_string();
        let reads = |cfg: &Config| {
            Wanted::of(cfg)
                .unwrap()
                .signals()
                .consumed()
                .contains(&latitude)
        };
        assert!(reads(&cfg));
        cfg.gps_enabled = true;
        assert!(!reads(&cfg));
        assert!(
            Wanted::of(&cfg)
                .unwrap()
                .signals()
                .provided()
                .contains_key(&latitude)
        );
    }

    #[test]
    fn token_and_ca_come_from_the_kuksa_folder() {
        let dir = TempDir::new();
        assert!(setup(&dir.0, "x").token.is_none());
        std::fs::write(dir.0.join(TOKEN), "  \n").unwrap();
        assert!(setup(&dir.0, "x").token.is_none());
        std::fs::write(dir.0.join(TOKEN), "a.b.c\n").unwrap();
        std::fs::write(dir.0.join(CA), "pem").unwrap();
        let s = setup(&dir.0, "x");
        assert_eq!(
            (s.token.as_deref(), s.ca.as_deref()),
            (Some("a.b.c"), Some(&b"pem"[..]))
        );
    }
}
