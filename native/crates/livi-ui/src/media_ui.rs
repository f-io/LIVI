// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use livi_core_client::Client;
use livi_core_proto::message::{Action, MediaControl};
use livi_core_proto::state::{Cd, Files, Line, Player, Repeat};
use livi_ui_model::media::{Guess, Playback, Pressed, Station};
use livi_ui_model::sources::{self, Entry, Kind, Source};
use slint::{Color, ComponentHandle, Image, Model, ModelRc, Timer, TimerMode, VecModel};

use crate::media::{EMPTY, MediaView, Pixels, RadioView, Radios};
use crate::{
    AppWindow, DabState, FileEntry, MediaSource, MediaText, Page, Press, SourceData, StationData,
};

const UI_INTERVAL: Duration = Duration::from_millis(120);
const FLASH: Duration = Duration::from_millis(140);
const PICK_HOLD: Duration = Duration::from_millis(6000);

#[derive(Default)]
struct Live {
    playback: Playback,
    track: Playback,
    session: Option<String>,
    duration_ms: f64,
    radios: Option<Radios>,
    line: Line,
    cd: Cd,
    files: Files,
    on_air: Option<MediaSource>,
    media_playing: Option<(bool, bool)>,
    silent: bool,
    radio_playing: bool,
    radio_guess: Guess,
    tuned: Option<(u32, bool)>,
    picked: Option<(u32, Instant)>,
    rows: Option<Rows>,
    meta: Option<(String, String, String, f64)>,
    art: Option<Pixels>,
    track_art: Option<(Player, Pixels)>,
    sources: Vec<Source>,
    current: Option<Source>,
    wanted: Option<String>,
}

struct Rows {
    fm: bool,
    stations: Vec<Station>,
    model: Rc<VecModel<StationData>>,
}

thread_local! {
    static LIVE: RefCell<Live> = RefCell::new(Live::default());
    static TICK: Timer = Timer::default();
}

fn rgb([r, g, b]: [u8; 3]) -> Color {
    Color::from_rgb_u8(r, g, b)
}

fn whole_seconds(ms: f64) -> f32 {
    ((ms / 1000.0).floor() * 1000.0) as f32
}

fn whole_pixels(ui: &AppWindow, progress: f32) -> f32 {
    let size = ui.window().size();
    let steps = size.width.max(size.height).max(1) as f32;
    (progress * steps).round() / steps
}

fn tick(ui: &AppWindow) {
    let now = Instant::now();
    let d = ui.global::<DabState>();
    let tracks = matches!(d.get_view(), MediaSource::Cd | MediaSource::Files);
    let (keep, emit) = LIVE.with_borrow_mut(|l| {
        let shown = l.playback.tick(now);
        if tracks {
            let track = l.track.tick(now);
            d.set_track_progress(whole_pixels(ui, track.progress));
            d.set_track_elapsed_ms(whole_seconds(track.elapsed_ms));
        }
        ui.set_progress(whole_pixels(ui, shown.progress));
        ui.set_elapsed_ms(whole_seconds(shown.elapsed_ms));
        ui.set_playing(shown.playing);
        let radio_playing = l.radio_guess.shown(l.radio_playing, now);
        ui.global::<DabState>().set_playing(radio_playing);
        if l.picked.is_some_and(|(_, until)| now >= until) {
            l.picked = None;
            ui.global::<DabState>().set_picked(-1);
        }
        let playing =
            shown.playing || radio_playing || l.line.playing || l.cd.playing || l.files.playing;
        let media = (playing, playing && !l.silent);
        let emit = (l.media_playing != Some(media)).then(|| {
            l.media_playing = Some(media);
            media
        });
        let keep = l.playback.running()
            || (tracks && l.track.running())
            || l.playback.guessing(now)
            || l.radio_guess.pending(now)
            || l.picked.is_some();
        (keep, emit)
    });
    crate::secondary::progress(ui);
    if let Some((playing, audible)) = emit {
        crate::media_state(playing, audible);
    }
    let wanted = keep
        && (ui.get_page() == Page::Media
            || ui.get_video_shown()
            || ui.get_mirrored()
            || crate::secondary::media_shown());
    TICK.with(|t| match (wanted, t.running()) {
        (true, false) => {
            let weak = ui.as_weak();
            t.start(TimerMode::Repeated, UI_INTERVAL, move || {
                if let Some(ui) = weak.upgrade() {
                    tick(&ui);
                }
            });
        }
        (false, true) => t.stop(),
        _ => {}
    });
}

pub fn follow(ui: &AppWindow) {
    tick(ui);
    crate::secondary::media(ui);
}

