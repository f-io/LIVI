// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Audio,
    Subtitles,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Track {
    pub name: String,
    pub language: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tracks {
    pub audio: Vec<Track>,
    pub subtitles: Vec<Track>,
    pub audio_on: Option<usize>,
    pub subtitles_on: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Off,
    At(usize),
    Named {
        name: String,
        languages: Vec<String>,
    },
}

const AUDIO: &str = "a";
const SUBTITLES: &str = "s";
const PICKED: &str = "*";

fn clean(s: &str) -> String {
    s.replace(['\t', '\n'], " ")
}

pub fn tracks_body(t: &Tracks) -> Vec<u8> {
    let lines = |kind: &'static str, list: &[Track], on: Option<usize>| {
        list.iter()
            .enumerate()
            .map(|(i, t)| {
                let on = if on == Some(i) { PICKED } else { "" };
                format!("{kind}\t{on}\t{}\t{}\n", clean(&t.language), clean(&t.name))
            })
            .collect::<String>()
    };
    let mut out = lines(AUDIO, &t.audio, t.audio_on);
    out += &lines(SUBTITLES, &t.subtitles, t.subtitles_on);
    out.into_bytes()
}

pub fn parse_tracks(rest: &[u8]) -> Tracks {
    let mut out = Tracks::default();
    for line in String::from_utf8_lossy(rest).lines() {
        let mut parts = line.splitn(4, '\t');
        let (Some(kind), Some(on), Some(language), Some(name)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (list, picked) = match kind {
            AUDIO => (&mut out.audio, &mut out.audio_on),
            SUBTITLES => (&mut out.subtitles, &mut out.subtitles_on),
            _ => continue,
        };
        if on == PICKED {
            *picked = Some(list.len());
        }
        list.push(Track {
            name: name.to_owned(),
            language: language.to_owned(),
        });
    }
    out
}

pub fn pick_body(kind: TrackKind, pick: &Pick) -> Vec<u8> {
    let kind = match kind {
        TrackKind::Audio => AUDIO,
        TrackKind::Subtitles => SUBTITLES,
    };
    match pick {
        Pick::Off => format!("{kind}\toff"),
        Pick::At(i) => format!("{kind}\tat\t{i}"),
        Pick::Named { name, languages } => {
            let languages = languages.iter().map(|l| clean(l)).collect::<Vec<_>>();
            format!("{kind}\tnamed\t{}\t{}", clean(name), languages.join("\t"))
        }
    }
    .into_bytes()
}

pub fn parse_pick(rest: &[u8]) -> Option<(TrackKind, Pick)> {
    let mut parts = core::str::from_utf8(rest).ok()?.split('\t');
    let kind = match parts.next()? {
        AUDIO => TrackKind::Audio,
        SUBTITLES => TrackKind::Subtitles,
        _ => return None,
    };
    let pick = match parts.next()? {
        "off" => Pick::Off,
        "at" => Pick::At(parts.next()?.parse().ok()?),
        "named" => Pick::Named {
            name: parts.next()?.to_owned(),
            languages: parts.filter(|l| !l.is_empty()).map(str::to_owned).collect(),
        },
        _ => return None,
    };
    Some((kind, pick))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(name: &str, language: &str) -> Track {
        Track {
            name: name.into(),
            language: language.into(),
        }
    }

    #[test]
    fn tracks_round_trip() {
        let tracks = Tracks {
            audio: vec![track("", "de"), track("Commentary", "en")],
            subtitles: vec![track("日本語 (Forced)", "ja")],
            audio_on: Some(1),
            subtitles_on: None,
        };
        assert_eq!(parse_tracks(&tracks_body(&tracks)), tracks);
        assert_eq!(parse_tracks(&[]), Tracks::default());
        assert_eq!(parse_tracks(b"a\t*\nx\t\ten\tname\n"), Tracks::default());
    }

    #[test]
    fn a_pick_round_trips() {
        let named = |languages: &[&str]| Pick::Named {
            name: "Deutsch".into(),
            languages: languages.iter().map(|l| (*l).to_owned()).collect(),
        };
        for pick in [Pick::Off, Pick::At(7), named(&[]), named(&["de-DE", "deu"])] {
            for kind in [TrackKind::Audio, TrackKind::Subtitles] {
                assert_eq!(
                    parse_pick(&pick_body(kind, &pick)),
                    Some((kind, pick.clone()))
                );
            }
        }
        for broken in [&b""[..], b"a", b"x\toff", b"a\tat\tz", b"\xff"] {
            assert_eq!(parse_pick(broken), None);
        }
    }
}
