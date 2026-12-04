// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::fs;
use std::path::{Path, PathBuf};

use super::SET_TIME_HELPER;
use super::info::{FixMode, GnssInfo};
use crate::system::privileged::sudo;
use livi_base::num::round_half_up;
use livi_base::time::{Local, days_from_civil, from_local, local};

const DRIFT_THRESHOLD_S: f64 = 2.0;
const GROSS_DRIFT_S: f64 = 60.0;
const MIN_STEP_INTERVAL_MS: i64 = 60_000;
const CLAIM_REFRESH_MS: i64 = 30_000;

pub fn trustworthy(info: &GnssInfo) -> bool {
    info.receiver_time.is_some()
        && info.fix_mode == FixMode::ThreeD
        && info.satellites_used >= 4.0
        && info.hdop.is_none_or(|h| h <= 5.0)
}

fn may_step(info: &GnssInfo, drift_s: f64) -> bool {
    if drift_s.abs() > GROSS_DRIFT_S {
        return info.receiver_time.is_some();
    }
    drift_s.abs() > DRIFT_THRESHOLD_S && trustworthy(info)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub epoch: i64,
    pub drift_s: f64,
}

pub struct Clock {
    claim_file: PathBuf,
    claimed: bool,
    last_claim_at: i64,
    last_step_at: i64,
}

impl Clock {
    pub fn new(claim_file: impl Into<PathBuf>) -> Self {
        Self {
            claim_file: claim_file.into(),
            claimed: false,
            last_claim_at: 0,
            last_step_at: 0,
        }
    }

    pub fn update(&mut self, info: &GnssInfo, now_ms: i64) -> Option<Step> {
        let Some(receiver_time) = info.receiver_time else {
            self.release();
            return None;
        };
        if trustworthy(info) {
            self.claim(now_ms);
        } else {
            self.release();
        }
        let drift_s = (receiver_time - now_ms as f64) / 1000.0;
        if !may_step(info, drift_s) || now_ms - self.last_step_at < MIN_STEP_INTERVAL_MS {
            return None;
        }
        self.last_step_at = now_ms;
        Some(Step {
            epoch: round_half_up(receiver_time / 1000.0) as i64,
            drift_s,
        })
    }

    pub fn release(&mut self) {
        if !self.claimed {
            return;
        }
        self.claimed = false;
        let _ = fs::remove_file(&self.claim_file);
    }

    fn claim(&mut self, now_ms: i64) {
        if self.claimed && now_ms - self.last_claim_at < CLAIM_REFRESH_MS {
            return;
        }
        self.last_claim_at = now_ms;
        match fs::write(&self.claim_file, format!("{now_ms}\n")) {
            Ok(()) => self.claimed = true,
            Err(e) => eprintln!("[clock] could not claim the clock: {e}"),
        }
    }
}

