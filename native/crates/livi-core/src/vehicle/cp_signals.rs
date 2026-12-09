// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::config::EvConnectorType;
use livi_core_proto::signals::{self, Gear, Read, Snapshot};
use livi_core_proto::vss::paths as p;
use livi_cp::helper_sock::HelperSock;
use livi_cp::manager::{CpCmd, CpHandle};
use livi_cp::vehicle_state::{GAUGE_PATHS, Notice, default_climate};
use serde_json::{Map, Value};

use crate::gnss::nmea::{self, Position};
use crate::vehicle::aa_signals::{LOW_FUEL_PCT, fuel_pct};

const RANGE: &str = p::Powertrain::Range;
const RANGE_FUEL: &str = p::Powertrain::FuelSystem::Range;
const RANGE_ELECTRIC: &str = p::Powertrain::TractionBattery::Range;
const RANGE_MAX: &str = p::Powertrain::TractionBattery::MaxRange;
const AMBIENT: &str = p::Exterior::AirTemperature;
const CAPACITY: &str = p::Powertrain::TractionBattery::NetCapacity;
const ENERGY: &str = p::Powertrain::TractionBattery::StateOfCharge::CurrentEnergy;
const CHARGING: &str = p::Powertrain::TractionBattery::Charging::IsCharging;
const INLET: &str = p::Powertrain::TractionBattery::Charging::ActiveInletType;

const VEHICLE_STATUS: [&str; 11] = [
    RANGE,
    AMBIENT,
    p::Powertrain::FuelSystem::RelativeLevel,
    p::Powertrain::TractionBattery::StateOfCharge::Displayed,
    RANGE_FUEL,
    RANGE_ELECTRIC,
    CAPACITY,
    ENERGY,
    CHARGING,
    INLET,
    RANGE_MAX,
];

const GPS: [&str; 7] = [
    p::CurrentLocation::Latitude,
    p::CurrentLocation::Longitude,
    p::CurrentLocation::Altitude,
    p::CurrentLocation::Heading,
    p::CurrentLocation::Speed,
    p::CurrentLocation::Timestamp,
    p::CurrentLocation::HorizontalAccuracy,
];

const NOTICE: [&str; 4] = [
    p::Cabin::Infotainment::HMI::Notification::IsOpen,
    p::Cabin::Infotainment::HMI::Notification::Title,
    p::Cabin::Infotainment::HMI::Notification::Text,
    p::Cabin::Infotainment::HMI::Notification::Symbol,
];

pub struct CpSignals {
    helper: HelperSock,
    limited_ui: Option<bool>,
    video_allowed: Option<bool>,
    climate: Vec<String>,
    phone: Snapshot,
}

fn km(meters: f64) -> Value {
    ((meters / 1000.0).round().clamp(0.0, 65535.0) as u32).into()
}

fn wh(kwh: f64) -> Value {
    ((kwh * 1000.0).round().clamp(0.0, f64::from(u32::MAX)) as u32).into()
}

fn connector(inlet: &str) -> Option<u8> {
    Some(match signals::connector(inlet)? {
        EvConnectorType::Combo1 => 0,
        EvConnectorType::Combo2 => 1,
        EvConnectorType::J1772 => 2,
        EvConnectorType::Chademo => 3,
        EvConnectorType::Mennekes => 4,
        EvConnectorType::Gbt => 5,
        EvConnectorType::TeslaSupercharger => 7,
        _ => return None,
    })
}

impl CpSignals {
    pub fn new(helper: HelperSock) -> Self {
        Self {
            helper,
            limited_ui: None,
            video_allowed: None,
            climate: default_climate().keys().cloned().collect(),
            phone: Snapshot::new(),
        }
    }

    pub fn phone_shows(&mut self, climate: &Map<String, Value>) {
        self.phone.extend(climate.clone());
    }

