// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::state::{VideoTrack, VideoTracks};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Heading,
    Audio(usize),
    Subtitles(Option<usize>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    pub choice: Choice,
    pub on: bool,
}

pub fn rows(tracks: &VideoTracks, tr: impl Fn(&str, &str) -> String) -> Vec<Row> {
    let mut out = Vec::new();
    let heading = |label: String| Row {
        label,
        choice: Choice::Heading,
        on: false,
    };
    if tracks.audio.len() > 1 {
        out.push(heading(tr("video.audio", "Audio")));
        out.extend(tracks.audio.iter().enumerate().map(|(i, t)| Row {
            label: label(t, i, &tr),
            choice: Choice::Audio(i),
            on: tracks.audio_on == Some(i),
        }));
    }
    if !tracks.subtitles.is_empty() {
        out.push(heading(tr("video.subtitles", "Subtitles")));
        out.push(Row {
            label: tr("video.off", "Off"),
            choice: Choice::Subtitles(None),
            on: tracks.subtitles_on.is_none(),
        });
        out.extend(tracks.subtitles.iter().enumerate().map(|(i, t)| Row {
            label: label(t, i, &tr),
            choice: Choice::Subtitles(Some(i)),
            on: tracks.subtitles_on == Some(i),
        }));
    }
    out
}

pub fn step(rows: &[Row], from: usize, by: i32) -> usize {
    let picks = |i: &usize| rows[*i].choice != Choice::Heading;
    let next = if by < 0 {
        (0..from.min(rows.len())).rev().find(picks)
    } else {
        (from + 1..rows.len()).find(picks)
    };
    next.unwrap_or(from)
}

fn label(track: &VideoTrack, index: usize, tr: &impl Fn(&str, &str) -> String) -> String {
    let language = language_name(&track.language);
    match (track.name.is_empty(), language) {
        (false, _) => track.name.clone(),
        (true, Some(language)) => language.into(),
        (true, None) if !track.language.is_empty() => track.language.clone(),
        (true, None) => tr("video.track", "Track {{n}}").replace("{{n}}", &(index + 1).to_string()),
    }
}

fn language_name(code: &str) -> Option<&'static str> {
    let primary = code.split(['-', '_']).next()?.to_ascii_lowercase();
    Some(match primary.as_str() {
        "ar" | "ara" => "العربية",
        "bg" | "bul" => "Български",
        "cs" | "ces" | "cze" => "Čeština",
        "da" | "dan" => "Dansk",
        "de" | "deu" | "ger" => "Deutsch",
        "el" | "ell" | "gre" => "Ελληνικά",
        "en" | "eng" => "English",
        "es" | "spa" => "Español",
        "fi" | "fin" => "Suomi",
        "fr" | "fra" | "fre" => "Français",
        "he" | "heb" => "עברית",
        "hi" | "hin" => "हिन्दी",
        "hr" | "hrv" => "Hrvatski",
        "hu" | "hun" => "Magyar",
        "it" | "ita" => "Italiano",
        "ja" | "jpn" => "日本語",
        "ko" | "kor" => "한국어",
        "nl" | "nld" | "dut" => "Nederlands",
        "no" | "nor" | "nb" | "nob" => "Norsk",
        "pl" | "pol" => "Polski",
        "pt" | "por" => "Português",
        "ro" | "ron" | "rum" => "Română",
        "ru" | "rus" => "Русский",
        "sk" | "slk" | "slo" => "Slovenčina",
        "sv" | "swe" => "Svenska",
        "tr" | "tur" => "Türkçe",
        "uk" | "ukr" => "Українська",
        "vi" | "vie" => "Tiếng Việt",
        "zh" | "zho" | "chi" => "中文",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(name: &str, language: &str) -> VideoTrack {
        VideoTrack {
            name: name.into(),
            language: language.into(),
        }
    }

    fn english(_: &str, fallback: &str) -> String {
        fallback.into()
    }

    #[test]
    fn nothing_to_choose_leaves_the_menu_empty() {
        let one = VideoTracks {
            audio: vec![track("", "de")],
            audio_on: Some(0),
            ..VideoTracks::default()
        };
        assert!(rows(&one, english).is_empty());
    }

    #[test]
    fn tracks_go_by_name_then_language_then_number() {
        let tracks = VideoTracks {
            audio: vec![track("", "de-DE"), track("Commentary", "en"), track("", "")],
            subtitles: vec![track("", "xx")],
            audio_on: Some(1),
            subtitles_on: None,
        };
        let rows = rows(&tracks, english);
        let shown: Vec<(&str, bool)> = rows.iter().map(|r| (r.label.as_str(), r.on)).collect();
        assert_eq!(
            shown,
            [
                ("Audio", false),
                ("Deutsch", false),
                ("Commentary", true),
                ("Track 3", false),
                ("Subtitles", false),
                ("Off", true),
                ("xx", false),
            ]
        );
        assert_eq!(rows[6].choice, Choice::Subtitles(Some(0)));
        assert_eq!(step(&rows, 3, 1), 5, "a heading is stepped over");
        assert_eq!(step(&rows, 5, -1), 3);
        assert_eq!((step(&rows, 1, -1), step(&rows, 6, 1)), (1, 6));
    }
}
