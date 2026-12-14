// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::time::{Duration, Instant};

const EASE: f64 = 8.0;
const LEAD: f64 = 1.5;

pub(crate) struct Played {
    rate: f64,
    burst: f64,
    read: Option<i64>,
    line: Option<(f64, Instant)>,
}

impl Played {
    pub(crate) fn new(rate: i32, burst: i32) -> Self {
        Self {
            rate: f64::from(rate),
            burst: f64::from(burst.max(0)),
            read: None,
            line: None,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.read = None;
        self.line = None;
    }

    pub(crate) fn lasts(&self, frames: i32) -> Duration {
        Duration::from_secs_f64(f64::from(frames.max(0)) / self.rate)
    }

    pub(crate) fn rest(&self, queued: u32, cushion: u32) -> Duration {
        if self.line.is_none() {
            return Duration::ZERO;
        }
        Duration::from_secs_f64(f64::from(queued.saturating_sub(cushion)) / self.rate)
    }

    pub(crate) fn at(&mut self, read: i64, now: Instant) -> i64 {
        let before = self.read.replace(read);
        let floor = read as f64;
        let line = self
            .line
            .map(|(frames, since)| frames + (now - since).as_secs_f64() * self.rate);
        let frames = match line {
            Some(line) if before == Some(read) => line,
            Some(line) if (line - floor).abs() < self.burst => line + (floor - line) / EASE,
            None if before.is_none_or(|b| b == read) => return read,
            _ => floor,
        };
        self.line = Some((frames, now));
        frames.min(floor + self.burst * LEAD) as i64
    }
}
