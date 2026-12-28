// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;

use base64::Engine;
use image::RgbaImage;
use livi_core_proto::picture::Picture;
use livi_core_proto::state::{NowPlaying, Player, State};
use livi_ui_model::media::{Radio, Station, dab, fm};
use slint::{Rgba8Pixel, SharedPixelBuffer};

pub(crate) const EMPTY: &str = "—";

pub type Pixels = SharedPixelBuffer<Rgba8Pixel>;

pub struct MediaView {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub app: String,
    pub duration_ms: f64,
    pub elapsed_ms: Option<f64>,
    pub playing: bool,
    pub can_seek: bool,
    pub artwork: Option<Option<Pixels>>,
    artwork_raw: Option<Option<Picture>>,
    pub track_art: Option<Option<(Player, Pixels)>>,
    track_raw: Option<Option<(Player, Picture)>>,
    pub session: String,
}

impl MediaView {
    pub fn decode(&mut self) {
        if let Some(raw) = self.artwork_raw.take() {
            self.artwork = Some(raw.as_deref().and_then(decode));
        }
        if let Some(raw) = self.track_raw.take() {
            self.track_art = Some(raw.and_then(|(p, a)| Some((p, decode(&a)?))));
        }
    }
}

#[derive(Clone)]
pub struct RadioView {
    pub radio: Radio,
    pub logos: Vec<Option<Pixels>>,
    pub tuned_logo: Option<Pixels>,
    pub slide: Option<Pixels>,
}

#[derive(Clone)]
pub struct Radios {
    pub dab: RadioView,
    pub fm: RadioView,
}

#[derive(Default)]
pub struct MediaReader {
    phone: NowPlaying,
    artwork: Option<Picture>,
    track_artwork: Option<(Player, Picture)>,
    logos: HashMap<Picture, Option<Pixels>>,
    last_radio: Option<(Radio, Radio)>,
    shown_logos: [ShownLogos; 2],
    slide: Option<(Picture, Option<Pixels>)>,
}

#[derive(Default)]
struct ShownLogos {
    keys: Vec<Option<Picture>>,
    pixels: Vec<Option<Pixels>>,
}

fn text_or_dash(v: Option<String>) -> String {
    v.filter(|s| !s.is_empty()).unwrap_or_else(|| EMPTY.into())
}

impl MediaReader {
    pub fn read(&mut self, state: &State) -> MediaView {
        let sessions = state.sessions;
        let local = state
            .now_playing
            .player
            .filter(|p| matches!(p, Player::Cd | Player::Files))
            .map(|p| state.now_playing.artwork.clone().map(|a| (p, a)));
        let track_raw = local
            .filter(|l| *l != self.track_artwork)
            .inspect(|l| self.track_artwork.clone_from(l));
        let now = match state.now_playing.player {
            None | Some(Player::Phone) => {
                self.phone = state.now_playing.clone();
                self.phone.clone()
            }
            Some(_) if sessions.active.is_none() => NowPlaying::default(),
            Some(_) => NowPlaying {
                playing: Some(false),
                ..self.phone.clone()
            },
        };
        let artwork_raw = (now.artwork != self.artwork).then(|| {
            self.artwork = now.artwork.clone();
            now.artwork.clone()
        });
        MediaView {
            title: text_or_dash(now.title),
            artist: text_or_dash(now.artist),
            album: now.album.unwrap_or_default(),
            app: now.app.unwrap_or_default(),
            duration_ms: now.duration_ms.unwrap_or(0.0),
            elapsed_ms: now.elapsed_ms,
            playing: now.playing.unwrap_or(false),
            can_seek: now.can.seek,
            artwork: None,
            artwork_raw,
            track_art: None,
            track_raw,
            session: format!("{:?}:{}", sessions.active, sessions.position),
        }
    }

    pub fn read_radio(&mut self, state: &State) -> Option<Radios> {
        let next = (dab(state), fm(state));
        if self.last_radio.as_ref() == Some(&next) {
            return None;
        }
        self.last_radio = Some(next.clone());
        let view = |radio| RadioView {
            radio,
            logos: Vec::new(),
            tuned_logo: None,
            slide: None,
        };
        Some(Radios {
            dab: view(next.0),
            fm: view(next.1),
        })
    }

    pub fn decode_radios(&mut self, r: &mut Radios) {
        for (band, view) in [&mut r.dab, &mut r.fm].into_iter().enumerate() {
            view.logos = self.station_logos(band, &view.radio.stations);
            view.tuned_logo = self.logo(&view.radio.tuned_logo);
            view.slide = self.slide(&view.radio.slide);
        }
    }

    fn station_logos(&mut self, band: usize, stations: &[Station]) -> Vec<Option<Pixels>> {
        let shown = &self.shown_logos[band];
        if shown.keys.len() == stations.len()
            && shown.keys.iter().zip(stations).all(|(k, s)| *k == s.logo)
        {
            return shown.pixels.clone();
        }
        let pixels: Vec<_> = stations.iter().map(|s| self.logo(&s.logo)).collect();
        self.shown_logos[band] = ShownLogos {
            keys: stations.iter().map(|s| s.logo.clone()).collect(),
            pixels: pixels.clone(),
        };
        pixels
    }

    fn slide(&mut self, b64: &Option<Picture>) -> Option<Pixels> {
        let s = b64.as_ref()?;
        if let Some((key, px)) = &self.slide
            && key == s
        {
            return px.clone();
        }
        let px = decode_slide(s);
        self.slide = Some((s.clone(), px.clone()));
        px
    }

    fn logo(&mut self, b64: &Option<Picture>) -> Option<Pixels> {
        let s = b64.as_ref()?;
        if let Some(px) = self.logos.get(s) {
            return px.clone();
        }
        let px = decode_logo(s);
        self.logos.insert(s.clone(), px.clone());
        px
    }
}

