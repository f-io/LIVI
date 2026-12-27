// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub const POINTS: usize = 33;
pub const WIDTH: usize = POINTS * POINTS;
pub const HEIGHT: usize = POINTS + 2;
pub const BYTES: usize = WIDTH * HEIGHT * 4 * size_of::<f32>();

pub const INPUT_POINTS: usize = 256;
pub const OUTPUT_POINTS: usize = 1024;

pub type Color = [f64; 3];

pub struct Profile {
    pub input: Vec<Color>,
    pub table: Vec<Color>,
    pub output: Vec<Color>,
}

pub fn grid() -> impl Iterator<Item = Color> {
    let at = |i: usize| i as f64 / (POINTS - 1) as f64;
    (0..POINTS).flat_map(move |g| {
        (0..POINTS).flat_map(move |b| (0..POINTS).map(move |r| [at(r), at(g), at(b)]))
    })
}

pub fn inputs() -> impl Iterator<Item = f64> {
    (0..INPUT_POINTS).map(|i| i as f64 / (INPUT_POINTS - 1) as f64)
}

pub fn outputs() -> impl Iterator<Item = f64> {
    (0..OUTPUT_POINTS).map(|i| (i as f64 / (OUTPUT_POINTS - 1) as f64).powi(2))
}

impl Profile {
    pub fn bytes(&self) -> Vec<u8> {
        let padded = |row: &[Color]| {
            let mut row = row.to_vec();
            row.resize(WIDTH, row.last().copied().unwrap_or_default());
            row
        };
        self.table
            .iter()
            .copied()
            .chain(padded(&self.input))
            .chain(padded(&self.output))
            .flat_map(|[r, g, b]| [r, g, b, 1.0])
            .flat_map(|v| (v as f32).to_ne_bytes())
            .collect()
    }
}

const CLOSE: f64 = 1e-6;
const INVISIBLE: f64 = 0.5 / 255.0;

pub type Curves = [Vec<f64>; 3];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Steps {
    pub input: bool,
    pub matrix: Option<[[f32; 4]; 3]>,
    pub output: bool,
}

fn colors(bytes: &[u8]) -> Vec<Color> {
    bytes
        .as_chunks::<16>()
        .0
        .iter()
        .map(|pixel| {
            let values = pixel.as_chunks::<4>().0;
            std::array::from_fn(|i| f64::from(f32::from_ne_bytes(values[i])))
        })
        .collect()
}

pub fn sample(curve: &[f64], v: f64) -> f64 {
    let last = curve.len() - 1;
    let at = v.clamp(0.0, 1.0) * last as f64;
    let low = at as usize;
    let (a, b) = (curve[low], curve[(low + 1).min(last)]);
    a + (b - a) * (at - low as f64)
}

pub fn curves(bytes: &[u8]) -> Option<Curves> {
    let colors = colors(bytes);
    let row = |at: usize, len: usize| &colors[at * WIDTH..][..len];
    let channel = |colors: &[Color], i: usize| colors.iter().map(|c| c[i]).collect::<Vec<_>>();
    let grays: Vec<Color> = (0..POINTS)
        .map(|i| colors[(i * POINTS + i) * POINTS + i])
        .collect();
    let mut curves = Curves::default();
    for (i, curve) in curves.iter_mut().enumerate() {
        let gray = channel(&grays, i);
        let output = channel(row(POINTS + 1, OUTPUT_POINTS), i);
        let shown = |v: f64| sample(&output, v.clamp(0.0, 1.0).sqrt());
        if !grid()
            .zip(&colors)
            .all(|(at, c)| (shown(c[i]) - shown(sample(&gray, at[i]))).abs() < INVISIBLE)
        {
            return None;
        }
        *curve = row(POINTS, INPUT_POINTS)
            .iter()
            .map(|c| shown(sample(&gray, c[i])))
            .collect();
    }
    Some(curves)
}

pub fn steps(bytes: &[u8]) -> Steps {
    let colors = colors(bytes);
    let close = |a: Color, b: Color| (0..3).all(|i| (a[i] - b[i]).abs() < CLOSE);
    let changes = |row: usize, plain: &mut dyn Iterator<Item = f64>| {
        colors[row * WIDTH..]
            .iter()
            .zip(plain)
            .any(|(&c, v)| !close(c, [v; 3]))
    };
    let last = POINTS - 1;
    let black = colors[0];
    let corners = [colors[last], colors[last * WIDTH], colors[last * POINTS]];
    let rows: [[f64; 4]; 3] = std::array::from_fn(|i| {
        let [r, g, b] = corners.map(|c| c[i] - black[i]);
        [r, g, b, black[i]]
    });
    let straight = grid().zip(&colors).all(|(at, &c)| {
        close(
            c,
            rows.map(|r| r[0] * at[0] + r[1] * at[1] + r[2] * at[2] + r[3]),
        )
    });
    Steps {
        input: changes(POINTS, &mut inputs()),
        matrix: straight.then(|| rows.map(|row| row.map(|v| v as f32))),
        output: changes(POINTS + 1, &mut outputs()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_fills_its_texture() {
        let same = |v: f64| [v; 3];
        let profile = Profile {
            input: inputs().map(same).collect(),
            table: grid().collect(),
            output: outputs().map(same).collect(),
        };
        assert_eq!(profile.table[1], [1.0 / 32.0, 0.0, 0.0]);
        assert_eq!(profile.table[POINTS], [0.0, 0.0, 1.0 / 32.0]);
        assert_eq!(profile.table[WIDTH], [0.0, 1.0 / 32.0, 0.0]);
        assert_eq!(profile.bytes().len(), BYTES);
    }

    #[test]
    fn a_profile_that_mixes_no_channels_is_three_curves() {
        let mut profile = Profile {
            input: inputs().map(|v| [v * v; 3]).collect(),
            table: grid().map(|[r, g, b]| [r, g, 0.25 * b]).collect(),
            output: outputs().map(|v| [v.sqrt(); 3]).collect(),
        };
        let [r, _, b] = curves(&profile.bytes()).unwrap();
        for i in [0, 40, 128, 255] {
            let v = i as f64 / 255.0;
            assert!((r[i] - v).abs() < 0.004, "{i}: {}", r[i]);
            assert!((b[i] - v / 2.0).abs() < 0.004, "{i}: {}", b[i]);
        }
        profile.table[POINTS - 1][1] = 0.1;
        assert!(curves(&profile.bytes()).is_none());
    }

    #[test]
    fn only_the_steps_that_change_a_color_are_taken() {
        let same = |v: f64| [v; 3];
        let mut profile = Profile {
            input: inputs().map(|v| same(v * v)).collect(),
            table: grid()
                .map(|[r, g, b]| [0.5 * r + 0.25 * b + 0.125, g, b])
                .collect(),
            output: outputs().map(same).collect(),
        };
        assert_eq!(
            steps(&profile.bytes()),
            Steps {
                input: true,
                matrix: Some([
                    [0.5, 0.0, 0.25, 0.125],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                ]),
                output: false,
            }
        );
        profile.input = inputs().map(same).collect();
        profile.table[5000][1] += 0.01;
        profile.output[500][2] = 1.0;
        assert_eq!(
            steps(&profile.bytes()),
            Steps {
                input: false,
                matrix: None,
                output: true,
            }
        );
    }
}