pub async fn set(epoch: i64) -> bool {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        livi_base::time::set_clock(epoch)
            .inspect_err(|e| eprintln!("[clock] {e}"))
            .is_ok()
    } else if Path::new(SET_TIME_HELPER).exists() {
        sudo(&[SET_TIME_HELPER, &epoch.to_string()]).await
    } else {
        eprintln!(
            "[clock] {SET_TIME_HELPER} missing, run the installer again to let LIVI set the time"
        );
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pick {
    Date { year: i32, month: i32, day: i32 },
    Time { hour: i32, minute: i32, second: i32 },
}

fn picked(at: i64, pick: Pick) -> Option<i64> {
    match pick {
        Pick::Date { year, month, day } => with_date(at, year, month, day),
        Pick::Time {
            hour,
            minute,
            second,
        } => with_time(at, hour, minute, second),
    }
}

#[derive(Debug, Default)]
pub struct Held {
    date: Option<Pick>,
    time: Option<Pick>,
}

impl Held {
    pub fn pick(&mut self, now: i64, pick: Pick) {
        match pick {
            Pick::Date { year, month, day } => {
                let at = local(now);
                self.date = ((at.year, at.month, at.day) != (year, month, day)).then_some(pick);
            }
            Pick::Time { .. } => self.time = Some(pick),
        }
    }

    pub fn any(&self) -> bool {
        self.date.is_some() || self.time.is_some()
    }

    pub fn take(&mut self, now: i64) -> Option<i64> {
        if !self.any() {
            return None;
        }
        [self.date.take(), self.time.take()]
            .into_iter()
            .flatten()
            .try_fold(now, picked)
    }
}

pub fn with_date(now: i64, year: i32, month: i32, day: i32) -> Option<i64> {
    let month = month.clamp(1, 12);
    let next = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let days = days_from_civil(next.0.into(), next.1.into(), 1)
        - days_from_civil(year.into(), month.into(), 1);
    from_local(Local {
        year,
        month,
        day: day.clamp(1, days as i32),
        ..local(now)
    })
}

pub fn with_time(now: i64, hour: i32, minute: i32, second: i32) -> Option<i64> {
    from_local(Local {
        hour: hour.clamp(0, 23),
        minute: minute.clamp(0, 59),
        second: second.clamp(0, 59),
        ..local(now)
    })
}

pub async fn step(step: Step) {
    if set(step.epoch).await {
        println!(
            "[clock] system clock stepped by {:.1}s from GPS",
            step.drift_s
        );
    } else {
        eprintln!("[clock] setting the system clock from GPS failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::config_file::tests::TempDir;
    use crate::gnss::info::FixQuality;

    #[test]
    fn a_pick_back_to_now_is_no_change() {
        let now = 1_780_000_000;
        let at = local(now);
        let mut held = Held::default();
        held.pick(
            now,
            Pick::Date {
                year: at.year,
                month: at.month,
                day: at.day,
            },
        );
        assert!(!held.any());
        held.pick(
            now,
            Pick::Date {
                year: 2030,
                month: 6,
                day: 1,
            },
        );
        held.pick(
            now,
            Pick::Time {
                hour: 7,
                minute: 45,
                second: 30,
            },
        );
        assert!(held.any());
        held.pick(
            now,
            Pick::Date {
                year: at.year,
                month: at.month,
                day: at.day,
            },
        );
        assert!(held.any());
        let set = local(held.take(now).unwrap());
        assert_eq!(
            (set.year, set.month, set.day, set.hour, set.minute),
            (at.year, at.month, at.day, 7, 45)
        );
        assert!(!held.any());
    }

    #[test]
    fn a_date_keeps_the_time_and_stays_in_its_month() {
        let now = 1_764_838_800;
        let was = local(now);
        let at = local(with_date(now, 2027, 2, 31).unwrap());
        assert_eq!((at.year, at.month, at.day), (2027, 2, 28));
        assert_eq!((at.hour, at.minute), (was.hour, was.minute));
        let at = local(with_time(now, 7, 45, 30).unwrap());
        assert_eq!((at.hour, at.minute, at.second), (7, 45, 30));
        assert_eq!((at.year, at.month, at.day), (was.year, was.month, was.day));
    }

    const NOW: i64 = 1_800_000_000_000;

    fn good_fix() -> GnssInfo {
        GnssInfo {
            connected: true,
            fix_mode: FixMode::ThreeD,
            fix_quality: FixQuality::Gps,
            satellites_used: 8.0,
            hdop: Some(0.9),
            receiver_time: Some(NOW as f64),
            ..Default::default()
        }
    }

    fn at(receiver_time: i64) -> GnssInfo {
        GnssInfo {
            receiver_time: Some(receiver_time as f64),
            ..good_fix()
        }
    }

    fn no_lock(receiver_time: i64) -> GnssInfo {
        GnssInfo {
            fix_mode: FixMode::None,
            satellites_used: 0.0,
            ..at(receiver_time)
        }
    }

    #[test]
    fn only_a_3d_lock_on_enough_satellites_is_trusted() {
        assert!(trustworthy(&good_fix()));
        assert!(trustworthy(&GnssInfo {
            hdop: None,
            ..good_fix()
        }));
        assert!(!trustworthy(&GnssInfo {
            receiver_time: None,
            ..good_fix()
        }));
        assert!(!trustworthy(&GnssInfo {
            fix_mode: FixMode::TwoD,
            ..good_fix()
        }));
        assert!(!trustworthy(&GnssInfo {
            satellites_used: 3.0,
            ..good_fix()
        }));
        assert!(!trustworthy(&GnssInfo {
            hdop: Some(9.0),
            ..good_fix()
        }));
    }

    #[test]
    fn the_claim_follows_the_lock() {
        let dir = TempDir::new();
        let file = dir.0.join("claim");
        let mut clock = Clock::new(&file);
        clock.update(&good_fix(), NOW);
        assert_eq!(fs::read_to_string(&file).unwrap(), format!("{NOW}\n"));
        clock.update(&good_fix(), NOW + 1000);
        assert_eq!(fs::read_to_string(&file).unwrap(), format!("{NOW}\n"));
        clock.update(&good_fix(), NOW + 31_000);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            format!("{}\n", NOW + 31_000)
        );

        clock.update(
            &GnssInfo {
                fix_mode: FixMode::None,
                ..good_fix()
            },
            NOW + 32_000,
        );
        assert!(!file.exists());
        clock.update(&good_fix(), NOW + 33_000);
        assert!(file.exists());
        clock.update(
            &GnssInfo {
                receiver_time: None,
                ..good_fix()
            },
            NOW + 34_000,
        );
        assert!(!file.exists());

        let mut never = Clock::new(dir.0.join("never"));
        never.release();
        never.update(&no_lock(NOW + 3_600_000), NOW);
        assert!(!dir.0.join("never").exists());

        let mut stuck = Clock::new(dir.0.join("missing/claim"));
        stuck.update(&good_fix(), NOW);
        stuck.release();
    }

    #[test]
    fn the_clock_is_stepped_on_real_drift_and_not_too_often() {
        let dir = TempDir::new();
        let mut clock = Clock::new(dir.0.join("claim"));
        assert_eq!(clock.update(&at(NOW + 1500), NOW), None);
        assert_eq!(
            clock.update(&at(NOW + 60_000), NOW),
            Some(Step {
                epoch: (NOW + 60_000) / 1000,
                drift_s: 60.0
            })
        );
        assert_eq!(clock.update(&at(NOW + 65_000), NOW + 5000), None);
        assert!(clock.update(&at(NOW + 121_000), NOW + 61_000).is_some());
    }

    #[test]
    fn a_plainly_wrong_clock_is_set_without_a_lock() {
        let dir = TempDir::new();
        let mut clock = Clock::new(dir.0.join("claim"));
        assert_eq!(
            clock.update(&no_lock(NOW + 3_600_000), NOW),
            Some(Step {
                epoch: (NOW + 3_600_000) / 1000,
                drift_s: 3600.0
            })
        );
        let mut clock = Clock::new(dir.0.join("claim"));
        assert_eq!(clock.update(&no_lock(NOW + 10_000), NOW), None);
        assert_eq!(clock.update(&at(NOW + 500), NOW + 499), None);
        assert_eq!(
            clock.update(&at(NOW + 1_500_500), NOW).map(|s| s.epoch),
            Some(1_800_001_501)
        );
    }
}