pub fn silent(ui: &AppWindow, on: bool) {
    LIVE.with_borrow_mut(|l| l.silent = on);
    tick(ui);
}

pub fn apply_media(ui: &AppWindow, mut m: MediaView) {
    if let Some(art) = m.track_art.take() {
        LIVE.with_borrow_mut(|l| l.track_art = art);
        render_track(ui);
    }
    let plain = |s: &str| {
        if s == EMPTY {
            String::new()
        } else {
            s.to_owned()
        }
    };
    let meta = (
        plain(&m.title),
        plain(&m.artist),
        m.album.clone(),
        m.duration_ms,
    );
    ui.set_track_title(m.title.into());
    ui.set_artist(m.artist.into());
    ui.set_album(m.album.into());
    ui.set_app(m.app.into());
    ui.set_can_seek(m.can_seek);
    ui.set_total_ms(m.duration_ms as f32);
    let artwork = m.artwork.take();
    match &artwork {
        Some(Some(buf)) => {
            ui.set_artwork(Image::from_rgba8(buf.clone()));
            ui.set_has_artwork(true);
        }
        Some(None) => ui.set_has_artwork(false),
        None => {}
    }
    let track = format!("{}\u{1f}{}", ui.get_track_title(), ui.get_artist());
    let (new_session, now) = LIVE.with_borrow_mut(|l| {
        let fresh = artwork.is_some() || l.meta.as_ref() != Some(&meta);
        if let Some(art) = artwork {
            l.art = art;
        }
        let now = fresh.then(|| {
            l.meta = Some(meta.clone());
            l.art.clone()
        });
        let changed = l.session.as_ref().is_some_and(|s| *s != m.session);
        l.session = Some(m.session);
        l.duration_ms = m.duration_ms;
        if changed {
            l.playback.reset();
        }
        l.playback.update(
            &track,
            m.duration_ms,
            m.elapsed_ms,
            m.playing,
            Instant::now(),
        );
        (changed, now)
    });
    if let Some(art) = now {
        crate::now_playing(&crate::NowPlaying {
            title: &meta.0,
            artist: &meta.1,
            album: &meta.2,
            duration_ms: meta.3,
            artwork: art.as_ref().map(|p| (p.as_bytes(), p.width(), p.height())),
        });
    }
    if new_session {
        ui.set_show_spectrum(false);
        crate::secondary::hide_spectrum();
        crate::want_spectrum(ui);
    }
    tick(ui);
}

fn on_air(l: &Live) -> Option<MediaSource> {
    if l.cd.active {
        return Some(MediaSource::Cd);
    }
    if l.files.active {
        return Some(MediaSource::Files);
    }
    if l.line.active {
        return Some(MediaSource::Line);
    }
    let r = l.radios.as_ref()?;
    if r.dab.radio.active {
        Some(MediaSource::Dab)
    } else if r.fm.radio.active {
        Some(MediaSource::Fm)
    } else {
        None
    }
}

pub fn apply_radio(ui: &AppWindow, r: Radios) {
    let before = path(ui);
    ui.global::<DabState>().set_receiver(r.dab.radio.receiver);
    LIVE.with_borrow_mut(|l| l.radios = Some(r));
    settle(ui, &before);
}

pub fn apply_line(ui: &AppWindow, line: Line) {
    let before = path(ui);
    let d = ui.global::<DabState>();
    d.set_line_in(line.available);
    d.set_line_playing(line.playing);
    LIVE.with_borrow_mut(|l| l.line = line);
    settle(ui, &before);
}

pub fn apply_cd(ui: &AppWindow, cd: Cd) {
    let before = path(ui);
    LIVE.with_borrow_mut(|l| l.cd = cd);
    render_track(ui);
    render_sources(ui);
    settle(ui, &before);
}

pub fn apply_files(ui: &AppWindow, files: Files) {
    let before = path(ui);
    let d = ui.global::<DabState>();
    let folder = files.folder.clone().unwrap_or_default();
    let entries: Vec<FileEntry> = folder
        .entries
        .iter()
        .map(|e| FileEntry {
            name: e.name.as_str().into(),
            folder: e.folder,
            video: e.video,
            playing: files.file.as_deref() == Some(e.path.as_str()),
        })
        .collect();
    d.set_entries(ModelRc::from(Rc::new(VecModel::from(entries))));
    d.set_folder_up(folder.parent.is_some());
    ui.set_local_video(files.video);
    LIVE.with_borrow_mut(|l| l.files = files);
    render_track(ui);
    render_sources(ui);
    settle(ui, &before);
}

