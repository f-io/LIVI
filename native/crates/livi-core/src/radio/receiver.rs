// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::{BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use base64::Engine;
use livi_core_proto::message::MediaControl;
use livi_core_proto::picture::Picture;
use livi_core_proto::state::{
    Dab, DabScan, DabStation, Fm, FmStation, LogoLoad, NowPlaying, State,
};
use livi_dab::CHANNELS;
use livi_fm::Rds;
use livi_media::output::Output;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::audio::Audio;
use super::list::{hidden_last, merged, move_station, star, step_target};
use super::thread::{Cmd, Radio, Tuning};
use super::{Band, RadioAsk, RadioAsks, Station, dab, fm, list, logos, thread};
use crate::files::state_files::{Sdr, load_sdr, save_sdr};
use crate::hub::Hub;
use crate::media::{self, Command, Commands, Kind, Router};

const FIRST_RETRY: Duration = Duration::from_secs(60);
const LAST_RETRY: Duration = Duration::from_secs(960);
const LONGER_THAN_A_SONG: Duration = Duration::from_secs(480);

#[derive(Default)]
struct Returning {
    service: u32,
    first_seen: HashMap<u64, Instant>,
    settled: bool,
}

impl Returning {
    fn is_logo(&mut self, service: u32, data: &[u8], now: Instant) -> bool {
        if self.service != service {
            *self = Self {
                service,
                ..Self::default()
            };
        }
        let mut picture = DefaultHasher::new();
        data.hash(&mut picture);
        let first = *self.first_seen.entry(picture.finish()).or_insert(now);
        let settles = !self.settled && now - first >= LONGER_THAN_A_SONG;
        self.settled |= settles;
        settles
    }
}

fn tuning(state: &State) -> Tuning {
    let c = &state.config;
    let tenths = (c.dab_gain_db * 10.0).round() as i32;
    let gain = (!c.dab_gain_auto).then(|| nearest_gain(tenths));
    Tuning {
        gain,
        ppm: c.dab_ppm,
        deemphasis_us: c.fm_deemphasis_us,
    }
}

fn nearest_gain(tenths: i32) -> i32 {
    livi_rtlsdr::gains()
        .into_iter()
        .min_by_key(|g| (g - tenths).abs())
        .unwrap_or(0)
}

#[derive(Default)]
struct Found {
    dab: Vec<DabStation>,
    fm: Vec<(FmStation, f32)>,
}

impl Found {
    fn count(&self, band: Band) -> u32 {
        match band {
            Band::Dab => self.dab.len() as u32,
            Band::Fm => self.fm.len() as u32,
        }
    }
}

