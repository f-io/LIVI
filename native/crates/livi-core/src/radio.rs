// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub(crate) mod audio;
#[cfg(all(usb_host, feature = "sdr"))]
mod chip;
#[cfg(all(usb_host, feature = "sdr"))]
mod country;
#[cfg(all(usb_host, feature = "sdr"))]
mod dab;
#[cfg(all(usb_host, feature = "sdr"))]
mod fm;
pub(crate) mod focus;
#[cfg(all(usb_host, feature = "sdr"))]
mod list;
#[cfg(all(usb_host, feature = "sdr"))]
mod logos;
#[cfg(all(usb_host, feature = "sdr"))]
mod receiver;
#[cfg(all(usb_host, feature = "sdr"))]
mod thread;
#[cfg(all(usb_host, feature = "sdr", feature = "net"))]
mod web_logos;

use livi_core_proto::state::{Dab, Fm, FmStation, MediaCaps, NowPlaying, Player, Protocol};
use tokio::sync::mpsc;

#[cfg(all(usb_host, feature = "sdr"))]
pub use receiver::{now, run};

/// One stick, so one band at a time.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Band {
    Dab,
    Fm,
}

/// A DAB+ station by its service id, an FM one by its frequency in kHz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Station {
    pub band: Band,
    pub id: u32,
}

impl Station {
    pub fn dab(service: u32) -> Self {
        Self {
            band: Band::Dab,
            id: service,
        }
    }

    pub fn fm(khz: u32) -> Self {
        Self {
            band: Band::Fm,
            id: khz,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RadioAsk {
    Scan(Band),
    StopScan,
    Play(Station),
    /// Without a band, the one heard last.
    Resume(Option<Band>),
    Pause,
    Stop,
    Step(i32),
    /// To the next FM station up or down the band.
    Seek {
        up: bool,
    },
    Favorite {
        station: Station,
        favorite: bool,
    },
    Hide {
        station: Station,
        hidden: bool,
    },
    Move {
        station: Station,
        by: i32,
    },
    RefreshLogos,
}

pub type RadioAsks = mpsc::UnboundedReceiver<RadioAsk>;

pub fn takes_keys(dab: &Dab, fm: &Fm, phone: Option<Protocol>) -> bool {
    if dab.receiver.is_none() && fm.receiver.is_none() {
        return false;
    }
    let stations = !dab.stations.is_empty() || !fm.stations.is_empty();
    match phone {
        Some(Protocol::Carplay) => false,
        Some(Protocol::Androidauto | Protocol::Airplay) => dab.playing || fm.playing,
        None => dab.active || fm.active || stations,
    }
}

pub fn mhz(khz: u32) -> String {
    format!("{}.{}", khz / 1000, khz % 1000 / 100)
}

fn mhz_label(khz: u32) -> String {
    format!("{} MHz", mhz(khz))
}

fn named(name: &str) -> Option<String> {
    Some(name.trim())
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

pub fn fm_name(st: &FmStation) -> String {
    named(&st.name).unwrap_or_else(|| mhz_label(st.khz))
}

fn some(s: String) -> Option<String> {
    Some(s).filter(|s| !s.is_empty())
}

fn heard(name: String, text: &Option<String>) -> (Option<String>, Option<String>) {
    match text {
        Some(text) => (some(text.clone()), some(name)),
        None => (some(name), None),
    }
}

const STEPS: MediaCaps = MediaCaps {
    pause: true,
    next: true,
    previous: true,
    seek: false,
    shuffle: false,
    repeat: false,
};

pub fn dab_now(dab: &Dab) -> NowPlaying {
    let current = dab.station.or(dab.last_station);
    let tuned = current.and_then(|id| dab.stations.iter().find(|s| s.service_id == id));
    let label = tuned.map(|s| s.label.clone()).unwrap_or_default();
    let (title, artist) = heard(label, &dab.text);
    NowPlaying {
        title,
        artist,
        album: tuned.and_then(|s| some(s.ensemble.clone())),
        artwork: dab
            .slide
            .clone()
            .filter(|_| dab.playing)
            .or_else(|| tuned.and_then(|s| s.logo.clone())),
        playing: Some(dab.playing),
        player: Some(Player::Dab),
        can: STEPS,
        ..Default::default()
    }
}

pub fn fm_now(fm: &Fm) -> NowPlaying {
    let khz = fm.station.or(fm.last_station);
    let listed = khz.and_then(|k| fm.stations.iter().find(|s| s.khz == k));
    let name = fm
        .name
        .as_deref()
        .and_then(named)
        .or_else(|| listed.map(fm_name))
        .or_else(|| khz.map(mhz_label))
        .unwrap_or_default();
    let (title, artist) = heard(name, &fm.text);
    NowPlaying {
        title,
        artist,
        album: khz.map(mhz_label),
        artwork: khz.and_then(|k| fm.logo(k)).cloned(),
        playing: Some(fm.playing),
        player: Some(Player::Fm),
        can: STEPS,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use livi_core_proto::state::DabStation;

    #[test]
    fn a_slide_shows_while_playing_and_the_logo_otherwise() {
        let mut dab = Dab {
            station: Some(1),
            slide: Some("slide".into()),
            stations: vec![DabStation {
                service_id: 1,
                label: "Dlf".into(),
                short_label: "Dlf".into(),
                ensemble: "DR Deutschland".into(),
                channel: "5C".into(),
                frequency_hz: 178_352_000,
                favorite: false,
                hidden: false,
                logo: Some("logo".into()),
                ..Default::default()
            }],
            playing: true,
            ..Dab::default()
        };
        assert_eq!(dab_now(&dab).artwork.as_deref(), Some("slide"));
        dab.playing = false;
        assert_eq!(dab_now(&dab).artwork.as_deref(), Some("logo"));
    }
}
