// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::sync::Arc;

use tokio::sync::{Notify, mpsc};

use iap2_csm::CsmMessage;
use iap2_csm::messages::authentication::*;
use iap2_csm::messages::car_play::*;
use iap2_csm::messages::destination_information::*;
use iap2_csm::messages::identification::*;
use iap2_csm::messages::location::*;
use iap2_csm::messages::now_playing::*;
use iap2_csm::messages::power::PowerSourceUpdate;
use iap2_csm::messages::vehicle_status::*;
use livi_helper_stack::bringup::{BringupEvent, CpConfig, OnCable, run_accessory};
use livi_helper_stack::framing::frame_msg_id;
use livi_helper_stack::ident::{Identity, Transport};
use livi_helper_stack::vehicle::{Fuels, Plugs, Vehicle, VehicleFeed};
use livi_helper_stack::{AsyncAuth, AuthError, ChannelError, ControlChannel};

struct PairChannel {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
}

fn pair() -> (PairChannel, PairChannel) {
    let (a_tx, a_rx) = mpsc::unbounded_channel();
    let (b_tx, b_rx) = mpsc::unbounded_channel();
    (
        PairChannel { tx: a_tx, rx: b_rx },
        PairChannel { tx: b_tx, rx: a_rx },
    )
}

impl ControlChannel for PairChannel {
    async fn send(&mut self, frame: Vec<u8>) -> Result<(), ChannelError> {
        self.tx.send(frame).map_err(|_| ChannelError::Closed)
    }
    async fn recv(&mut self) -> Option<Vec<u8>> {
        self.rx.recv().await
    }
}

struct MockAuth {
    cert: Vec<u8>,
}

impl AsyncAuth for MockAuth {
    async fn read_certificate(&mut self) -> Result<Vec<u8>, AuthError> {
        Ok(self.cert.clone())
    }
    async fn sign(&mut self, challenge: Vec<u8>) -> Result<Vec<u8>, AuthError> {
        Ok(challenge.iter().rev().copied().collect())
    }
    async fn protocol_major(&mut self) -> Result<u8, AuthError> {
        Ok(3)
    }
}

impl PairChannel {
    async fn expect(&mut self, msg_id: u16) -> Vec<u8> {
        let frame = self.recv().await.expect("phone side channel closed");
        assert_eq!(
            frame_msg_id(&frame),
            Some(msg_id),
            "unexpected accessory message"
        );
        frame
    }
}

fn identity() -> Identity {
    Identity {
        name: "LIVI".into(),
        ssid: "LIVI".into(),
        bt_mac: [0xAA, 0xBB, 0xCC, 0x11, 0x22, 0x33],
        fuels: Fuels::parse("Gasoline"),
        plugs: Plugs::default(),
        theme: None,
    }
}

fn cp_config() -> CpConfig {
    CpConfig {
        device_id: None,
        ap_mac: None,
        ap_on_air: None,
        wifi_iface: "nonexistent0".into(),
        ssid: "LIVI".into(),
        passphrase: "lmx4-di3j-rdv4-8cqi".into(),
        channel: livi_wifi::Channel::of_number(36),
        airplay_port: 7000,
        source_version: "950.7.1".into(),
        public_key: String::new(),
        transport: Transport::Wireless,
        av_iface: None,
        av_address: None,
        av_iface_late: None,
        available_current_ma: 500,
        on_cable: None,
        start_again: None,
        theme: None,
    }
}

