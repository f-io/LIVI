// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::Path;

use livi_core_proto::config::Config;
use livi_core_proto::state::{State, VolumeKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Phone,
    Dab,
    Fm,
    Line,
    Cd,
    Usb,
    Local,
}

pub const KINDS: [Kind; 7] = [
    Kind::Phone,
    Kind::Dab,
    Kind::Fm,
    Kind::Line,
    Kind::Cd,
    Kind::Usb,
    Kind::Local,
];

impl Kind {
    pub fn enabled(self, c: &Config) -> bool {
        match self {
            Self::Phone => c.source_phone,
            Self::Dab => c.source_dab,
            Self::Fm => c.source_fm,
            Self::Line => c.line_in && c.line_in_device.as_ref().is_some_and(|d| !d.is_empty()),
            Self::Cd => c.source_cd,
            Self::Usb => c.source_usb,
            Self::Local => c.source_local,
        }
    }

    pub fn name(self) -> (&'static str, &'static str) {
        match self {
            Self::Phone => ("media.phoneSource", "Phone"),
            Self::Dab => ("media.dabSource", "DAB+"),
            Self::Fm => ("media.fmSource", "FM"),
            Self::Line => ("media.lineSource", "AUX"),
            Self::Cd => ("media.cdSource", "CD"),
            Self::Usb => ("media.usbSource", "USB"),
            Self::Local => ("media.localMedia", "Local"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub kind: Kind,
    pub name: String,
    pub tracks: u32,
    pub root: String,
    pub waking: bool,
}

impl Source {
    pub fn of(kind: Kind) -> Self {
        Self {
            kind,
            name: String::new(),
            tracks: 0,
            root: String::new(),
            waking: false,
        }
    }

    pub fn unpicked(&self) -> bool {
        self.kind == Kind::Usb && self.root.is_empty()
    }

    pub fn path(&self) -> String {
        match self.kind {
            Kind::Phone => "/media/phone".into(),
            Kind::Dab => "/media/dabplus".into(),
            Kind::Fm => "/media/fm".into(),
            Kind::Line => "/media/line".into(),
            Kind::Cd => "/media/cd".into(),
            Kind::Local => "/media/local".into(),
            Kind::Usb => format!("/media/usb/{}", self.name),
        }
    }
}

pub const PICKER: &str = "/media/sources";

pub fn sources(s: &State) -> Vec<Source> {
    let c = &s.config;
    let dab = s.dab.receiver.is_some();
    let fm = s.fm.receiver.is_some();
    let volumes = &s.library.volumes;
    let mut out = Vec::new();
    if c.source_phone {
        out.push(Source::of(Kind::Phone));
    }
    if c.source_dab && dab {
        out.push(Source::of(Kind::Dab));
    }
    if c.source_fm && fm {
        out.push(Source::of(Kind::Fm));
    }
    if s.line.available {
        out.push(Source::of(Kind::Line));
    }
    if c.source_cd
        && let Some(cd) = volumes.iter().find(|v| v.kind == VolumeKind::Cd)
    {
        out.push(Source {
            tracks: cd.tracks,
            waking: cd.waking,
            ..Source::of(Kind::Cd)
        });
    }
    if c.source_usb {
        out.extend(
            volumes
                .iter()
                .filter(|v| v.kind == VolumeKind::Removable)
                .map(|v| Source {
                    name: v.name.clone(),
                    root: v.path.clone(),
                    ..Source::of(Kind::Usb)
                }),
        );
        if cfg!(target_os = "ios") && !out.iter().any(|s| s.kind == Kind::Usb) {
            out.push(Source::of(Kind::Usb));
        }
    }
    let locals: Vec<_> = volumes
        .iter()
        .filter(|v| v.kind == VolumeKind::Local)
        .collect();
    if c.source_local && !locals.is_empty() {
        out.push(Source {
            root: match locals.as_slice() {
                [one] => one.path.clone(),
                _ => String::new(),
            },
            ..Source::of(Kind::Local)
        });
    }
    out
}

pub fn find(list: &[Source], path: &str) -> Option<usize> {
    list.iter().position(|s| s.path() == path)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Picker,
    Open(usize),
}

pub fn playing(list: &[Source], kind: Kind, file: Option<&str>) -> Option<usize> {
    let mut of_kind = (0..list.len()).filter(|i| list[*i].kind == kind);
    let holds = |i: &usize| file.is_some_and(|f| Path::new(f).starts_with(&list[*i].root));
    of_kind.clone().find(holds).or_else(|| of_kind.next())
}

pub fn entry(list: &[Source], playing: Option<usize>) -> Entry {
    if let Some(i) = playing {
        return Entry::Open(i);
    }
    let mut ready = (0..list.len()).filter(|i| !list[*i].unpicked());
    match (ready.next(), ready.next()) {
        (Some(only), None) => Entry::Open(only),
        _ => Entry::Picker,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use livi_core_proto::state::Volume;

    fn volume(kind: VolumeKind, name: &str) -> Volume {
        Volume {
            kind,
            name: name.into(),
            path: format!("/v/{name}"),
            tracks: 13,
            waking: false,
        }
    }

    fn state() -> State {
        let mut s = State::default();
        s.dab.receiver = Some("stick".into());
        s.fm.receiver = Some("stick".into());
        s.line.available = true;
        s.library.volumes = vec![
            volume(VolumeKind::Local, ""),
            volume(VolumeKind::Local, ""),
            volume(VolumeKind::Removable, "STICK"),
            volume(VolumeKind::Cd, ""),
        ];
        s
    }

    fn kinds(list: &[Source]) -> Vec<Kind> {
        list.iter().map(|s| s.kind).collect()
    }

    #[test]
    fn every_present_source_gets_one_tile() {
        let list = sources(&state());
        assert_eq!(
            kinds(&list),
            [
                Kind::Phone,
                Kind::Dab,
                Kind::Fm,
                Kind::Line,
                Kind::Cd,
                Kind::Usb,
                Kind::Local
            ]
        );
        assert_eq!(list[4].tracks, 13);
        assert_eq!(list[5].path(), "/media/usb/STICK");
    }

    #[test]
    fn switched_off_sources_stay_hidden() {
        let mut s = state();
        s.config.source_dab = false;
        s.config.source_fm = false;
        s.config.source_usb = false;
        s.config.source_local = false;
        assert_eq!(kinds(&sources(&s)), [Kind::Phone, Kind::Line, Kind::Cd]);
    }

    #[test]
    fn the_radio_needs_its_stick() {
        let mut s = state();
        s.dab.receiver = None;
        assert!(!kinds(&sources(&s)).contains(&Kind::Dab));
    }

    #[test]
    fn a_dab_only_stick_offers_no_fm() {
        let mut s = state();
        s.fm.receiver = None;
        let kinds = kinds(&sources(&s));
        assert!(kinds.contains(&Kind::Dab) && !kinds.contains(&Kind::Fm));
    }

    #[test]
    fn the_tab_opens_the_playing_or_only_source() {
        let list = sources(&state());
        assert_eq!(entry(&list, playing(&list, Kind::Fm, None)), Entry::Open(2));
        assert_eq!(entry(&list, None), Entry::Picker);
        assert_eq!(entry(&list[..1], None), Entry::Open(0));
        assert_eq!(entry(&[], None), Entry::Picker);
        let unpicked = Source::of(Kind::Usb);
        assert_eq!(entry(&[unpicked, list[0].clone()], None), Entry::Open(1));
        assert_eq!(find(&list, "/media/cd"), Some(4));
    }

    #[test]
    fn the_playing_file_names_its_stick() {
        let mut s = state();
        s.library
            .volumes
            .push(volume(VolumeKind::Removable, "OTHER"));
        let list = sources(&s);
        let on = |file| playing(&list, Kind::Usb, file).map(|i| list[i].name.as_str());
        assert_eq!(on(Some("/v/OTHER/a.mp3")), Some("OTHER"));
        assert_eq!(on(Some("/v/STICK/a.mp3")), Some("STICK"));
        assert_eq!(on(None), Some("STICK"));
        assert_eq!(playing(&list[..1], Kind::Cd, None), None);
    }
}
