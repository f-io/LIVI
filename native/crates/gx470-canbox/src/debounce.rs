// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::time::{Duration, Instant};

/// Default overpass/tunnel debounce window for `0x14` headlight illumination events.
pub const DEFAULT_OVERPASS_DEBOUNCE: Duration = Duration::from_millis(2500);

/// Filters transient `ILL+` / `0x14` headlight state blips before flipping day/night themes.
#[derive(Debug, Clone)]
pub struct HeadlightDebouncer {
    settled: bool,
    pending: Option<(bool, Instant)>,
    debounce: Duration,
}

impl HeadlightDebouncer {
    pub fn new(initial: bool, debounce: Duration) -> Self {
        Self {
            settled: initial,
            pending: None,
            debounce,
        }
    }

    pub fn settled(&self) -> bool {
        self.settled
    }

    /// Feeds a raw headlight observation at `now`; returns `Some(new_state)` once settled.
    pub fn feed(&mut self, raw_on: bool, now: Instant) -> Option<bool> {
        if raw_on == self.settled {
            self.pending = None;
            return None;
        }
        match self.pending {
            Some((pending_on, since)) if pending_on == raw_on => {
                if now.saturating_duration_since(since) >= self.debounce {
                    self.settled = raw_on;
                    self.pending = None;
                    Some(raw_on)
                } else {
                    None
                }
            }
            _ => {
                if self.debounce.is_zero() {
                    self.settled = raw_on;
                    self.pending = None;
                    Some(raw_on)
                } else {
                    self.pending = Some((raw_on, now));
                    None
                }
            }
        }
    }

    /// Checks whether a previously pending transition has now elapsed its debounce window.
    pub fn poll(&mut self, now: Instant) -> Option<bool> {
        let (pending_on, since) = self.pending?;
        if now.saturating_duration_since(since) >= self.debounce {
            self.settled = pending_on;
            self.pending = None;
            Some(pending_on)
        } else {
            None
        }
    }

    /// Returns the instant at which the pending transition will settle, if any.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending.map(|(_, since)| since + self.debounce)
    }
}