struct Track {
    loaded: bool,
    active: bool,
    playing: bool,
    elapsed_ms: u32,
    duration_ms: u32,
    shuffle: bool,
    repeat: Repeat,
    player: Player,
}

fn shown_track(l: &Live, files: bool) -> Track {
    if files {
        let f = &l.files;
        Track {
            loaded: f.file.is_some(),
            active: f.active,
            playing: f.playing,
            elapsed_ms: f.elapsed_ms,
            duration_ms: f.duration_ms,
            shuffle: f.shuffle,
            repeat: f.repeat,
            player: Player::Files,
        }
    } else {
        let c = &l.cd;
        Track {
            loaded: true,
            active: c.active,
            playing: c.playing,
            elapsed_ms: c.elapsed_ms,
            duration_ms: c.duration_ms,
            shuffle: c.shuffle,
            repeat: c.repeat,
            player: Player::Cd,
        }
    }
}

fn pick(files: bool, cd: Action, file: Action) -> Action {
    if files { file } else { cd }
}

fn render_track(ui: &AppWindow) {
    let d = ui.global::<DabState>();
    let files = d.get_view() == MediaSource::Files;
    let (t, progress, art) = LIVE.with_borrow_mut(|l| {
        let t = shown_track(l, files);
        let key = if files {
            l.files.file.clone().unwrap_or_default()
        } else {
            l.cd.track.to_string()
        };
        let now = Instant::now();
        l.track.update(
            &key,
            f64::from(t.duration_ms),
            Some(f64::from(t.elapsed_ms)),
            t.playing,
            now,
        );
        let shown = l.track.tick(now);
        let t = Track {
            elapsed_ms: shown.elapsed_ms as u32,
            ..t
        };
        let art = l
            .track_art
            .as_ref()
            .filter(|a| a.0 == t.player)
            .map(|a| a.1.clone());
        (t, shown.progress, art)
    });
    d.set_track_active(t.active);
    d.set_track_playing(t.playing);
    d.set_track_progress(whole_pixels(ui, progress));
    d.set_track_elapsed_ms(whole_seconds(f64::from(t.elapsed_ms)));
    d.set_track_total_ms(t.duration_ms as f32);
    d.set_track_shuffle(t.shuffle);
    d.set_track_repeat(match t.repeat {
        Repeat::Off => 0,
        Repeat::All => 1,
        Repeat::One => 2,
    });
    d.set_track_has_art(art.is_some());
    if let Some(art) = art {
        d.set_track_art(Image::from_rgba8(art));
    }
    tick(ui);
}

fn icon(s: &Source) -> Image {
    crate::icons::icon(match s.kind {
        Kind::Phone => "PhoneIphoneOutlined",
        Kind::Dab | Kind::Fm => "RadioOutlined",
        Kind::Line => "CableOutlined",
        Kind::Cd if s.tracks == 0 && !s.waking => "AlbumOffOutlined",
        Kind::Cd => "AlbumOutlined",
        Kind::Usb => "Usb",
        Kind::Local => "LibraryMusicOutlined",
    })
    .unwrap_or_default()
}

fn label(t: &MediaText<'_>, s: &Source) -> slint::SharedString {
    match s.kind {
        Kind::Phone => t.get_phone_source(),
        Kind::Dab => t.get_dab_source(),
        Kind::Fm => t.get_fm_source(),
        Kind::Line => t.get_line_source(),
        Kind::Cd => t.get_cd_source(),
        Kind::Usb if s.name.is_empty() => t.get_usb_source(),
        Kind::Usb => s.name.as_str().into(),
        Kind::Local => t.get_local_media(),
    }
}

fn view_of(kind: Kind) -> MediaSource {
    match kind {
        Kind::Phone => MediaSource::Phone,
        Kind::Dab => MediaSource::Dab,
        Kind::Fm => MediaSource::Fm,
        Kind::Line => MediaSource::Line,
        Kind::Cd => MediaSource::Cd,
        Kind::Usb | Kind::Local => MediaSource::Files,
    }
}

fn playing_kind(ui: &AppWindow) -> Option<Kind> {
    let (on_air, removable) = LIVE.with_borrow(|l| (l.on_air, l.files.removable));
    match on_air {
        Some(MediaSource::Files) if removable => Some(Kind::Usb),
        Some(MediaSource::Files) => Some(Kind::Local),
        Some(MediaSource::Line) => Some(Kind::Line),
        Some(MediaSource::Cd) => Some(Kind::Cd),
        Some(MediaSource::Dab) => Some(Kind::Dab),
        Some(MediaSource::Fm) => Some(Kind::Fm),
        _ => ui.get_playing().then_some(Kind::Phone),
    }
}

