// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use jiff::Timestamp;
use livi_core_proto::signals::Snapshot;
use livi_core_proto::state::{DabStation, FmStation, Navigation, NowPlaying, Protocol, State};
use livi_core_proto::vss::{self, paths as p};
use p::Cabin::Infotainment::Media::{Played, Radio};
use p::Cabin::Infotainment::Navigation::{Guidance, Route, SharedDestination};
use p::CurrentLocation::GNSSReceiver as Receiver;
use serde_json::{Value, json};

use super::viss::image_path;

const PLAYED: [(&str, &str); 11] = [
    (Played::Track, "/title"),
    (Played::Artist, "/artist"),
    (Played::Album, "/album"),
    (Played::App, "/app"),
    (Played::AppId, "/appBundle"),
    (Played::URI, "/item"),
    (Played::TrackNumber, "/track"),
    (Played::Position, "/elapsedMs"),
    (Played::Duration, "/durationMs"),
    (Played::IsShuffleOn, "/shuffle"),
    (Played::PlaybackRate, "/playing"),
];

const GUIDANCE: [(&str, &str); 29] = [
    (Guidance::App, "/appName"),
    (Guidance::ArrivalTimeText, "/etaText"),
    (Guidance::CurrentManeuvers, "/currentManeuvers"),
    (Guidance::Destination, "/destinationName"),
    (
        Guidance::DestinationTimeZoneOffset,
        "/destinationTimeZoneOffsetMinutes",
    ),
    (Guidance::DistanceToDestination, "/distanceToDestination"),
    (
        Guidance::DistanceToDestinationDisplay,
        "/distanceToDestinationDisplay",
    ),
    (
        Guidance::DistanceToDestinationDisplayUnit,
        "/distanceToDestinationUnits",
    ),
    (
        Guidance::DistanceToDestinationText,
        "/destinationDistanceText",
    ),
    (Guidance::DrivingSide, "/turnSide"),
    (Guidance::IsLaneGuidanceShown, "/laneGuidanceShown"),
    (Guidance::IsShownInApp, "/visibleInApp"),
    (Guidance::IsSupported, "/sourceSupportsRouteGuidance"),
    (Guidance::JunctionType, "/junctionType"),
    (Guidance::LaneGuidance, "/laneGuidance"),
    (Guidance::LaneGuidanceCount, "/laneGuidanceCount"),
    (Guidance::LaneGuidanceIndex, "/laneGuidanceIndex"),
    (Guidance::Maneuver, "/maneuverType"),
    (Guidance::ManeuverAngle, "/turnAngle"),
    (Guidance::ManeuverCount, "/maneuverCount"),
    (Guidance::ManeuverDistance, "/remainDistance"),
    (Guidance::ManeuverDistanceDisplay, "/remainDistanceDisplay"),
    (
        Guidance::ManeuverDistanceDisplayUnit,
        "/remainDistanceUnits",
    ),
    (Guidance::ManeuverDistanceText, "/maneuverDistanceText"),
    (Guidance::ManeuverState, "/orderType"),
    (Guidance::ManeuverText, "/maneuverText"),
    (Guidance::Maneuvers, "/maneuvers"),
    (Guidance::TimeToDestination, "/timeToDestination"),
    (Guidance::TimeToDestinationText, "/timeLeftText"),
];

const ROUTE: [&str; 22] = [
    Route::CurrentLeg,
    Route::Destination::Altitude,
    Route::Destination::Latitude,
    Route::Destination::Longitude,
    Route::GeodeticSystem,
    Route::IsSharingEnabled,
    Route::Legs,
    Route::Origin::Altitude,
    Route::Origin::Latitude,
    Route::Origin::Longitude,
    Route::RerouteReason,
    Route::SharingState,
    Route::State,
    SharedDestination::Address,
    SharedDestination::App,
    SharedDestination::EntryPoints,
    SharedDestination::Identifier,
    SharedDestination::Latitude,
    SharedDestination::Locale,
    SharedDestination::Longitude,
    SharedDestination::Name,
    SharedDestination::Radius,
];

