// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use jiff::Timestamp;
use livi_core_proto::signals::Snapshot;
use serde_json::Value;
use tokio::sync::broadcast;

#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub value: Value,
    pub ts: Timestamp,
}

pub type Changed = Arc<Vec<String>>;

#[derive(Clone)]
pub struct Board {
    now: Arc<RwLock<BTreeMap<String, Point>>>,
    changes: broadcast::Sender<Changed>,
}

impl Default for Board {
    fn default() -> Self {
        Self {
            now: Arc::default(),
            changes: broadcast::channel(256).0,
        }
    }
}

impl Board {
    pub fn apply(&self, changed: &Snapshot, ts: Timestamp) {
        if changed.is_empty() {
            return;
        }
        {
            let mut now = self.now.write().unwrap_or_else(PoisonError::into_inner);
            for (path, value) in changed {
                if value.is_null() {
                    now.remove(path);
                } else {
                    now.insert(
                        path.clone(),
                        Point {
                            value: value.clone(),
                            ts,
                        },
                    );
                }
            }
        }
        let _ = self
            .changes
            .send(Arc::new(changed.keys().cloned().collect()));
    }

    pub fn get(&self, path: &str) -> Option<Point> {
        let now = self.now.read().unwrap_or_else(PoisonError::into_inner);
        now.get(path).cloned()
    }

    pub fn changes(&self) -> broadcast::Receiver<Changed> {
        self.changes.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_value_keeps_the_time_it_came_and_null_clears_it() {
        let board = Board::default();
        let mut seen = board.changes();
        let first = Timestamp::from_second(1).unwrap();
        let speed = json!({ "Vehicle.Speed": 50 });
        board.apply(speed.as_object().unwrap(), first);
        assert_eq!(
            board.get("Vehicle.Speed"),
            Some(Point {
                value: json!(50),
                ts: first
            })
        );
        assert_eq!(*seen.try_recv().unwrap(), ["Vehicle.Speed"]);
        board.apply(json!({ "Vehicle.Speed": null }).as_object().unwrap(), first);
        assert_eq!(board.get("Vehicle.Speed"), None);
    }
}
