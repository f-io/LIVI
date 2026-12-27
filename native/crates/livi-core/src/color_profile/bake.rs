// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use lcms2::{
    CIEXYZ, ColorSpaceSignature, Flags, Intent, PixelFormat, Profile, ProfileClassSignature, Tag,
    TagSignature, ToneCurve, Transform,
};
use livi_output_proto::profile::{self, Color, grid, inputs, outputs};

const D50: Color = [0.9642, 1.0, 0.8249];
const REVERSED_POINTS: usize = 4096;

type Matrix = [Color; 3];

pub fn baked(icc: &[u8]) -> Result<profile::Profile, String> {
    let bad = |e: lcms2::Error| format!("not a usable color profile: {e}");
    let display = Profile::new_icc(icc).map_err(bad)?;
    if display.color_space() != ColorSpaceSignature::RgbData {
        return Err("the color profile is not for an RGB display".into());
    }
    let srgb = Profile::new_srgb();
    let transform: Transform<[f32; 3], [f32; 3]> = match display.device_class() {
        ProfileClassSignature::DisplayClass => {
            if display.is_matrix_shaper()
                && let Some(profile) = shaped(&srgb, &display)
            {
                return Ok(profile);
            }
            Transform::new_flags(
                &srgb,
                PixelFormat::RGB_FLT,
                &display,
                PixelFormat::RGB_FLT,
                Intent::RelativeColorimetric,
                Flags::BLACKPOINT_COMPENSATION | Flags::NO_OPTIMIZE,
            )
        }
        ProfileClassSignature::LinkClass if display.pcs() == ColorSpaceSignature::RgbData => {
            Transform::new_multiprofile(
                &[&display],
                PixelFormat::RGB_FLT,
                PixelFormat::RGB_FLT,
                Intent::Perceptual,
                Flags::NO_OPTIMIZE,
            )
        }
        _ => return Err("the color profile is not for a display".into()),
    }
    .map_err(bad)?;
    let mut colors: Vec<[f32; 3]> = grid().map(|c| c.map(|v| v as f32)).collect();
    transform.transform_in_place(&mut colors);
    Ok(profile::Profile {
        input: inputs().map(|v| [v; 3]).collect(),
        table: colors
            .into_iter()
            .map(|c| c.map(|v| f64::from(v).clamp(0.0, 1.0)))
            .collect(),
        output: outputs().map(|v| calibrated(&display, [v; 3])).collect(),
    })
}

fn calibrated(display: &Profile, color: Color) -> Color {
    match display.read_tag(TagSignature::VcgtTag) {
        Tag::VcgtCurves(curves) => {
            std::array::from_fn(|i| f64::from(curves[i].eval(color[i] as f32)).clamp(0.0, 1.0))
        }
        _ => color,
    }
}

fn shaped(srgb: &Profile, display: &Profile) -> Option<profile::Profile> {
    let decode = curves(srgb)?;
    let encode = curves(display)?.map(|c| c.reversed_samples(REVERSED_POINTS));
    let to_display = inverse(&primaries(display)?)?;
    let from_srgb = primaries(srgb)?;
    let intent = Intent::RelativeColorimetric;
    let (scale, offset) = black_point(
        xyz(&srgb.detect_black_point(intent)?),
        xyz(&display.detect_destination_black_point(intent)?),
    );
    Some(profile::Profile {
        input: inputs()
            .map(|v| std::array::from_fn(|i| f64::from(decode[i].eval(v as f32))))
            .collect(),
        table: grid()
            .map(|c| {
                let pcs = times(&from_srgb, c);
                times(
                    &to_display,
                    std::array::from_fn(|i| pcs[i] * scale[i] + offset[i]),
                )
            })
            .collect(),
        output: outputs()
            .map(|v| {
                let encoded =
                    std::array::from_fn(|i| f64::from(encode[i].eval(v as f32)).clamp(0.0, 1.0));
                calibrated(display, encoded)
            })
            .collect(),
    })
}

fn curves(profile: &Profile) -> Option<[ToneCurve; 3]> {
    let curve = |sig| match profile.read_tag(sig) {
        Tag::ToneCurve(c) => Some(c.to_owned()),
        _ => None,
    };
    Some([
        curve(TagSignature::RedTRCTag)?,
        curve(TagSignature::GreenTRCTag)?,
        curve(TagSignature::BlueTRCTag)?,
    ])
}

