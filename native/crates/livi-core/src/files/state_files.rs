// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use livi_base::fs::{SHARED, write_atomic};
use livi_base::time::civil_from_days;
use livi_core_proto::signals::{self, Read};
use livi_core_proto::state::{NowPlaying, Player, State};
use livi_core_proto::vss::{self, paths as p};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use crate::radio::Band;
use crate::server::Core;
use crate::service::Serviced;

static CLIMATE: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(climate_paths);

pub const DIR: &str = "state";
const GONE: [&str; 8] = [
    "statusData.json",
    "climateData.json",
    "gpsData.json",
    "mediaData.json",
    "navigationData.json",
    "state/status.json",
    "state/media.json",
    "state/navigation.json",
];

struct Kind {
    name: &'static str,
    version: u32,
    pace: Duration,
}

const QUICK: Duration = Duration::from_millis(50);
const CLIMATE_FILE: Kind = Kind {
    name: "climate.json",
    version: 2,
    pace: QUICK,
};
const GPS: Kind = Kind {
    name: "gps.json",
    version: 4,
    pace: Duration::from_secs(1),
};
const RESUME: Kind = Kind {
    name: "resume.json",
    version: 1,
    pace: QUICK,
};
const VEHICLE: Kind = Kind {
    name: "vehicle.json",
    version: 2,
    pace: Duration::from_secs(1),
};
const SERVICE: Kind = Kind {
    name: "service.json",
    version: 1,
    pace: QUICK,
};
#[cfg(all(usb_host, feature = "sdr"))]
const SDR: Kind = Kind {
    name: "sdr.json",
    version: 1,
    pace: QUICK,
};

#[cfg(all(usb_host, feature = "sdr"))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Sdr {
    pub stations: Vec<livi_core_proto::state::DabStation>,
    pub last_station: Option<u32>,
    pub logos_answered: std::collections::BTreeSet<u32>,
    pub fm_stations: Vec<livi_core_proto::state::FmStation>,
    pub last_fm: Option<u32>,
    pub fm_logos_answered: std::collections::BTreeSet<u32>,
}

#[cfg(all(usb_host, feature = "sdr"))]
pub fn load_sdr(user_data: &Path) -> Sdr {
    payload_of(user_data, &SDR)
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

#[cfg(all(usb_host, feature = "sdr"))]
pub fn save_sdr(user_data: &Path, sdr: &Sdr) {
    write(
        &user_data.join(DIR).join(SDR.name),
        &render(SDR.version, sdr, SystemTime::now()),
    );
}

pub fn load_service(user_data: &Path) -> Serviced {
    payload_of(user_data, &SERVICE)
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

pub fn save_service(user_data: &Path, serviced: &Serviced) {
    write(
        &user_data.join(DIR).join(SERVICE.name),
        &render(SERVICE.version, serviced, SystemTime::now()),
    );
}

pub const KEPT_WHILE_PARKED: [&str; 15] = [
    p::Powertrain::FuelSystem::RelativeLevel,
    p::Powertrain::TractionBattery::StateOfCharge::Displayed,
    p::Powertrain::Range,
    p::Powertrain::FuelSystem::Range,
    p::Powertrain::TractionBattery::Range,
    p::Powertrain::FuelSystem::AverageConsumption,
    p::TraveledDistance,
    p::TripMeterReading,
    p::Powertrain::TractionBattery::StateOfCharge::CurrentEnergy,
    p::Powertrain::TractionBattery::NetCapacity,
    signals::TIRES[0],
    signals::TIRES[1],
    signals::TIRES[2],
    signals::TIRES[3],
    p::Exterior::AirTemperature,
];

const FIX: [&str; 5] = [
    p::CurrentLocation::Latitude,
    p::CurrentLocation::Longitude,
    p::CurrentLocation::Altitude,
    p::CurrentLocation::Heading,
    p::CurrentLocation::Timestamp,
];

fn kept_of(fields: &Map<String, Value>, kept: &[&str]) -> Map<String, Value> {
    kept.iter()
        .filter_map(|k| Some(((*k).to_string(), fields.get(*k)?.clone())))
        .filter(|(k, v)| !v.is_null() && vss::check(k, v).is_ok())
        .collect()
}

fn fix_of(fields: &Map<String, Value>) -> Option<Map<String, Value>> {
    let fix = kept_of(fields, &FIX);
    let (lat, lng) = (fix.num(FIX[0])?, fix.num(FIX[1])?);
    let valid = (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lng)
        && !(lat == 0.0 && lng == 0.0);
    valid.then_some(fix)
}

fn climate_paths() -> Vec<String> {
    livi_cp::vehicle_state::default_climate()
        .keys()
        .cloned()
        .collect()
}

#[derive(Serialize)]
struct File<'a, T: Serialize> {
    version: u32,
    timestamp: &'a str,
    payload: &'a T,
}

fn iso(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs();
    let (year, month, day) = civil_from_days((secs / 86_400) as i64);
    let rem = secs % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        d.subsec_millis()
    )
}