#[tokio::test]
async fn full_bringup_sequence() {
    let (accessory, mut phone) = pair();
    let (tx, mut rx) = mpsc::channel(32);
    let auth = MockAuth {
        cert: vec![0xDE, 0xAD, 0xBE, 0xEF],
    };
    let handle = tokio::spawn(run_accessory(
        accessory,
        auth,
        identity(),
        cp_config(),
        tx,
        VehicleFeed::quiet(),
    ));

    phone.send(StartIdentification {}.encode()).await.unwrap();
    let ident_frame = phone.expect(0x1D01).await;
    let ident = IdentificationInformation::decode(&ident_frame).unwrap();
    assert_eq!(ident.name, "LIVI");
    assert_eq!(
        ident.bluetooth_transport_component[0].bluetooth_transport_mac,
        identity().bt_mac
    );
    let vehicle = ident.vehicle_information_component.unwrap();
    assert_eq!(
        vehicle.engine_types,
        [EngineType::Gas],
        "the car type decides, not a fixed diesel"
    );
    assert!(
        vehicle.supported_charging_connectors.is_empty(),
        "a car without plugs names none"
    );

    phone
        .send(IdentificationAccepted {}.encode())
        .await
        .unwrap();
    assert_eq!(rx.recv().await, Some(BringupEvent::Identified));

    phone
        .send(RequestAuthenticationCertificate {}.encode())
        .await
        .unwrap();
    let cert_frame = phone.expect(0xAA01).await;
    assert_eq!(
        AuthenticationCertificate::decode(&cert_frame)
            .unwrap()
            .certificate,
        vec![0xDE, 0xAD, 0xBE, 0xEF]
    );

    let challenge = vec![1u8, 2, 3, 4];
    phone
        .send(
            RequestAuthenticationChallengeResponse {
                challenge: challenge.clone(),
            }
            .encode(),
        )
        .await
        .unwrap();
    let resp_frame = phone.expect(0xAA03).await;
    let resp = AuthenticationResponse::decode(&resp_frame).unwrap();
    assert_eq!(resp.response, vec![4, 3, 2, 1]);

    phone
        .send(AuthenticationSucceeded {}.encode())
        .await
        .unwrap();
    assert_eq!(rx.recv().await, Some(BringupEvent::Authenticated));

    for expected in [0x5000, 0x5200, 0xAE00, 0x4157, 0x4154, 0x10DA] {
        phone.expect(expected).await;
    }
    assert_eq!(rx.recv().await, Some(BringupEvent::Subscribed));

    phone
        .send(
            NowPlayingUpdate {
                media_item_attributes: Some(MediaItemAttributes {
                    persistent_id: None,
                    title: Some("Song".into()),
                    duration_ms: Some(180000),
                    album: None,
                    artist: Some("Artist".into()),
                    album_artist: None,
                    genre: None,
                    artwork_ftid: None,
                }),
                playback_attributes: None,
            }
            .encode(),
        )
        .await
        .unwrap();
    match rx.recv().await {
        Some(BringupEvent::Incoming { msg_id, .. }) => assert_eq!(msg_id, 0x5001),
        other => panic!("expected incoming 0x5001, got {other:?}"),
    }

    drop(phone);
    assert_eq!(rx.recv().await, Some(BringupEvent::Closed));
    handle.await.unwrap();
}

#[tokio::test]
async fn a_bluetooth_session_ends_without_a_start_once_the_cable_has_the_phone() {
    let (accessory, mut phone) = pair();
    let (tx, mut rx) = mpsc::channel(32);
    let cabled = OnCable(Arc::new(|mac: &str| mac == "0c:6a:c4:4e:f3:2a"));
    let cp = CpConfig {
        on_cable: Some(cabled),
        ..cp_config()
    };
    tokio::spawn(run_accessory(
        accessory,
        MockAuth { cert: vec![0x01] },
        identity(),
        cp,
        tx,
        VehicleFeed::quiet(),
    ));

    phone.send(StartIdentification {}.encode()).await.unwrap();
    phone.expect(0x1D01).await;
    phone
        .send(IdentificationAccepted {}.encode())
        .await
        .unwrap();
    let offer = CarPlayAvailability {
        wired_attributes: None,
        wireless_attributes: Some(CarPlayAvailabilityWirelessAttributes {
            available: Some(true),
            bluetooth_transport_identifier: Some("0c:6a:c4:4e:f3:2a".into()),
        }),
    };
    phone.send(offer.encode()).await.unwrap();
    loop {
        match rx.recv().await {
            Some(BringupEvent::Closed) | None => break,
            Some(BringupEvent::CarPlayStartSent { .. }) => {
                panic!("a start went out over Bluetooth")
            }
            Some(_) => {}
        }
    }
}

#[tokio::test]
async fn wired_identifies_over_usb_and_offers_power() {
    let (accessory, mut phone) = pair();
    let (tx, mut rx) = mpsc::channel(32);
    let cp = CpConfig {
        transport: Transport::Wired,
        ..cp_config()
    };
    tokio::spawn(run_accessory(
        accessory,
        MockAuth { cert: vec![0x01] },
        identity(),
        cp,
        tx,
        VehicleFeed::quiet(),
    ));

    phone.send(StartIdentification {}.encode()).await.unwrap();
    let ident = IdentificationInformation::decode(&phone.expect(0x1D01).await).unwrap();
    assert!(
        ident.bluetooth_transport_component.is_empty(),
        "wired must not offer BT transport"
    );
    assert!(ident.wireless_car_play_transport_component.is_none());
    let usb = &ident.usb_host_transport_component[0];
    assert_eq!(usb.car_play_interface_number, Some(3));
    assert!(usb.supports_car_play);

    phone
        .send(IdentificationAccepted {}.encode())
        .await
        .unwrap();
    assert_eq!(rx.recv().await, Some(BringupEvent::Identified));

    phone
        .send(AuthenticationSucceeded {}.encode())
        .await
        .unwrap();
    assert_eq!(rx.recv().await, Some(BringupEvent::Authenticated));

    let power = PowerSourceUpdate::decode(&phone.expect(0xAE03).await).unwrap();
    assert_eq!(power.available_current_for_device, Some(500));
    assert_eq!(
        power.device_battery_should_charge_if_power_is_present,
        Some(true)
    );
}

