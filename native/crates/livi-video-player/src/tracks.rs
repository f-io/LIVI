// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use gstreamer as gst;
use livi_output_proto::tracks::{Pick, Track, TrackKind, Tracks};

const UNTIMED_CAPTION: gst::ClockTime = gst::ClockTime::from_seconds(5);
const ASS_FIELDS_BEFORE_TEXT: usize = 8;

#[derive(Debug, Clone, PartialEq)]
struct Listed {
    id: String,
    track: Track,
}

#[derive(Debug, Default)]
pub struct Chooser {
    audio: Vec<Listed>,
    subtitles: Vec<Listed>,
    unreadable: Vec<String>,
    audio_pick: Option<Pick>,
    subtitles_pick: Option<Pick>,
    selected: Vec<String>,
    asked: Vec<String>,
    switching: bool,
    switched: bool,
    told: Option<Tracks>,
}

impl Chooser {
    pub fn offered(&mut self, streams: &gst::StreamCollection) {
        self.audio.clear();
        self.subtitles.clear();
        self.unreadable.clear();
        for stream in streams.iter() {
            let Some(id) = stream.stream_id().map(|i| i.to_string()) else {
                continue;
            };
            let kind = stream.stream_type();
            let listed = Listed {
                track: track_of(&id, stream.tags().as_ref()),
                id,
            };
            if kind.contains(gst::StreamType::AUDIO) {
                self.audio.push(listed);
            } else if kind.contains(gst::StreamType::TEXT) {
                let caps = stream.caps();
                let form = caps.as_ref().and_then(|c| c.structure(0));
                if form.is_none_or(|s| readable(s.name())) {
                    self.subtitles.push(listed);
                } else {
                    self.unreadable.push(listed.id);
                }
            }
        }
    }

    pub fn pick(&mut self, kind: TrackKind, pick: Pick) {
        match kind {
            TrackKind::Audio => self.audio_pick = Some(pick),
            TrackKind::Subtitles => self.subtitles_pick = Some(pick),
        }
    }

    pub fn selected(&mut self, ids: Vec<String>) {
        self.selected = ids;
        self.switching = false;
    }

    pub fn starts_over(&mut self) {
        self.selected.clear();
        self.asked.clear();
        self.switching = false;
    }

    pub fn switching(&self) -> bool {
        self.switching
    }

    pub fn switched(&self) -> bool {
        self.switched
    }

    fn audio_on(&self) -> Option<usize> {
        self.audio_pick
            .as_ref()
            .and_then(|p| found(&self.audio, p))
            .or_else(|| {
                self.audio
                    .iter()
                    .position(|a| self.selected.contains(&a.id))
            })
    }

    fn subtitles_on(&self) -> Option<usize> {
        found(&self.subtitles, self.subtitles_pick.as_ref()?)
    }

    pub fn captions_shown(&self) -> bool {
        self.subtitles_on().is_some()
    }

    pub fn due(&mut self) -> Option<Vec<String>> {
        if self.selected.is_empty() || self.switching {
            return None;
        }
        let mut wanted = self.selected.clone();
        let mut swap = |all: &[Listed], also: &[String], on: Option<usize>| {
            let Some(on) = on.and_then(|i| all.get(i)) else {
                return;
            };
            if !wanted.contains(&on.id) {
                wanted.retain(|id| !also.contains(id) && all.iter().all(|l| l.id != *id));
                wanted.push(on.id.clone());
            }
        };
        swap(&self.audio, &[], self.audio_on());
        swap(&self.subtitles, &self.unreadable, self.subtitles_on());
        if wanted == self.selected || wanted == self.asked {
            return None;
        }
        self.asked.clone_from(&wanted);
        self.switching = true;
        self.switched = true;
        Some(wanted)
    }

    pub fn news(&mut self) -> Option<Tracks> {
        let list = |all: &[Listed]| all.iter().map(|l| l.track.clone()).collect();
        let now = Tracks {
            audio: list(&self.audio),
            subtitles: list(&self.subtitles),
            audio_on: self.audio_on(),
            subtitles_on: self.subtitles_on(),
        };
        if self.told.as_ref() == Some(&now) {
            return None;
        }
        self.told = Some(now.clone());
        Some(now)
    }
}

fn found(all: &[Listed], pick: &Pick) -> Option<usize> {
    match pick {
        Pick::Off => None,
        Pick::At(i) => (*i < all.len()).then_some(*i),
        Pick::Named { name, languages } => {
            let same = |l: &Listed, wanted: &str| l.track.language.eq_ignore_ascii_case(wanted);
            all.iter()
                .position(|l| !name.is_empty() && l.track.name == *name)
                .or_else(|| {
                    languages
                        .iter()
                        .find_map(|w| all.iter().position(|l| same(l, w)))
                })
        }
    }
}

