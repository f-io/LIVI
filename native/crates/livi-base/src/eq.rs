// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::f64::consts::PI;

pub const CHANNELS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BandKind {
    Bell,
    LowShelf,
    HighShelf,
    Notch,
    FirstOrderLowShelf,
    FirstOrderHighShelf,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub on: bool,
    pub kind: BandKind,
    pub freq: f64,
    pub q: f64,
    pub gain_db: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Butterworth,
    LinkwitzRiley,
    Bessel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pass {
    pub on: bool,
    pub freq: f64,
    pub shape: Shape,
    pub slope_db: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub gain_db: f64,
    pub bands: Vec<Band>,
    pub high_pass: Pass,
    pub low_pass: Pass,
    pub delay_ms: [f64; CHANNELS],
}

const MAX_ORDER: u32 = 8;
const MAX_DELAY_MS: f64 = 50.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
}

impl Biquad {
    fn normalized(b: [f64; 3], a: [f64; 3]) -> Self {
        Self {
            b: [b[0] / a[0], b[1] / a[0], b[2] / a[0]],
            a: [a[1] / a[0], a[2] / a[0]],
        }
    }

    fn magnitude(&self, w: f64) -> f64 {
        let (c1, s1) = (w.cos(), -w.sin());
        let (c2, s2) = ((2.0 * w).cos(), -(2.0 * w).sin());
        let nr = self.b[0] + self.b[1] * c1 + self.b[2] * c2;
        let ni = self.b[1] * s1 + self.b[2] * s2;
        let dr = 1.0 + self.a[0] * c1 + self.a[1] * c2;
        let di = self.a[0] * s1 + self.a[1] * s2;
        ((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt()
    }
}

fn clamp_freq(freq: f64, rate: f64) -> f64 {
    freq.clamp(1.0, rate * 0.49)
}

fn band(b: &Band, rate: f64) -> Biquad {
    let w0 = 2.0 * PI * clamp_freq(b.freq, rate) / rate;
    let (cos, sin) = (w0.cos(), w0.sin());
    let alpha = sin / (2.0 * b.q.max(0.05));
    let a = 10f64.powf(b.gain_db / 40.0);
    match b.kind {
        BandKind::Bell => Biquad::normalized(
            [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
            [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
        ),
        BandKind::Notch => Biquad::normalized(
            [1.0, -2.0 * cos, 1.0],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        ),
        BandKind::LowShelf => {
            let k = 2.0 * a.sqrt() * alpha;
            Biquad::normalized(
                [
                    a * ((a + 1.0) - (a - 1.0) * cos + k),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - k),
                ],
                [
                    (a + 1.0) + (a - 1.0) * cos + k,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - k,
                ],
            )
        }
        BandKind::HighShelf => {
            let k = 2.0 * a.sqrt() * alpha;
            Biquad::normalized(
                [
                    a * ((a + 1.0) + (a - 1.0) * cos + k),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                    a * ((a + 1.0) + (a - 1.0) * cos - k),
                ],
                [
                    (a + 1.0) - (a - 1.0) * cos + k,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - k,
                ],
            )
        }
        BandKind::FirstOrderLowShelf => {
            let k = (w0 / 2.0).tan();
            Biquad::normalized(
                [1.0 + a * k, a * k - 1.0, 0.0],
                [1.0 + k / a, k / a - 1.0, 0.0],
            )
        }
        BandKind::FirstOrderHighShelf => {
            let k = (w0 / 2.0).tan();
            Biquad::normalized([a + k, k - a, 0.0], [1.0 / a + k, k - 1.0 / a, 0.0])
        }
    }
}

fn second_order(high: bool, freq: f64, q: f64, rate: f64) -> Biquad {
    let w0 = 2.0 * PI * clamp_freq(freq, rate) / rate;
    let (cos, sin) = (w0.cos(), w0.sin());
    let alpha = sin / (2.0 * q);
    let a = [1.0 + alpha, -2.0 * cos, 1.0 - alpha];
    if high {
        Biquad::normalized([(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0], a)
    } else {
        Biquad::normalized([(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0], a)
    }
}

fn first_order(high: bool, freq: f64, rate: f64) -> Biquad {
    let k = (PI * clamp_freq(freq, rate) / rate).tan();
    let a = [1.0, (k - 1.0) / (k + 1.0), 0.0];
    if high {
        let b0 = 1.0 / (1.0 + k);
        Biquad::normalized([b0, -b0, 0.0], a)
    } else {
        let b0 = k / (1.0 + k);
        Biquad::normalized([b0, b0, 0.0], a)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Section {
    scale: f64,
    q: Option<f64>,
}

fn butterworth(order: u32) -> Vec<Section> {
    let n = f64::from(order);
    let mut sections: Vec<Section> = (1..=order / 2)
        .map(|k| Section {
            scale: 1.0,
            q: Some(1.0 / (2.0 * ((2.0 * f64::from(k) - 1.0) * PI / (2.0 * n)).sin())),
        })
        .collect();
    if order % 2 == 1 {
        sections.push(Section {
            scale: 1.0,
            q: None,
        });
    }
    sections
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Complex {
    re: f64,
    im: f64,
}

impl Complex {
    fn mul(self, o: Self) -> Self {
        Self {
            re: self.re * o.re - self.im * o.im,
            im: self.re * o.im + self.im * o.re,
        }
    }

    fn sub(self, o: Self) -> Self {
        Self {
            re: self.re - o.re,
            im: self.im - o.im,
        }
    }

    fn div(self, o: Self) -> Self {
        let d = o.re * o.re + o.im * o.im;
        Self {
            re: (self.re * o.re + self.im * o.im) / d,
            im: (self.im * o.re - self.re * o.im) / d,
        }
    }

    fn abs(self) -> f64 {
        self.re.hypot(self.im)
    }
}

fn bessel_coefficients(order: u32) -> Vec<f64> {
    let fact = |n: u32| (1..=n).map(f64::from).product::<f64>();
    (0..=order)
        .map(|k| fact(2 * order - k) / (2f64.powi((order - k) as i32) * fact(k) * fact(order - k)))
        .collect()
}

fn eval(coefficients: &[f64], s: Complex) -> Complex {
    coefficients
        .iter()
        .rev()
        .fold(Complex { re: 0.0, im: 0.0 }, |acc, &c| {
            let m = acc.mul(s);
            Complex {
                re: m.re + c,
                im: m.im,
            }
        })
}

fn bessel_poles(order: u32) -> Vec<Complex> {
    let coefficients = bessel_coefficients(order);
    let lead = coefficients[order as usize];
    let monic: Vec<f64> = coefficients.iter().map(|c| c / lead).collect();
    let mut roots: Vec<Complex> = (0..order)
        .map(|k| {
            let angle = f64::from(k) * 2.0 * PI / f64::from(order) + 0.4;
            Complex {
                re: 2.0 * angle.cos(),
                im: 2.0 * angle.sin(),
            }
        })
        .collect();
    for _ in 0..500 {
        let previous = roots.clone();
        for (i, root) in roots.iter_mut().enumerate() {
            let mut denominator = Complex { re: 1.0, im: 0.0 };
            for (j, other) in previous.iter().enumerate() {
                if i != j {
                    denominator = denominator.mul(root.sub(*other));
                }
            }
            *root = root.sub(eval(&monic, *root).div(denominator));
        }
    }
    let gain = |w: f64| {
        eval(&coefficients, Complex { re: 0.0, im: 0.0 }).abs()
            / eval(&coefficients, Complex { re: 0.0, im: w }).abs()
    };
    let (mut lo, mut hi) = (0.0, 100.0);
    for _ in 0..200 {
        let mid = (lo + hi) / 2.0;
        if gain(mid) > std::f64::consts::FRAC_1_SQRT_2 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    roots
        .into_iter()
        .map(|p| Complex {
            re: p.re / lo,
            im: p.im / lo,
        })
        .collect()
}

fn bessel(order: u32) -> Vec<Section> {
    let mut sections: Vec<Section> = bessel_poles(order)
        .into_iter()
        .filter(|p| p.im >= -1e-9)
        .map(|p| {
            if p.im.abs() < 1e-9 {
                Section {
                    scale: -p.re,
                    q: None,
                }
            } else {
                Section {
                    scale: p.abs(),
                    q: Some(p.abs() / (-2.0 * p.re)),
                }
            }
        })
        .collect();
    sections.sort_by(|a, b| a.q.unwrap_or(0.0).total_cmp(&b.q.unwrap_or(0.0)));
    sections
}

fn pass(p: &Pass, high: bool, rate: f64) -> Vec<Biquad> {
    if !p.on {
        return Vec::new();
    }
    let order = (p.slope_db / 6).clamp(1, MAX_ORDER);
    let sections = match p.shape {
        Shape::Butterworth => butterworth(order),
        Shape::Bessel => bessel(order),
        Shape::LinkwitzRiley => {
            let half = butterworth(order.div_ceil(2));
            half.iter().chain(half.iter()).copied().collect()
        }
    };
    sections
        .into_iter()
        .map(|s| {
            let freq = if high {
                p.freq / s.scale
            } else {
                p.freq * s.scale
            };
            match s.q {
                Some(q) => second_order(high, freq, q, rate),
                None => first_order(high, freq, rate),
            }
        })
        .collect()
}

fn design(profile: &Profile, rate: f64) -> Vec<Biquad> {
    let mut chain = pass(&profile.high_pass, true, rate);
    chain.extend(pass(&profile.low_pass, false, rate));
    chain.extend(profile.bands.iter().filter(|b| b.on).map(|b| band(b, rate)));
    chain
}

pub fn response(profile: &Profile, rate: f64, freqs: &[f64]) -> Vec<f64> {
    let chain = design(profile, rate);
    freqs
        .iter()
        .map(|&f| {
            let w = 2.0 * PI * clamp_freq(f, rate) / rate;
            profile.gain_db
                + chain
                    .iter()
                    .map(|q| 20.0 * q.magnitude(w).max(1e-12).log10())
                    .sum::<f64>()
        })
        .collect()
}

pub fn log_freqs(from: f64, to: f64, points: usize) -> Vec<f64> {
    let (lo, hi) = (from.ln(), to.ln());
    let last = points.saturating_sub(1).max(1) as f64;
    (0..points)
        .map(|i| (lo + (hi - lo) * i as f64 / last).exp())
        .collect()
}

pub struct Filter {
    chain: Vec<Biquad>,
    state: Vec<[[f64; 2]; CHANNELS]>,
    gain: f32,
    delays: [Vec<f32>; CHANNELS],
    cursor: [usize; CHANNELS],
}

impl Filter {
    pub fn new(profile: &Profile, rate: f64) -> Self {
        let chain = design(profile, rate);
        let delays = profile
            .delay_ms
            .map(|ms| vec![0.0; (ms.clamp(0.0, MAX_DELAY_MS) * rate / 1000.0).round() as usize]);
        Self {
            state: vec![[[0.0; 2]; CHANNELS]; chain.len()],
            chain,
            gain: 10f64.powf(profile.gain_db / 20.0) as f32,
            delays,
            cursor: [0; CHANNELS],
        }
    }

    fn step(&mut self, ch: usize, sample: f32) -> f32 {
        let mut x = f64::from(sample * self.gain);
        for (q, state) in self.chain.iter().zip(self.state.iter_mut()) {
            let s = &mut state[ch];
            let y = q.b[0] * x + s[0];
            s[0] = q.b[1] * x - q.a[0] * y + s[1];
            s[1] = q.b[2] * x - q.a[1] * y;
            x = y;
        }
        let mut y = x as f32;
        let line = &mut self.delays[ch];
        if !line.is_empty() {
            let at = self.cursor[ch];
            std::mem::swap(&mut line[at], &mut y);
            self.cursor[ch] = (at + 1) % line.len();
        }
        y
    }

    pub fn process(&mut self, interleaved: &mut [f32]) {
        for frame in interleaved.as_chunks_mut::<CHANNELS>().0 {
            for (ch, sample) in frame.iter_mut().enumerate() {
                *sample = self.step(ch, *sample);
            }
        }
    }

    pub fn process_s16le(&mut self, bytes: &mut [u8]) {
        for frame in bytes.as_chunks_mut::<{ 2 * CHANNELS }>().0 {
            for (ch, sample) in frame.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let x = f32::from(i16::from_le_bytes(*sample)) / 32_768.0;
                let y = (self.step(ch, x) * 32_768.0)
                    .round()
                    .clamp(-32_768.0, 32_767.0) as i16;
                *sample = y.to_le_bytes();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn off() -> Pass {
        Pass {
            on: false,
            freq: 1000.0,
            shape: Shape::Butterworth,
            slope_db: 12,
        }
    }

    fn flat() -> Profile {
        Profile {
            gain_db: 0.0,
            bands: Vec::new(),
            high_pass: off(),
            low_pass: off(),
            delay_ms: [0.0; CHANNELS],
        }
    }

    fn at(profile: &Profile, freq: f64) -> f64 {
        response(profile, RATE, &[freq])[0]
    }

    #[test]
    fn a_bell_reaches_its_gain_at_its_frequency() {
        let mut p = flat();
        p.bands.push(Band {
            on: true,
            kind: BandKind::Bell,
            freq: 231.0,
            q: 1.44,
            gain_db: 4.5,
        });
        assert!((at(&p, 231.0) - 4.5).abs() < 0.01);
        assert!(at(&p, 20_000.0).abs() < 0.05);
        p.bands[0].on = false;
        assert!(at(&p, 231.0).abs() < 1e-9);
    }

    #[test]
    fn shelves_settle_at_their_gain() {
        let mut p = flat();
        p.bands.push(Band {
            on: true,
            kind: BandKind::LowShelf,
            freq: 100.0,
            q: 0.707,
            gain_db: 6.0,
        });
        assert!((at(&p, 10.0) - 6.0).abs() < 0.05);
        assert!(at(&p, 10_000.0).abs() < 0.05);
        p.bands[0].kind = BandKind::HighShelf;
        assert!((at(&p, 20_000.0) - 6.0).abs() < 0.1);
        assert!(at(&p, 10.0).abs() < 0.05);
    }

    #[test]
    fn first_order_shelves_reach_half_gain_at_their_frequency() {
        let mut p = flat();
        p.bands.push(Band {
            on: true,
            kind: BandKind::FirstOrderLowShelf,
            freq: 100.0,
            q: 0.707,
            gain_db: 6.0,
        });
        assert!((at(&p, 100.0) - 3.0).abs() < 0.05);
        assert!((at(&p, 5.0) - 6.0).abs() < 0.1);
        assert!(at(&p, 20_000.0).abs() < 0.1);
        let steep = at(&p, 50.0) - at(&p, 200.0);
        p.bands[0].kind = BandKind::LowShelf;
        assert!(at(&p, 50.0) - at(&p, 200.0) > steep);
        p.bands[0].kind = BandKind::FirstOrderHighShelf;
        p.bands[0].freq = 2_000.0;
        assert!((at(&p, 2_000.0) - 3.0).abs() < 0.05);
        assert!((at(&p, 22_000.0) - 6.0).abs() < 0.5);
        assert!(at(&p, 20.0).abs() < 0.1);
    }

    #[test]
    fn each_pass_shape_meets_its_corner() {
        for (shape, slope, corner) in [
            (Shape::Butterworth, 12, -3.01),
            (Shape::Butterworth, 18, -3.01),
            (Shape::Butterworth, 48, -3.01),
            (Shape::LinkwitzRiley, 12, -6.02),
            (Shape::LinkwitzRiley, 18, -6.02),
            (Shape::LinkwitzRiley, 24, -6.02),
            (Shape::LinkwitzRiley, 48, -6.02),
            (Shape::Bessel, 12, -3.01),
            (Shape::Bessel, 24, -3.01),
            (Shape::Bessel, 48, -3.01),
        ] {
            let mut p = flat();
            p.high_pass = Pass {
                on: true,
                freq: 80.0,
                shape,
                slope_db: slope,
            };
            assert!(
                (at(&p, 80.0) - corner).abs() < 0.1,
                "{shape:?} {slope} high pass at 80 Hz: {}",
                at(&p, 80.0)
            );
            assert!(at(&p, 5_000.0).abs() < 0.1, "{shape:?} {slope} passes");
            p.high_pass.on = false;
            p.low_pass = Pass {
                on: true,
                freq: 2_000.0,
                shape,
                slope_db: slope,
            };
            assert!(
                (at(&p, 2_000.0) - corner).abs() < 0.1,
                "{shape:?} {slope} low pass at 2 kHz: {}",
                at(&p, 2_000.0)
            );
        }
    }

    #[test]
    fn a_steeper_high_pass_cuts_deeper_an_octave_down() {
        let below = |slope| {
            let mut p = flat();
            p.high_pass = Pass {
                on: true,
                freq: 80.0,
                shape: Shape::Butterworth,
                slope_db: slope,
            };
            at(&p, 20.0)
        };
        assert!((below(12) - -24.1).abs() < 0.5);
        assert!((below(24) - -48.2).abs() < 0.5);
    }

    #[test]
    fn an_odd_linkwitz_riley_slope_rounds_up() {
        let cut = |slope| {
            let mut p = flat();
            p.low_pass = Pass {
                on: true,
                freq: 2_000.0,
                shape: Shape::LinkwitzRiley,
                slope_db: slope,
            };
            at(&p, 8_000.0)
        };
        assert_eq!(cut(18), cut(24));
        assert_eq!(cut(6), cut(12));
    }

    #[test]
    fn the_curve_matches_what_the_filter_does() {
        let mut p = flat();
        p.gain_db = -3.0;
        p.bands.push(Band {
            on: true,
            kind: BandKind::Bell,
            freq: 1_000.0,
            q: 2.0,
            gain_db: 6.0,
        });
        let mut filter = Filter::new(&p, RATE);
        let mut buf: Vec<f32> = (0..48_000)
            .flat_map(|n| {
                let s = (2.0 * PI * 1_000.0 * n as f64 / RATE).sin() as f32 * 0.25;
                [s, s]
            })
            .collect();
        filter.process(&mut buf);
        let peak = buf[48_000..].iter().fold(0f32, |m, s| m.max(s.abs()));
        let measured = 20.0 * (f64::from(peak) / 0.25).log10();
        assert!((measured - at(&p, 1_000.0)).abs() < 0.05);
    }

    #[test]
    fn each_channel_gets_its_own_delay() {
        let mut p = flat();
        p.delay_ms = [1.0, 0.0];
        let mut filter = Filter::new(&p, RATE);
        let mut buf = vec![0f32; 200 * CHANNELS];
        buf[0] = 1.0;
        buf[1] = 1.0;
        filter.process(&mut buf);
        assert_eq!(buf[1], 1.0);
        assert_eq!(buf[48 * CHANNELS], 1.0);
        assert_eq!(buf[0], 0.0);
    }

    #[test]
    fn the_frequencies_spread_evenly_on_a_log_scale() {
        let f = log_freqs(20.0, 20_000.0, 4);
        assert!((f[0] - 20.0).abs() < 1e-9);
        assert!((f[1] - 200.0).abs() < 1e-6);
        assert!((f[3] - 20_000.0).abs() < 1e-6);
    }
}
