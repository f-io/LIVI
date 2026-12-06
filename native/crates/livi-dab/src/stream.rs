// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use crate::dabplus::fire_code_ok;

const HEADER: usize = 11;

pub struct Framer {
    len: usize,
    buf: Vec<u8>,
    synced: bool,
}

impl Framer {
    pub fn new(len: usize) -> Self {
        Self {
            len: len.max(HEADER),
            buf: Vec::new(),
            synced: false,
        }
    }

    pub fn resync(&mut self) {
        self.buf.clear();
        self.synced = false;
    }

    pub fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(data);
        let mut pos = 0;
        if !self.synced {
            while pos + HEADER <= self.buf.len() && !fire_code_ok(&self.buf[pos..pos + HEADER]) {
                pos += 1;
            }
            if pos + HEADER > self.buf.len() {
                self.buf.drain(..pos);
                return Vec::new();
            }
            self.synced = true;
        }
        let mut frames = Vec::new();
        while self.buf.len() - pos >= self.len {
            frames.push(self.buf[pos..pos + self.len].to_vec());
            pos += self.len;
        }
        self.buf.drain(..pos);
        frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> Vec<u8> {
        let body = [0x5a, 1, 2, 3, 4, 5, 6, 7, 8];
        (0..=u16::MAX)
            .map(|c| [c.to_be_bytes().as_slice(), &body].concat())
            .find(|h| fire_code_ok(h))
            .unwrap()
    }

    #[test]
    fn frames_start_at_the_fire_code_in_an_unaligned_stream() {
        let len = 24;
        let mut frame = header();
        frame.resize(len, 0);
        let mut stream = vec![0u8; 7];
        for _ in 0..3 {
            stream.extend_from_slice(&frame);
        }
        let mut framer = Framer::new(len);
        let mut out = Vec::new();
        for chunk in stream.chunks(5) {
            out.extend(framer.push(chunk));
        }
        assert_eq!(out, vec![frame.clone(); 3]);
    }

    #[test]
    fn a_resync_drops_the_alignment() {
        let mut frame = header();
        frame.resize(16, 0);
        let mut framer = Framer::new(16);
        assert_eq!(framer.push(&frame).len(), 1);
        framer.resync();
        assert!(framer.push(&[0u8; 32]).is_empty());
    }
}
