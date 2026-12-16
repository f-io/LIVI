// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use livi_core_proto::aa_events::{AaHelperEvent, RemoteCommand, Track};
use livi_helper_stack::livi_sock::Broadcaster;
use livi_helper_stack::shared_sock::{SharedSockDeps, serve};

fn deps() -> SharedSockDeps {
    SharedSockDeps {
        adapter: "hci0".into(),
        wifi_iface: "none0".into(),
        events: Broadcaster::default(),
        set_playback_status: Box::new(|_| {}),
        set_track: Box::new(|_| {}),
        deauth_dongle: Some(|| Some(2)),
        bluetooth: None,
        pairing: Default::default(),
    }
}

fn path(name: &str) -> String {
    std::env::temp_dir()
        .join(format!("livi-shared-{name}-{}", std::process::id()))
        .to_string_lossy()
        .to_string()
}

async fn listening(path: &str) {
    for _ in 0..50 {
        if UnixStream::connect(path).await.is_ok() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

async fn request(path: &str, line: &str) -> String {
    let stream = UnixStream::connect(path).await.unwrap();
    let mut reader = BufReader::new(stream);
    reader
        .get_mut()
        .write_all(format!("{line}\n").as_bytes())
        .await
        .unwrap();
    let mut resp = String::new();
    reader.read_line(&mut resp).await.unwrap();
    resp.trim().to_string()
}

#[tokio::test]
async fn every_phone_leaves_the_dongles_access_point() {
    let path = path("deauth");
    let server = tokio::spawn({
        let path = path.clone();
        async move { serve(path.as_ref(), None, deps()).await }
    });
    listening(&path).await;

    assert_eq!(
        request(&path, "deauth-ap").await,
        "{\"ok\":true,\"count\":2}"
    );

    server.abort();
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn the_player_state_and_the_events_reach_their_ends() {
    let path = path("player");
    let states = Arc::new(Mutex::new(Vec::new()));
    let heard = states.clone();
    let tracks = Arc::new(Mutex::new(Vec::new()));
    let shown = tracks.clone();
    let events = Broadcaster::default();
    let deps = SharedSockDeps {
        set_playback_status: Box::new(move |s| heard.lock().unwrap().push(s.to_string())),
        set_track: Box::new(move |t| shown.lock().unwrap().push(t)),
        events: events.clone(),
        ..deps()
    };
    let server = tokio::spawn({
        let path = path.clone();
        async move { serve(path.as_ref(), None, deps).await }
    });
    listening(&path).await;

    assert!(
        request(&path, "playback-status playing")
            .await
            .contains("\"ok\":true")
    );
    assert!(
        request(&path, "playback-status rewinding")
            .await
            .contains("\"ok\":false")
    );
    assert_eq!(*states.lock().unwrap(), vec!["playing".to_string()]);
    let track = Track {
        title: "Say \"Hi\"".into(),
        artist: "Band".into(),
        album: String::new(),
    };
    let line = format!("track {}", serde_json::to_string(&track).unwrap());
    assert!(request(&path, &line).await.contains("\"ok\":true"));
    assert!(request(&path, "track Song").await.contains("\"ok\":false"));
    assert_eq!(*tracks.lock().unwrap(), vec![track]);
    assert!(
        request(&path, "list_paired")
            .await
            .contains("bluetooth unavailable")
    );
    assert!(request(&path, "bogus").await.contains("unknown command"));

    let stream = UnixStream::connect(&path).await.unwrap();
    let mut reader = BufReader::new(stream);
    reader.get_mut().write_all(b"subscribe\n").await.unwrap();
    events.subscribed().await;
    events.push_json(
        AaHelperEvent::Input {
            command: RemoteCommand::Next,
        }
        .to_line(),
    );
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.contains("\"command\":\"next\""));

    server.abort();
    let _ = std::fs::remove_file(&path);
}