pub async fn run(
    hub: Arc<Hub>,
    gst: Output,
    mut asks: RadioAsks,
    mut cmds: Commands,
    router: Arc<Router>,
    user_data: PathBuf,
    resume: Option<Band>,
) {
    let (cmd_tx, cmd_rx) = std_mpsc::channel();
    let (ev_tx, mut events) = mpsc::unbounded_channel();
    let (logo_tx, mut online) = mpsc::unbounded_channel();
    let mut out = Out {
        hub: hub.clone(),
        gst: gst.clone(),
        cmds: cmd_tx.clone(),
        user_data: user_data.clone(),
        own: load_sdr(&user_data),
        country: hub.watch().borrow().config.country.clone(),
        logos: dab::load_images(&user_data.join(dab::LOGOS)),
        slide_logos: dab::load_images(&user_data.join(dab::SLIDE_LOGOS)),
        online_logos: dab::load_images(&user_data.join(dab::ONLINE_LOGOS)),
        logo_tx,
        logos_tried: BTreeSet::new(),
        returning: Returning::default(),
        retry: FIRST_RETRY,
        retry_at: None,
    };
    hidden_last(&mut out.own.stations);
    hidden_last(&mut out.own.fm_stations);
    let gains_db = livi_rtlsdr::gains()
        .into_iter()
        .map(|g| g as f64 / 10.0)
        .collect();
    hub.update(|s| s.dab.gains_db = gains_db);
    out.publish();
    let mut state: watch::Receiver<State> = hub.watch();
    let mut tune = tuning(&state.borrow());
    let mut auto_logos = state.borrow().config.dab_logos_online;
    if auto_logos {
        out.load_logos();
    }
    let started = std::thread::Builder::new()
        .name("radio".into())
        .spawn(move || thread::run(cmd_rx, ev_tx, tune));
    if let Err(e) = started {
        eprintln!("[radio] no radio thread: {e}");
        return;
    }
    let mut audio = Audio::default();
    let mut found = Found::default();
    let mut band = resume.unwrap_or(Band::Dab);
    let mut resume = resume.is_some();

    loop {
        tokio::select! {
            ask = media::next(&mut asks, &mut cmds, |c| Some(from_command(c, &hub))) => {
                let ask = match ask {
                    Some(Ask::Outside(ask)) => ask,
                    Some(Ask::Duck { level, ramp_ms }) => {
                        audio.duck(&gst, level, ramp_ms);
                        continue;
                    }
                    None => return,
                };
                let s = state.borrow().clone();
                if matches!(
                    ask,
                    RadioAsk::Scan(_) | RadioAsk::Play(_) | RadioAsk::Resume(_) | RadioAsk::Seek { .. } | RadioAsk::Step(_)
                ) {
                    router.started(Kind::Radio);
                }
                match ask {
                    RadioAsk::Scan(b) => {
                        band = b;
                        found = Found::default();
                        audio.close(&gst);
                        let total = match b {
                            Band::Dab => CHANNELS.len(),
                            Band::Fm => fm::count(),
                        } as u32;
                        hub.update(|s| {
                            quiet(&mut s.dab, &mut s.fm);
                            let scan = Some(DabScan { total, ..Default::default() });
                            match b {
                                Band::Dab => s.dab.scan = scan,
                                Band::Fm => s.fm.scan = scan,
                            }
                        });
                        let _ = cmd_tx.send(Cmd::Scan(b));
                    }
                    RadioAsk::StopScan | RadioAsk::Stop => {
                        audio.close(&gst);
                        let _ = cmd_tx.send(Cmd::Stop);
                        hub.update(|s| quiet(&mut s.dab, &mut s.fm));
                    }
                    RadioAsk::Pause => out.pause(&mut audio),
                    RadioAsk::Play(station) => {
                        band = station.band;
                        out.play(&mut audio, &s, station);
                    }
                    RadioAsk::Resume(b) => {
                        band = b.unwrap_or(band);
                        out.resume(&mut audio, &s, band);
                    }
                    RadioAsk::Seek { up } => {
                        band = Band::Fm;
                        out.seek(&mut audio, &s, up);
                    }
                    RadioAsk::Favorite { station, favorite } => out.favorite(&s, station, favorite),
                    RadioAsk::Hide { station, hidden } => out.hide(station, hidden),
                    RadioAsk::Move { station, by } => out.move_station(station, by),
                    RadioAsk::RefreshLogos => out.refresh_logos(),
                    RadioAsk::Step(by) => {
                        let next = match band {
                            Band::Dab => step_target(&s.dab.stations, s.dab.station, by).map(Station::dab),
                            Band::Fm => step_target(&s.fm.stations, s.fm.station, by).map(Station::fm),
                        };
                        if let Some(station) = next {
                            out.play(&mut audio, &s, station);
                        }
                    }
                }
            }
            ev = events.recv() => {
                let Some(ev) = ev else { return };
                match ev {
                    Radio::Receiver { dab, fm } => {
                        let lost = {
                            let s = state.borrow();
                            match band {
                                Band::Dab => dab.is_none() && s.dab.receiver.is_some(),
                                Band::Fm => fm.is_none() && s.fm.receiver.is_some(),
                            }
                        };
                        if lost {
                            audio.close(&gst);
                            found = Found::default();
                            let _ = cmd_tx.send(Cmd::Stop);
                        }
                        let any = dab.is_some() || fm.is_some();
                        hub.update(|s| {
                            match dab.clone() {
                                Some(name) => s.dab.receiver = Some(name),
                                None => dab_gone(&mut s.dab),
                            }
                            match fm.clone() {
                                Some(name) => s.fm.receiver = Some(name),
                                None => fm_gone(&mut s.fm),
                            }
                        });
                        if any && std::mem::take(&mut resume) {
                            router.started(Kind::Radio);
                            let s = state.borrow().clone();
                            out.resume(&mut audio, &s, band);
                        }
                    }
                    Radio::Progress(b, p) => {
                        let scan = Some(DabScan { found: found.count(b), ..p });
                        hub.update(|s| match b {
                            Band::Dab if s.dab.scan.is_some() => s.dab.scan = scan,
                            Band::Fm if s.fm.scan.is_some() => s.fm.scan = scan,
                            _ => {}
                        });
                    }
                    Radio::DabFound(list) => {
                        for st in list {
                            if !found.dab.iter().any(|f| f.service_id == st.service_id) {
                                found.dab.push(st);
                            }
                        }
                        let n = found.count(Band::Dab);
                        hub.update(|s| if let Some(p) = s.dab.scan.as_mut() { p.found = n });
                    }
                    Radio::FmFound { station, noise_db } => {
                        fm::keep_found(&mut found.fm, station, noise_db);
                        let n = found.count(Band::Fm);
                        hub.update(|s| if let Some(p) = s.fm.scan.as_mut() { p.found = n });
                    }
                    // A scan cut short by a lost stick leaves the list as it was.
                    Radio::ScanDone(Band::Dab) => {
                        let list = std::mem::take(&mut found.dab);
                        if state.borrow().dab.scan.is_some() {
                            out.own.stations = merged(&out.own.stations, list, |s| s.label.to_lowercase());
                            out.keep();
                            if auto_logos {
                                out.load_logos();
                            }
                        }
                        hub.update(|s| s.dab.scan = None);
                    }
                    Radio::ScanDone(Band::Fm) => {
                        let list = std::mem::take(&mut found.fm).into_iter().map(|(st, _)| st).collect();
                        if state.borrow().fm.scan.is_some() {
                            out.own.fm_stations = fm::merged(&out.own.fm_stations, list);
                            out.keep();
                            if auto_logos {
                                out.load_logos();
                            }
                        }
                        hub.update(|s| s.fm.scan = None);
                    }
                    Radio::FmSeeking(khz) => hub.update(|s| tuned_fm(&mut s.fm, khz)),
                    Radio::FmTuned(khz) => {
                        out.keep_last_fm(khz);
                        hub.update(|s| tuned_fm(&mut s.fm, khz));
                    }
                    Radio::DabSignal(sig) => hub.update(|s| s.dab.signal = sig),
                    Radio::FmSignal(sig) => hub.update(|s| s.fm.signal = fm::signal(&sig)),
                    Radio::Format(b, format) => {
                        let s = state.borrow().clone();
                        let active = match b {
                            Band::Dab => s.dab.active,
                            Band::Fm => s.fm.active,
                        };
                        if active {
                            audio.open(&gst, &s, format).await;
                        }
                        let playing = audio.stream.is_some();
                        hub.update(|s| match b {
                            Band::Dab => s.dab.playing = playing && s.dab.active,
                            Band::Fm => s.fm.playing = playing && s.fm.active,
                        });
                    }
                    Radio::Audio(units) => audio.push(&gst, &units),
                    Radio::DabText(t) => hub.update(|s| if s.dab.active { s.dab.text = Some(t) }),
                    Radio::Slide { mime, data } => {
                        let b64 = Picture::from(base64::engine::general_purpose::STANDARD.encode(&data));
                        let tuned = {
                            let s = state.borrow();
                            s.dab.station.filter(|_| s.dab.active)
                        };
                        if let Some(service) = tuned {
                            out.slide_logo(service, mime, &data, &b64);
                        }
                        hub.update(|s| if s.dab.active { s.dab.slide = Some(b64) });
                    }
                    Radio::Rds(r) => {
                        let (tuned, pi) = {
                            let s = state.borrow();
                            (s.fm.station.filter(|_| s.fm.active), s.fm.pi)
                        };
                        let findable = match &r {
                            Rds::Name(name) => out.rename_fm(tuned, name),
                            Rds::Pi(pi) => out.learn_pi(tuned, *pi),
                            Rds::Ecc(ecc) => out.learn_ecc(tuned, pi, *ecc),
                            _ => false,
                        };
                        if findable && auto_logos {
                            out.load_logos();
                        }
                        hub.update(|s| rds(&mut s.fm, r));
                    }
                    Radio::Logo { service, mime, data } => {
                        dab::keep_image(&user_data.join(dab::LOGOS), service, mime, &data);
                        let b64 = Picture::from(base64::engine::general_purpose::STANDARD.encode(&data));
                        if out.logos.insert(service, b64.clone()) != Some(b64) {
                            out.publish();
                        }
                    }
                    Radio::Names(names) => {
                        if out.learn_names(names) && auto_logos {
                            out.load_logos();
                        }
                    }
                    Radio::Error(e) => {
                        eprintln!("[radio] {e}");
                        audio.close(&gst);
                        hub.update(|s| match band {
                            Band::Dab => {
                                s.dab.error = Some(e);
                                s.dab.playing = false;
                            }
                            Band::Fm => {
                                s.fm.error = Some(e);
                                s.fm.playing = false;
                            }
                        });
                    }
                }
            }
            Some(found) = online.recv() => out.online_logo(found),
            () = tokio::time::sleep_until(out.retry_at.unwrap_or_else(Instant::now)),
                if out.retry_at.is_some() =>
            {
                out.retry_at = None;
                if auto_logos {
                    out.logos_tried.clear();
                    out.load_logos();
                }
            }
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
                let s = state.borrow_and_update().clone();
                let next = tuning(&s);
                if next != tune {
                    tune = next;
                    let _ = cmd_tx.send(Cmd::Tuning(tune));
                }
                let moved = out.country != s.config.country;
                if moved {
                    out.country = s.config.country.clone();
                }
                let auto = s.config.dab_logos_online;
                if auto && !auto_logos {
                    out.logos_tried.clear();
                }
                if auto && (moved || !auto_logos) {
                    out.load_logos();
                }
                auto_logos = auto;
                audio.follow(&gst, &s);
            }
        }
    }
}

