// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_output_proto::display::Correction;
use livi_output_proto::profile::{BYTES, Curves, HEIGHT, Steps, WIDTH, curves, steps};
use smithay::backend::renderer::gles::{GlesError, GlesRenderer, ffi};

use crate::state::CalState;

pub fn gamma_table(cal: &CalState, profile: Option<&Curves>, size: usize) -> [Vec<u16>; 3] {
    Correction {
        gamma: f64::from(cal.gamma),
        contrast: f64::from(cal.contrast),
        gain: cal.gain.map(f64::from),
    }
    .table(profile, size)
}

#[derive(Clone, Copy)]
pub struct Table {
    pub texture: u32,
    pub steps: Steps,
}

pub struct Profile {
    pub curves: Option<Curves>,
    pub source: Source,
}

pub enum Source {
    Read(Vec<u8>),
    Uploaded(Table),
}

pub fn read(path: &str) -> Result<Profile, String> {
    let table = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if table.len() != BYTES {
        return Err(format!("{path}: {} bytes", table.len()));
    }
    Ok(Profile {
        curves: curves(&table),
        source: Source::Read(table),
    })
}

pub fn upload(
    renderer: &mut GlesRenderer,
    table: &[u8],
) -> Result<Table, Box<dyn std::error::Error>> {
    assert_eq!(table.len(), BYTES);
    renderer.with_context(|gl| {
        let mut texture = 0;
        // SAFETY: the context is current and table holds WIDTH * HEIGHT RGBA float pixels.
        let error = unsafe {
            while gl.GetError() != ffi::NO_ERROR {}
            gl.GenTextures(1, &mut texture);
            gl.ActiveTexture(ffi::TEXTURE1);
            gl.BindTexture(ffi::TEXTURE_2D, texture);
            for (name, value) in [
                (ffi::TEXTURE_MIN_FILTER, ffi::NEAREST),
                (ffi::TEXTURE_MAG_FILTER, ffi::NEAREST),
                (ffi::TEXTURE_WRAP_S, ffi::CLAMP_TO_EDGE),
                (ffi::TEXTURE_WRAP_T, ffi::CLAMP_TO_EDGE),
            ] {
                gl.TexParameteri(ffi::TEXTURE_2D, name, value as i32);
            }
            gl.TexImage2D(
                ffi::TEXTURE_2D,
                0,
                ffi::RGBA16F as i32,
                WIDTH as i32,
                HEIGHT as i32,
                0,
                ffi::RGBA,
                ffi::FLOAT,
                table.as_ptr().cast(),
            );
            gl.BindTexture(ffi::TEXTURE_2D, 0);
            gl.ActiveTexture(ffi::TEXTURE0);
            gl.GetError()
        };
        if error == ffi::NO_ERROR {
            return Ok(Table {
                texture,
                steps: steps(table),
            });
        }
        // SAFETY: the texture was made above.
        unsafe { gl.DeleteTextures(1, &texture) };
        Err(format!("GL error {error:#x}").into())
    })?
}

pub fn bind(renderer: &mut GlesRenderer, texture: u32) -> Result<(), GlesError> {
    // SAFETY: the context is current and the texture was made in it.
    renderer.with_context(|gl| unsafe {
        gl.ActiveTexture(ffi::TEXTURE1);
        gl.BindTexture(ffi::TEXTURE_2D, texture);
        gl.ActiveTexture(ffi::TEXTURE0);
    })
}

pub fn delete(renderer: &mut GlesRenderer, texture: u32) -> Result<(), GlesError> {
    // SAFETY: the context is current and the texture was made in it.
    renderer.with_context(|gl| unsafe { gl.DeleteTextures(1, &texture) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_spans_the_whole_16_bit_range() {
        let cal = CalState {
            in_lut: false,
            active: true,
            gamma: 1.0,
            contrast: 1.0,
            gain: [0.5, 1.0, 1.0],
        };
        let [r, g, _] = gamma_table(&cal, None, 256);
        assert_eq!((r[0], r[255], g[255]), (0, 32768, u16::MAX));
    }
}
