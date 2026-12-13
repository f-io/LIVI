pub mod livi_bridge;
pub mod mock;
pub mod protocol;
pub mod serial;
pub mod state;

#[cfg(test)]
mod tests {
    use crate::livi_bridge::{LiviClimatePayload, LiviTelemetryPush};
    use crate::mock::MockCanbox;
    use crate::protocol::{
        decode_frame, encode_climate_command, encode_climate_status, parse_hex_bytes,
        CanboxFrame, DecodedEvent, FrameDecoder, ProtocolError, ProtocolProfile,
    };
    use crate::state::{AirflowMode, ClimateCommand, ClimateState, VehicleTelemetry};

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
        let tel = VehicleTelemetry::default();
        let push = LiviTelemetryPush::from_gx470(&state, &tel);
        let json = serde_json::to_string(&push).unwrap();
        assert!(json.contains("\"driverTargetC\":21.0"));
        assert!(json.contains("\"fanLevel\":3"));
        assert!(json.contains("\"batteryV\":14.1"));
        let roundtrip: LiviClimatePayload =
            serde_json::from_str(&serde_json::to_string(&push.climate).unwrap()).unwrap();
        assert_eq!(roundtrip.source, "external");
        assert!(roundtrip.zones_synced);
    }

    #[test]
    fn parse_hex_helper() {
        let bytes = parse_hex_bytes("2E 28 05 C2 23 46 46 3E A1").unwrap();
        assert_eq!(bytes[0], 0x2E);
        assert_eq!(bytes.len(), 9);
        assert_eq!(CanboxFrame::new(0x28, vec![1, 2]).encode().len(), 6);
    }
}