fn rds(fm: &mut Fm, r: Rds) {
    if !fm.active {
        return;
    }
    match r {
        Rds::Name(n) => fm.name = Some(n.trim().to_string()).filter(|n| !n.is_empty()),
        Rds::Text(t) => fm.text = Some(t.trim().to_string()).filter(|t| !t.is_empty()),
        Rds::Pi(pi) => fm.pi = Some(pi),
        Rds::Ecc(_) | Rds::Pty(_) => {}
    }
}

fn tuned_fm(fm: &mut Fm, khz: u32) {
    if !fm.active {
        return;
    }
    fm.station = Some(khz);
    fm.name = None;
    fm.text = None;
    fm.pi = None;
    fm.signal = Default::default();
}

fn quiet_dab(dab: &mut Dab) {
    dab.scan = None;
    dab.active = false;
    dab.station = None;
    dab.playing = false;
    dab.text = None;
    dab.slide = None;
}

fn quiet_fm(fm: &mut Fm) {
    fm.scan = None;
    fm.active = false;
    fm.station = None;
    fm.playing = false;
    fm.name = None;
    fm.text = None;
    fm.pi = None;
    fm.signal = Default::default();
}

fn quiet(dab: &mut Dab, fm: &mut Fm) {
    quiet_dab(dab);
    quiet_fm(fm);
}