const RECEIVER: [(&str, &str); 24] = [
    (Receiver::Agc, "/rf/agc"),
    (Receiver::AntennaPower, "/rf/antennaPower"),
    (Receiver::AntennaStatus, "/rf/antennaStatus"),
    (Receiver::BaudRate, "/baudRate"),
    (Receiver::Constellations, "/constellations"),
    (Receiver::Device, "/device"),
    (Receiver::Error, "/error"),
    (Receiver::Firmware, "/version/firmware"),
    (Receiver::FixQuality, "/fixQuality"),
    (Receiver::HDOP, "/hdop"),
    (Receiver::Hardware, "/version/hardware"),
    (Receiver::Jamming, "/rf/jamming"),
    (Receiver::JammingIndicator, "/rf/jammingIndicator"),
    (Receiver::Model, "/version/model"),
    (Receiver::Noise, "/rf/noise"),
    (Receiver::PDOP, "/pdop"),
    (Receiver::Protocol, "/version/protocol"),
    (Receiver::ReceiverTime, "/receiverTime"),
    (Receiver::Satellites, "/satellites"),
    (Receiver::Software, "/version/software"),
    (Receiver::SupportedConstellations, "/version/supported"),
    (Receiver::TimeZone, "/timezone"),
    (Receiver::VDOP, "/vdop"),
    (Receiver::VisibleSatelliteCount, "/satellitesVisible"),
];

fn fitted(path: &str, value: &Value) -> Value {
    let Some(signal) = vss::signal(path) else {
        return Value::Null;
    };
    let one = |v: &Value| match v {
        Value::Object(_) => v.to_string().into(),
        Value::Bool(on) if signal.datatype == vss::Datatype::Float => f64::from(*on).into(),
        Value::Number(n) if signal.datatype.bounds().is_some() => {
            n.as_f64().map(|n| n as i64).into()
        }
        _ => v.clone(),
    };
    let value = match value {
        Value::Array(items) if items.is_empty() => Value::Null,
        Value::Array(items) => items.iter().map(one).collect(),
        v => one(v),
    };
    if signal.check(&value).is_ok() {
        value
    } else {
        Value::Null
    }
}

fn put(out: &mut Snapshot, table: &[(&str, &str)], from: &Value) {
    for (path, at) in table {
        let value = from.pointer(at).unwrap_or(&Value::Null);
        out.insert((*path).into(), fitted(path, value));
    }
}

pub fn receiver(info: &Value) -> Snapshot {
    let mut out = Snapshot::new();
    put(&mut out, &RECEIVER, info);
    out
}

fn played(now: &NowPlaying, out: &mut Snapshot) {
    put(out, &PLAYED, &json!(now));
    let can = [
        (now.can.pause, "PAUSE"),
        (now.can.next, "NEXT"),
        (now.can.previous, "PREVIOUS"),
        (now.can.seek, "SEEK"),
        (now.can.shuffle, "SHUFFLE"),
        (now.can.repeat, "REPEAT"),
    ];
    let actions: Vec<&str> = can.iter().filter(|c| c.0).map(|c| c.1).collect();
    let repeat = json!(now.repeat).as_str().map(str::to_uppercase);
    for (path, value) in [
        (Played::Actions, fitted(Played::Actions, &json!(actions))),
        (Played::RepeatMode, repeat.into()),
        (
            Played::ArtworkURI,
            now.artwork.as_deref().map(image_path).into(),
        ),
    ] {
        out.insert(path.into(), value);
    }
}

fn guidance(nav: &Navigation, android_auto: bool, out: &mut Snapshot) {
    let none = Navigation::default();
    let active = nav.active == Some(true);
    let nav = if active { nav } else { &none };
    let (current, next) = if android_auto {
        (&None, &nav.road_name)
    } else {
        (&nav.road_name, &nav.after_road_name)
    };
    let arrival = nav
        .eta
        .and_then(|eta| Timestamp::from_second(eta as i64).ok())
        .map(|t| t.to_string());
    put(out, &GUIDANCE, &json!(nav));
    for (path, value) in [
        (Guidance::IsActive, active.into()),
        (Guidance::ArrivalTime, arrival.into()),
        (Guidance::CurrentRoad, current.clone().into()),
        (Guidance::ManeuverRoad, next.clone().into()),
        (
            Guidance::ImageURI,
            nav.image.as_deref().map(image_path).into(),
        ),
    ] {
        out.insert(path.into(), value);
    }
}