fn playing_source(ui: &AppWindow) -> Option<usize> {
    let kind = playing_kind(ui)?;
    LIVE.with_borrow(|l| sources::playing(&l.sources, kind, l.files.file.as_deref()))
}

fn described(artist: &str, album: &str, track: u32, tracks: u32) -> String {
    [artist, album]
        .into_iter()
        .filter(|x| !x.is_empty())
        .map(str::to_string)
        .chain([format!("{track} / {tracks}")])
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

fn render_sources(ui: &AppWindow) {
    let d = ui.global::<DabState>();
    let t = ui.global::<MediaText>();
    let playing = playing_kind(ui);
    let (list, current) = LIVE.with_borrow(|l| (l.sources.clone(), l.current.clone()));
    let tiles: Vec<SourceData> = list
        .iter()
        .map(|s| SourceData {
            label: label(&t, s),
            icon: icon(s),
            on_air: playing == Some(s.kind),
        })
        .collect();
    let shown = d.get_sources();
    let same = shown.row_count() == tiles.len()
        && tiles
            .iter()
            .enumerate()
            .all(|(i, tile)| shown.row_data(i).as_ref() == Some(tile));
    if !same {
        d.set_sources(ModelRc::from(Rc::new(VecModel::from(tiles))));
    }
    d.set_can_pick(list.len() > 1);
    let Some(s) = current else {
        return;
    };
    d.set_source_icon(icon(&s));
    let (title, detail) = LIVE.with_borrow(|l| {
        let (cd, f) = (&l.cd, &l.files);
        match s.kind {
            Kind::Cd if cd.track > 0 => (
                if cd.title.is_empty() {
                    t.get_cd_track()
                        .replace("{{n}}", &cd.track.to_string())
                        .into()
                } else {
                    cd.title.as_str().into()
                },
                described(&cd.artist, &cd.album, cd.track, cd.tracks).into(),
            ),
            Kind::Cd if s.tracks == 0 && !s.waking => (label(&t, &s), Default::default()),
            Kind::Cd => (
                label(&t, &s),
                t.get_cd_tracks()
                    .replace("{{count}}", &s.tracks.max(cd.tracks).to_string())
                    .into(),
            ),
            Kind::Usb | Kind::Local if f.file.is_some() => (
                f.title.as_str().into(),
                described(&f.artist, &f.album, f.track, f.tracks).into(),
            ),
            _ => (label(&t, &s), Default::default()),
        }
    });
    d.set_source_title(title);
    d.set_source_detail(detail);
}

fn last(l: &Live) -> Option<usize> {
    let c = l.current.as_ref()?;
    sources::find(&l.sources, &c.path())
}

fn open(ui: &AppWindow, i: usize) {
    let Some(s) = LIVE.with_borrow(|l| l.sources.get(i).cloned()) else {
        return;
    };
    if s.unpicked() {
        return to_picker(ui);
    }
    let d = ui.global::<DabState>();
    d.set_picking(false);
    LIVE.with_borrow_mut(|l| l.current = Some(s.clone()));
    let view = view_of(s.kind);
    if d.get_view() != view {
        d.set_view(view);
        render(ui);
    }
    render_track(ui);
    render_sources(ui);
}

fn to_picker(ui: &AppWindow) {
    ui.global::<DabState>().set_picking(true);
    render_sources(ui);
}

/// The user picked the page, a start path still waiting for its source no longer counts.
pub fn chosen(ui: &AppWindow) {
    LIVE.with_borrow_mut(|l| l.wanted = None);
    match playing_source(ui) {
        Some(i) => open(ui, i),
        None => enter(ui),
    }
}

pub fn enter(ui: &AppWindow) {
    if ui.global::<DabState>().get_picking() {
        return render_sources(ui);
    }
    let (list, back) = LIVE.with_borrow(|l| (l.sources.clone(), last(l)));
    if let Some(i) = back {
        return open(ui, i);
    }
    match sources::entry(&list, playing_source(ui)) {
        Entry::Open(i) => open(ui, i),
        Entry::Picker => to_picker(ui),
    }
}

/// A page path from the API: the picker, one source, or the nav choice.
pub fn open_path(ui: &AppWindow, path: &str) {
    if path == sources::PICKER {
        return to_picker(ui);
    }
    match LIVE.with_borrow(|l| sources::find(&l.sources, path)) {
        Some(i) => open(ui, i),
        None => {
            enter(ui);
            LIVE.with_borrow_mut(|l| l.wanted = Some(path.to_owned()));
        }
    }
}

pub fn apply_sources(ui: &AppWindow, list: Vec<Source>) {
    let before = path(ui);
    let d = ui.global::<DabState>();
    let picking = d.get_picking();
    let (current, wanted) = LIVE.with_borrow_mut(|l| {
        l.sources = list;
        let wanted = l
            .wanted
            .as_deref()
            .and_then(|w| sources::find(&l.sources, w));
        if wanted.is_some() {
            l.wanted = None;
        }
        (last(l), wanted)
    });
    match (wanted, current) {
        (Some(i), _) => open(ui, i),
        _ if picking => render_sources(ui),
        (None, Some(i)) => open(ui, i),
        (None, None) => enter(ui),
    }
    if path(ui) != before {
        crate::report_page(ui);
    }
}

fn settle(ui: &AppWindow, before: &str) {
    let switched = LIVE.with_borrow_mut(|l| {
        let now = on_air(l);
        (std::mem::replace(&mut l.on_air, now) != now).then_some(now)
    });
    if let Some(now) = switched {
        let found = now.and_then(|view| {
            LIVE.with_borrow(|l| l.sources.iter().position(|s| view_of(s.kind) == view))
        });
        match found {
            Some(i) => open(ui, i),
            None => render_sources(ui),
        }
    }
    render(ui);
    if path(ui) != before {
        crate::report_page(ui);
    }
    tick(ui);
}

fn render(ui: &AppWindow) {
    let s = ui.global::<DabState>();
    let fm = s.get_view() == MediaSource::Fm;
    let Some(radios) = LIVE.with_borrow_mut(|l| l.radios.take()) else {
        return;
    };
    let RadioView {
        radio: d,
        logos,
        tuned_logo,
        slide,
    } = if fm { &radios.fm } else { &radios.dab };
    let t = ui.global::<MediaText>();
    let source = if fm {
        t.get_fm_source()
    } else {
        t.get_dab_source()
    };
    s.set_tunable(fm);
    s.set_active(d.active);
    s.set_title(d.title.clone().map_or_else(|| source.clone(), Into::into));
    s.set_source(source);
    s.set_text(d.text.as_str().into());
    s.set_ensemble(
        if d.title.is_some() {
            d.ensemble.as_str()
        } else {
            ""
        }
        .into(),
    );
    s.set_stereo(d.stereo);
    s.set_signal_bars(i32::from(d.signal_bars));
    s.set_has_tuned(d.title.is_some());
    s.set_favorite(d.tuned_favorite);
    s.set_has_slide(slide.is_some());
    if let Some(px) = slide {
        s.set_slide(Image::from_rgba8(px.clone()));
    }
    s.set_has_logo(tuned_logo.is_some());
    if let Some(px) = tuned_logo {
        s.set_logo(Image::from_rgba8(px.clone()));
    }
    s.set_initials(d.tuned_initials.as_str().into());
    s.set_badge(rgb(d.tuned_badge));
    show_stations(&s, fm, &d.stations, logos);
    s.set_tuned_index(d.tuned_index.map_or(-1, |i| i as i32));
    let (playing, tuned) = (
        d.playing,
        d.tuned
            .filter(|_| d.title.is_some())
            .map(|id| (id, d.tuned_favorite)),
    );
    LIVE.with_borrow_mut(|l| {
        l.radios = Some(radios);
        l.radio_playing = playing;
        l.radio_guess.settle(playing);
        l.tuned = tuned;
        if l.picked
            .is_some_and(|(id, _)| playing && l.tuned.is_some_and(|(t, _)| t == id))
        {
            l.picked = None;
            s.set_picked(-1);
        }
    });
}

fn station_row(st: &Station, logo: &Option<crate::media::Pixels>) -> StationData {
    StationData {
        id: st.id as i32,
        number: st.number as i32,
        label: st.label.as_str().into(),
        favorite: st.favorite,
        tuned: st.tuned,
        has_logo: logo.is_some(),
        logo: logo.clone().map(Image::from_rgba8).unwrap_or_default(),
        initials: st.initials.as_str().into(),
        badge: rgb(st.badge),
    }
}

fn show_stations(
    s: &DabState<'_>,
    fm: bool,
    stations: &[Station],
    logos: &[Option<crate::media::Pixels>],
) {
    let marks_only = |a: &Station, b: &Station| {
        (a.id, a.number, &a.label, &a.logo, &a.initials, a.badge)
            == (b.id, b.number, &b.label, &b.logo, &b.initials, b.badge)
    };
    let kept = LIVE.with_borrow_mut(|l| {
        let rows = l.rows.as_mut().filter(|r| r.fm == fm)?;
        if rows.stations == stations {
            return Some(());
        }
        if rows.stations.len() != stations.len()
            || !rows
                .stations
                .iter()
                .zip(stations)
                .all(|(a, b)| marks_only(a, b))
        {
            return None;
        }
        for (i, (old, new)) in rows.stations.iter().zip(stations).enumerate() {
            if old != new
                && let Some(mut row) = rows.model.row_data(i)
            {
                row.favorite = new.favorite;
                row.tuned = new.tuned;
                rows.model.set_row_data(i, row);
            }
        }
        rows.stations = stations.to_vec();
        Some(())
    });
    if kept.is_some() {
        return;
    }
    let model = Rc::new(VecModel::from(
        stations
            .iter()
            .zip(logos)
            .map(|(st, logo)| station_row(st, logo))
            .collect::<Vec<_>>(),
    ));
    s.set_stations(ModelRc::from(model.clone()));
    LIVE.with_borrow_mut(|l| {
        l.rows = Some(Rows {
            fm,
            stations: stations.to_vec(),
            model,
        });
    });
}

fn set_view(ui: &AppWindow, view: MediaSource) {
    let found = LIVE.with_borrow(|l| l.sources.iter().position(|s| view_of(s.kind) == view));
    match found {
        Some(i) => open(ui, i),
        None => {
            let d = ui.global::<DabState>();
            d.set_picking(false);
            d.set_view(view);
            render(ui);
        }
    }
    crate::report_page(ui);
}

pub fn path(ui: &AppWindow) -> String {
    if ui.global::<DabState>().get_picking() {
        return sources::PICKER.into();
    }
    LIVE.with_borrow(|l| l.current.as_ref().map(Source::path))
        .unwrap_or_else(|| "/media".into())
}

pub fn set_texts(ui: &AppWindow, tr: impl Fn(&str, &str) -> String) {
    let t = ui.global::<MediaText>();
    t.set_phone_source(tr("media.phoneSource", "Phone").into());
    t.set_dab_source(tr("media.dabSource", "DAB+").into());
    t.set_fm_source(tr("media.fmSource", "FM").into());
    t.set_line_source(tr("media.lineSource", "AUX").into());
    t.set_cd_source(tr("media.cdSource", "CD").into());
    t.set_usb_source(tr("media.usbSource", "USB").into());
    t.set_local_media(tr("media.localMedia", "Local").into());
    t.set_cd_tracks(tr("media.cdTracks", "{{count}} tracks").into());
    t.set_cd_track(tr("media.cdTrack", "Track {{n}}").into());
    t.set_sources_title(tr("settings.mediaSources", "Sources").into());
    t.set_no_stations(tr("media.noStations", "No stations yet").into());
    t.set_no_fm_stations(tr("media.noFmStations", "No stations yet").into());
    t.set_no_artwork(tr("media.noArtwork", "No Artwork").into());
    t.set_no_files(tr("media.noFiles", "No music here").into());
    render_sources(ui);
}

fn flash(ui: &AppWindow, which: Pressed) {
    let p = ui.global::<Press>();
    let set = move |p: &Press, on: bool| match which {
        Pressed::Play => p.set_play(on),
        Pressed::Next => p.set_next(on),
        Pressed::Prev => p.set_prev(on),
    };
    set(&p, true);
    let weak = ui.as_weak();
    Timer::single_shot(FLASH, move || {
        if let Some(ui) = weak.upgrade() {
            set(&ui.global::<Press>(), false);
        }
    });
}

pub fn pressed_feedback(ui: &AppWindow, which: Pressed) {
    flash(ui, which);
    if which == Pressed::Play && crate::video_ui::controls_on_screen(ui) {
        crate::video_ui::wake_mirror(ui);
    }
    let now = Instant::now();
    LIVE.with_borrow_mut(|l| match which {
        Pressed::Play
            if matches!(
                l.on_air,
                Some(MediaSource::Line | MediaSource::Cd | MediaSource::Files)
            ) => {}
        Pressed::Play if l.on_air.is_some() => l.radio_guess.toggle(l.radio_playing, now),
        Pressed::Play => l.playback.toggled(now),
        Pressed::Prev => l.playback.went_back(),
        Pressed::Next => {}
    });
    tick(ui);
}

pub(crate) fn step(ui: &AppWindow, steps: i32) {
    tick(ui);
    let view = ui.global::<DabState>().get_view();
    if matches!(view, MediaSource::Cd | MediaSource::Files) || ui.get_can_seek() {
        crate::keys_ui::seek_step(ui, steps as f32);
    }
}

pub(crate) fn act(ui: &AppWindow, client: &Client, which: Pressed, control: MediaControl) {
    pressed_feedback(ui, which);
    let d = ui.global::<DabState>();
    let view = d.get_view();
    if matches!(view, MediaSource::Cd | MediaSource::Files) {
        let files = view == MediaSource::Files;
        let t = LIVE.with_borrow(|l| shown_track(l, files));
        if !t.loaded {
            return;
        }
        client.act(match control {
            MediaControl::Next | MediaControl::Prev if t.active => Action::Media { control },
            MediaControl::Pause => pick(files, Action::CdPause, Action::FilesPause),
            MediaControl::PlayPause if t.playing => {
                pick(files, Action::CdPause, Action::FilesPause)
            }
            _ => pick(files, Action::CdResume, Action::FilesResume),
        });
        return;
    }
    if view == MediaSource::Line {
        let pause = match control {
            MediaControl::Pause => true,
            MediaControl::PlayPause => d.get_line_playing(),
            MediaControl::Play => false,
            MediaControl::Next | MediaControl::Prev => return,
        };
        client.act(if pause {
            Action::LinePause
        } else {
            Action::LineResume
        });
        return;
    }
    if !d.get_receiver() || view == MediaSource::Phone {
        client.act(Action::PhoneMedia { control });
        return;
    }
    let idle = LIVE.with_borrow(|l| l.on_air != Some(view));
    match view {
        MediaSource::Dab if idle => client.act(Action::DabResume),
        MediaSource::Fm if idle => client.act(Action::FmResume),
        _ => client.act(Action::Media { control }),
    }
}

pub fn wire(ui: &AppWindow, client: &Client) {
    let weak = ui.as_weak();
    let button = |which: Pressed, control: MediaControl| {
        let c = client.clone();
        let weak = weak.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            act(&ui, &c, which, control);
        }
    };
    ui.on_play_pause(button(Pressed::Play, MediaControl::PlayPause));
    ui.on_prev(button(Pressed::Prev, MediaControl::Prev));
    ui.on_next(button(Pressed::Next, MediaControl::Next));
    ui.on_seek({
        let (c, weak) = (client.clone(), weak.clone());
        move |f| {
            let view = weak.upgrade().map(|ui| ui.global::<DabState>().get_view());
            if let Some(view @ (MediaSource::Cd | MediaSource::Files)) = view {
                let files = view == MediaSource::Files;
                let ms = LIVE.with_borrow_mut(|l| {
                    let total = f64::from(shown_track(l, files).duration_ms);
                    let ms = total * f64::from(f);
                    l.track.seek(ms, Instant::now());
                    ms.round() as u32
                });
                if let Some(ui) = weak.upgrade() {
                    tick(&ui);
                }
                return c.act(pick(files, Action::CdSeek { ms }, Action::FilesSeek { ms }));
            }
            let position = LIVE.with_borrow_mut(|l| {
                let position = l.duration_ms * f64::from(f);
                l.playback.seek(position, Instant::now());
                position
            });
            if let Some(ui) = weak.upgrade() {
                tick(&ui);
            }
            c.act(Action::Seek {
                position_ms: position.round() as u32,
            });
        }
    });
    let d = ui.global::<DabState>();
    d.on_pick_source({
        let (c, weak) = (client.clone(), weak.clone());
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(source) = LIVE.with_borrow(|l| l.sources.get(i as usize).cloned()) else {
                return;
            };
            if source.unpicked() {
                return crate::pick_stick();
            }
            let kind = source.kind;
            LIVE.with_borrow_mut(|l| l.wanted = None);
            open(&ui, i as usize);
            let resume = |view, action| {
                set_view(&ui, view);
                c.act(action)
            };
            match kind {
                Kind::Phone => resume(MediaSource::Phone, Action::PhoneResume),
                Kind::Dab => resume(MediaSource::Dab, Action::DabResume),
                Kind::Fm => resume(MediaSource::Fm, Action::FmResume),
                Kind::Line => resume(MediaSource::Line, Action::LineResume),
                Kind::Cd => {
                    crate::report_page(&ui);
                    if !LIVE.with_borrow(|l| l.cd.playing) {
                        c.act(Action::CdResume);
                    }
                }
                Kind::Usb | Kind::Local => {
                    crate::report_page(&ui);
                    enter_files(&ui, &c);
                    follow(&ui);
                }
            }
        }
    });
    let track = |cd: Action, files: Action| {
        let (c, weak) = (client.clone(), weak.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let on_files = ui.global::<DabState>().get_view() == MediaSource::Files;
            c.act(pick(on_files, cd.clone(), files.clone()))
        }
    };
    d.on_track_shuffle_toggle(track(Action::CdShuffle, Action::FilesShuffle));
    d.on_track_repeat_cycle(track(Action::CdRepeat, Action::FilesRepeat));
    d.on_files_open({
        let (c, weak) = (client.clone(), weak.clone());
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let entry = LIVE.with_borrow(|l| {
                l.files
                    .folder
                    .as_ref()
                    .and_then(|f| f.entries.get(i as usize).cloned())
            });
            let Some(entry) = entry else { return };
            if entry.folder {
                return c.act(Action::FilesOpen { path: entry.path });
            }
            ui.global::<DabState>().set_files_browsing(false);
            follow(&ui);
            c.act(Action::FilesPlay { path: entry.path });
        }
    });
    d.on_files_up({
        let c = client.clone();
        move || {
            let parent =
                LIVE.with_borrow(|l| l.files.folder.as_ref().and_then(|f| f.parent.clone()));
            if let Some(path) = parent {
                c.act(Action::FilesOpen { path });
            }
        }
    });
    d.on_files_browse({
        let (c, weak) = (client.clone(), weak.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let d = ui.global::<DabState>();
            if d.get_files_browsing() {
                d.set_files_browsing(false);
            } else {
                browse(&ui, &c);
            }
            follow(&ui);
        }
    });
    d.on_cd_eject({
        let c = client.clone();
        move || c.act(Action::CdEject)
    });
    d.on_station_list({
        let weak = weak.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let path = match ui.global::<DabState>().get_view() {
                MediaSource::Fm => "/settings/general/fm/fm-stations",
                _ => "/settings/general/dab/dab-stations",
            };
            crate::open_path(&ui, path);
        }
    });
    d.on_to_picker({
        let weak = weak.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                LIVE.with_borrow_mut(|l| l.wanted = None);
                to_picker(&ui);
                crate::report_page(&ui);
            }
        }
    });
    d.on_pick({
        let (c, weak) = (client.clone(), weak.clone());
        move |id| {
            let Some(ui) = weak.upgrade() else { return };
            let id = id as u32;
            let d = ui.global::<DabState>();
            let (picked, tuned) =
                LIVE.with_borrow(|l| (l.picked.map(|(p, _)| p), l.tuned.map(|(t, _)| t)));
            if picked == Some(id) || (picked.is_none() && tuned == Some(id) && d.get_playing()) {
                LIVE.with_borrow_mut(|l| l.picked = None);
                d.set_picked(-1);
                pressed_feedback(&ui, Pressed::Play);
                return c.act(Action::DabPause);
            }
            LIVE.with_borrow_mut(|l| l.picked = Some((id, Instant::now() + PICK_HOLD)));
            d.set_picked(id as i32);
            tick(&ui);
            c.act(match d.get_view() {
                MediaSource::Fm => Action::FmPlay { khz: id },
                _ => Action::DabPlay { service_id: id },
            })
        }
    });
    d.on_toggle_favorite({
        let (c, weak) = (client.clone(), weak.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let Some((id, favorite)) = LIVE.with_borrow(|l| l.tuned) else {
                return;
            };
            let favorite = !favorite;
            c.act(match ui.global::<DabState>().get_view() {
                MediaSource::Fm => Action::FmFavorite { khz: id, favorite },
                _ => Action::DabFavorite {
                    service_id: id,
                    favorite,
                },
            })
        }
    });
}

fn under(path: Option<&str>, root: &str) -> bool {
    path.is_some_and(|p| match root {
        "" => p.is_empty(),
        r => std::path::Path::new(p).starts_with(r),
    })
}

fn browse(ui: &AppWindow, client: &Client) {
    let (root, here) = LIVE.with_borrow(|l| {
        (
            l.current.as_ref().map(|s| s.root.clone()),
            l.files.folder.as_ref().map(|f| f.path.clone()),
        )
    });
    let Some(root) = root else { return };
    ui.global::<DabState>().set_files_browsing(true);
    if !under(here.as_deref(), &root) {
        client.act(Action::FilesOpen { path: root });
    }
}

fn enter_files(ui: &AppWindow, client: &Client) {
    let (root, files) =
        LIVE.with_borrow(|l| (l.current.as_ref().map(|s| s.root.clone()), l.files.clone()));
    let playing_here = root.is_some_and(|r| r.is_empty() || under(files.file.as_deref(), &r));
    if files.active && playing_here {
        ui.global::<DabState>().set_files_browsing(false);
    } else {
        browse(ui, client);
    }
}