fn readable(caps: &str) -> bool {
    caps.starts_with("text/")
        || caps.starts_with("application/x-subtitle")
        || matches!(caps, "application/x-ass" | "application/x-ssa")
}

fn track_of(id: &str, tags: Option<&gst::TagList>) -> Track {
    let title = tags.and_then(|t| t.get::<gst::tags::Title>().map(|v| v.get().to_owned()));
    let language = tags.and_then(|t| {
        t.get::<gst::tags::LanguageCode>()
            .map(|v| v.get().to_owned())
    });
    let listed = || {
        let name = id.split_once('/')?.1;
        name.strip_prefix("audio-")
            .or_else(|| name.strip_prefix("text-"))
            .map(str::to_owned)
    };
    Track {
        name: title.or_else(listed).unwrap_or_default(),
        language: language.filter(|l| l != "und").unwrap_or_default(),
    }
}

#[derive(Debug, Default)]
pub struct Caption {
    text: String,
    until: Option<gst::ClockTime>,
    told: Option<String>,
}

impl Caption {
    pub fn heard(&mut self, sample: &gst::Sample) {
        let Some((text, buffer)) = text_of(sample).zip(sample.buffer()) else {
            return;
        };
        let end = buffer
            .pts()
            .map(|p| p + buffer.duration().unwrap_or(UNTIMED_CAPTION));
        self.until = sample
            .segment()
            .and_then(|s| s.downcast_ref::<gst::ClockTime>())
            .and_then(|s| s.to_running_time(end));
        self.text = text;
    }

    pub fn clear(&mut self) {
        self.text.clear();
    }

    pub fn news(&mut self, shown: bool, now: Option<gst::ClockTime>) -> Option<String> {
        let over = now.is_some_and(|now| self.until.is_none_or(|until| now >= until));
        if over {
            self.text.clear();
        }
        let text = if shown { self.text.as_str() } else { "" };
        if self.told.as_deref() == Some(text) {
            return None;
        }
        self.told = Some(text.to_owned());
        self.told.clone()
    }
}

fn text_of(sample: &gst::Sample) -> Option<String> {
    let map = sample.buffer()?.map_readable().ok()?;
    let text = String::from_utf8_lossy(&map);
    let form = sample.caps()?.structure(0)?;
    Some(match form.name().as_str() {
        "application/x-ass" | "application/x-ssa" => markup_of_ass(&text),
        _ if form.get::<&str>("format") == Ok("utf8") => escaped(text.trim()),
        _ => text.trim().to_owned(),
    })
}

