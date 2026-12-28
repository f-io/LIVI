// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use livi_core_proto::state::{Dab, DabStation, Fm, NowPlaying, Player, State, VolumeKind};
use livi_cp::manager::{CpCmd, CpHandle};
use livi_cp::vehicle_state::{Radio, RadioBand, RadioCommand, RadioSource, RadioStation, Source};

use crate::cd::CdAsk;
use crate::hub::Hub;
use crate::line::LineAsk;
use crate::local::FilesAsk;
use crate::radio::{Band, RadioAsk, Station, dab_now, fm_name, fm_now};

pub fn station_id(service: u32) -> String {
    format!("{service:x}")
}

fn band(b: RadioBand) -> Band {
    match b {
        RadioBand::Dab => Band::Dab,
        RadioBand::Fm => Band::Fm,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    Radio(RadioAsk),
    Cd(CdAsk),
    Line(LineAsk),
    Files(FilesAsk),
}

fn start(source: Source) -> Option<Ask> {
    match source {
        Source::Cd => Some(Ask::Cd(CdAsk::Resume)),
        Source::Aux => Some(Ask::Line(LineAsk::Resume)),
        Source::Usb | Source::Media => Some(Ask::Files(FilesAsk::Resume)),
        s => s
            .band()
            .map(|b| Ask::Radio(RadioAsk::Resume(Some(band(b))))),
    }
}

pub fn ask(command: RadioCommand) -> Option<Ask> {
    Some(match command {
        RadioCommand::Tune(RadioBand::Dab, id) => Ask::Radio(RadioAsk::Play(Station::dab(
            u32::from_str_radix(&id, 16).ok()?,
        ))),
        RadioCommand::Tune(RadioBand::Fm, khz) => {
            Ask::Radio(RadioAsk::Play(Station::fm(khz.parse().ok()?)))
        }
        RadioCommand::TuneFrequency(khz) => Ask::Radio(RadioAsk::Play(Station::fm(khz))),
        RadioCommand::Source(s) | RadioCommand::Play(s) => start(s)?,
        RadioCommand::Pause(Source::Cd) => Ask::Cd(CdAsk::Pause),
        RadioCommand::Pause(Source::Aux) => Ask::Line(LineAsk::Pause),
        RadioCommand::Next(Source::Cd) => Ask::Cd(CdAsk::Next),
        RadioCommand::Previous(Source::Cd) => Ask::Cd(CdAsk::Prev),
        RadioCommand::Pause(Source::Usb | Source::Media) => Ask::Files(FilesAsk::Pause),
        RadioCommand::Next(Source::Usb | Source::Media) => Ask::Files(FilesAsk::Next),
        RadioCommand::Previous(Source::Usb | Source::Media) => Ask::Files(FilesAsk::Prev),
        RadioCommand::Pause(s) => s.band().map(|_| Ask::Radio(RadioAsk::Pause))?,
        RadioCommand::Next(s) => s.band().map(|_| Ask::Radio(RadioAsk::Step(1)))?,
        RadioCommand::Previous(s) => s.band().map(|_| Ask::Radio(RadioAsk::Step(-1)))?,
    })
}

fn picture(base64: Option<&str>) -> Option<Vec<u8>> {
    base64.and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
}

fn logo(st: &DabStation) -> Option<Vec<u8>> {
    picture(st.logo.as_deref())
}

fn show(r: &mut Radio, now: &NowPlaying) {
    r.title = now.title.clone().unwrap_or_default();
    r.artist = now.artist.clone().unwrap_or_default();
    r.album = now.album.clone().unwrap_or_default();
    r.artwork = picture(now.artwork.as_deref()).unwrap_or_default();
    r.playing = now.playing == Some(true);
}

fn radio(dab: &Dab, fm: &Fm, before: RadioBand) -> Radio {
    let on = if fm.active {
        RadioBand::Fm
    } else if dab.active {
        RadioBand::Dab
    } else {
        before
    };
    let fm_khz = fm.station.or(fm.last_station);
    let mut r = Radio {
        selected: (dab.receiver.is_some() && dab.active) || (fm.receiver.is_some() && fm.active),
        dab: RadioSource {
            available: dab.receiver.is_some(),
            stations: dab
                .stations
                .iter()
                .filter(|s| !s.hidden)
                .map(|s| RadioStation {
                    id: station_id(s.service_id),
                    name: s.label.clone(),
                    short_name: s.short_label.clone(),
                    ensemble: s.ensemble.clone(),
                    frequency: None,
                    image: logo(s),
                })
                .collect(),
            current: dab.station.or(dab.last_station).map(station_id),
        },
        fm: RadioSource {
            available: fm.receiver.is_some(),
            stations: fm
                .stations
                .iter()
                .filter(|s| !s.hidden)
                .map(|s| RadioStation {
                    id: s.khz.to_string(),
                    name: fm_name(s),
                    short_name: fm_name(s),
                    ensemble: String::new(),
                    frequency: Some(s.khz),
                    image: None,
                })
                .collect(),
            current: fm_khz.map(|k| k.to_string()),
        },
        band: on,
        source: on.into(),
        cd: false,
        aux: false,
        usb: false,
        media: false,
        frequency: fm_khz,
        title: String::new(),
        artist: String::new(),
        album: String::new(),
        artwork: Vec::new(),
        playing: false,
    };
    let now = match on {
        RadioBand::Dab => dab_now(dab),
        RadioBand::Fm => fm_now(fm),
    };
    show(&mut r, &now);
    r
}

#[derive(Clone, PartialEq)]
struct Heard {
    dab: Dab,
    fm: Fm,
    now: NowPlaying,
    on: On,
}

#[derive(Clone, Copy, PartialEq, Default)]
struct On {
    aux: bool,
    disc: bool,
    usb: bool,
    local: bool,
    removable: bool,
}

impl On {
    fn of(s: &State) -> Self {
        Self {
            aux: s.line.available,
            disc: s.config.source_cd && volume(s, VolumeKind::Cd),
            usb: s.config.source_usb && volume(s, VolumeKind::Removable),
            local: s.config.source_local && volume(s, VolumeKind::Local),
            removable: removable(s),
        }
    }
}

fn heard_now(now: &NowPlaying) -> NowPlaying {
    NowPlaying {
        elapsed_ms: None,
        ..now.clone()
    }
}

fn volume(s: &State, kind: VolumeKind) -> bool {
    s.library.volumes.iter().any(|v| v.kind == kind)
}

fn removable(s: &State) -> bool {
    let on_stick = |file: &str| {
        s.library
            .volumes
            .iter()
            .any(|v| v.kind == VolumeKind::Removable && Path::new(file).starts_with(&v.path))
    };
    s.files.removable || s.now_playing.item.as_deref().is_some_and(on_stick)
}

impl Heard {
    fn same(&self, s: &State) -> bool {
        self.dab == s.dab
            && self.fm == s.fm
            && self.now == heard_now(&s.now_playing)
            && self.on == On::of(s)
    }

    fn of(s: &State) -> Self {
        Self {
            dab: s.dab.clone(),
            fm: s.fm.clone(),
            now: heard_now(&s.now_playing),
            on: On::of(s),
        }
    }
}

fn source(player: Player, removable: bool) -> Option<Source> {
    match player {
        Player::Cd => Some(Source::Cd),
        Player::Files if removable => Some(Source::Usb),
        Player::Files => Some(Source::Media),
        Player::Line => Some(Source::Aux),
        Player::Dab => Some(Source::Dab),
        Player::Fm => Some(Source::Fm),
        Player::Phone => None,
    }
}

fn media(h: &Heard, band: RadioBand, before: Source) -> Radio {
    let mut r = radio(&h.dab, &h.fm, band);
    r.cd = h.on.disc;
    r.aux = h.on.aux;
    r.usb = h.on.usb;
    r.media = h.on.local;
    match h.now.player.and_then(|p| source(p, h.on.removable)) {
        Some(on) => {
            r.source = on;
            r.band = on.band().unwrap_or(r.band);
            r.selected = true;
            show(&mut r, &h.now);
        }
        None => r.source = before,
    }
    r
}

pub async fn run(hub: Arc<Hub>, cp: CpHandle) {
    let mut state = hub.watch();
    let mut seen: Option<Heard> = None;
    let mut band = RadioBand::Dab;
    let mut source = Source::Dab;
    loop {
        let now = {
            let s = state.borrow_and_update();
            let same = seen.as_ref().is_some_and(|h| h.same(&s));
            (!same).then(|| Heard::of(&s))
        };
        if let Some(now) = now {
            let r = media(&now, band, source);
            band = r.band;
            source = r.source;
            cp.send(CpCmd::Radio(Box::new(r)));
            seen = Some(now);
        }
        if state.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use livi_core_proto::state::{Cd, FmStation};

    fn station(id: u32, label: &str) -> DabStation {
        DabStation {
            service_id: id,
            label: label.into(),
            short_label: label.into(),
            ensemble: "DR Deutschland".into(),
            channel: "5C".into(),
            frequency_hz: 178_352_000,
            favorite: false,
            hidden: false,
            ..Default::default()
        }
    }

    #[test]
    fn the_radio_app_hears_stations_and_what_plays() {
        let kultur = DabStation {
            logo: Some("AQID".into()),
            ..station(0xd220, "Dlf Kultur")
        };
        let gone = DabStation {
            hidden: true,
            ..station(0xd240, "Doku")
        };
        let dab = Dab {
            receiver: Some("stick".into()),
            stations: vec![station(0xd210, "Dlf"), kultur, gone],
            station: Some(0xd220),
            playing: true,
            text: Some("Lesart".into()),
            ..Default::default()
        };
        let r = radio(&dab, &Fm::default(), RadioBand::Dab);
        assert!(r.dab.available && !r.fm.available);
        assert_eq!(r.dab.current.as_deref(), Some("d220"));
        assert_eq!(
            (r.title.as_str(), r.artist.as_str()),
            ("Lesart", "Dlf Kultur")
        );
        assert_eq!(r.album, "DR Deutschland");
        assert_eq!(r.artwork, vec![1, 2, 3], "the tuned station's logo");
        assert_eq!(r.dab.stations[1].image.as_deref(), Some(&[1u8, 2, 3][..]));
        assert_eq!(r.dab.stations[0].image, None, "no logo yet, no picture");
        assert_eq!(
            r.dab.stations.len(),
            2,
            "a hidden station stays off the phone"
        );
    }

    #[test]
    fn a_stopped_radio_keeps_its_last_station_paused() {
        let dab = Dab {
            receiver: Some("stick".into()),
            stations: vec![station(0xd210, "Dlf")],
            last_station: Some(0xd210),
            ..Default::default()
        };
        let r = radio(&dab, &Fm::default(), RadioBand::Dab);
        assert_eq!(r.dab.current.as_deref(), Some("d210"));
        assert_eq!(r.title, "Dlf");
        assert_eq!(r.album, "DR Deutschland");
        assert!(!r.playing);
        assert!(!r.selected, "a stopped radio is no source for the phone");
    }

    #[test]
    fn the_radio_is_the_source_only_when_chosen_and_present() {
        let chosen = Dab {
            receiver: Some("stick".into()),
            active: true,
            ..Default::default()
        };
        assert!(radio(&chosen, &Fm::default(), RadioBand::Dab).selected);
        let absent = Dab {
            receiver: None,
            ..chosen
        };
        assert!(!radio(&absent, &Fm::default(), RadioBand::Dab).selected);
    }

    #[test]
    fn without_text_the_station_is_the_title() {
        let dab = Dab {
            station: Some(1),
            ..Default::default()
        };
        let dab = Dab {
            stations: vec![station(1, "Dlf")],
            ..dab
        };
        let r = radio(&dab, &Fm::default(), RadioBand::Dab);
        assert_eq!((r.title.as_str(), r.artist.as_str()), ("Dlf", ""));
        assert!(!r.dab.available);
        assert!(r.artwork.is_empty());
    }

    #[test]
    fn radio_app_commands_become_radio_asks() {
        let radio = |a| Some(Ask::Radio(a));
        assert_eq!(
            ask(RadioCommand::Tune(RadioBand::Dab, "d220".into())),
            radio(RadioAsk::Play(Station::dab(0xd220)))
        );
        assert_eq!(ask(RadioCommand::Tune(RadioBand::Dab, "nope".into())), None);
        assert_eq!(
            ask(RadioCommand::Tune(RadioBand::Fm, "99100".into())),
            radio(RadioAsk::Play(Station::fm(99_100)))
        );
        assert_eq!(
            ask(RadioCommand::TuneFrequency(87_600)),
            radio(RadioAsk::Play(Station::fm(87_600)))
        );
        assert_eq!(
            ask(RadioCommand::Source(Source::Fm)),
            radio(RadioAsk::Resume(Some(Band::Fm)))
        );
        assert_eq!(
            ask(RadioCommand::Play(Source::Dab)),
            radio(RadioAsk::Resume(Some(Band::Dab)))
        );
        assert_eq!(ask(RadioCommand::Pause(Source::Fm)), radio(RadioAsk::Pause));
        assert_eq!(
            ask(RadioCommand::Next(Source::Dab)),
            radio(RadioAsk::Step(1))
        );
        assert_eq!(
            ask(RadioCommand::Previous(Source::Dab)),
            radio(RadioAsk::Step(-1))
        );
    }

    #[test]
    fn cd_and_aux_commands_reach_their_players() {
        assert_eq!(
            ask(RadioCommand::Source(Source::Cd)),
            Some(Ask::Cd(CdAsk::Resume))
        );
        assert_eq!(
            ask(RadioCommand::Next(Source::Cd)),
            Some(Ask::Cd(CdAsk::Next))
        );
        assert_eq!(
            ask(RadioCommand::Pause(Source::Aux)),
            Some(Ask::Line(LineAsk::Pause))
        );
        assert_eq!(ask(RadioCommand::Next(Source::Aux)), None);
        assert_eq!(
            ask(RadioCommand::Play(Source::Usb)),
            Some(Ask::Files(FilesAsk::Resume))
        );
    }

    #[test]
    fn a_playing_cd_is_the_source_the_phone_shows() {
        let mut s = State::default();
        s.config.language = "en".into();
        s.cd = Cd {
            active: true,
            playing: true,
            track: 3,
            tracks: 12,
            ..Default::default()
        };
        let heard = |s: &State| Heard {
            dab: Dab::default(),
            fm: Fm::default(),
            now: crate::cd::now(s).unwrap_or_default(),
            on: On {
                aux: true,
                disc: true,
                ..On::default()
            },
        };
        let r = media(&heard(&s), RadioBand::Dab, Source::Dab);
        assert_eq!(r.source, Source::Cd);
        assert!(r.selected && r.playing && r.cd && r.aux);
        assert_eq!(r.title, "Track 3");
        s.cd.title = "Moan".into();
        s.cd.album = "Chronicles".into();
        let r = media(&heard(&s), RadioBand::Dab, Source::Dab);
        assert_eq!(
            (r.title.as_str(), r.artist.as_str()),
            ("Moan", "Chronicles")
        );
        s.cd = Cd::default();
        let r = media(&heard(&s), RadioBand::Dab, Source::Cd);
        assert_eq!(r.source, Source::Cd, "a stopped cd stays the last source");
        assert!(!r.selected);
    }

    #[test]
    fn the_phone_is_no_source_for_the_phone() {
        let h = Heard {
            dab: Dab::default(),
            fm: Fm::default(),
            now: NowPlaying {
                title: Some("Song".into()),
                playing: Some(true),
                player: Some(Player::Phone),
                ..Default::default()
            },
            on: On::default(),
        };
        let r = media(&h, RadioBand::Dab, Source::Fm);
        assert_eq!(r.source, Source::Fm);
        assert!(!r.selected && !r.playing);
        assert_ne!(r.title, "Song");
    }

    #[test]
    fn a_file_on_a_stick_is_usb_before_the_player_knows() {
        let mut s = State {
            now_playing: NowPlaying {
                player: Some(Player::Files),
                item: Some("/media/stick/a.mp3".into()),
                playing: Some(false),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            media(&Heard::of(&s), RadioBand::Dab, Source::Dab).source,
            Source::Media
        );
        s.library.volumes.push(livi_core_proto::state::Volume {
            kind: VolumeKind::Removable,
            name: "stick".into(),
            path: "/media/stick".into(),
            tracks: 0,
            waking: false,
        });
        let r = media(&Heard::of(&s), RadioBand::Dab, Source::Dab);
        assert_eq!(r.source, Source::Usb);
        assert!(r.selected && !r.playing);
    }

    fn fm(khz: u32, name: &str) -> FmStation {
        FmStation {
            khz,
            name: name.into(),
            pi: None,
            favorite: false,
            hidden: false,
        }
    }

    #[test]
    fn fm_reaches_the_phone_as_its_own_source() {
        let dab = Dab {
            receiver: Some("stick".into()),
            stations: vec![station(0xd210, "Dlf")],
            ..Default::default()
        };
        let fm = Fm {
            receiver: Some("stick".into()),
            stations: vec![
                fm(99_100, "NDR 2"),
                fm(103_200, " "),
                FmStation {
                    hidden: true,
                    ..fm(104_000, "Weg")
                },
            ],
            active: true,
            station: Some(99_100),
            playing: true,
            name: Some("NDR2    ".into()),
            text: Some("Nachrichten".into()),
            ..Default::default()
        };
        let r = radio(&dab, &fm, RadioBand::Dab);
        assert_eq!(r.band, RadioBand::Fm);
        assert_eq!(r.frequency, Some(99_100));
        assert_eq!(r.fm.current.as_deref(), Some("99100"));
        let names: Vec<_> = r.fm.stations.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["NDR 2", "103.2 MHz"]);
        assert_eq!(r.fm.stations[0].frequency, Some(99_100));
        assert_eq!(
            (r.title.as_str(), r.artist.as_str(), r.album.as_str()),
            ("Nachrichten", "NDR2", "99.1 MHz")
        );
        assert!(r.artwork.is_empty());
        assert!(r.playing);
        assert_eq!(r.dab.stations.len(), 1, "DAB stays listed beside FM");
    }

    #[test]
    fn a_paused_radio_stays_on_the_band_heard_last() {
        let fm = Fm {
            last_station: Some(90_300),
            ..Default::default()
        };
        let r = radio(&Dab::default(), &fm, RadioBand::Fm);
        assert_eq!(r.band, RadioBand::Fm);
        assert_eq!(r.title, "90.3 MHz");
        assert!(!r.playing);
        let dab = Dab {
            active: true,
            ..Default::default()
        };
        assert_eq!(radio(&dab, &fm, RadioBand::Fm).band, RadioBand::Dab);
    }
}
