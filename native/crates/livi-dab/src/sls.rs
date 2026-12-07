// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::BTreeMap;

use crate::mot::{self, DG_BODY, DG_HEADER, DataGroup, Segments, Trigger};

const OBJECTS: usize = 4;
const MAX_BYTES: usize = 1 << 20;
const LATE_SECS: u64 = 10;

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slide {
    pub mime: &'static str,
    pub data: Vec<u8>,
}

#[derive(Default)]
struct Object {
    header: Segments,
    body: Segments,
    seen: u64,
}

#[derive(Default)]
pub struct Slideshow {
    objects: BTreeMap<u16, Object>,
    tick: u64,
    held: Vec<(u64, Slide)>,
}

impl Slideshow {
    pub fn due(&mut self, now: u64) -> Option<Slide> {
        let at = self.held.iter().position(|(t, _)| *t <= now)?;
        Some(self.held.remove(at).1)
    }

    pub fn data_group(&mut self, dg: &DataGroup, now: u64) -> Option<Slide> {
        if dg.kind != DG_HEADER && dg.kind != DG_BODY {
            return None;
        }
        self.tick += 1;
        if !self.objects.contains_key(&dg.transport) && self.objects.len() >= OBJECTS {
            let oldest = self
                .objects
                .iter()
                .min_by_key(|(_, o)| o.seen)
                .map(|(t, _)| *t)?;
            self.objects.remove(&oldest);
        }
        let object = self.objects.entry(dg.transport).or_default();
        object.seen = self.tick;
        let part = if dg.kind == DG_HEADER {
            &mut object.header
        } else {
            &mut object.body
        };
        part.add(dg.segment, dg.last, dg.data);
        if part.len() > MAX_BYTES {
            self.objects.remove(&dg.transport);
            return None;
        }
        let header = mot::header(&object.header.complete()?)?;
        let body = object.body.complete()?;
        self.objects.remove(&dg.transport);
        let mime = header.mime()?;
        if body.len() != header.body_size {
            return None;
        }
        let slide = Slide { mime, data: body };
        match header.trigger? {
            Trigger::Now => Some(slide),
            Trigger::At(t) if t > now => {
                if self.held.len() >= OBJECTS {
                    self.held.remove(0);
                }
                self.held.push((t, slide));
                None
            }
            Trigger::At(t) => (now - t <= LATE_SECS).then_some(slide),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mot::tests::{group, mot_header_with};

    const NOW: [u8; 5] = [0x85, 0, 0, 0, 0];

    fn at(unix: u64) -> [u8; 5] {
        let mjd = (unix / 86_400 + 40_587) as u32;
        let secs = unix % 86_400;
        let b =
            (1 << 31) | (mjd << 14) | (((secs / 3_600) as u32) << 6) | ((secs / 60 % 60) as u32);
        let v = b.to_be_bytes();
        [0x85, v[0], v[1], v[2], v[3]]
    }

    fn header(body: usize, subtype: u16, name: &str, trigger: &[u8]) -> Vec<u8> {
        mot_header_with(body, 2, subtype, name, trigger)
    }

    fn feed(s: &mut Slideshow, g: &[u8]) -> Option<Slide> {
        s.data_group(&mot::data_group(g).unwrap(), 1_000_020)
    }

    fn slide(s: &mut Slideshow, t: u16, trigger: &[u8]) -> Option<Slide> {
        feed(
            s,
            &group(DG_HEADER, t, 0, true, &header(3, 1, "a.jpg", trigger)),
        );
        feed(s, &group(DG_BODY, t, 0, true, b"abc"))
    }

    #[test]
    fn header_and_body_make_a_slide() {
        let body = b"\xff\xd8jpeg";
        let mut s = Slideshow::default();
        let h = header(body.len(), 1, "cover.jpg", &NOW);
        assert_eq!(feed(&mut s, &group(DG_HEADER, 7, 0, true, &h)), None);
        assert_eq!(feed(&mut s, &group(DG_BODY, 7, 0, false, &body[..3])), None);
        assert_eq!(
            feed(&mut s, &group(DG_BODY, 7, 1, true, &body[3..])),
            Some(Slide {
                mime: "image/jpeg",
                data: body.to_vec()
            })
        );
    }

    #[test]
    fn a_body_before_its_header_still_counts() {
        let body = b"\x89PNG";
        let mut s = Slideshow::default();
        assert_eq!(feed(&mut s, &group(DG_BODY, 9, 0, true, body)), None);
        let h = header(body.len(), 3, "logo.png", &NOW);
        let slide = feed(&mut s, &group(DG_HEADER, 9, 0, true, &h)).unwrap();
        assert_eq!(slide.mime, "image/png");
    }

    #[test]
    fn non_images_and_short_bodies_are_dropped() {
        let mut s = Slideshow::default();
        let text = mot_header_with(3, 0, 0, "note.txt", &NOW);
        feed(&mut s, &group(DG_HEADER, 1, 0, true, &text));
        assert_eq!(feed(&mut s, &group(DG_BODY, 1, 0, true, b"abc")), None);
        let image = header(10, 1, "cut.jpg", &NOW);
        feed(&mut s, &group(DG_HEADER, 2, 0, true, &image));
        assert_eq!(feed(&mut s, &group(DG_BODY, 2, 0, true, b"abc")), None);
    }

    #[test]
    fn the_trigger_time_decides_when_a_slide_shows() {
        let mut s = Slideshow::default();
        assert_eq!(
            slide(&mut s, 1, &[]),
            None,
            "no trigger time: held, not shown"
        );
        assert!(
            slide(&mut s, 2, &at(1_000_020)).is_some(),
            "trigger time reached"
        );
        assert_eq!(slide(&mut s, 3, &at(1_000_020 - 120)), None, "long past");
        assert_eq!(slide(&mut s, 4, &at(1_000_020 + 120)), None, "future: held");
        assert_eq!(s.due(1_000_020 + 60), None);
        assert!(s.due(1_000_020 + 120).is_some());
        assert_eq!(s.due(1_000_020 + 180), None, "shown once");
    }

    #[test]
    fn old_objects_make_room() {
        let mut s = Slideshow::default();
        for t in 0..10u16 {
            feed(&mut s, &group(DG_BODY, t, 0, false, b"x"));
        }
        assert_eq!(s.objects.len(), OBJECTS);
        assert!(s.objects.contains_key(&9) && !s.objects.contains_key(&0));
    }
}