#[tokio::test]
async fn a_wired_phone_is_started_again_only_after_its_offer() {
    let (accessory, mut phone) = pair();
    let (tx, mut rx) = mpsc::channel(32);
    let again = Arc::new(Notify::new());
    let cp = CpConfig {
        transport: Transport::Wired,
        av_iface: Some("nonexistent0".into()),
        start_again: Some(again.clone()),
        ..cp_config()
    };
    tokio::spawn(run_accessory(
        accessory,
        MockAuth { cert: vec![0x01] },
        identity(),
        cp,
        tx,
        VehicleFeed::quiet(),
    ));
    phone.send(StartIdentification {}.encode()).await.unwrap();
    phone.expect(0x1D01).await;
    phone
        .send(IdentificationAccepted {}.encode())
        .await
        .unwrap();
    phone
        .send(AuthenticationSucceeded {}.encode())
        .await
        .unwrap();
    while rx.recv().await != Some(BringupEvent::Subscribed) {}

    again.notify_one();
    tokio::task::yield_now().await;
    let offer = CarPlayAvailability {
        wired_attributes: Some(CarPlayAvailabilityWiredAttributes {
            available: Some(true),
            usb_transport_identifier: None,
        }),
        wireless_attributes: None,
    };
    phone.send(offer.encode()).await.unwrap();
    assert!(matches!(rx.recv().await, Some(BringupEvent::Failed(_))));
    assert!(matches!(
        rx.recv().await,
        Some(BringupEvent::Incoming { msg_id: 0x4300, .. })
    ));

    again.notify_one();
    assert!(matches!(rx.recv().await, Some(BringupEvent::Failed(_))));
    tokio::task::yield_now().await;
    assert!(
        rx.try_recv().is_err(),
        "the start asked for before the offer went out late"
    );
}

#[tokio::test(start_paused = true)]
async fn a_phone_on_bluetooth_is_started_again_once_its_last_start_is_old() {
    let (accessory, mut phone) = pair();
    let (tx, mut rx) = mpsc::channel(32);
    let again = Arc::new(Notify::new());
    let vehicle = Vehicle::default();
    let cp = CpConfig {
        start_again: Some(again.clone()),
        ..cp_config()
    };
    tokio::spawn(run_accessory(
        accessory,
        MockAuth { cert: vec![0x01] },
        identity(),
        cp,
        tx,
        vehicle.feed(),
    ));
    phone.send(StartIdentification {}.encode()).await.unwrap();
    phone.expect(0x1D01).await;
    phone
        .send(IdentificationAccepted {}.encode())
        .await
        .unwrap();
    phone
        .send(AuthenticationSucceeded {}.encode())
        .await
        .unwrap();
    while rx.recv().await != Some(BringupEvent::Subscribed) {}
    let offer = CarPlayAvailability {
        wired_attributes: None,
        wireless_attributes: None,
    };
    phone.send(offer.encode()).await.unwrap();
    assert!(matches!(rx.recv().await, Some(BringupEvent::Failed(_))));
    assert!(matches!(
        rx.recv().await,
        Some(BringupEvent::Incoming { msg_id: 0x4300, .. })
    ));

    again.notify_one();
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    assert!(rx.try_recv().is_err(), "the first start is still fresh");

    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    again.notify_one();
    assert!(matches!(rx.recv().await, Some(BringupEvent::Failed(_))));
}

