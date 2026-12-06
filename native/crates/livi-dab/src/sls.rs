// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::BTreeMap;

use crate::mot::{self, DG_BODY, DG_HEADER, DataGroup, Segments};

const OBJECTS: usize = 4;
const MAX_BYTES: usize = 1 << 20;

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
}

impl Slideshow {
    pub fn data_group(&mut self, dg: &DataGroup) -> Option<Slide> {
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
        (body.len() == header.body_size).then_some(Slide { mime, data: body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mot::tests::{group, mot_header};

    fn feed(s: &mut Slideshow, g: &[u8]) -> Option<Slide> {
        s.data_group(&mot::data_group(g).unwrap())
    }

    #[test]
    fn header_and_body_make_a_slide() {
        let body = b"\xff\xd8jpeg";
        let mut s = Slideshow::default();
        let header = mot_header(body.len(), 2, 1, "cover.jpg");
        assert_eq!(feed(&mut s, &group(DG_HEADER, 7, 0, true, &header)), None);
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
        let header = mot_header(body.len(), 2, 3, "logo.png");
        let slide = feed(&mut s, &group(DG_HEADER, 9, 0, true, &header)).unwrap();
        assert_eq!(slide.mime, "image/png");
    }

    #[test]
    fn non_images_and_short_bodies_are_dropped() {
        let mut s = Slideshow::default();
        let text = mot_header(3, 0, 0, "note.txt");
        feed(&mut s, &group(DG_HEADER, 1, 0, true, &text));
        assert_eq!(feed(&mut s, &group(DG_BODY, 1, 0, true, b"abc")), None);
        let image = mot_header(10, 2, 1, "cut.jpg");
        feed(&mut s, &group(DG_HEADER, 2, 0, true, &image));
        assert_eq!(feed(&mut s, &group(DG_BODY, 2, 0, true, b"abc")), None);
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