fn dab_gone(dab: &mut Dab) {
    *dab = Dab {
        stations: std::mem::take(&mut dab.stations),
        last_station: dab.last_station,
        gains_db: std::mem::take(&mut dab.gains_db),
        logo_load: dab.logo_load,
        ..Dab::default()
    };
}

fn fm_gone(fm: &mut Fm) {
    *fm = Fm {
        stations: std::mem::take(&mut fm.stations),
        last_station: fm.last_station,
        ..Fm::default()
    };
}

fn lookups(
    own: &Sdr,
    country: &str,
    sent: &HashMap<u32, Picture>,
    online: &HashMap<u32, Picture>,
) -> impl Iterator<Item = logos::Wanted> {
    let dab = own.stations.iter().filter_map(|st| {
        let id = st.service_id;
        Some(logos::Wanted {
            band: Band::Dab,
            id,
            name: st.radio_dns.clone()?,
            search: (!sent.contains_key(&id)).then(|| st.label.clone()),
        })
    });
    let fm = own.fm_stations.iter().filter_map(|st| {
        let pi = st.pi?;
        let id = fm::logo_id(st.khz, pi);
        let ecc = fm::ecc(st, &own.fm_stations, country)?;
        let dab = own.stations.iter().find(|d| d.service_id == id);
        if dab.is_some() && online.contains_key(&id) {
            return None;
        }
        let name = match dab {
            Some(d) if d.radio_dns.is_some() => "",
            Some(d) => &d.label,
            None => &st.name,
        };
        let searched = !name.is_empty() && !sent.contains_key(&id);
        Some(logos::Wanted {
            band: Band::Fm,
            id,
            name: fm::radio_dns(st.khz, pi, ecc),
            search: searched.then(|| name.to_string()),
        })
    });
    dab.chain(fm)
}

fn rank(own: &Sdr, id: u32) -> u8 {
    let mut dab = own.stations.iter().filter(|s| s.service_id == id);
    let fm = |s: &&FmStation| s.pi.is_some_and(|pi| fm::logo_id(s.khz, pi) == id);
    let mut fm = own.fm_stations.iter().filter(fm);
    if own.last_station == Some(id) || fm.clone().any(|s| own.last_fm == Some(s.khz)) {
        0
    } else if dab.any(|s| s.favorite) || fm.any(|s| s.favorite) {
        1
    } else {
        2
    }
}

struct Out {
    hub: Arc<Hub>,
    gst: Output,
    cmds: std_mpsc::Sender<Cmd>,
    user_data: PathBuf,
    own: Sdr,
    country: String,
    logos: HashMap<u32, Picture>,
    slide_logos: HashMap<u32, Picture>,
    online_logos: HashMap<u32, Picture>,
    logo_tx: mpsc::UnboundedSender<logos::Found>,
    logos_tried: BTreeSet<(Band, u32)>,
    returning: Returning,
    retry: Duration,
    retry_at: Option<Instant>,
}

impl Out {
    fn show_logo_load(&self, load: LogoLoad) {
        self.hub.update(|s| s.dab.logo_load = load);
    }

    fn logo(&self, id: u32) -> Option<Picture> {
        self.online_logos
            .get(&id)
            .or_else(|| self.logos.get(&id))
            .or_else(|| self.slide_logos.get(&id))
            .cloned()
    }

    fn lookups(&self) -> impl Iterator<Item = logos::Wanted> {
        lookups(&self.own, &self.country, &self.logos, &self.online_logos)
    }

    fn answered(&self, band: Band) -> &BTreeSet<u32> {
        match band {
            Band::Dab => &self.own.logos_answered,
            Band::Fm => &self.own.fm_logos_answered,
        }
    }

    fn load_logos(&mut self) {
        if self.hub.watch().borrow().dab.logo_load == LogoLoad::Loading {
            return;
        }
        let mut wanted: Vec<logos::Wanted> = Vec::new();
        for w in self.lookups() {
            if !self.answered(w.band).contains(&w.id)
                && !self.logos_tried.contains(&(w.band, w.id))
                && !wanted.iter().any(|o| o.id == w.id)
            {
                wanted.push(w);
            }
        }
        if wanted.is_empty() {
            return;
        }
        wanted.sort_by_key(|w| rank(&self.own, w.id));
        self.logos_tried
            .extend(wanted.iter().map(|w| (w.band, w.id)));
        self.show_logo_load(LogoLoad::Loading);
        tokio::spawn(logos::fetch(wanted, self.logo_tx.clone()));
    }

