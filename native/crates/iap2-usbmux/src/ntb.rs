// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub const NTH16_SIG: u32 = 0x484D_434E;
pub const NDP16_SIG: u32 = 0x304D_434E;

fn u16le(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn u32le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

pub fn parse_ntb(ntb: &[u8]) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    if ntb.len() < 12 || u32le(ntb, 0) != NTH16_SIG {
        return frames;
    }
    let mut ndp_idx = u16le(ntb, 10) as usize;
    let mut seen = Vec::new();
    while ndp_idx != 0 && ndp_idx + 12 <= ntb.len() && !seen.contains(&ndp_idx) {
        seen.push(ndp_idx);
        let nsig = u32le(ntb, ndp_idx);
        if nsig & 0x00FF_FFFF != NDP16_SIG & 0x00FF_FFFF {
            break;
        }
        let nlen = u16le(ntb, ndp_idx + 4) as usize;
        let next_ndp = u16le(ntb, ndp_idx + 6) as usize;
        let mut off = ndp_idx + 8;
        let end = (ndp_idx + nlen).min(ntb.len());
        while off + 4 <= end {
            let d_idx = u16le(ntb, off) as usize;
            let d_len = u16le(ntb, off + 2) as usize;
            if d_idx == 0 || d_len == 0 {
                break;
            }
            if d_idx + d_len <= ntb.len() {
                frames.push(ntb[d_idx..d_idx + d_len].to_vec());
            }
            off += 4;
        }
        ndp_idx = next_ndp;
    }
    frames
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NtbOut {
    pub max_size: usize,
    pub divisor: usize,
    pub remainder: usize,
    pub ndp_align: usize,
    pub max_datagrams: usize,
}

impl Default for NtbOut {
    fn default() -> Self {
        Self {
            max_size: 2048,
            divisor: 4,
            remainder: 0,
            ndp_align: 4,
            max_datagrams: 1,
        }
    }
}

impl NtbOut {
    pub fn from_parameters(p: &[u8]) -> Option<Self> {
        if p.len() < 28 {
            return None;
        }
        let max_size = u32le(p, 16) as usize;
        let divisor = usize::from(u16le(p, 20)).max(1);
        let remainder = usize::from(u16le(p, 22)) % divisor;
        let ndp_align = usize::from(u16le(p, 24)).max(4);
        let max_datagrams = match u16le(p, 26) {
            0 => usize::MAX,
            n => usize::from(n),
        };
        (max_size >= 64).then_some(Self {
            max_size: max_size.min(usize::from(u16::MAX)),
            divisor,
            remainder,
            ndp_align,
            max_datagrams,
        })
    }

    fn place(&self, at: usize) -> usize {
        at + (self.remainder + self.divisor - at % self.divisor) % self.divisor
    }
}

fn align(at: usize, to: usize) -> usize {
    at.div_ceil(to) * to
}

fn layout(frames: &[Vec<u8>], out: &NtbOut, ndp: usize) -> (Vec<usize>, usize) {
    let mut at = align(ndp + 8 + 4 * (frames.len() + 1), 4);
    let mut places = Vec::with_capacity(frames.len());
    for frame in frames {
        at = out.place(at);
        places.push(at);
        at += frame.len();
    }
    (places, at)
}

pub fn build_ntbs(frames: &[Vec<u8>], out: &NtbOut, mut seq: u16) -> Vec<Vec<u8>> {
    let ndp = align(12, out.ndp_align);
    let mut blocks = Vec::new();
    let mut start = 0;
    while start < frames.len() {
        let mut count = 1;
        while start + count < frames.len()
            && count < out.max_datagrams
            && layout(&frames[start..=start + count], out, ndp).1 < out.max_size
        {
            count += 1;
        }
        blocks.push(block(&frames[start..start + count], out, ndp, seq));
        seq = seq.wrapping_add(1);
        start += count;
    }
    blocks
}

fn block(frames: &[Vec<u8>], out: &NtbOut, ndp: usize, seq: u16) -> Vec<u8> {
    let ndp_len = 8 + 4 * (frames.len() + 1);
    let (places, len) = layout(frames, out, ndp);
    let mut ntb = vec![0u8; len];
    ntb[0..4].copy_from_slice(&NTH16_SIG.to_le_bytes());
    ntb[4..6].copy_from_slice(&12u16.to_le_bytes());
    ntb[6..8].copy_from_slice(&seq.to_le_bytes());
    ntb[8..10].copy_from_slice(&(len as u16).to_le_bytes());
    ntb[10..12].copy_from_slice(&(ndp as u16).to_le_bytes());
    ntb[ndp..ndp + 4].copy_from_slice(&NDP16_SIG.to_le_bytes());
    ntb[ndp + 4..ndp + 6].copy_from_slice(&(ndp_len as u16).to_le_bytes());
    for (i, (frame, &place)) in frames.iter().zip(&places).enumerate() {
        let entry = ndp + 8 + 4 * i;
        ntb[entry..entry + 2].copy_from_slice(&(place as u16).to_le_bytes());
        ntb[entry + 2..entry + 4].copy_from_slice(&(frame.len() as u16).to_le_bytes());
        ntb[place..place + frame.len()].copy_from_slice(frame);
    }
    if ntb.len() % 512 == 0 {
        ntb.push(0);
    }
    ntb
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_ntb(frame: &[u8], seq: u16) -> Vec<u8> {
        block(&[frame.to_vec()], &NtbOut::default(), 12, seq)
    }

    #[test]
    fn roundtrip_single_frame() {
        let frame = vec![0xAA; 64];
        let ntb = build_ntb(&frame, 7);
        assert_eq!(parse_ntb(&ntb), vec![frame]);
    }

    #[test]
    fn pads_on_packet_boundary() {
        let frame = vec![0x11; 512 - 28];
        let ntb = build_ntb(&frame, 1);
        assert_eq!(ntb.len(), 513, "must not end on a 512-byte boundary");
        assert_eq!(parse_ntb(&ntb), vec![frame]);
    }

    #[test]
    fn parses_multiple_datagrams() {
        let a = vec![1u8; 10];
        let b = vec![2u8; 20];
        let d_a = 32usize;
        let d_b = d_a + a.len();
        let blen = d_b + b.len();
        let mut ntb = Vec::new();
        ntb.extend_from_slice(&NTH16_SIG.to_le_bytes());
        ntb.extend_from_slice(&12u16.to_le_bytes());
        ntb.extend_from_slice(&0u16.to_le_bytes());
        ntb.extend_from_slice(&(blen as u16).to_le_bytes());
        ntb.extend_from_slice(&12u16.to_le_bytes());
        ntb.extend_from_slice(&NDP16_SIG.to_le_bytes());
        ntb.extend_from_slice(&20u16.to_le_bytes());
        ntb.extend_from_slice(&0u16.to_le_bytes());
        ntb.extend_from_slice(&(d_a as u16).to_le_bytes());
        ntb.extend_from_slice(&(a.len() as u16).to_le_bytes());
        ntb.extend_from_slice(&(d_b as u16).to_le_bytes());
        ntb.extend_from_slice(&(b.len() as u16).to_le_bytes());
        ntb.extend_from_slice(&0u16.to_le_bytes());
        ntb.extend_from_slice(&0u16.to_le_bytes());
        ntb.resize(d_a, 0);
        ntb.extend_from_slice(&a);
        ntb.extend_from_slice(&b);
        assert_eq!(parse_ntb(&ntb), vec![a, b]);
    }

    #[test]
    fn an_ndp_pointing_back_is_read_once() {
        let mut ntb = build_ntb(&[7u8; 4], 0);
        ntb[18..20].copy_from_slice(&12u16.to_le_bytes());
        assert_eq!(parse_ntb(&ntb), vec![vec![7u8; 4]]);
    }

    #[test]
    fn many_frames_share_a_block_within_the_limits() {
        let out = NtbOut {
            max_size: 4096,
            divisor: 4,
            remainder: 2,
            ndp_align: 4,
            max_datagrams: 3,
        };
        let frames: Vec<Vec<u8>> = (0..7u8).map(|i| vec![i; 1000 + usize::from(i)]).collect();
        let blocks = build_ntbs(&frames, &out, 5);
        assert!(blocks.iter().all(|b| b.len() <= out.max_size + 1));
        assert_eq!(
            blocks.iter().map(|b| u16le(b, 6)).collect::<Vec<_>>(),
            (5..5 + blocks.len() as u16).collect::<Vec<_>>()
        );
        let back: Vec<Vec<u8>> = blocks.iter().flat_map(|b| parse_ntb(b)).collect();
        assert_eq!(back, frames);
        for b in &blocks {
            let ndp = usize::from(u16le(b, 10));
            let mut entry = ndp + 8;
            while u16le(b, entry) != 0 {
                assert_eq!(usize::from(u16le(b, entry)) % 4, 2);
                entry += 4;
            }
            assert!((entry - ndp - 8) / 4 <= 3);
        }
    }

    #[test]
    fn an_oversized_frame_still_gets_its_own_block() {
        let out = NtbOut {
            max_size: 512,
            ..NtbOut::default()
        };
        let blocks = build_ntbs(&[vec![1u8; 1500], vec![2u8; 10]], &out, 0);
        assert_eq!(blocks.len(), 2);
    }

    #[test]
    fn parameters_are_read_from_the_device_answer() {
        let mut p = [0u8; 28];
        p[16..20].copy_from_slice(&16384u32.to_le_bytes());
        p[20..22].copy_from_slice(&4u16.to_le_bytes());
        p[22..24].copy_from_slice(&2u16.to_le_bytes());
        p[24..26].copy_from_slice(&4u16.to_le_bytes());
        let out = NtbOut::from_parameters(&p).unwrap();
        assert_eq!(
            out,
            NtbOut {
                max_size: 16384,
                divisor: 4,
                remainder: 2,
                ndp_align: 4,
                max_datagrams: usize::MAX
            }
        );
        assert_eq!(NtbOut::from_parameters(&p[..20]), None);
    }

    #[test]
    fn rejects_foreign_block() {
        assert!(parse_ntb(&[0u8; 32]).is_empty());
    }
}
