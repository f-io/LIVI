// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::time::Duration;

use livi_core_proto::signals::Snapshot;
use livi_core_proto::vss::paths as p;

use super::*;
use crate::files::config_file::defaults;
use crate::files::config_file::tests::TempDir;
use crate::vehicle::api::tests::state;
use crate::vehicle::api_cli::tests::words_in;

const FAN: &str = p::Cabin::HVAC::Station::Row1::Driver::FanSpeed;

fn obj(v: Value) -> Snapshot {
    v.as_object().cloned().unwrap_or_default()
}

fn viss(dir: &TempDir, values: Value) -> (Viss, Inputs, watch::Sender<State>) {
    let board = Board::default();
    board.apply(&obj(values), Timestamp::from_second(1_700_000_000).unwrap());
    let (tx, rx) = watch::channel(state(defaults(), Snapshot::new()));
    let (viss, inputs) = Viss::new(board, Keys::load(&dir.0.join("jwt"), true), rx);
    (viss, inputs, tx)
}

fn session(viss: Viss) -> (Session, mpsc::Receiver<Value>) {
    let (out, events) = mpsc::channel(8);
    (
        Session {
            viss,
            subs: HashMap::new(),
            next: 0,
            out,
        },
        events,
    )
}

fn token(dir: &TempDir, scope: &str) -> String {
    Keys::load(&dir.0.join("jwt"), false)
        .create(scope, Duration::from_secs(60))
        .unwrap()
}

#[test]
fn values_travel_as_strings_and_come_back_typed() {
    assert_eq!(to_viss(&json!(true)), json!("true"));
    assert_eq!(to_viss(&json!(13.89)), json!("13.89"));
    assert_eq!(to_viss(&json!(["GASOLINE"])), json!(["GASOLINE"]));
    let fan = vss::signal(FAN).unwrap();
    assert_eq!(from_viss(fan, &json!("40")), Ok(json!(40)));
    assert!(from_viss(fan, &json!(40)).is_err());
    assert!(from_viss(fan, &json!("forty")).is_err());
    let hood = vss::signal(p::Body::Hood::IsOpen).unwrap();
    assert_eq!(from_viss(hood, &json!("false")), Ok(json!(false)));
}

#[test]
fn paths_resolve_to_leaves() {
    assert_eq!(resolve("Vehicle/Speed", None).unwrap(), [p::Speed]);
    let pos = resolve(
        "Vehicle.CurrentLocation",
        Some(&["Latitude".into(), "Longitude".into(), "Latitude".into()]),
    )
    .unwrap();
    assert_eq!(
        pos,
        [p::CurrentLocation::Latitude, p::CurrentLocation::Longitude]
    );
    assert!(
        resolve("Vehicle.Cabin.Door", Some(&["*.*.IsOpen".into()]))
            .unwrap()
            .len()
            >= 4
    );
    assert_eq!(resolve("/Vehicle.Speed", None).unwrap_err().number, 400);
    assert_eq!(resolve("Vehicle.Nope", None).unwrap_err().number, 404);
    assert!(resolve("Server.Support", None).unwrap().len() >= 3);
}