    fn refresh_logos(&mut self) {
        if self.lookups().next().is_none() {
            self.show_logo_load(LogoLoad::ScanNeeded);
            return;
        }
        self.own.logos_answered.clear();
        self.own.fm_logos_answered.clear();
        self.logos_tried.clear();
        self.retry = FIRST_RETRY;
        self.load_logos();
    }

    fn online_logo(&mut self, found: logos::Found) {
        match found {
            logos::Found::Answer { band, id, logo } => {
                match band {
                    Band::Dab => self.own.logos_answered.insert(id),
                    Band::Fm => self.own.fm_logos_answered.insert(id),
                };
                let Some((mime, data)) = logo else { return };
                let dir = self.user_data.join(dab::ONLINE_LOGOS);
                dab::keep_image(&dir, id, mime, &data);
                let b64 = Picture::from(base64::engine::general_purpose::STANDARD.encode(&data));
                if self.online_logos.insert(id, b64.clone()) != Some(b64) {
                    self.publish();
                }
            }
            logos::Found::Done(outcome) => {
                save_sdr(&self.user_data, &self.own);
                self.show_logo_load(match outcome {
                    logos::Outcome::Offline => LogoLoad::Offline,
                    _ => LogoLoad::Idle,
                });
                match outcome {
                    logos::Outcome::Complete => self.retry = FIRST_RETRY,
                    _ => {
                        self.retry_at = Some(Instant::now() + self.retry);
                        self.retry = (self.retry * 2).min(LAST_RETRY);
                    }
                }
                self.load_logos();
            }
        }
    }

    fn learn_names(&mut self, names: Vec<(u32, String)>) -> bool {
        let mut learned = false;
        for (service, name) in names {
            let listed = self
                .own
                .stations
                .iter_mut()
                .find(|st| st.service_id == service && st.radio_dns.is_none());
            if let Some(st) = listed {
                st.radio_dns = Some(name);
                learned = true;
            }
        }
        if learned {
            self.keep();
        }
        learned
    }

    fn slide_logo(&mut self, service: u32, mime: &str, data: &[u8], b64: &Picture) {
        if self.online_logos.contains_key(&service)
            || self.logos.contains_key(&service)
            || !self.returning.is_logo(service, data, Instant::now())
            || self.slide_logos.get(&service) == Some(b64)
        {
            return;
        }
        dab::keep_image(&self.user_data.join(dab::SLIDE_LOGOS), service, mime, data);
        self.slide_logos.insert(service, b64.clone());
        self.publish();
    }

    fn pause(&self, audio: &mut Audio) {
        audio.close(&self.gst);
        let _ = self.cmds.send(Cmd::Stop);
        self.hub.update(|s| {
            s.dab.playing = false;
            s.fm.playing = false;
        });
    }

    fn publish(&self) {
        let own = &self.own;
        let mut stations = own.stations.clone();
        for st in &mut stations {
            st.logo = self.logo(st.service_id);
        }
        let mut fm_stations = own.fm_stations.clone();
        for st in &mut fm_stations {
            st.logo = st.pi.and_then(|pi| self.logo(fm::logo_id(st.khz, pi)));
        }
        let findable = self.lookups().next().is_some();
        self.hub.update(|s| {
            if s.dab.logo_load == LogoLoad::ScanNeeded && findable {
                s.dab.logo_load = LogoLoad::Idle;
            }
            s.dab.stations = stations;
            s.dab.last_station = own.last_station;
            s.fm.stations = fm_stations;
            s.fm.last_station = own.last_fm;
        });
    }

    fn keep(&mut self) {
        hidden_last(&mut self.own.stations);
        hidden_last(&mut self.own.fm_stations);
        save_sdr(&self.user_data, &self.own);
        self.publish();
    }

    fn resume(&mut self, audio: &mut Audio, s: &State, band: Band) {
        let playing = match band {
            Band::Dab => s.dab.playing,
            Band::Fm => s.fm.playing,
        };
        if playing {
            return;
        }
        let pick = match band {
            Band::Dab => {
                let list = &s.dab.stations;
                let wanted = s.dab.station.or(s.dab.last_station);
                list.iter()
                    .find(|st| Some(st.service_id) == wanted)
                    .or(list.iter().find(|st| !st.hidden))
                    .map(|st| Station::dab(st.service_id))
            }
            Band::Fm => {
                s.fm.station
                    .or(s.fm.last_station)
                    .or(s.fm.stations.iter().find(|st| !st.hidden).map(|st| st.khz))
                    .map(Station::fm)
            }
        };
        if let Some(station) = pick {
            self.play(audio, s, station);
        }
    }

    fn play(&mut self, audio: &mut Audio, s: &State, station: Station) {
        match station.band {
            Band::Dab => self.play_dab(audio, s, station.id),
            Band::Fm => self.play_fm(audio, station.id),
        }
    }

    fn play_dab(&mut self, audio: &mut Audio, s: &State, service: u32) {
        let Some(st) = s.dab.stations.iter().find(|st| st.service_id == service) else {
            self.hub
                .update(|s| s.dab.error = Some("station not in the list, scan again".into()));
            return;
        };
        audio.close(&self.gst);
        let _ = self.cmds.send(Cmd::Play {
            frequency: st.frequency_hz,
            service,
        });
        if self.own.last_station != Some(service) {
            self.own.last_station = Some(service);
            self.keep();
        }
        self.hub.update(|s| {
            quiet(&mut s.dab, &mut s.fm);
            s.dab.active = true;
            s.dab.station = Some(service);
            s.dab.error = None;
        });
    }