fn markup_of_ass(event: &str) -> String {
    let text = event
        .splitn(ASS_FIELDS_BEFORE_TEXT + 1, ',')
        .nth(ASS_FIELDS_BEFORE_TEXT)
        .unwrap_or_default()
        .trim_matches(['\0', ' ', '\n', '\r']);
    let mut out = String::new();
    for part in text.split('{') {
        let (codes, words) = part.split_once('}').unwrap_or(("", part));
        for code in codes.split('\\') {
            let (tag, value) = code.split_at(code.len().min(1));
            if matches!(tag, "b" | "i" | "u")
                && let Ok(on) = value.parse::<u32>()
            {
                out.push_str(if on == 0 { "</" } else { "<" });
                out.push_str(tag);
                out.push('>');
            }
        }
        out.push_str(&escaped(
            &words
                .replace("\\N", "\n")
                .replace("\\n", "\n")
                .replace("\\h", " "),
        ));
    }
    out
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(id: &str, name: &str, language: &str) -> Listed {
        Listed {
            id: id.into(),
            track: Track {
                name: name.into(),
                language: language.into(),
            },
        }
    }

    fn film() -> Chooser {
        Chooser {
            audio: vec![listed("a0", "English", "eng"), listed("a1", "", "de")],
            subtitles: vec![
                listed("s0", "English", "en"),
                listed("s1", "English (Forced)", "en"),
            ],
            selected: ["v", "a0", "s0"].map(String::from).to_vec(),
            ..Chooser::default()
        }
    }

    fn named(name: &str, languages: &[&str]) -> Pick {
        Pick::Named {
            name: name.into(),
            languages: languages.iter().map(|l| (*l).to_owned()).collect(),
        }
    }

    #[test]
    fn a_pick_is_asked_for_once_and_keeps_the_rest_playing() {
        let mut c = film();
        assert_eq!(c.due(), None);
        c.pick(TrackKind::Audio, Pick::At(1));
        assert_eq!(c.due(), Some(["v", "s0", "a1"].map(String::from).to_vec()));
        assert!(c.switching());
        c.pick(TrackKind::Subtitles, Pick::At(1));
        assert_eq!(c.due(), None, "one switch at a time");
        c.selected(["s0", "v", "a1"].map(String::from).to_vec());
        assert_eq!(c.due(), Some(["v", "a1", "s1"].map(String::from).to_vec()));
        c.selected(["s1", "v", "a1"].map(String::from).to_vec());
        assert_eq!(c.due(), None);
        assert!(!c.switching() && c.switched());
    }

    #[test]
    fn a_refused_pick_is_not_asked_again() {
        let mut c = film();
        c.pick(TrackKind::Audio, Pick::At(1));
        assert!(c.due().is_some());
        c.selected(["v", "a0", "s0"].map(String::from).to_vec());
        assert_eq!(c.due(), None);
        c.starts_over();
        c.selected(["v", "a0", "s0"].map(String::from).to_vec());
        assert!(c.due().is_some(), "a stream joined anew takes it");
    }

    #[test]
    fn subtitles_off_hides_them_and_leaves_the_stream_alone() {
        let mut c = film();
        assert!(!c.captions_shown(), "nobody asked for them");
        c.pick(TrackKind::Subtitles, Pick::At(0));
        assert!(c.captions_shown());
        c.pick(TrackKind::Subtitles, Pick::Off);
        assert!(!c.captions_shown());
        assert_eq!(c.due(), None);
    }

    #[test]
    fn pictures_as_subtitles_make_room_for_readable_ones() {
        let mut c = film();
        c.unreadable = vec!["p0".into()];
        c.selected = ["v", "a0", "p0"].map(String::from).to_vec();
        c.pick(TrackKind::Subtitles, Pick::At(0));
        assert_eq!(c.due(), Some(["v", "a0", "s0"].map(String::from).to_vec()));
    }

    #[test]
    fn a_name_comes_before_a_language() {
        let c = film();
        assert_eq!(
            found(&c.subtitles, &named("English (Forced)", &["en"])),
            Some(1)
        );
        assert_eq!(
            found(&c.audio, &named("Deutsch", &["de-DE", "de"])),
            Some(1)
        );
        assert_eq!(found(&c.audio, &named("", &["fr"])), None);
        assert_eq!(found(&c.audio, &Pick::At(9)), None);
    }

    #[test]
    fn tracks_are_told_once() {
        let mut c = film();
        let first = c.news().unwrap();
        assert_eq!((first.audio_on, first.subtitles_on), (Some(0), None));
        assert_eq!(c.news(), None);
        c.pick(TrackKind::Subtitles, Pick::At(1));
        assert_eq!(c.news().unwrap().subtitles_on, Some(1));
    }

    #[test]
    fn a_stream_names_its_tracks_in_the_id() {
        assert_eq!(
            track_of("b89/text-Français (Forced)", None).name,
            "Français (Forced)"
        );
        assert_eq!(track_of("159/002:1097", None), Track::default());
    }

    #[test]
    fn ass_keeps_bold_italic_and_underline() {
        assert_eq!(
            markup_of_ass(
                "3,0,Default,,0,0,0,,{\\i1\\pos(3,4)}Yes, sir{\\i0}\\N{\\b700}1 < 2{\\b0}"
            ),
            "<i>Yes, sir</i>\n<b>1 &lt; 2</b>"
        );
        assert_eq!(markup_of_ass("3,0,Default,,0,0,0,,{\\be1}soft"), "soft");
        assert_eq!(markup_of_ass("broken"), "");
    }

    #[test]
    fn a_caption_goes_when_its_time_is_over_and_stays_while_paused() {
        let at = gst::ClockTime::from_seconds;
        let mut c = Caption {
            text: "Hello".into(),
            until: Some(at(4)),
            told: None,
        };
        assert_eq!(c.news(true, Some(at(2))).as_deref(), Some("Hello"));
        assert_eq!(c.news(true, Some(at(3))), None);
        assert_eq!(c.news(true, None), None);
        assert_eq!(c.news(false, Some(at(3))).as_deref(), Some(""));
        assert_eq!(c.news(true, Some(at(3))).as_deref(), Some("Hello"));
        assert_eq!(c.news(true, Some(at(4))).as_deref(), Some(""));
    }
}
