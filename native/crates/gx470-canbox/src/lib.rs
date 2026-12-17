// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

pub mod debounce;
pub mod livi_bridge;
pub mod mock;
pub mod protocol;
pub mod serial;
pub mod state;

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::debounce::HeadlightDebouncer;
    use crate::livi_bridge::{
        LiviClimatePayload, LiviGnssPayload, LiviGpsPayload, LiviGpsPush, LiviTelemetryPush,
    };
    use crate::mock::MockCanbox;
    use crate::protocol::{
        decode_frame, encode_climate_command, encode_climate_status, parse_hex_bytes,
        CanboxFrame, DecodedEvent, FrameDecoder, ProtocolError, ProtocolProfile,
    };
    use crate::state::{
        AirflowMode, AlertLevel, ClimateCommand, ClimateState, Gear, VehicleTelemetry,
    };

    #[test]
    fn checksum_and_frame_roundtrip() {
        let state = ClimateState {
            power: true,
            ac_on: true,
            auto_on: false,
            dual_on: true,
            recirc_on: true,
            front_defrost: false,
            rear_defrost: true,
            fan_speed: 5,
            driver_temp_f: 68,
            passenger_temp_f: 74,
            airflow: AirflowMode::Face,
            outside_temp_f: Some(77),
        };
        let frame = encode_climate_status(&state);
        let raw = frame.encode();

        let mut dec = FrameDecoder::new();
        // Prepend noise bytes and split the read
        dec.push(&[0x00, 0xFF, 0x12]);
        dec.push(&raw[..4]);
        assert_eq!(dec.next_frame().unwrap(), None);
        dec.push(&raw[4..]);
        let parsed = dec.next_frame().unwrap().expect("expected frame");
        assert_eq!(parsed, frame);

        match decode_frame(&parsed) {
            DecodedEvent::Climate(decoded) => {
                assert_eq!(decoded.power, state.power);
                assert_eq!(decoded.ac_on, state.ac_on);
                assert_eq!(decoded.dual_on, state.dual_on);
                assert_eq!(decoded.fan_speed, 5);
                assert_eq!(decoded.driver_temp_f, 68);
                assert_eq!(decoded.passenger_temp_f, 74);
                assert_eq!(decoded.airflow, AirflowMode::Face);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn bad_checksum_recovers_on_next_frame() {
        let good = encode_climate_status(&ClimateState::default()).encode();
        let mut bad = good.clone();
        *bad.last_mut().unwrap() ^= 0xFF;

        let mut dec = FrameDecoder::new();
        dec.push(&bad);
        dec.push(&good);

        assert!(matches!(dec.next_frame(), Err(ProtocolError::BadChecksum { .. })));
        let recovered = dec.next_frame().unwrap().expect("should recover");
        assert_eq!(recovered.msg_type, 0x28);
    }

    #[test]
    fn encode_raise_and_simplesoft_commands() {
        let raise = encode_climate_command(ProtocolProfile::RaiseToyota, ClimateCommand::AcToggle);
        assert_eq!(raise.len(), 2);
        assert_eq!(raise[0].msg_type, 0x8A);
        assert_eq!(raise[0].payload, vec![0x02, 0x01]);
        assert_eq!(raise[1].payload, vec![0x02, 0x00]);

        let ss = encode_climate_command(ProtocolProfile::SimpleSoftToyota, ClimateCommand::FanUp);
        assert_eq!(ss[0].msg_type, 0x3D);
    }

    #[test]
    fn mock_gx470_dual_zone_rules() {
        let mut sim = MockCanbox::new(ProtocolProfile::RaiseToyota);
        assert!(!sim.climate.dual_on);
        assert_eq!(sim.climate.driver_temp_f, 70);
        assert_eq!(sim.climate.passenger_temp_f, 70);

        // Changing driver temp while dual_on == false moves both zones
        sim.apply_command(ClimateCommand::DriverTempUp);
        assert_eq!(sim.climate.driver_temp_f, 71);
        assert_eq!(sim.climate.passenger_temp_f, 71);

        // Changing passenger temp auto-enables dual_on
        sim.apply_command(ClimateCommand::PassengerTempUp);
        assert!(sim.climate.dual_on);
        assert_eq!(sim.climate.driver_temp_f, 71);
        assert_eq!(sim.climate.passenger_temp_f, 72);

        // Front defrost engages A/C and fresh air
        sim.apply_command(ClimateCommand::FrontDefrostToggle);
        assert!(sim.climate.front_defrost);
        assert!(sim.climate.ac_on);
        assert!(!sim.climate.recirc_on);
        assert_eq!(sim.climate.airflow, AirflowMode::Defrost);
    }

    #[test]
    fn livi_climate_payload_matches_contract() {
        let state = ClimateState::default();
        let mut tel = VehicleTelemetry::default();
        tel.headlights_on = true;
        tel.gear = Gear::Drive;
        let push = LiviTelemetryPush::from_gx470(&state, &tel);
        let json = serde_json::to_string(&push).unwrap();
        assert!(json.contains("\"driverTargetC\":21.0"));
        assert!(json.contains("\"fanLevel\":3"));
        assert!(json.contains("\"batteryV\":14.1"));
        assert!(json.contains("\"nightMode\":true"));
        assert!(json.contains("\"darkMode\":true"));
        assert!(json.contains("\"gear\":\"D\""));

        tel.reverse_gear = true;
        let rev_push = LiviTelemetryPush::from_gx470(&state, &tel);
        assert_eq!(rev_push.gear, "R");

        let roundtrip: LiviClimatePayload =
            serde_json::from_str(&serde_json::to_string(&push.climate).unwrap()).unwrap();
        assert_eq!(roundtrip.source, "external");
        assert!(roundtrip.zones_synced);

        let gps_push = LiviGpsPush {
            gps: LiviGpsPayload {
                lat: 40.015,
                lng: -105.2705,
                alt: Some(1655.0),
                heading: Some(275.0),
                speed_ms: Some(15.2),
                accuracy_m: Some(3.5),
                satellites: Some(11),
                fix_ts: Some(1795392000000),
            },
            gnss: LiviGnssPayload {
                connected: true,
                fix_quality: "gps".into(),
                fix_mode: "3d".into(),
                satellites_used: 11,
            },
        };
        let gps_json = serde_json::to_string(&gps_push).unwrap();
        assert!(gps_json.contains("\"speedMs\":15.2"));
        assert!(gps_json.contains("\"satellitesUsed\":11"));
    }

    #[test]
    fn headlight_debouncer_filters_overpass_blips_and_commits_after_delay() {
        let t0 = Instant::now();
        let mut debouncer = HeadlightDebouncer::new(false, Duration::from_millis(2500));
        assert!(!debouncer.settled());

        // Brief shadow under overpass turns headlights on for 1.5s, then back off.
        assert_eq!(debouncer.feed(true, t0), None);
        assert!(debouncer.next_deadline().is_some());
        assert_eq!(
            debouncer.feed(true, t0 + Duration::from_millis(1500)),
            None
        );
        assert_eq!(
            debouncer.feed(false, t0 + Duration::from_millis(1600)),
            None
        );
        assert_eq!(debouncer.next_deadline(), None);
        assert!(!debouncer.settled());

        // Sustained nightfall stays on past 2.5s and commits via poll.
        assert_eq!(
            debouncer.feed(true, t0 + Duration::from_millis(3000)),
            None
        );
        assert_eq!(
            debouncer.poll(t0 + Duration::from_millis(5499)),
            None
        );
        assert_eq!(
            debouncer.poll(t0 + Duration::from_millis(5500)),
            Some(true)
        );
        assert!(debouncer.settled());
        assert_eq!(debouncer.next_deadline(), None);

        // Sustained turning off commits via repeated feed after 2.5s.
        assert_eq!(
            debouncer.feed(false, t0 + Duration::from_millis(6000)),
            None
        );
        assert_eq!(
            debouncer.feed(false, t0 + Duration::from_millis(8600)),
            Some(false)
        );
        assert!(!debouncer.settled());
    }

    #[test]
    fn vitals_assessment_computes_fill_ratios_and_alert_thresholds() {
        let normal = VehicleTelemetry::default();
        let a_normal = normal.assess_vitals();
        assert_eq!(a_normal.highest, AlertLevel::Normal);
        assert!(a_normal.summary.is_empty());
        assert!((a_normal.trans.fill_ratio - 0.50).abs() < 0.01);
        assert!((a_normal.coolant.fill_ratio - 0.60).abs() < 0.01);
        assert!((a_normal.battery.fill_ratio - 0.775).abs() < 0.01);

        let warn = VehicleTelemetry {
            trans_temp_f: 218,
            coolant_temp_f: 215,
            battery_v: 12.0,
            ..VehicleTelemetry::default()
        };
        let a_warn = warn.assess_vitals();
        assert_eq!(a_warn.highest, AlertLevel::Warn);
        assert_eq!(a_warn.trans.level, AlertLevel::Warn);
        assert_eq!(a_warn.coolant.level, AlertLevel::Warn);
        assert_eq!(a_warn.battery.level, AlertLevel::Warn);
        assert_eq!(a_warn.summary, "TRANS WARM · COOLANT WARM · BATT LOW");

        let crit = VehicleTelemetry {
            trans_temp_f: 240,
            coolant_temp_f: 228,
            battery_v: 11.4,
            ..VehicleTelemetry::default()
        };
        let a_crit = crit.assess_vitals();
        assert_eq!(a_crit.highest, AlertLevel::Critical);
        assert_eq!(a_crit.summary, "TRANS HOT · COOLANT HOT · LOW BATTERY");

        let high_v = VehicleTelemetry {
            battery_v: 15.6,
            ..VehicleTelemetry::default()
        };
        assert_eq!(high_v.assess_vitals().battery.alert_text, Some("HIGH VOLTAGE"));
    }

    #[test]
    fn parse_hex_helper() {
        let bytes = parse_hex_bytes("2E 28 05 C2 23 46 46 3E A1").unwrap();
        assert_eq!(bytes[0], 0x2E);
        assert_eq!(bytes.len(), 9);
        assert_eq!(CanboxFrame::new(0x28, vec![1, 2]).encode().len(), 6);
    }
}