fn primaries(profile: &Profile) -> Option<Matrix> {
    let column = |sig| match profile.read_tag(sig) {
        Tag::CIEXYZ(c) => Some(xyz(c)),
        _ => None,
    };
    let columns = [
        column(TagSignature::RedColorantTag)?,
        column(TagSignature::GreenColorantTag)?,
        column(TagSignature::BlueColorantTag)?,
    ];
    Some(std::array::from_fn(|row| columns.map(|c| c[row])))
}

fn xyz(c: &CIEXYZ) -> Color {
    [c.X, c.Y, c.Z]
}

fn black_point(from: Color, to: Color) -> (Color, Color) {
    let scale: Color = std::array::from_fn(|i| (to[i] - D50[i]) / (from[i] - D50[i]));
    let offset = std::array::from_fn(|i| D50[i] * (1.0 - scale[i]));
    (scale, offset)
}

fn times(m: &Matrix, v: Color) -> Color {
    m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

fn inverse(m: &Matrix) -> Option<Matrix> {
    let minor = |r: usize, c: usize| {
        let (r1, r2, c1, c2) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let det: f64 = (0..3).map(|c| m[0][c] * minor(0, c)).sum();
    (det.abs() > 1e-9).then(|| std::array::from_fn(|r| std::array::from_fn(|c| minor(c, r) / det)))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use lcms2::{CIExyY, CIExyYTRIPLE};
    use livi_output_proto::profile::{INPUT_POINTS, OUTPUT_POINTS, POINTS};

    pub fn display(gamma: f64) -> Profile {
        let xy = |x, y| CIExyY { x, y, Y: 1.0 };
        let curve = ToneCurve::new(gamma);
        let mut p = Profile::new_rgb(
            &xy(0.3127, 0.3290),
            &CIExyYTRIPLE {
                Red: xy(0.64, 0.33),
                Green: xy(0.30, 0.60),
                Blue: xy(0.15, 0.06),
            },
            &[&curve, &curve, &curve],
        )
        .unwrap();
        p.set_device_class(ProfileClassSignature::DisplayClass);
        p
    }

    fn gray(p: &profile::Profile, code: usize) -> [i32; 3] {
        let v = p.input[code * (INPUT_POINTS - 1) / 255][0];
        let at = v * (POINTS - 1) as f64;
        let low = (at as usize).min(POINTS - 2);
        let node = |i: usize| p.table[(i * POINTS + i) * POINTS + i];
        let (a, b) = (node(low), node(low + 1));
        std::array::from_fn(|k| {
            let v = a[k] + (b[k] - a[k]) * (at - low as f64);
            let at = v.clamp(0.0, 1.0).sqrt() * (OUTPUT_POINTS - 1) as f64;
            let low = (at as usize).min(OUTPUT_POINTS - 2);
            let (a, b) = (p.output[low][k], p.output[low + 1][k]);
            ((a + (b - a) * (at - low as f64)) * 255.0).round() as i32
        })
    }

    #[test]
    fn a_dark_display_gets_its_shadows_lifted() {
        let p = baked(&display(3.0).icc().unwrap()).unwrap();
        for code in [0usize, 1, 8, 32, 128, 255] {
            let v = code as f64 / 255.0;
            let linear = if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            };
            let want = (linear.powf(1.0 / 3.0) * 255.0).round() as i32;
            for got in gray(&p, code) {
                assert!((got - want).abs() <= 1, "{code}: {got} for {want}");
            }
        }
    }

    #[test]
    fn the_calibration_curves_of_a_display_profile_come_last() {
        let mut p = display(2.2);
        let half = ToneCurve::new_tabulated(&[0, 0x8000]);
        let full = ToneCurve::new(1.0);
        assert!(p.write_tag(
            TagSignature::VcgtTag,
            Tag::VcgtCurves([&half, &full, &full])
        ));
        let p = baked(&p.icc().unwrap()).unwrap();
        assert_eq!(gray(&p, 255), [128, 255, 255]);
    }

    #[test]
    fn a_device_link_is_taken_as_it_is() {
        let t: Transform<[u8; 3], [u8; 3]> = Transform::new(
            &Profile::new_srgb(),
            PixelFormat::RGB_8,
            &display(3.0),
            PixelFormat::RGB_8,
            Intent::Perceptual,
        )
        .unwrap();
        let link = Profile::new_device_link(&t, 4.3, Flags::default()).unwrap();
        let link = baked(&link.icc().unwrap()).unwrap();
        let direct = baked(&display(3.0).icc().unwrap()).unwrap();
        for code in [0, 64, 128, 192, 255] {
            let (a, b) = (gray(&link, code), gray(&direct, code));
            assert!((a[0] - b[0]).abs() <= 2, "{code}: {a:?} {b:?}");
        }
    }
}