    pub fn follow(&mut self, prev: &Snapshot, next: &Snapshot, cp: &CpHandle) {
        if next.changed(prev, &signals::GEAR)
            && let Some(g) = signals::gear(next)
        {
            let limited = !matches!(g, Gear::Neutral | Gear::Park);
            if self.limited_ui != Some(limited) {
                self.limited_ui = Some(limited);
                cp.send(CpCmd::LimitedUi(limited));
            }
            let parked = g == Gear::Park;
            if self.video_allowed != Some(parked) {
                self.video_allowed = Some(parked);
                cp.send(CpCmd::VideoAllowed(parked));
            }
        }
        if next.changed(prev, &VEHICLE_STATUS) {
            self.vehicle_status(next);
        }
        let gauges: Map<String, Value> = GAUGE_PATHS
            .iter()
            .filter(|k| next.changed(prev, &[k]))
            .map(|k| {
                (
                    (*k).to_string(),
                    next.get(*k).cloned().unwrap_or(Value::Null),
                )
            })
            .collect();
        if !gauges.is_empty() {
            cp.send(CpCmd::Gauges(gauges));
        }
        if next.changed(prev, &GPS)
            && let (Some(lat), Some(lng)) = (next.num(GPS[0]), next.num(GPS[1]))
        {
            let nmea = nmea::encode(&Position {
                lat,
                lng,
                alt: next.num(GPS[2]),
                heading: next.num(GPS[3]),
                speed_ms: next.num(GPS[4]),
                fix_ms: next
                    .text(GPS[5])
                    .and_then(signals::unix_ms)
                    .map(|ms| ms as f64),
                accuracy_m: next.num(GPS[6]),
            });
            let helper = self.helper.clone();
            tokio::spawn(async move { helper.send_location(&nmea).await });
        }
        if next.changed(prev, &NOTICE) {
            let text = |path: &str| next.text(path).unwrap_or_default().to_string();
            let notice = (next.flag(NOTICE[0]) == Some(true)).then(|| Notice {
                title: text(NOTICE[1]),
                text: text(NOTICE[2]),
                symbol: text(NOTICE[3]),
            });
            cp.send(CpCmd::Notification(notice));
        }
        let changes: Map<String, Value> = self
            .climate
            .iter()
            .filter(|path| next.changed(prev, &[path]))
            .filter_map(|path| {
                let v = next.get(path.as_str())?;
                (self.phone.get(path.as_str()) != Some(v)).then(|| (path.clone(), v.clone()))
            })
            .collect();
        if !changes.is_empty() {
            self.phone.extend(changes.clone());
            cp.send(CpCmd::Climate(changes));
        }
    }

