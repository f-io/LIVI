// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub use livi_base::eq::{Band, BandKind, CHANNELS, Pass, Profile, Shape};

const BAND_KINDS: [BandKind; 6] = [
    BandKind::Bell,
    BandKind::LowShelf,
    BandKind::HighShelf,
    BandKind::Notch,
    BandKind::FirstOrderLowShelf,
    BandKind::FirstOrderHighShelf,
];
const SHAPES: [Shape; 3] = [Shape::Butterworth, Shape::LinkwitzRiley, Shape::Bessel];

fn put(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&(v as f32).to_le_bytes());
}

fn put_pass(out: &mut Vec<u8>, p: &Pass) {
    out.push(u8::from(p.on));
    out.push(SHAPES.iter().position(|s| *s == p.shape).unwrap_or(0) as u8);
    out.push(p.slope_db.min(u32::from(u8::MAX)) as u8);
    put(out, p.freq);
}

pub fn encode(profile: Option<&Profile>) -> Vec<u8> {
    let Some(p) = profile else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(32 + p.bands.len() * 14);
    put(&mut out, p.gain_db);
    for d in p.delay_ms {
        put(&mut out, d);
    }
    put_pass(&mut out, &p.high_pass);
    put_pass(&mut out, &p.low_pass);
    let bands = &p.bands[..p.bands.len().min(usize::from(u8::MAX))];
    out.push(bands.len() as u8);
    for b in bands {
        out.push(u8::from(b.on));
        out.push(BAND_KINDS.iter().position(|k| *k == b.kind).unwrap_or(0) as u8);
        put(&mut out, b.freq);
        put(&mut out, b.q);
        put(&mut out, b.gain_db);
    }
    out
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*b)
    }

    fn num(&mut self) -> Option<f64> {
        let (b, rest) = self.0.split_first_chunk::<4>()?;
        self.0 = rest;
        Some(f64::from(f32::from_le_bytes(*b)))
    }

    fn pass(&mut self) -> Option<Pass> {
        Some(Pass {
            on: self.byte()? != 0,
            shape: *SHAPES.get(usize::from(self.byte()?))?,
            slope_db: u32::from(self.byte()?),
            freq: self.num()?,
        })
    }
}

pub fn parse(rest: &[u8]) -> Option<Option<Profile>> {
    if rest.is_empty() {
        return Some(None);
    }
    let mut r = Reader(rest);
    let gain_db = r.num()?;
    let delay_ms = [r.num()?, r.num()?];
    let high_pass = r.pass()?;
    let low_pass = r.pass()?;
    let count = r.byte()?;
    let bands = (0..count)
        .map(|_| {
            Some(Band {
                on: r.byte()? != 0,
                kind: *BAND_KINDS.get(usize::from(r.byte()?))?,
                freq: r.num()?,
                q: r.num()?,
                gain_db: r.num()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Some(Profile {
        gain_db,
        bands,
        high_pass,
        low_pass,
        delay_ms,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_survives_the_wire() {
        let profile = Profile {
            gain_db: -3.0,
            bands: vec![Band {
                on: true,
                kind: BandKind::HighShelf,
                freq: 5616.0,
                q: 2.0,
                gain_db: -3.5,
            }],
            high_pass: Pass {
                on: true,
                freq: 40.0,
                shape: Shape::LinkwitzRiley,
                slope_db: 24,
            },
            low_pass: Pass {
                on: false,
                freq: 20_000.0,
                shape: Shape::Bessel,
                slope_db: 12,
            },
            delay_ms: [1.5, 0.0],
        };
        assert_eq!(parse(&encode(Some(&profile))), Some(Some(profile)));
        assert_eq!(parse(&encode(None)), Some(None));
        assert_eq!(parse(&[1, 2, 3]), None);
    }
}