fn render<T: Serialize>(version: u32, payload: &T, now: SystemTime) -> String {
    let file = File {
        version,
        timestamp: &iso(now),
        payload,
    };
    let mut text = serde_json::to_string_pretty(&file).unwrap_or_default();
    text.push('\n');
    text
}

fn write(target: &Path, text: &str) {
    if let Err(e) = write_atomic(target, text, SHARED) {
        eprintln!("[core] {} not written: {e}", target.display());
    }
}

struct Writer {
    path: PathBuf,
    version: u32,
    pace: Duration,
    seen: Option<Value>,
}

impl Writer {
    fn new(user_data: &Path, kind: &Kind) -> Self {
        Self {
            path: user_data.join(DIR).join(kind.name),
            version: kind.version,
            pace: kind.pace,
            seen: None,
        }
    }

    async fn offer<T: Serialize>(&mut self, payload: Option<T>) {
        let Some(payload) = payload else { return };
        let value = serde_json::to_value(&payload).unwrap_or(Value::Null);
        if self.seen.as_ref() == Some(&value) {
            return;
        }
        write(
            &self.path,
            &render(self.version, &payload, SystemTime::now()),
        );
        self.seen = Some(value);
        tokio::time::sleep(self.pace).await;
    }
}

fn climate_of(state: &State) -> Option<Value> {
    let climate: Map<String, Value> = CLIMATE
        .iter()
        .filter_map(|k| Some((k.clone(), state.signals.get(k)?.clone())))
        .collect();
    (!climate.is_empty()).then_some(Value::Object(climate))
}

fn gps_of(state: &State) -> Option<Value> {
    let fix = fix_of(&state.signals).map(Value::Object);
    let mut receiver = (!state.gnss.is_null()).then(|| state.gnss.clone());
    if let Some(Value::Object(fields)) = &mut receiver {
        fields.remove("satellites");
    }
    (fix.is_some() || receiver.is_some()).then(|| json!({ "fix": fix, "receiver": receiver }))
}

fn vehicle_of(state: &State) -> Option<Value> {
    let kept = kept_of(&state.signals, &KEPT_WHILE_PARKED);
    (!kept.is_empty()).then_some(Value::Object(kept))
}

fn playing_band(s: &State) -> Option<Band> {
    if s.dab.active {
        Some(Band::Dab)
    } else if s.fm.active {
        Some(Band::Fm)
    } else {
        None
    }
}

type Payload = fn(&State) -> Option<Value>;

