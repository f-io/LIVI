// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::cell::{Cell, RefCell};

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

use crate::{AppWindow, SpectrumState, Theme};

thread_local! {
    static BUFFERS: RefCell<[Option<SharedPixelBuffer<Rgba8Pixel>>; 2]> = const { RefCell::new([None, None]) };
    static NEXT: Cell<usize> = const { Cell::new(0) };
}

pub fn draw(ui: &AppWindow, bands: &[f32]) {
    let state = ui.global::<SpectrumState>();
    let scale = ui.window().scale_factor();
    let w = (state.get_width() * scale).round().max(0.0) as usize;
    let h = (state.get_height() * scale).round().max(0.0) as usize;
    if w == 0 || h == 0 || bands.is_empty() {
        return;
    }
    let fill = rgba(ui.global::<Theme>().get_highlight());
    let slot = NEXT.replace(NEXT.get() ^ 1);
    let image = BUFFERS.with_borrow_mut(|buffers| {
        let buffer = &mut buffers[slot];
        let fits = buffer
            .as_ref()
            .is_some_and(|b| b.width() as usize == w && b.height() as usize == h);
        if !fits {
            *buffer = Some(SharedPixelBuffer::new(w as u32, h as u32));
        }
        let buffer = buffer.as_mut()?;
        let pixels = buffer.make_mut_slice();
        pixels.fill(Rgba8Pixel::default());
        let bar = w as f32 / bands.len() as f32;
        for (i, v) in bands.iter().enumerate() {
            let x0 = (i as f32 * bar).round() as usize;
            let x1 = ((i as f32 + 0.8) * bar).round().min(w as f32) as usize;
            let top = h - (h as f32 * v.clamp(0.0, 1.0)).round() as usize;
            for row in pixels.chunks_exact_mut(w).skip(top) {
                row[x0..x1].fill(fill);
            }
        }
        Some(Image::from_rgba8(buffer.clone()))
    });
    if let Some(image) = image {
        state.set_bars(image);
    }
}

fn rgba(c: slint::Color) -> Rgba8Pixel {
    Rgba8Pixel {
        r: c.red(),
        g: c.green(),
        b: c.blue(),
        a: c.alpha(),
    }
}