    fn play_fm(&mut self, audio: &mut Audio, khz: u32) {
        if !fm::in_band(khz) {
            self.hub
                .update(|s| s.fm.error = Some(format!("{khz} kHz is outside the FM band")));
            return;
        }
        audio.close(&self.gst);
        let _ = self.cmds.send(Cmd::PlayFm { khz });
        self.keep_last_fm(khz);
        self.hub.update(|s| {
            quiet(&mut s.dab, &mut s.fm);
            s.fm.active = true;
            s.fm.station = Some(khz);
            s.fm.error = None;
        });
    }

    fn seek(&mut self, audio: &mut Audio, s: &State, up: bool) {
        let from =
            s.fm.station
                .or(s.fm.last_station)
                .unwrap_or(livi_fm::LOWEST_KHZ);
        audio.close(&self.gst);
        let _ = self.cmds.send(Cmd::SeekFm { from, up });
        self.hub.update(|s| {
            quiet(&mut s.dab, &mut s.fm);
            s.fm.active = true;
            s.fm.station = Some(from);
            s.fm.error = None;
        });
    }

    fn keep_last_fm(&mut self, khz: u32) {
        if self.own.last_fm != Some(khz) {
            self.own.last_fm = Some(khz);
            self.keep();
        }
    }

    /// A tuned FM frequency that is not in the list goes in with its star.
    fn favorite(&mut self, s: &State, station: Station, favorite: bool) {
        let changed = match station.band {
            Band::Dab => star(&mut self.own.stations, station.id, favorite),
            Band::Fm => {
                let list = &mut self.own.fm_stations;
                if favorite && !list.iter().any(|st| st.khz == station.id) {
                    let tuned = s.fm.station == Some(station.id);
                    list.push(FmStation {
                        khz: station.id,
                        name: s.fm.name.clone().filter(|_| tuned).unwrap_or_default(),
                        pi: s.fm.pi.filter(|_| tuned),
                        ..Default::default()
                    });
                }
                star(list, station.id, favorite)
            }
        };
        if changed {
            self.keep();
        }
    }

    /// The name a scan heard first can be a scrolled title. The one RDS settles on replaces it.
    /// Holds no borrow of the state: `keep` publishes into it.
    fn rename_fm(&mut self, tuned: Option<u32>, name: &str) -> bool {
        let name = name.trim();
        let Some(st) = self.tuned_fm(tuned) else {
            return false;
        };
        if name.is_empty() || st.name == name {
            return false;
        }
        let first = std::mem::replace(&mut st.name, name.to_string()).is_empty();
        let id = st.pi.map(|pi| fm::logo_id(st.khz, pi));
        if let Some(id) = id.filter(|&id| first && self.logo(id).is_none()) {
            self.own.fm_logos_answered.remove(&id);
            self.logos_tried.remove(&(Band::Fm, id));
        }
        self.keep();
        first
    }

    fn tuned_fm(&mut self, tuned: Option<u32>) -> Option<&mut FmStation> {
        let list = &mut self.own.fm_stations;
        list.iter_mut().find(|st| Some(st.khz) == tuned)
    }

    fn learn_pi(&mut self, tuned: Option<u32>, pi: u16) -> bool {
        let Some(st) = self.tuned_fm(tuned).filter(|st| st.pi.is_none()) else {
            return false;
        };
        st.pi = Some(pi);
        self.keep();
        true
    }

    fn learn_ecc(&mut self, tuned: Option<u32>, pi: Option<u16>, ecc: u8) -> bool {
        let listed = self.tuned_fm(tuned).filter(|st| st.pi == pi);
        let Some(st) = listed.filter(|st| st.pi.is_some() && st.ecc != Some(ecc)) else {
            return false;
        };
        st.ecc = Some(ecc);
        self.keep();
        true
    }

    fn hide(&mut self, station: Station, hidden: bool) {
        let changed = match station.band {
            Band::Dab => list::hide(&mut self.own.stations, station.id, hidden),
            Band::Fm => list::hide(&mut self.own.fm_stations, station.id, hidden),
        };
        if changed {
            self.keep();
        }
    }

    fn move_station(&mut self, station: Station, by: i32) {
        let changed = match station.band {
            Band::Dab => move_station(&mut self.own.stations, station.id, by),
            Band::Fm => move_station(&mut self.own.fm_stations, station.id, by),
        };
        if changed {
            self.keep();
        }
    }
}

pub fn now(s: &State) -> Option<NowPlaying> {
    if s.fm.active {
        Some(super::fm_now(&s.fm))
    } else if s.dab.active {
        Some(super::dab_now(&s.dab))
    } else {
        None
    }
}

enum Ask {
    Outside(RadioAsk),
    Duck { level: f64, ramp_ms: u32 },
}