async fn follow(mut state: watch::Receiver<State>, mut writer: Writer, of: Payload) {
    loop {
        let payload = of(&state.borrow_and_update());
        writer.offer(payload).await;
        if state.changed().await.is_err() {
            return;
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Resume {
    ui_path: String,
    last_source: String,
    radio: Option<Band>,
    media: Option<NowPlaying>,
}

impl Resume {
    fn follow(&mut self, state: &State, path: &str) {
        self.ui_path = path.to_string();
        if path.starts_with("/media/") {
            self.last_source = path.to_string();
        }
        self.radio = playing_band(state);
        let now = &state.now_playing;
        self.media = match now.player {
            None => self.media.take(),
            Some(Player::Phone) => None,
            Some(Player::Dab | Player::Fm) => Some(NowPlaying {
                title: now.artist.clone().or_else(|| now.title.clone()),
                player: now.player,
                ..Default::default()
            }),
            Some(_) => Some(NowPlaying {
                title: now.title.clone(),
                artist: now.artist.clone(),
                album: now.album.clone(),
                duration_ms: now.duration_ms,
                elapsed_ms: now.elapsed_ms,
                playing: now.playing,
                player: now.player,
                item: now.item.clone(),
                track: now.track,
                ..Default::default()
            }),
        };
    }

    fn moved_on(&self, written: &Self) -> bool {
        let still = |r: &Self| {
            let mut r = r.clone();
            if let Some(media) = &mut r.media {
                media.elapsed_ms = None;
            }
            r
        };
        still(self) != still(written)
    }
}

fn ignition_off(s: &State) -> bool {
    s.signals.text(p::LowVoltageSystemState) == Some("OFF")
}

async fn resume(
    core: Arc<Core>,
    mut writer: Writer,
    mut now: Resume,
    mut leave: oneshot::Receiver<()>,
) {
    let mut state = core.hub.watch();
    let mut path = core.ui_path.subscribe();
    let mut written = None;
    let mut was_off = false;
    let mut leaving = false;
    loop {
        let off = {
            let s = state.borrow_and_update();
            now.follow(&s, &path.borrow_and_update());
            ignition_off(&s)
        };
        let turned_off = !std::mem::replace(&mut was_off, off) && off;
        if leaving || turned_off || written.as_ref().is_none_or(|w| now.moved_on(w)) {
            writer.offer(Some(&now)).await;
            written = Some(now.clone());
        }
        if leaving {
            return;
        }
        tokio::select! {
            asked = &mut leave => if asked.is_err() { return } else { leaving = true },
            changed = state.changed() => if changed.is_err() { return },
            changed = path.changed() => if changed.is_err() { return },
        }
    }
}

pub struct Leaving {
    ask: oneshot::Sender<()>,
    saved: JoinHandle<()>,
}

impl Leaving {
    pub async fn save(self) {
        let _ = self.ask.send(());
        let _ = self.saved.await;
    }
}

fn tidy(user_data: &Path) {
    for name in GONE {
        let old = user_data.join(name);
        if !old.exists() {
            continue;
        }
        match std::fs::remove_file(&old) {
            Ok(()) => println!("[core] removed {name}, LIVI no longer writes it"),
            Err(e) => eprintln!("[core] cannot remove {}: {e}", old.display()),
        }
    }
}

pub fn wanted() -> bool {
    std::env::var("LIVI_STATE_FILES").map_or(true, |v| v.trim() != "0")
}

pub fn start(core: &Arc<Core>, user_data: &Path) -> Leaving {
    tidy(user_data);
    let (ask, leave) = oneshot::channel();
    let saved = tokio::spawn(resume(
        core.clone(),
        Writer::new(user_data, &RESUME),
        resume_of(user_data),
        leave,
    ));
    let files: [(&Kind, Payload); 3] = [
        (&CLIMATE_FILE, climate_of),
        (&GPS, gps_of),
        (&VEHICLE, vehicle_of),
    ];
    for (kind, of) in files {
        tokio::spawn(follow(core.hub.watch(), Writer::new(user_data, kind), of));
    }
    Leaving { ask, saved }
}

fn resume_of(user_data: &Path) -> Resume {
    payload_of(user_data, &RESUME)
        .and_then(|r| serde_json::from_value(r).ok())
        .unwrap_or_default()
}

#[derive(Debug, Default, PartialEq)]
pub struct Saved {
    pub climate: Option<Map<String, Value>>,
    pub gps: Option<Map<String, Value>>,
    pub vehicle: Option<Map<String, Value>>,
    pub ui_path: Option<String>,
    pub last_source: Option<String>,
    pub radio: Option<Band>,
    pub media: Option<NowPlaying>,
}

fn payload_of(user_data: &Path, kind: &Kind) -> Option<Value> {
    let text = std::fs::read_to_string(user_data.join(DIR).join(kind.name)).ok()?;
    let mut file: Value = serde_json::from_str(&text).ok()?;
    if file.get("version")?.as_u64()? != u64::from(kind.version) {
        return None;
    }
    Some(file.get_mut("payload")?.take())
}

pub fn saved(user_data: &Path) -> Saved {
    let object = |v: Option<Value>| match v? {
        Value::Object(fields) => Some(fields),
        _ => None,
    };
    let gps = payload_of(user_data, &GPS).and_then(|mut f| f.get_mut("fix").map(Value::take));
    let vehicle = object(payload_of(user_data, &VEHICLE))
        .map(|v| kept_of(&v, &KEPT_WHILE_PARKED))
        .filter(|v| !v.is_empty());
    let climate = object(payload_of(user_data, &CLIMATE_FILE))
        .map(|c| {
            let kept: Vec<&str> = CLIMATE.iter().map(String::as_str).collect();
            kept_of(&c, &kept)
        })
        .filter(|c| !c.is_empty());
    let resume = resume_of(user_data);
    let some = |s: String| (!s.is_empty()).then_some(s);
    Saved {
        climate,
        gps: object(gps).as_ref().and_then(fix_of),
        vehicle,
        ui_path: some(resume.ui_path),
        last_source: some(resume.last_source),
        radio: resume.radio,
        media: resume.media,
    }
}

#[cfg(test)]
mod tests {
    use livi_core_proto::state::{Front, PerScreen};

    use super::*;
    use crate::files::config_file::defaults;
    use crate::files::config_file::tests::TempDir;

    fn state(signals: Value) -> State {
        with_gnss(signals, Value::Null)
    }

    fn with_gnss(signals: Value, gnss: Value) -> State {
        State {
            front: PerScreen {
                main: Front::Livi,
                cluster: Front::Livi,
                aux: Front::Livi,
            },
            sessions: Default::default(),
            now_playing: Default::default(),
            audio: None,
            video_playback: None,
            video_tracks: Default::default(),
            video_caption: String::new(),
            signals: signals.as_object().cloned().unwrap_or_default(),
            gnss,
            navigation: Default::default(),
            route: Default::default(),
            system: Default::default(),
            devices: Default::default(),
            update: Default::default(),
            cluster: Default::default(),
            dab: Default::default(),
            fm: Default::default(),
            line: Default::default(),
            cd: Default::default(),
            files: Default::default(),
            library: Default::default(),
            interaction: None,
            cameras: Vec::new(),
            api_token: None,
            mfi: Default::default(),
            config: defaults(),
        }
    }

    fn read(dir: &TempDir, name: &str) -> Value {
        let text = std::fs::read_to_string(dir.0.join(DIR).join(name)).unwrap();
        assert!(text.ends_with("}\n"));
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn dates_are_written_in_utc() {
        assert_eq!(iso(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            iso(UNIX_EPOCH + Duration::from_secs(951_782_400)),
            "2000-02-29T00:00:00.000Z"
        );
        let at = UNIX_EPOCH + Duration::from_millis(1_759_687_200_123);
        assert_eq!(
            serde_json::from_str::<Value>(&render(3, &json!({ "a": 1 }), at)).unwrap(),
            json!({ "version": 3, "timestamp": "2025-10-05T18:00:00.123Z", "payload": { "a": 1 } })
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_file_is_written_when_its_payload_changes() {
        let dir = TempDir::new();
        let mut writer = Writer::new(&dir.0, &CLIMATE_FILE);
        writer.offer(None::<Value>).await;
        assert!(!dir.0.join(DIR).exists());
        writer
            .offer(Some(json!({ p::Cabin::HVAC::IsAuto: true })))
            .await;
        let first = read(&dir, "climate.json");
        assert_eq!(
            (&first["version"], &first["payload"]),
            (&json!(2), &json!({ p::Cabin::HVAC::IsAuto: true }))
        );
        std::fs::remove_file(dir.0.join(DIR).join("climate.json")).unwrap();
        writer
            .offer(Some(json!({ p::Cabin::HVAC::IsAuto: true })))
            .await;
        assert!(
            !dir.0.join(DIR).join("climate.json").exists(),
            "the same payload is not rewritten"
        );
        writer
            .offer(Some(json!({ p::Cabin::HVAC::IsAuto: false })))
            .await;
        assert_eq!(
            read(&dir, "climate.json")["payload"][p::Cabin::HVAC::IsAuto],
            false
        );
    }

    #[test]
    fn each_file_takes_its_part_of_the_state() {
        let empty = state(json!({}));
        assert_eq!(climate_of(&empty), None);
        assert_eq!(gps_of(&empty), None);

        let full = with_gnss(
            json!({
                p::Cabin::HVAC::IsAuto: true,
                p::Speed: 50,
                FIX[0]: 48.1,
                FIX[1]: 11.5,
            }),
            json!({ "connected": true, "satellites": [{ "id": 4 }] }),
        );
        assert_eq!(
            climate_of(&full),
            Some(json!({ p::Cabin::HVAC::IsAuto: true }))
        );
        assert_eq!(
            gps_of(&full),
            Some(json!({
                "fix": { FIX[0]: 48.1, FIX[1]: 11.5 },
                "receiver": { "connected": true }
            }))
        );
        let receiver_only = with_gnss(
            json!({ FIX[0]: 0.0, FIX[1]: 0.0 }),
            json!({ "connected": false }),
        );
        assert_eq!(gps_of(&receiver_only).unwrap()["fix"], Value::Null);
    }

    #[test]
    fn the_next_start_reads_climate_and_the_last_fix_back() {
        let dir = TempDir::new();
        assert_eq!(saved(&dir.0), Saved::default());
        let at = UNIX_EPOCH;
        write(
            &dir.0.join(DIR).join("climate.json"),
            &render(
                2,
                &json!({ p::Cabin::HVAC::IsAuto: false, "auto": true }),
                at,
            ),
        );
        let gps = json!({ "fix": { FIX[0]: 48.1, FIX[1]: 11.5 }, "receiver": null });
        write(&dir.0.join(DIR).join("gps.json"), &render(4, &gps, at));
        let back = saved(&dir.0);
        assert_eq!(
            back.climate.map(Value::Object),
            Some(json!({ p::Cabin::HVAC::IsAuto: false }))
        );
        assert_eq!(
            back.gps.map(Value::Object),
            Some(json!({ FIX[0]: 48.1, FIX[1]: 11.5 }))
        );

        let nowhere = json!({ "fix": { FIX[0]: 0.0, FIX[1]: 0.0 } });
        write(&dir.0.join(DIR).join("gps.json"), &render(4, &nowhere, at));
        assert_eq!(saved(&dir.0).gps, None, "0,0 is no fix");

        write(&dir.0.join(DIR).join("gps.json"), &render(3, &gps, at));
        std::fs::write(dir.0.join(DIR).join("climate.json"), "{ broken").unwrap();
        assert_eq!(
            saved(&dir.0),
            Saved::default(),
            "another version or broken JSON counts as none"
        );
        write(
            &dir.0.join(DIR).join("climate.json"),
            &render(2, &json!([1]), at),
        );
        assert_eq!(saved(&dir.0).climate, None);
    }

    #[test]
    fn the_next_start_reads_page_source_and_track_back() {
        let dir = TempDir::new();
        let mut s = State::default();
        s.dab.active = true;
        s.now_playing = NowPlaying {
            title: Some("Song".into()),
            player: Some(Player::Cd),
            item: Some("disc-1".into()),
            track: Some(3),
            elapsed_ms: Some(61_000.0),
            artwork: Some("AAAA".into()),
            ..Default::default()
        };
        let mut now = Resume::default();
        now.follow(&s, "/media/cd");
        now.follow(&s, "/settings");
        write(
            &dir.0.join(DIR).join("resume.json"),
            &render(RESUME.version, &now, UNIX_EPOCH),
        );
        let back = saved(&dir.0);
        assert_eq!(back.ui_path.as_deref(), Some("/settings"));
        assert_eq!(back.last_source.as_deref(), Some("/media/cd"));
        assert_eq!(back.radio, Some(Band::Dab));
        let media = back.media.unwrap();
        assert_eq!((media.track, media.elapsed_ms), (Some(3), Some(61_000.0)));
        assert_eq!(media.artwork, None, "a cover is read from the source");

        let written = now.clone();
        s.now_playing.elapsed_ms = Some(171_000.0);
        now.follow(&s, "/settings");
        assert!(!now.moved_on(&written), "playing on is not worth a write");
        s.now_playing.track = Some(4);
        now.follow(&s, "/settings");
        assert!(now.moved_on(&written));

        s.now_playing.player = None;
        now.follow(&s, "/settings");
        assert!(now.media.is_some(), "nothing on air keeps the last one");
        s.now_playing.player = Some(Player::Phone);
        now.follow(&s, "/settings");
        assert_eq!(now.media, None, "a phone brings its own");
    }

    #[tokio::test(start_paused = true)]
    async fn the_position_is_kept_at_ignition_off_and_on_leaving() {
        let dir = TempDir::new();
        let core = crate::vehicle::api::tests::core(&dir, defaults());
        let at = |ms: f64| core.hub.update(|s| s.now_playing.elapsed_ms = Some(ms));
        let supply = |v: &str| {
            core.hub.update(|s| {
                s.signals.insert(p::LowVoltageSystemState.into(), v.into());
            })
        };
        let kept = async || {
            tokio::time::sleep(Duration::from_millis(200)).await;
            saved(&dir.0).media.and_then(|m| m.elapsed_ms)
        };
        core.hub.update(|s| s.now_playing.player = Some(Player::Cd));
        at(1_000.0);
        supply("ON");
        let leaving = start(&core, &dir.0);
        assert_eq!(kept().await, Some(1_000.0));
        at(60_000.0);
        assert_eq!(kept().await, Some(1_000.0));
        supply("ACC");
        assert_eq!(kept().await, Some(1_000.0), "the radio plays on");
        supply("OFF");
        assert_eq!(kept().await, Some(60_000.0));
        at(61_000.0);
        assert_eq!(
            kept().await,
            Some(60_000.0),
            "only the change to off counts"
        );
        supply("ON");
        at(62_000.0);
        assert_eq!(kept().await, Some(60_000.0));
        supply("OFF");
        assert_eq!(kept().await, Some(62_000.0), "every time");
        at(63_000.0);
        leaving.save().await;
        assert_eq!(saved(&dir.0).media.unwrap().elapsed_ms, Some(63_000.0));
        core.hub.update(|s| s.now_playing = NowPlaying::default());
        assert_eq!(kept().await, Some(63_000.0), "closing down changes nothing");
    }

    #[test]
    fn the_vehicle_file_keeps_what_a_parked_car_keeps() {
        assert_eq!(vehicle_of(&state(json!({ p::Speed: 50 }))), None);
        let driving = state(json!({
            p::Powertrain::FuelSystem::RelativeLevel: 42,
            p::Powertrain::Range: 380_500,
            p::TraveledDistance: 123_456_000,
            p::Speed: 50,
            signals::TIRES[0]: 240,
            p::Powertrain::CombustionEngine::Speed: 900
        }));
        assert_eq!(
            vehicle_of(&driving),
            Some(json!({
                p::Powertrain::FuelSystem::RelativeLevel: 42,
                p::Powertrain::Range: 380_500,
                p::TraveledDistance: 123_456_000,
                signals::TIRES[0]: 240
            }))
        );
    }

    #[test]
    fn the_next_start_reads_the_vehicle_back() {
        let dir = TempDir::new();
        let path = dir.0.join(DIR).join("vehicle.json");
        let left = json!({
            p::Powertrain::FuelSystem::RelativeLevel: 42,
            p::TraveledDistance: 123_456_000,
            p::Powertrain::CombustionEngine::Speed: 900,
            p::Powertrain::Range: null,
            signals::TIRES[1]: "low"
        });
        write(&path, &render(2, &left, UNIX_EPOCH));
        assert_eq!(
            saved(&dir.0).vehicle.map(Value::Object),
            Some(json!({
                p::Powertrain::FuelSystem::RelativeLevel: 42,
                p::TraveledDistance: 123_456_000
            }))
        );

        let rpm = json!({ p::Powertrain::CombustionEngine::Speed: 900 });
        write(&path, &render(2, &rpm, UNIX_EPOCH));
        assert_eq!(saved(&dir.0).vehicle, None, "nothing kept counts as none");
        write(&path, &render(1, &left, UNIX_EPOCH));
        assert_eq!(saved(&dir.0).vehicle, None);
    }

    #[test]
    fn the_files_from_before_go() {
        let dir = TempDir::new();
        for name in ["statusData.json", "mediaData.json", "config.json"] {
            std::fs::write(dir.0.join(name), "{}").unwrap();
        }
        tidy(&dir.0);
        assert!(!dir.0.join("statusData.json").exists());
        assert!(!dir.0.join("mediaData.json").exists());
        assert!(dir.0.join("config.json").exists());
    }

    #[cfg(all(usb_host, feature = "sdr"))]
    #[test]
    fn the_station_list_lives_in_sdr_json() {
        use livi_core_proto::state::{DabStation, FmStation};

        let dir = TempDir::new();
        assert_eq!(load_sdr(&dir.0), Sdr::default());
        let sdr = Sdr {
            stations: vec![DabStation {
                service_id: 0xd210,
                label: "Dlf".into(),
                short_label: "Dlf".into(),
                ensemble: "DR Deutschland".into(),
                channel: "5C".into(),
                frequency_hz: 178_352_000,
                favorite: false,
                hidden: false,
                radio_dns: Some("0.d210.10bc.de0".into()),
                logo: None,
            }],
            last_station: Some(0xd210),
            logos_answered: [0xd210].into(),
            fm_stations: vec![FmStation {
                khz: 98_100,
                name: "NDR 2".into(),
                pi: Some(0xd3c2),
                favorite: true,
                hidden: false,
                ecc: Some(0xe0),
                logo: None,
            }],
            last_fm: Some(98_100),
            fm_logos_answered: [0xd3c2].into(),
        };
        save_sdr(&dir.0, &sdr);
        let file = read(&dir, "sdr.json");
        assert_eq!(file["version"], 1);
        assert_eq!(file["payload"]["lastStation"], 0xd210);
        assert_eq!(file["payload"]["stations"][0]["channel"], "5C");
        assert_eq!(file["payload"]["fmStations"][0]["khz"], 98_100);
        assert_eq!(load_sdr(&dir.0), sdr);

        std::fs::write(dir.0.join(DIR).join("sdr.json"), "{ broken").unwrap();
        assert_eq!(load_sdr(&dir.0), Sdr::default());
    }
}
