// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::state::Repeat;

fn shuffled(n: usize, first: usize) -> Vec<usize> {
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos() as u64)
        | 1;
    let mut rest: Vec<usize> = (0..n).filter(|&i| i != first).collect();
    for i in (1..rest.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        rest.swap(i, (seed % (i as u64 + 1)) as usize);
    }
    std::iter::once(first).chain(rest).collect()
}

#[derive(Debug, Default)]
pub struct Queue {
    order: Vec<usize>,
    at: usize,
    pub shuffle: bool,
    pub repeat: Repeat,
}

impl Queue {
    pub fn load(&mut self, n: usize, first: usize) {
        self.order = if self.shuffle {
            shuffled(n, first)
        } else {
            (0..n).collect()
        };
        self.at = self.order.iter().position(|&t| t == first).unwrap_or(0);
    }

    pub fn clear(&mut self) {
        self.order.clear();
        self.at = 0;
    }

    pub fn current(&self) -> Option<usize> {
        self.order.get(self.at).copied()
    }

    pub fn step(&mut self, by: isize) {
        let n = self.order.len().max(1) as isize;
        self.at = (self.at as isize + by).rem_euclid(n) as usize;
    }

    pub fn pick(&mut self, track: usize) -> bool {
        let Some(at) = self.order.iter().position(|&t| t == track) else {
            return false;
        };
        self.at = at;
        true
    }

    pub fn ended(&mut self) -> bool {
        let n = self.order.len();
        if self.repeat == Repeat::One {
            return true;
        }
        if self.at + 1 < n {
            self.at += 1;
            return true;
        }
        self.at = 0;
        if self.repeat == Repeat::All {
            if self.shuffle {
                self.order = shuffled(n, self.order[0]);
            }
            return true;
        }
        false
    }

    pub fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
        if let Some(track) = self.current() {
            self.load(self.order.len(), track);
        }
    }

    pub fn cycle_repeat(&mut self) {
        self.repeat = match self.repeat {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shuffling_keeps_the_current_track_first() {
        let order = shuffled(12, 5);
        assert_eq!(order[0], 5);
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(sorted, (0..12).collect::<Vec<_>>());
    }

    #[test]
    fn the_end_follows_repeat() {
        let mut q = Queue::default();
        q.load(2, 1);
        assert_eq!(q.current(), Some(1));
        assert!(!q.ended(), "the last track ends the queue");
        assert_eq!(q.current(), Some(0));
        q.repeat = Repeat::All;
        q.pick(1);
        assert!(q.ended());
        assert_eq!(q.current(), Some(0));
        q.repeat = Repeat::One;
        assert!(q.ended());
        assert_eq!(q.current(), Some(0));
    }

    #[test]
    fn steps_wrap_around() {
        let mut q = Queue::default();
        q.load(3, 0);
        q.step(-1);
        assert_eq!(q.current(), Some(2));
        q.step(1);
        assert_eq!(q.current(), Some(0));
    }

    #[test]
    fn shuffle_keeps_the_playing_track() {
        let mut q = Queue::default();
        q.load(10, 4);
        q.toggle_shuffle();
        assert_eq!(q.current(), Some(4));
        q.toggle_shuffle();
        assert_eq!(q.current(), Some(4));
    }
}