impl From<RadioAsk> for Ask {
    fn from(ask: RadioAsk) -> Self {
        Ask::Outside(ask)
    }
}

fn control_ask(control: MediaControl, playing: bool) -> RadioAsk {
    match control {
        MediaControl::Next => RadioAsk::Step(1),
        MediaControl::Prev => RadioAsk::Step(-1),
        MediaControl::Pause => RadioAsk::Pause,
        MediaControl::PlayPause if playing => RadioAsk::Pause,
        MediaControl::PlayPause | MediaControl::Play => RadioAsk::Resume(None),
    }
}

fn from_command(cmd: Command, hub: &Hub) -> Ask {
    match cmd {
        Command::Media(control) => {
            let state = hub.watch();
            let s = state.borrow();
            Ask::Outside(control_ask(control, s.dab.playing || s.fm.playing))
        }
        Command::Stop => Ask::Outside(RadioAsk::Stop),
        Command::Duck { level, ramp_ms } => Ask::Duck { level, ramp_ms },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radio::takes_keys;

    fn media_ask(
        dab: &Dab,
        fm: &Fm,
        phone: Option<Protocol>,
        control: MediaControl,
    ) -> Option<RadioAsk> {
        takes_keys(dab, fm, phone).then(|| control_ask(control, dab.playing || fm.playing))
    }
    use livi_core_proto::state::Protocol;

    #[test]
    fn only_a_picture_that_outlasts_a_song_becomes_the_icon() {
        let mut r = Returning::default();
        let start = Instant::now();
        let at = |min: u64| start + Duration::from_secs(min * 60);
        assert!(!r.is_logo(1, b"logo", at(0)));
        assert!(!r.is_logo(1, b"cover", at(5)));
        assert!(!r.is_logo(1, b"cover", at(8)));
        assert!(r.is_logo(1, b"logo", at(9)));
        assert!(!r.is_logo(1, b"cover", at(30)));
        assert!(!r.is_logo(2, b"logo", at(31)));
    }

    fn dab_station(id: u32) -> DabStation {
        DabStation {
            service_id: id,
            label: "a".into(),
            short_label: String::new(),
            ensemble: String::new(),
            channel: "5C".into(),
            frequency_hz: 1,
            favorite: false,
            hidden: false,
            ..Default::default()
        }
    }

    fn fm_station(khz: u32) -> FmStation {
        FmStation {
            khz,
            ..Default::default()
        }
    }

    #[test]
    fn a_station_on_both_bands_is_searched_by_its_full_name() {
        let none = HashMap::new();
        let fm = FmStation {
            name: "RADIO HH".into(),
            pi: Some(0xd358),
            ..fm_station(103_600)
        };
        let mut own = Sdr {
            fm_stations: vec![fm],
            ..Default::default()
        };
        let asked = |own: &Sdr, online: &HashMap<u32, Picture>| {
            lookups(own, "DE", &none, online)
                .map(|w| (w.band, w.id, w.search))
                .collect::<Vec<_>>()
        };
        let full = || Some("Radio Hamburg".to_string());
        assert_eq!(
            asked(&own, &none),
            [(Band::Fm, 0xd358, Some("RADIO HH".into()))]
        );
        own.stations = vec![DabStation {
            label: "Radio Hamburg".into(),
            ..dab_station(0xd358)
        }];
        assert_eq!(asked(&own, &none), [(Band::Fm, 0xd358, full())]);
        own.stations[0].radio_dns = Some("0.d358.11ff.de0".into());
        assert_eq!(
            asked(&own, &none),
            [(Band::Dab, 0xd358, full()), (Band::Fm, 0xd358, None)]
        );
        let online = HashMap::from([(0xd358, Picture::from("AAAA"))]);
        assert_eq!(asked(&own, &online), [(Band::Dab, 0xd358, full())]);
    }

    #[test]
    fn the_last_stations_get_their_logos_first() {
        let own = Sdr {
            stations: vec![
                dab_station(1),
                DabStation {
                    favorite: true,
                    ..dab_station(2)
                },
                dab_station(3),
                dab_station(0xd359),
            ],
            last_station: Some(3),
            fm_stations: vec![FmStation {
                pi: Some(0xd359),
                ..fm_station(106_800)
            }],
            last_fm: Some(106_800),
            ..Default::default()
        };
        assert_eq!([1, 2, 3, 0xd359].map(|id| rank(&own, id)), [2, 1, 0, 0]);
    }

    #[test]
    fn manual_gain_snaps_to_a_tuner_step() {
        assert_eq!(nearest_gain(200), 197);
        assert_eq!(nearest_gain(-5), 0);
        assert_eq!(nearest_gain(900), 496);
    }

    #[test]
    fn media_keys_steer_the_radio_while_it_is_the_source() {
        let stick = Dab {
            receiver: Some("stick".into()),
            ..Default::default()
        };
        let (mut dab, mut fm) = (stick.clone(), Fm::default());
        assert_eq!(
            media_ask(&dab, &fm, None, MediaControl::Next),
            None,
            "no stations, the phone keeps the keys"
        );
        fm.stations = vec![fm_station(98_100)];
        assert_eq!(
            media_ask(&dab, &fm, None, MediaControl::Next),
            Some(RadioAsk::Step(1)),
            "nothing else plays"
        );
        dab.active = true;
        assert_eq!(
            media_ask(&dab, &fm, None, MediaControl::Prev),
            Some(RadioAsk::Step(-1))
        );
        assert_eq!(
            media_ask(&dab, &fm, None, MediaControl::Pause),
            Some(RadioAsk::Pause)
        );
        assert_eq!(
            media_ask(&dab, &fm, None, MediaControl::PlayPause),
            Some(RadioAsk::Resume(None))
        );
        assert_eq!(
            media_ask(&dab, &fm, None, MediaControl::Play),
            Some(RadioAsk::Resume(None))
        );
        dab.playing = true;
        assert_eq!(
            media_ask(&dab, &fm, None, MediaControl::PlayPause),
            Some(RadioAsk::Pause)
        );
        dab = stick;
        fm.active = true;
        fm.playing = true;
        assert_eq!(
            media_ask(&dab, &fm, None, MediaControl::PlayPause),
            Some(RadioAsk::Pause),
            "FM is the source too"
        );
    }

    #[test]
    fn without_a_stick_the_keys_stay_with_the_phone() {
        let dab = Dab {
            active: true,
            playing: true,
            stations: vec![dab_station(1)],
            ..Default::default()
        };
        let fm = Fm {
            active: true,
            stations: vec![fm_station(98_100)],
            ..Default::default()
        };
        for phone in [None, Some(Protocol::Androidauto)] {
            assert_eq!(media_ask(&dab, &fm, phone, MediaControl::Next), None);
        }
    }

    #[test]
    fn carplay_keeps_the_keys_and_resumes_the_last_source_itself() {
        let dab = Dab {
            active: true,
            playing: true,
            stations: vec![dab_station(1)],
            ..Default::default()
        };
        for control in [
            MediaControl::PlayPause,
            MediaControl::Next,
            MediaControl::Prev,
        ] {
            assert_eq!(
                media_ask(&dab, &Fm::default(), Some(Protocol::Carplay), control),
                None
            );
        }
    }

    #[test]
    fn android_auto_hands_the_keys_to_the_radio_only_while_it_plays() {
        let aa = Some(Protocol::Androidauto);
        let mut dab = Dab {
            receiver: Some("stick".into()),
            active: true,
            stations: vec![dab_station(1)],
            ..Default::default()
        };
        assert_eq!(
            media_ask(&dab, &Fm::default(), aa, MediaControl::PlayPause),
            None,
            "paused for the phone, the phone keeps the keys"
        );
        dab.playing = true;
        assert_eq!(
            media_ask(&dab, &Fm::default(), aa, MediaControl::Next),
            Some(RadioAsk::Step(1))
        );
        assert_eq!(
            media_ask(&dab, &Fm::default(), aa, MediaControl::PlayPause),
            Some(RadioAsk::Pause)
        );
    }

    #[test]
    fn a_pulled_stick_hands_the_player_back_to_the_phone() {
        let mut dab = Dab {
            receiver: Some("stick".into()),
            stations: vec![dab_station(1)],
            last_station: Some(1),
            active: true,
            station: Some(1),
            playing: true,
            text: Some("Lesart".into()),
            gains_db: vec![0.0, 0.9],
            ..Dab::default()
        };
        let mut fm = Fm {
            stations: vec![fm_station(98_100)],
            last_station: Some(98_100),
            name: Some("NDR 2".into()),
            ..Fm::default()
        };
        dab_gone(&mut dab);
        fm_gone(&mut fm);
        assert!(!dab.active && !dab.playing && dab.receiver.is_none());
        assert_eq!((dab.station, dab.text), (None, None));
        assert_eq!(dab.stations.len(), 1, "the list stays");
        assert_eq!(dab.last_station, Some(1));
        assert_eq!(dab.gains_db, [0.0, 0.9], "the gain setting keeps its steps");
        assert_eq!(fm.stations.len(), 1);
        assert_eq!(fm.last_station, Some(98_100));
        assert_eq!(fm.name, None);
    }

    #[test]
    fn rds_names_only_the_station_on_air() {
        let mut fm = Fm::default();
        rds(&mut fm, Rds::Name("NDR 2".into()));
        assert_eq!(fm.name, None, "nothing tuned");
        fm.active = true;
        rds(&mut fm, Rds::Name("NDR 2   ".into()));
        rds(&mut fm, Rds::Text("  ".into()));
        assert_eq!(fm.name.as_deref(), Some("NDR 2"));
        assert_eq!(fm.text, None, "a blank text says nothing");
    }

    #[test]
    fn one_band_plays_at_a_time() {
        let mut dab = Dab {
            active: true,
            station: Some(1),
            ..Dab::default()
        };
        let mut fm = Fm {
            scan: Some(DabScan::default()),
            ..Fm::default()
        };
        quiet(&mut dab, &mut fm);
        assert!(!dab.active && dab.station.is_none() && fm.scan.is_none());
    }
}