fn bare(st: &DabStation) -> DabStation {
    DabStation {
        logo: None,
        service_id: st.service_id,
        label: st.label.clone(),
        short_label: st.short_label.clone(),
        ensemble: st.ensemble.clone(),
        channel: st.channel.clone(),
        radio_dns: st.radio_dns.clone(),
        ..*st
    }
}

fn bare_fm(st: &FmStation) -> FmStation {
    FmStation {
        logo: None,
        name: st.name.clone(),
        ..*st
    }
}

#[derive(Default)]
pub struct Mirror {
    playing: Option<NowPlaying>,
    guidance: Option<(Navigation, bool)>,
    route: Option<Snapshot>,
    dab: Option<Vec<DabStation>>,
    fm: Option<Vec<FmStation>>,
}

impl Mirror {
    pub fn changed(&mut self, s: &State, out: &mut Snapshot) {
        if self.playing.as_ref() != Some(&s.now_playing) {
            played(&s.now_playing, out);
            self.playing = Some(s.now_playing.clone());
        }
        let android_auto = s.sessions.active == Some(Protocol::Androidauto);
        if !self
            .guidance
            .as_ref()
            .is_some_and(|(nav, aa)| *nav == s.navigation && *aa == android_auto)
        {
            guidance(&s.navigation, android_auto, out);
            self.guidance = Some((s.navigation.clone(), android_auto));
        }
        if self.route.as_ref() != Some(&s.route) {
            for path in ROUTE {
                out.insert(
                    path.into(),
                    fitted(path, s.route.get(path).unwrap_or(&Value::Null)),
                );
            }
            self.route = Some(s.route.clone());
        }
        out.insert(
            Radio::DabStation.into(),
            s.dab.station.or(s.dab.last_station).into(),
        );
        out.insert(
            Radio::FmStation.into(),
            s.fm.station.or(s.fm.last_station).into(),
        );
        let dab = Some(s.dab.stations.iter().map(bare).collect());
        if self.dab != dab {
            out.insert(
                Radio::DabStations.into(),
                fitted(Radio::DabStations, &json!(dab)),
            );
            self.dab = dab;
        }
        let fm = Some(s.fm.stations.iter().map(bare_fm).collect());
        if self.fm != fm {
            out.insert(
                Radio::FmStations.into(),
                fitted(Radio::FmStations, &json!(fm)),
            );
            self.fm = fm;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_field_of_the_guidance_is_mirrored() {
        let apart = ["active", "afterRoadName", "eta", "image", "roadName"];
        let nav = json!(Navigation::default());
        for key in nav.as_object().unwrap().keys() {
            let listed = GUIDANCE.iter().any(|(_, at)| at[1..] == *key);
            assert!(listed || apart.contains(&key.as_str()), "{key}");
        }
    }

    #[test]
    fn stations_go_out_without_their_logo() {
        let mut s = State::default();
        s.dab.last_station = Some(7);
        s.dab.stations = vec![DabStation {
            service_id: 7,
            label: "Radio".into(),
            short_label: String::new(),
            ensemble: String::new(),
            channel: "5C".into(),
            frequency_hz: 178_352_000,
            favorite: true,
            hidden: false,
            logo: Some("AAAA".into()),
            ..Default::default()
        }];
        s.fm.stations = vec![FmStation {
            khz: 98_100,
            logo: Some("AAAA".into()),
            ..Default::default()
        }];
        let mut mirror = Mirror::default();
        let mut out = Snapshot::new();
        mirror.changed(&s, &mut out);
        assert_eq!(out[Radio::DabStation], 7);
        let station = out[Radio::DabStations][0].as_str().unwrap();
        assert!(station.contains("\"favorite\":true") && !station.contains("AAAA"));
        let station = out[Radio::FmStations][0].as_str().unwrap();
        assert!(station.contains("98100") && !station.contains("AAAA"));
        let mut out = Snapshot::new();
        mirror.changed(&s, &mut out);
        assert!(!out.contains_key(Radio::DabStations), "nothing new");
        assert!(!out.contains_key(Radio::FmStations), "nothing new");
    }
}