pub fn decode(base64: &str) -> Option<Pixels> {
    Some(pixels(&rgba(base64)?))
}

pub fn decode_logo(base64: &str) -> Option<Pixels> {
    Some(pixels(&squared(without_margin(rgba(base64)?))))
}

fn decode_slide(base64: &str) -> Option<Pixels> {
    Some(pixels(&squared(rgba(base64)?)))
}

fn rgba(base64: &str) -> Option<RgbaImage> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64)
        .ok()?;
    Some(image::load_from_memory(&bytes).ok()?.into_rgba8())
}

fn pixels(img: &RgbaImage) -> Pixels {
    SharedPixelBuffer::clone_from_slice(img.as_raw(), img.width(), img.height())
}

fn without_margin(img: RgbaImage) -> RgbaImage {
    const SOLID: u8 = 128;
    let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, p) in img.enumerate_pixels() {
        if p[3] >= SOLID {
            (left, top) = (left.min(x), top.min(y));
            (right, bottom) = (right.max(x + 1), bottom.max(y + 1));
        }
    }
    if left >= right || (left, top, right, bottom) == (0, 0, img.width(), img.height()) {
        return img;
    }
    image::imageops::crop_imm(&img, left, top, right - left, bottom - top).to_image()
}

fn squared(img: RgbaImage) -> RgbaImage {
    const ALIKE: u8 = 12;
    let (w, h) = img.dimensions();
    let side = w.max(h);
    if w == h || w == 0 || h == 0 {
        return img;
    }
    let color = *img.get_pixel(0, 0);
    let alike = |x, y| {
        let p = img.get_pixel(x, y);
        p[3] == 255 && (0..3).all(|c| p[c].abs_diff(color[c]) <= ALIKE)
    };
    let extends = if w > h {
        (0..w).all(|x| alike(x, 0) && alike(x, h - 1))
    } else {
        (0..h).all(|y| alike(0, y) && alike(w - 1, y))
    };
    if !extends {
        return img;
    }
    let mut square = RgbaImage::from_pixel(side, side, color);
    let (x, y) = ((side - w) / 2, (side - h) / 2);
    image::imageops::replace(&mut square, &img, x.into(), y.into());
    square
}

#[cfg(test)]
mod tests {
    use livi_core_proto::state::DabStation;

    use super::*;

    fn png() -> String {
        let mut bytes = Vec::new();
        image::RgbaImage::new(1, 1)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn state(quality: u32, logo: &str) -> State {
        let mut state = State::default();
        state.dab.receiver = Some("stick".into());
        state.dab.station = Some(1);
        state.dab.signal.locked = true;
        state.dab.signal.quality = quality;
        state.dab.stations = vec![DabStation {
            service_id: 1,
            label: "One".into(),
            short_label: String::new(),
            ensemble: String::new(),
            channel: String::new(),
            frequency_hz: 0,
            favorite: false,
            hidden: false,
            logo: Some(logo.into()),
            ..Default::default()
        }];
        state
    }

    #[test]
    fn logos_decode_after_the_read_and_stay_for_a_signal_change() {
        let logo = png();
        let mut reader = MediaReader::default();
        let mut first = reader.read_radio(&state(80, &logo)).unwrap();
        assert!(first.dab.logos.is_empty());
        reader.decode_radios(&mut first);
        let shown = first.dab.logos[0].clone().unwrap();
        let mut again = reader.read_radio(&state(20, &logo)).unwrap();
        reader.decode_radios(&mut again);
        let kept = again.dab.logos[0].clone().unwrap();
        assert_eq!(kept.as_bytes().as_ptr(), shown.as_bytes().as_ptr());
        assert!(reader.read_radio(&state(20, &logo)).is_none());
    }

    #[test]
    fn a_logo_loses_its_clear_margin() {
        let shadow = image::Rgba([0, 0, 0, 40]);
        let mut img = RgbaImage::from_pixel(20, 20, shadow);
        for (x, y) in [(3, 5), (12, 9)] {
            img.put_pixel(x, y, image::Rgba([1, 2, 3, 255]));
        }
        assert_eq!(without_margin(img).dimensions(), (10, 5));
        assert_eq!(without_margin(RgbaImage::new(4, 4)).dimensions(), (4, 4));
    }

    #[test]
    fn a_plain_edge_grows_into_a_square() {
        let white = image::Rgba([255; 4]);
        let ink = image::Rgba([0, 0, 0, 255]);
        let mut img = RgbaImage::from_pixel(32, 24, white);
        img.put_pixel(0, 12, ink);
        let square = squared(img.clone());
        assert_eq!(square.dimensions(), (32, 32));
        assert_eq!((square[(5, 0)], square[(0, 16)]), (white, ink));
        img.put_pixel(9, 0, ink);
        assert_eq!(squared(img).dimensions(), (32, 24));
        assert_eq!(squared(RgbaImage::new(4, 2)).dimensions(), (4, 2));
    }

    #[test]
    fn the_track_art_stays_while_the_phone_plays() {
        let mut reader = MediaReader::default();
        let mut s = State::default();
        s.now_playing.player = Some(Player::Files);
        s.now_playing.artwork = Some(png().into());
        let mut view = reader.read(&s);
        view.decode();
        assert!(matches!(view.track_art, Some(Some((Player::Files, _)))));
        s.now_playing.player = Some(Player::Phone);
        assert!(reader.read(&s).track_raw.is_none());
        s.now_playing.player = Some(Player::Files);
        s.now_playing.artwork = None;
        assert_eq!(reader.read(&s).track_raw, Some(None));
    }
}