    fn vehicle_status(&self, next: &Snapshot) {
        let mut status = Map::new();
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                status.insert(key.into(), value);
            }
        };
        put("range", next.num(RANGE).map(km));
        put("rangeFuel", next.num(RANGE_FUEL).map(km));
        put("rangeElectric", next.num(RANGE_ELECTRIC).map(km));
        put(
            "outsideTemperature",
            next.num(AMBIENT).map(|c| (c.round() as i64).into()),
        );
        let pct = fuel_pct(next);
        put("rangeWarning", pct.map(|pct| (pct < LOW_FUEL_PCT).into()));
        let capacity = next.num(CAPACITY).filter(|c| *c > 0.0);
        let level = next.num(ENERGY).or_else(|| Some(pct? / 100.0 * capacity?));
        put("batteryMinWh", capacity.map(|_| 0.into()));
        put("batteryMaxWh", capacity.map(wh));
        put("batteryWh", level.map(wh));
        let thousandths = |pct: f64| Value::from((pct.clamp(0.0, 100.0) * 1000.0).round() as u32);
        put("batteryPercentE3", pct.map(thousandths));
        put("charging", next.flag(CHARGING).map(Value::from));
        put(
            "activeConnector",
            next.text(INLET).and_then(connector).map(Value::from),
        );
        put("rangeMaxElectric", next.num(RANGE_MAX).map(km));
        if !status.is_empty() {
            let helper = self.helper.clone();
            let status = Value::Object(status);
            tokio::spawn(async move { helper.send_vehicle_status(&status).await });
        }
    }

    pub fn video_allowed(&self) -> bool {
        self.video_allowed != Some(false)
    }

    pub fn hydrate(&mut self, snap: &Snapshot, cp: &CpHandle) {
        self.limited_ui = None;
        self.video_allowed = None;
        self.phone.clear();
        self.follow(&Snapshot::new(), snap, cp);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;
    use tokio::sync::mpsc;

    use super::*;
    use crate::files::config_file::tests::TempDir;

    fn obj(v: Value) -> Snapshot {
        v.as_object().cloned().unwrap_or_default()
    }

    fn helper(dir: &TempDir) -> (HelperSock, mpsc::UnboundedReceiver<String>) {
        let path = dir.0.join("cp-bt.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (rd, mut wr) = stream.into_split();
                let mut line = String::new();
                let _ = BufReader::new(rd).read_line(&mut line).await;
                let _ = tx.send(line.trim_end().to_string());
                let _ = wr.write_all(b"{\"ok\":true}\n").await;
            }
        });
        (HelperSock::new(path), rx)
    }

    async fn next(rx: &mut mpsc::UnboundedReceiver<String>) -> String {
        tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
    }

    fn other(
        cmds: &mut mpsc::UnboundedReceiver<CpCmd>,
    ) -> Result<CpCmd, mpsc::error::TryRecvError> {
        loop {
            match cmds.try_recv() {
                Ok(CpCmd::Gauges(_)) => continue,
                other => return other,
            }
        }
    }

    const FUEL: &str = p::Powertrain::FuelSystem::RelativeLevel;

    #[tokio::test]
    async fn vehicle_status_reaches_the_phone() {
        let dir = TempDir::new();
        let (sock, mut lines) = helper(&dir);
        let (tx, mut cmds) = mpsc::unbounded_channel();
        let cp = CpHandle::from_sender(tx);
        let mut t = CpSignals::new(sock);
        let first = obj(json!({ RANGE: 70_000_400, AMBIENT: -3.6, FUEL: 9 }));
        t.follow(&Snapshot::new(), &first, &cp);
        assert_eq!(
            next(&mut lines).await,
            r#"vehicle-status {"batteryPercentE3":9000,"outsideTemperature":-4,"range":65535,"rangeWarning":true}"#
        );
        assert!(other(&mut cmds).is_err());

        let hybrid = obj(json!({ RANGE_FUEL: 512_600, RANGE_ELECTRIC: 41_200 }));
        t.follow(&first, &hybrid, &cp);
        assert_eq!(
            next(&mut lines).await,
            r#"vehicle-status {"rangeElectric":41,"rangeFuel":513}"#
        );

        let ev = obj(json!({
            CAPACITY: 77,
            p::Powertrain::TractionBattery::StateOfCharge::Displayed: 50,
            CHARGING: true,
            INLET: "IEC_TYPE_2_CCS_DC",
            RANGE_MAX: 520_400
        }));
        t.follow(&first, &ev, &cp);
        assert_eq!(
            next(&mut lines).await,
            r#"vehicle-status {"activeConnector":1,"batteryMaxWh":77000,"batteryMinWh":0,"batteryPercentE3":50000,"batteryWh":38500,"charging":true,"rangeMaxElectric":520,"rangeWarning":false}"#,
            "the level comes from the charge and the capacity when the car does not tell it"
        );

        let fix = obj(json!({
            GPS[0]: 1.0, GPS[1]: 1.0, GPS[5]: "2025-10-05T12:04:05Z"
        }));
        t.follow(&first, &fix, &cp);
        assert!(next(&mut lines).await.starts_with("location "));
    }

    #[test]
    fn gauges_carry_the_changed_paths() {
        let (tx, mut cmds) = mpsc::unbounded_channel();
        let cp = CpHandle::from_sender(tx);
        let mut t = CpSignals::new(HelperSock::new("/nonexistent/cp-bt.sock"));
        let first = obj(json!({ p::Speed: 50 }));
        t.follow(&Snapshot::new(), &first, &cp);
        assert_eq!(
            cmds.try_recv(),
            Ok(CpCmd::Gauges(obj(json!({ p::Speed: 50 }))))
        );
        t.follow(&first, &Snapshot::new(), &cp);
        assert_eq!(
            cmds.try_recv(),
            Ok(CpCmd::Gauges(obj(json!({ p::Speed: null })))),
            "a cleared signal goes out as null"
        );
    }

    #[test]
    fn a_notification_opens_with_its_fields_and_closes() {
        let (tx, mut cmds) = mpsc::unbounded_channel();
        let cp = CpHandle::from_sender(tx);
        let mut t = CpSignals::new(HelperSock::new("/nonexistent/cp-bt.sock"));
        let open = obj(json!({
            NOTICE[1]: "Frost", NOTICE[2]: "Glätte möglich", NOTICE[3]: "snowflake", NOTICE[0]: true
        }));
        t.follow(&Snapshot::new(), &open, &cp);
        let frost = Notice {
            title: "Frost".into(),
            text: "Glätte möglich".into(),
            symbol: "snowflake".into(),
        };
        assert_eq!(
            other(&mut cmds),
            Ok(CpCmd::Notification(Some(frost.clone())))
        );
        t.follow(&open, &open, &cp);
        assert!(other(&mut cmds).is_err(), "unchanged, nothing new");

        let mut closed = open.clone();
        closed.insert(NOTICE[0].into(), json!(false));
        t.follow(&open, &closed, &cp);
        assert_eq!(other(&mut cmds), Ok(CpCmd::Notification(None)));

        t.hydrate(&open, &cp);
        let reopened = std::iter::from_fn(|| cmds.try_recv().ok())
            .any(|c| c == CpCmd::Notification(Some(frost.clone())));
        assert!(reopened, "a new session shows the open notification");
    }

    #[test]
    fn climate_goes_to_the_phone_unless_the_phone_shows_it_already() {
        let (tx, mut cmds) = mpsc::unbounded_channel();
        let cp = CpHandle::from_sender(tx);
        let mut t = CpSignals::new(HelperSock::new("/nonexistent/cp-bt.sock"));
        let on = p::Cabin::HVAC::IsOn;
        let auto = p::Cabin::HVAC::IsAuto;
        let first = obj(json!({ on: true, auto: true }));
        t.hydrate(&first, &cp);
        assert_eq!(
            other(&mut cmds),
            Ok(CpCmd::Climate(obj(json!({ on: true, auto: true }))))
        );

        t.phone_shows(&obj(json!({ auto: false })));
        let second = obj(json!({ on: true, auto: false }));
        t.follow(&first, &second, &cp);
        assert!(
            other(&mut cmds).is_err(),
            "the phone's own setting does not go back to it"
        );

        let third = obj(json!({ on: false, auto: false }));
        t.follow(&second, &third, &cp);
        assert_eq!(
            other(&mut cmds),
            Ok(CpCmd::Climate(obj(json!({ on: false }))))
        );
        let fourth = obj(json!({ on: false, auto: true }));
        t.follow(&third, &fourth, &cp);
        assert_eq!(
            other(&mut cmds),
            Ok(CpCmd::Climate(obj(json!({ auto: true })))),
            "the car turned back what the phone had set"
        );
    }

    #[test]
    fn park_and_neutral_lift_the_limited_ui_and_only_park_allows_video() {
        let (tx, mut cmds) = mpsc::unbounded_channel();
        let cp = CpHandle::from_sender(tx);
        let mut t = CpSignals::new(HelperSock::new("/nonexistent/cp-bt.sock"));
        let gear = p::Powertrain::Transmission::SelectedGear;
        let mut prev = Snapshot::new();
        let mut step = |next: Value| {
            let next = obj(next);
            t.follow(&prev, &next, &cp);
            prev = next;
        };
        step(json!({ gear: 126 }));
        assert_eq!(other(&mut cmds), Ok(CpCmd::LimitedUi(false)));
        assert_eq!(other(&mut cmds), Ok(CpCmd::VideoAllowed(true)));
        step(json!({ gear: 127 }));
        assert_eq!(other(&mut cmds), Ok(CpCmd::LimitedUi(true)));
        assert_eq!(other(&mut cmds), Ok(CpCmd::VideoAllowed(false)));
        step(json!({ gear: 3 }));
        step(json!({ gear: -1 }));
        assert!(other(&mut cmds).is_err());
        step(json!({ gear: 0 }));
        assert_eq!(other(&mut cmds), Ok(CpCmd::LimitedUi(false)));

        t.hydrate(&obj(json!({ gear: 0 })), &cp);
        assert_eq!(other(&mut cmds), Ok(CpCmd::LimitedUi(false)));
        assert_eq!(other(&mut cmds), Ok(CpCmd::VideoAllowed(false)));
        assert!(other(&mut cmds).is_err());
    }
}