#[tokio::test]
async fn identification_retries_without_droppable_field() {
    let (accessory, mut phone) = pair();
    let (tx, mut rx) = mpsc::channel(32);
    let auth = MockAuth { cert: vec![0x01] };
    tokio::spawn(run_accessory(
        accessory,
        auth,
        identity(),
        cp_config(),
        tx,
        VehicleFeed::quiet(),
    ));

    phone.send(StartIdentification {}.encode()).await.unwrap();
    let first = phone.expect(0x1D01).await;
    let status = IdentificationInformation::decode(&first)
        .unwrap()
        .vehicle_status_component
        .unwrap();
    assert!(status.range && status.range_warning);
    assert!(
        status.range_gasoline && !status.range_warning_gasoline,
        "one warning for the car"
    );
    assert!(!status.range_electric && !status.range_diesel && !status.range_cng);

    let mut reject = IdentificationRejected {
        name: false,
        model_identifier: false,
        manufacturer: false,
        serial_number: false,
        fireware_version: false,
        hardware_version: false,
        messages_sent_by_accessory: false,
        messages_received_from_accessory: false,
        power_providing_capability: false,
        maximum_current_drawn_from_device: false,
        supported_external_accessory_protocol: false,
        app_match_team_id: false,
        current_language: false,
        supported_language: false,
        serial_transport_component: false,
        usb_device_transport_component: false,
        usb_host_transport_component: false,
        bluetooth_transport_component: false,
        vehicle_information_component: false,
        vehicle_status_component: false,
        location_information_component: false,
        wireless_car_play_transport_component: false,
    };
    reject.vehicle_status_component = true;
    phone.send(reject.encode()).await.unwrap();

    let retry = IdentificationInformation::decode(&phone.expect(0x1D01).await).unwrap();
    assert!(retry.vehicle_status_component.is_none());
    let names = |list: &[u8], id: u16| list.chunks(2).any(|b| b == id.to_be_bytes());
    assert!(names(&retry.messages_sent_by_accessory, 0x10DA));
    assert!(names(&retry.messages_received_from_accessory, 0x10DB));

    reject.vehicle_status_component = false;
    reject.messages_received_from_accessory = true;
    phone.send(reject.encode()).await.unwrap();
    let retry = IdentificationInformation::decode(&phone.expect(0x1D01).await).unwrap();
    assert!(!names(&retry.messages_sent_by_accessory, 0x10DA));
    assert!(!names(&retry.messages_received_from_accessory, 0x10DB));
    assert!(names(&retry.messages_received_from_accessory, 0x5201));

    phone
        .send(IdentificationAccepted {}.encode())
        .await
        .unwrap();
    assert_eq!(rx.recv().await, Some(BringupEvent::Identified));
}

async fn bring_up(phone: &mut PairChannel, rx: &mut mpsc::Receiver<BringupEvent>) {
    phone.send(StartIdentification {}.encode()).await.unwrap();
    phone.expect(0x1D01).await;
    phone
        .send(IdentificationAccepted {}.encode())
        .await
        .unwrap();
    assert_eq!(rx.recv().await, Some(BringupEvent::Identified));
    phone
        .send(RequestAuthenticationCertificate {}.encode())
        .await
        .unwrap();
    phone.expect(0xAA01).await;
    phone
        .send(RequestAuthenticationChallengeResponse { challenge: vec![1] }.encode())
        .await
        .unwrap();
    phone.expect(0xAA03).await;
    phone
        .send(AuthenticationSucceeded {}.encode())
        .await
        .unwrap();
    assert_eq!(rx.recv().await, Some(BringupEvent::Authenticated));
    for expected in [0x5000, 0x5200, 0xAE00, 0x4157, 0x4154, 0x10DA] {
        phone.expect(expected).await;
    }
    assert_eq!(rx.recv().await, Some(BringupEvent::Subscribed));
}