#[tokio::test]
async fn a_websocket_client_reads_sets_and_follows() {
    let dir = TempDir::new();
    let (viss, mut inputs, _tx) = viss(&dir, json!({ p::Speed: 42, FAN: 10 }));
    let board = viss.board.clone();
    let (mut s, mut events) = session(viss);

    let got = s.handle(r#"{"action":"get","path":"Vehicle.Speed","requestId":"1"}"#);
    assert_eq!(got["data"]["dp"]["value"], "42");
    assert_eq!(got["data"]["dp"]["ts"], "2023-11-14T22:13:20Z");
    assert_eq!(got["requestId"], "1");
    let many = s.handle(
        r#"{"action":"get","data":["Vehicle.Speed","Vehicle.TraveledDistance"],"requestId":"2"}"#,
    );
    assert_eq!(many["data"][1]["dp"]["value"], MISSING);
    let profile = s.handle(r#"{"action":"get","path":"Server.Support.Profile","requestId":"3"}"#);
    assert_eq!(profile["data"]["dp"]["value"], json!(["VehicleData"]));

    let set = format!(r#"{{"action":"set","path":"{FAN}","value":"40","requestId":"4"}}"#);
    assert_eq!(s.handle(&set)["error"]["number"], "401");
    let set = format!(
        r#"{{"action":"set","path":"{FAN}","value":"40","requestId":"5","authorization":"{}"}}"#,
        token(&dir, "actuate:Vehicle.Cabin.HVAC")
    );
    assert!(s.handle(&set).get("error").is_none());
    assert_eq!(inputs.wishes.try_recv().unwrap(), json!({ FAN: 40 }));
    let sensor = format!(
        r#"{{"action":"set","path":"Vehicle.Speed","value":"5","requestId":"6","authorization":"{}"}}"#,
        token(&dir, "actuate")
    );
    assert_eq!(
        s.handle(&sensor)["error"]["description"],
        "Update of a sensor is not supported"
    );
    let elsewhere = format!(
        r#"{{"action":"set","path":"Vehicle.Cabin.Infotainment.HMI.Brightness","value":"5","requestId":"7","authorization":"{}"}}"#,
        token(&dir, "actuate:Vehicle.Cabin.HVAC")
    );
    assert_eq!(s.handle(&elsewhere)["error"]["number"], "403");

    let no_filter = s.handle(r#"{"action":"subscribe","path":"Vehicle.Speed","requestId":"8"}"#);
    assert_eq!(no_filter["error"]["number"], "400");
    let sub = s.handle(
        r#"{"action":"subscribe","path":"Vehicle.Speed","filter":{"variant":"change","parameter":{"logic-op":"gt","diff":"5"}},"requestId":"9"}"#,
    );
    let id = sub["subscriptionId"].as_str().unwrap().to_string();
    tokio::task::yield_now().await;
    board.apply(&obj(json!({ p::Speed: 45 })), Timestamp::now());
    board.apply(&obj(json!({ p::Speed: 50 })), Timestamp::now());
    let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event["action"], "subscription");
    assert_eq!(event["subscriptionId"], id.as_str());
    assert_eq!(event["data"]["dp"]["value"], "50");

    let gone = s.handle(&format!(
        r#"{{"action":"unsubscribe","subscriptionId":"{id}","requestId":"10"}}"#
    ));
    assert_eq!(gone["subscriptionId"], id.as_str());
    assert_eq!(
        s.handle(&format!(
            r#"{{"action":"unsubscribe","subscriptionId":"{id}","requestId":"11"}}"#
        ))["error"]["number"],
        "404"
    );
    s.handle(
        r#"{"action":"subscribe","path":"Vehicle","filter":[{"variant":"paths","parameter":["Speed"]},{"variant":"timebased","parameter":{"period":"10"}}],"requestId":"12"}"#,
    );
    let tick = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tick["data"]["path"], p::Speed);
}

#[tokio::test]
async fn the_current_cover_is_served_as_an_image() {
    let dir = TempDir::new();
    let (viss, _inputs, tx) = viss(&dir, json!({}));
    let cover = STANDARD.encode([0xff, 0xd8, 0xff, 1]);
    let path = image_path(&cover);
    tx.send_modify(|s| s.now_playing.artwork = Some(cover.into()));
    let get = |path: &str| {
        let req = Request::get(path).body(axum::body::Body::empty()).unwrap();
        handle(Shared(viss.clone()), req)
    };
    let served = get(&path).await;
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(served.headers()[CONTENT_TYPE], "image/jpeg");
    let body = axum::body::to_bytes(served.into_body(), 100).await.unwrap();
    assert_eq!(&body[..], [0xff, 0xd8, 0xff, 1]);
    tx.send_modify(|s| s.now_playing.artwork = Some("AAAA".into()));
    assert_eq!(get(&path).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn https_reads_sets_and_feeds_with_pin_and_token() {
    let dir = TempDir::new();
    let tls = tls::load(&dir.0.join("tls")).unwrap();
    let (viss, mut inputs, _tx) = viss(&dir, json!({ p::Speed: 42 }));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let to = listener.local_addr().unwrap().to_string();
    let config = axum_server::tls_rustls::RustlsConfig::from_config(tls.config);
    let server = axum_server::tls_rustls::from_tcp_rustls(listener, config).unwrap();
    tokio::spawn(server.serve(router(viss).into_make_service()));

    let shell = |line: String, dir: std::path::PathBuf| {
        tokio::task::spawn_blocking(move || words_in(&line, &dir))
    };
    let got = shell(
        format!("get Speed --to {to} --pin {}", tls.pin),
        dir.0.clone(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(got.contains(r#""value":"42""#), "{got}");
    let wrong = shell(
        format!("get Speed --to {to} --pin sha256//AAAA"),
        dir.0.clone(),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(wrong.contains("pin"), "{wrong}");

    shell(format!("publish Speed=50 --to {to}"), dir.0.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(inputs.feeds.recv().await, Some(json!({ p::Speed: 50 })));
    shell(format!("set {FAN}=40 --to {to}"), dir.0.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(inputs.wishes.recv().await, Some(json!({ FAN: 40 })));
    let refused = shell(
        format!(
            "publish Speed=50 --to {to} --token {}",
            token(&dir, "provide:Vehicle.Cabin")
        ),
        dir.0.clone(),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(refused.contains("403"), "{refused}");
}

#[test]
fn the_issued_token_may_do_everything_until_it_is_deleted() {
    let dir = TempDir::new();
    let (mut viss, _inputs, state) = viss(&dir, json!({}));
    viss.issued_only = true;
    let jwt = dir.0.join("jwt");
    let token = auth::issue(&jwt).unwrap();
    assert_eq!(auth::issued(&jwt).as_deref(), Some(token.as_str()));
    let set = |viss: &Viss| viss.set(Some(&token), &[(FAN.into(), json!("40"))]);
    let feed = |viss: &Viss| viss.feed(Some(&token), br#"{"Vehicle.Speed":73}"#);
    assert_eq!(set(&viss).unwrap_err().number, 401);
    state.send_modify(|s| s.api_token = Some(token.clone()));
    assert_eq!(set(&viss), Ok(()));
    assert_eq!(feed(&viss), Ok(()));
    auth::revoke(&jwt).unwrap();
    assert_eq!(auth::issued(&jwt), None);
    state.send_modify(|s| s.api_token = None);
    assert_eq!(set(&viss).unwrap_err().number, 401);
    assert_eq!(feed(&viss).unwrap_err().number, 401);
}
