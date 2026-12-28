// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use livi_base::time::{clock_confirmed, days_from_civil, local, unix_ms};
use livi_core_proto::signals::Read;
use livi_core_proto::state::State;
use livi_core_proto::vss::paths as p;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::files::state_files::{load_service, save_service};
use crate::hub::Hub;
use crate::server::Core;

const CHECK: Duration = Duration::from_secs(60);
const GPS_AGREES_MS: f64 = 60_000.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Serviced {
    on: Option<i64>,
    seen: i64,
    odometer_m: Option<f64>,
}

impl Serviced {
    fn today(on: i64, odometer_m: Option<f64>) -> Self {
        Self {
            on: Some(on),
            seen: on,
            odometer_m,
        }
    }

    fn see(&mut self, day: i64) {
        self.seen = self.seen.max(day);
    }

    fn days(&self) -> Option<u32> {
        u32::try_from(self.seen - self.on?).ok()
    }
}

#[derive(Default)]
pub struct Service {
    dir: PathBuf,
    kept: std::sync::Mutex<Serviced>,
    confirmed: AtomicBool,
}

impl Service {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            kept: std::sync::Mutex::new(load_service(&dir)),
            dir,
            confirmed: AtomicBool::new(false),
        }
    }

    pub fn confirm_clock(&self) {
        self.confirmed.store(true, Ordering::Relaxed);
    }

    fn knows_the_day(&self, gnss: &Value, now_ms: f64) -> bool {
        if clock_confirmed() || gps_agrees(gnss, now_ms) {
            self.confirm_clock();
        }
        self.confirmed.load(Ordering::Relaxed)
    }

    fn change(&self, hub: &Hub, confirmed: bool, with: impl FnOnce(&mut Serviced)) {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let before = *kept;
        with(&mut kept);
        if *kept != before {
            save_service(&self.dir, &kept);
        }
        let now = *kept;
        hub.update(|s| {
            s.system.clock_confirmed = confirmed;
            s.system.service_days = now.days();
            s.system.service_odometer_m = now.odometer_m;
        });
    }

    fn check(&self, hub: &Hub) {
        let now_ms = unix_ms();
        let confirmed = self.knows_the_day(&hub.watch().borrow().gnss, now_ms);
        self.change(hub, confirmed, |kept| {
            if confirmed && kept.on.is_some() {
                kept.see(day(now_ms));
            }
        });
    }

    pub fn reset(&self, hub: &Hub) -> Result<(), String> {
        let now_ms = unix_ms();
        let (confirmed, odometer_m) = {
            let watch = hub.watch();
            let s: &State = &watch.borrow();
            (
                self.knows_the_day(&s.gnss, now_ms),
                s.signals.num(p::TraveledDistance),
            )
        };
        if !confirmed {
            return Err("the date is not confirmed yet".into());
        }
        self.change(hub, true, |kept| {
            *kept = Serviced::today(day(now_ms), odometer_m);
        });
        Ok(())
    }
}

fn day(now_ms: f64) -> i64 {
    let at = local((now_ms / 1000.0) as i64);
    days_from_civil(at.year.into(), at.month.into(), at.day.into())
}

fn gps_agrees(gnss: &Value, now_ms: f64) -> bool {
    gnss["fixMode"].as_str() == Some("3d")
        && gnss["receiverTime"]
            .as_f64()
            .is_some_and(|t| (t - now_ms).abs() < GPS_AGREES_MS)
}

pub async fn follow(core: Arc<Core>) {
    let mut every = tokio::time::interval(CHECK);
    loop {
        every.tick().await;
        core.service.check(&core.hub);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::files::config_file::tests::TempDir;

    #[test]
    fn days_never_go_back() {
        let mut s = Serviced::default();
        assert_eq!(s.days(), None);
        s = Serviced::today(20_000, Some(1_200_000.0));
        assert_eq!(s.days(), Some(0));
        s.see(20_142);
        assert_eq!(s.days(), Some(142));
        s.see(19_000);
        assert_eq!(s.days(), Some(142));
    }

    #[test]
    fn gps_confirms_only_a_clock_it_agrees_with() {
        let now = 1_798_000_000_000.0;
        let fix = |mode: &str, t: f64| json!({ "fixMode": mode, "receiverTime": t });
        assert!(gps_agrees(&fix("3d", now + 900.0), now));
        assert!(!gps_agrees(&fix("2d", now), now));
        assert!(!gps_agrees(&fix("3d", now + 86_400_000.0), now));
        assert!(!gps_agrees(&Value::Null, now));
    }

    #[test]
    fn a_service_survives_a_restart() {
        let dir = TempDir::new();
        let kept = Serviced::today(20_000, Some(1_200_000.0));
        save_service(&dir.0, &kept);
        assert_eq!(*Service::new(dir.0.clone()).kept.lock().unwrap(), kept);
    }
}