#[tokio::test]
async fn location_and_vehicle_status_reach_the_phone_that_asked() {
    let (accessory, mut phone) = pair();
    let (tx, mut rx) = mpsc::channel(32);
    let vehicle = Vehicle::default();
    tokio::spawn(run_accessory(
        accessory,
        MockAuth { cert: vec![1] },
        identity(),
        cp_config(),
        tx,
        vehicle.feed(),
    ));
    bring_up(&mut phone, &mut rx).await;

    vehicle.push_status(&serde_json::json!({ "range": 320, "outsideTemperature": 12 }));
    let block = "$GPGGA,1*00\r\n$GPRMC,2*00\r\n$GPGSV,3*00\r\n".to_string();
    vehicle.push_location(block.clone());

    phone
        .send(StartVehicleStatusUpdates {}.encode())
        .await
        .unwrap();
    let status = VehicleStatusUpdate::decode(&phone.expect(0xA101).await).unwrap();
    assert_eq!(
        (
            status.range,
            status.outside_temperature,
            status.range_warning
        ),
        (Some(320), Some(12), None)
    );
    assert_eq!(
        (status.range_gasoline, status.range_electric),
        (Some(320), None)
    );

    phone
        .send(
            StartLocationInformation {
                gps_fix_data: true,
                recommended_minimum: true,
                satellites_in_view: false,
                vehicle_speed: false,
            }
            .encode(),
        )
        .await
        .unwrap();
    while !matches!(
        rx.recv().await,
        Some(BringupEvent::Incoming { msg_id: 0xFFFA, .. })
    ) {}

    vehicle.push_location(block.clone());
    let first = LocationInformation::decode(&phone.expect(0xFFFB).await).unwrap();
    let second = LocationInformation::decode(&phone.expect(0xFFFB).await).unwrap();
    assert_eq!(
        (first.nmea_sentence.as_str(), second.nmea_sentence.as_str()),
        ("$GPGGA,1*00", "$GPRMC,2*00")
    );

    vehicle.push_status(&serde_json::json!({ "range": 300 }));
    let status = VehicleStatusUpdate::decode(&phone.expect(0xA101).await).unwrap();
    assert_eq!(
        (status.range, status.outside_temperature),
        (Some(300), Some(12))
    );

    phone
        .send(StopLocationInformation {}.encode())
        .await
        .unwrap();
    phone
        .send(StopVehicleStatusUpdates {}.encode())
        .await
        .unwrap();
    while !matches!(
        rx.recv().await,
        Some(BringupEvent::Incoming { msg_id: 0xA102, .. })
    ) {}
    vehicle.push_location(block.clone());
    vehicle.push_status(&serde_json::json!({ "range": 290 }));
    phone
        .send(StartVehicleStatusUpdates {}.encode())
        .await
        .unwrap();
    let status = VehicleStatusUpdate::decode(&phone.expect(0xA101).await).unwrap();
    assert_eq!(status.range, Some(290));
}

#[tokio::test]
async fn a_seek_reaches_the_phone_as_the_new_elapsed_time() {
    let (accessory, mut phone) = pair();
    let (tx, mut rx) = mpsc::channel(32);
    let vehicle = Vehicle::default();
    tokio::spawn(run_accessory(
        accessory,
        MockAuth { cert: vec![1] },
        identity(),
        cp_config(),
        tx,
        vehicle.feed(),
    ));
    bring_up(&mut phone, &mut rx).await;

    vehicle.push_seek(61000, None);
    let jump = SetNowPlayingInformation::decode(&phone.expect(0x5003).await).unwrap();
    assert_eq!(jump.elapsed_ms, Some(61000));

    let names = DeviceTransportIdentifierNotification {
        bluetooth_transport_id: "AA:BB:CC:DD:EE:FF".into(),
        usb_transport_id: String::new(),
    };
    phone.send(names.encode()).await.unwrap();
    while !matches!(
        rx.recv().await,
        Some(BringupEvent::Incoming { msg_id: 0x4E0E, .. })
    ) {}
    vehicle.push_seek(62000, Some("aa:bb:cc:dd:ee:ff".into()));
    let jump = SetNowPlayingInformation::decode(&phone.expect(0x5003).await).unwrap();
    assert_eq!(jump.elapsed_ms, Some(62000));
}

#[tokio::test]
async fn a_destination_is_handed_on_and_answered() {
    let (accessory, mut phone) = pair();
    let (tx, mut rx) = mpsc::channel(32);
    tokio::spawn(run_accessory(
        accessory,
        MockAuth { cert: vec![0x01] },
        identity(),
        cp_config(),
        tx,
        VehicleFeed::quiet(),
    ));
    bring_up(&mut phone, &mut rx).await;

    let at = |latitude, longitude| Coordinate {
        latitude,
        longitude,
    };
    for (entry_points, center) in [(vec![], true), (vec![at(1, 2)], false)] {
        let sent = DestinationInformation {
            identifier: "d1".into(),
            display_name: None,
            center: at(1 << 22, -(1 << 21)),
            address: "A 1".into(),
            entry_points,
            threshold_m: 50,
            locale: "de".into(),
            source_name: Some("Maps".into()),
        };
        phone.send(sent.encode()).await.unwrap();
        let status = DestinationInformationStatus::decode(&phone.expect(0x10DD).await).unwrap();
        assert_eq!(status.identifier, "d1");
        assert!(!status.failed);
        let used = status.used.unwrap();
        assert_eq!((used.center, used.entry_point), (center, !center));
        let Some(BringupEvent::Incoming { msg_id, .. }) = rx.recv().await else {
            panic!("the destination goes on");
        };
        assert_eq!(msg_id, 0x10DB);
    }
}
