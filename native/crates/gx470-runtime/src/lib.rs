// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

pub mod bridge;
pub mod gpsd;
pub mod map_state;
pub mod places;
pub mod routing;
pub mod tiles;
pub mod voice;
pub mod ytm;

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::{SystemTime, UNIX_EPOCH};

    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::{broadcast, mpsc, watch};
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Message;

    use crate::bridge::{
        BridgeAppState, BridgeConfig, BridgeState, PreviewBridge, PreviewInputEvent, RuntimeHandle,
        RuntimeUiEvent, build_http_router, handle_ws_stream, scan_pmtiles_dir,
    };
    use crate::gpsd::{GpsFix, GpsState, MockDriver, MockRouteTrack, parse_gpsd_line};
    use crate::map_state::{
        ActiveRoute, MapLayer, QueuedDestination, RouteOptions, RouteStep, RouteWaypoint,
        build_offline_route, haversine_meters, initial_bearing_deg,
    };
    use crate::places::{PlacesStore, SavedPlace};
    use crate::routing::{
        OffRouteAction, OffRouteTracker, RouteIndex, compute_route_progress,
        compute_route_progress_indexed, decode_polyline6, estimate_route_detour_minutes,
        parse_mapbox_search_response, parse_osrm_route, parse_osrm_routes, parse_photon_response,
        parse_valhalla_routes, rank_routes_for_options,
    };
    use crate::tiles::{DecodedTile, TileCache, TileKey, TileStyle, lat_lon_to_world, world_to_lat_lon};
    use crate::voice::{
        TtsSpeaker, VoiceIntent, VoiceMode, VoicePromptEngine, VoiceUrgency, parse_voice_intent,
    };
    use crate::ytm::{YtmCommand, YtmSnapshot};

    #[test]
    fn parses_gpsd_tpv_and_sky_reports() {
        let mut state = GpsState::default();
        assert_eq!(
            parse_gpsd_line(r#"{"class":"VERSION","release":"3.25"}"#, &mut state),
            None
        );
        assert!(state.connected);

        assert_eq!(
            parse_gpsd_line(
                r#"{"class":"SKY","uSat":9,"satellites":[{"PRN":1,"used":true}]}"#,
                &mut state
            ),
            None
        );
        assert_eq!(state.satellites_used, 9);

        let fix = parse_gpsd_line(
            r#"{"class":"TPV","mode":3,"lat":40.015,"lon":-105.2705,"altMSL":1655.0,"speed":20.0,"track":315.0,"epx":2.5,"epy":3.8}"#,
            &mut state,
        )
        .expect("expected TPV fix");

        assert!(fix.has_fix());
        assert_eq!(fix.fix_mode, 3);
        assert_eq!(fix.satellites_used, 9);
        assert!((fix.speed_mph() - 44.7387).abs() < 0.05);
        assert_eq!(fix.elevation_ft(), 5430);
        assert_eq!(fix.compass_cardinal(), "NW");
        assert_eq!(fix.accuracy_m, Some(3.8));
        assert_eq!(fix.fix_label(), "3D · 9 SAT");
        assert!(fix.to_livi_gps_push().is_some());
    }

    #[test]
    fn haversine_and_offline_route_math() {
        // Denver to Boulder (~39 km)
        let d = haversine_meters(39.7392, -104.9903, 40.0150, -105.2705);
        assert!((d - 38_900.0).abs() < 1_500.0, "got {d}");

        let bearing = initial_bearing_deg(39.7392, -104.9903, 40.0150, -105.2705);
        assert!((bearing - 322.0).abs() < 5.0, "got {bearing}");

        let from = GpsFix {
            lat: 39.7392,
            lon: -104.9903,
            fix_mode: 3,
            connected: true,
            ..GpsFix::default()
        };
        let dest = QueuedDestination {
            id: "boulder".into(),
            name: "Boulder Trailhead".into(),
            lat: 40.0150,
            lon: -105.2705,
            source: "phone".into(),
            queued_at_ms: 1,
        };
        let route = build_offline_route(&from, &dest);
        assert_eq!(route.destination_name, "Boulder Trailhead");
        assert!(route.next_maneuver.contains("NW"));
        assert!(route.coordinates.len() >= 2);
        assert_eq!(route.coordinates.first(), Some(&[-104.9903, 39.7392]));
        assert_eq!(route.coordinates.last(), Some(&[-105.2705, 40.0150]));
        assert!(route.eta_minutes >= 25);
    }

    #[test]
    fn ytm_local_demo_commands_update_state() {
        let mut snap = YtmSnapshot::demo_default();
        assert!(!snap.now_playing.playing);
        assert_eq!(snap.now_playing.title, "Midnight City");

        snap.apply_local_command(&YtmCommand::PlayPause);
        assert!(snap.now_playing.playing);

        snap.apply_local_command(&YtmCommand::Next);
        assert_eq!(snap.active_queue_index, 1);
        assert_eq!(snap.now_playing.title, "Nightcall");

        snap.apply_local_command(&YtmCommand::Seek { fraction: 0.5 });
        assert_eq!(snap.now_playing.elapsed_sec, 129);

        snap.apply_local_command(&YtmCommand::Search {
            query: "Resonance".into(),
        });
        assert_eq!(snap.search_results.len(), 1);
        assert_eq!(snap.search_results[0].id, "ytm-4");

        snap.apply_local_command(&YtmCommand::PlayPlaylist {
            id: "overland-mix".into(),
        });
        assert_eq!(snap.now_playing.playlist, "Overland Mix");
        assert!(snap.now_playing.playing);
    }

    async fn raw_http_request(addr: std::net::SocketAddr, req: &str) -> (u16, String, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("http header separator");
        let head = String::from_utf8_lossy(&raw[..split]).to_string();
        let status = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap();
        let body = raw[split + 4..].to_vec();
        (status, head, body)
    }

    fn make_test_app(pmtiles_dir: std::path::PathBuf) -> BridgeAppState {
        let files = scan_pmtiles_dir(&pmtiles_dir);
        let (_gps_tx, gps_rx) = watch::channel(GpsFix::default());
        let (map_cmd_tx, _) = broadcast::channel(32);
        let (ytm_cmd_tx, _) = broadcast::channel(32);
        let (ui_events_tx, _) = broadcast::channel(64);
        let mut cfg = BridgeConfig::default();
        cfg.pmtiles_dir = pmtiles_dir;

        let mut st = BridgeState::new(files.clone());
        st.has_pmtiles = !files.is_empty();

        BridgeAppState {
            cfg,
            state: Arc::new(Mutex::new(st)),
            gps_rx,
            map_cmd_tx,
            ytm_cmd_tx,
            ui_events_tx,
            tiles: Arc::new(TileCache::default()),
            http_client: reqwest::Client::new(),
            rt: tokio::runtime::Handle::current(),
            mock_route_tx: watch::channel(None).0,
            mock_cmd_tx: mpsc::unbounded_channel().0,
            preview: PreviewBridge::default(),
            tts: TtsSpeaker::disabled(),
        }
    }

    #[tokio::test]
    async fn http_route_queue_and_pmtiles_range_serving() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("gx470-pmtiles-test-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("colorado.pmtiles"), b"PMTILE_HEADER_DATA").unwrap();
        std::fs::write(dir.join("secret.txt"), b"not-a-tile").unwrap();

        let app = make_test_app(dir.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = build_http_router(app.clone());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let payload = r#"{"id":"pin-1","name":"Imogene Pass","lat":37.933,"lon":-107.736,"source":"ios"}"#;
        let post_req = format!(
            "POST /api/route-queue HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        let (status, _, _) = raw_http_request(addr, &post_req).await;
        assert_eq!(status, 201);

        let (status, _, status_body) = raw_http_request(
            addr,
            &format!("GET /api/status HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert_eq!(status, 200);
        let status_text = String::from_utf8(status_body).unwrap();
        assert!(status_text.contains("colorado.pmtiles"));
        assert!(status_text.contains("Imogene Pass"));

        // Byte range request on valid .pmtiles
        let (status, head, body) = raw_http_request(
            addr,
            &format!(
                "GET /tiles/colorado.pmtiles HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=4-11\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 206);
        assert!(head.to_ascii_lowercase().contains("content-range: bytes 4-11/18"));
        assert_eq!(&body, b"LE_HEADE");

        // Reject path traversal and non-.pmtiles
        let (bad_ext, _, _) = raw_http_request(
            addr,
            &format!("GET /tiles/secret.txt HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert_eq!(bad_ext, 400);

        let (bad_trav, _, _) = raw_http_request(
            addr,
            &format!(
                "GET /tiles/..%2Fsecret.pmtiles HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(bad_trav, 400);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ws_map_and_ytm_roundtrip() {
        let app = make_test_app(std::env::temp_dir().join("gx470-nonexistent-maps"));
        let mut ui_rx = app.ui_events_tx.subscribe();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let ws_app = app.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(handle_ws_stream(stream, ws_app.clone()));
            }
        });

        // Connect MapLibre WS client
        let (mut map_ws, _) = connect_async(format!("ws://{addr}/ws/map"))
            .await
            .expect("map ws connect");

        // Server sends initial SetTheme, SetLayer, SetFollow, GpsUpdate, SetRoute
        let first_msg = map_ws.next().await.unwrap().unwrap();
        assert!(first_msg.into_text().unwrap().contains("setTheme"));

        map_ws
            .send(Message::text(
                r#"{"type":"ready","hasPmtiles":false,"activeLayer":"topo"}"#,
            ))
            .await
            .unwrap();

        // Wait until UI receives updated MapStateChanged with Topo layer
        let mut saw_topo = false;
        for _ in 0..10 {
            if let Ok(ev) = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                ui_rx.recv(),
            )
            .await
                && let Ok(RuntimeUiEvent::MapStateChanged {
                    connected, layer, ..
                }) = ev
                && connected
                && layer == MapLayer::Topo
            {
                saw_topo = true;
                break;
            }
        }
        assert!(saw_topo);

        // Connect YouTube Music WS client
        let (mut ytm_ws, _) = connect_async(format!("ws://{addr}/ws/ytm"))
            .await
            .expect("ytm ws connect");

        let sync_req = ytm_ws.next().await.unwrap().unwrap();
        assert!(sync_req.into_text().unwrap().contains("requestSync"));

        ytm_ws
            .send(Message::text(
                r#"{"type":"stateSync","nowPlaying":{"title":"Sandstorm","artist":"Darude","album":"Before the Storm","playlist":"Overland Mix","artworkUrl":"","playing":true,"elapsedSec":15,"durationSec":225},"playlists":[],"queue":[],"activeQueueIndex":0}"#,
            ))
            .await
            .unwrap();

        let mut saw_ytm = false;
        for _ in 0..10 {
            if let Ok(ev) = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                ui_rx.recv(),
            )
            .await
                && let Ok(RuntimeUiEvent::YtmUpdated(snap)) = ev
                && snap.connected
                && snap.now_playing.title == "Sandstorm"
            {
                saw_ytm = true;
                break;
            }
        }
        assert!(saw_ytm);

        // Dispatch command from runtime -> received by YTM WS client
        let _ = app.ytm_cmd_tx.send(YtmCommand::Next);
        let next_msg = ytm_ws.next().await.unwrap().unwrap();
        assert!(next_msg.into_text().unwrap().contains("next"));

        server.abort();
    }

    #[test]
    fn mercator_world_roundtrip_and_tile_fallback() {
        let (wx, wy) = lat_lon_to_world(40.015, -105.2705);
        let (lat, lon) = world_to_lat_lon(wx, wy);
        assert!((lat - 40.015).abs() < 1e-6);
        assert!((lon - -105.2705).abs() < 1e-6);

        let cache = TileCache::new(std::env::temp_dir().join("gx470-tile-unit-test"));
        let parent_key = TileKey {
            style: TileStyle::VectorDark,
            z: 10,
            x: 212,
            y: 387,
        };
        cache.insert_for_test(
            parent_key,
            DecodedTile {
                width: 4,
                height: 4,
                rgba: Arc::new(vec![255; 4 * 4 * 4]),
                has_opaque_pixels: true,
            },
        );

        // Child at z=12 (4x4 grid inside z=10) at (212*4 + 3, 387*4 + 1)
        let child_key = TileKey {
            style: TileStyle::VectorDark,
            z: 12,
            x: 212 * 4 + 3,
            y: 387 * 4 + 1,
        };
        let (_tile, u0, v0, scale) = cache.get_or_parent(child_key).expect("parent fallback");
        assert!((scale - 0.25).abs() < 1e-6);
        assert!((u0 - 0.75).abs() < 1e-6);
        assert!((v0 - 0.25).abs() < 1e-6);

        let batch = cache.resolve_batch(&[parent_key, child_key]);
        assert_eq!(batch.len(), 2);
        let (_, bu0, bv0, bscale) = batch[1].clone().expect("batch child fallback");
        assert!((bscale - 0.25).abs() < 1e-6);
        assert!((bu0 - 0.75).abs() < 1e-6);
        assert!((bv0 - 0.25).abs() < 1e-6);

        for style in [
            TileStyle::VectorDark,
            TileStyle::VectorDarkLabels,
            TileStyle::VectorLight,
            TileStyle::VectorLightLabels,
            TileStyle::Satellite,
            TileStyle::SatelliteLabels,
            TileStyle::Topo,
        ] {
            let url = style.url(15, 6802, 12403);
            assert!(!url.contains("cartocdn"), "unexpected watermarked URL: {url}");
        }
        assert_eq!(TileStyle::VectorDark.max_zoom(), 16);
        assert_eq!(TileStyle::VectorLight.max_zoom(), 16);
    }

    #[test]
    fn parses_photon_search_results() {
        let sample = br#"{
          "type": "FeatureCollection",
          "features": [
            {
              "geometry": { "coordinates": [-105.2927, 40.0044] },
              "properties": {
                "name": "Chautauqua Park",
                "street": "Baseline Rd",
                "city": "Boulder",
                "state": "Colorado",
                "osm_value": "park"
              }
            },
            {
              "geometry": { "coordinates": [-105.2927, 40.0044] },
              "properties": {
                "name": "Chautauqua Park",
                "street": "Baseline Rd",
                "city": "Boulder",
                "state": "Colorado",
                "osm_value": "park"
              }
            }
          ]
        }"#;
        let places = parse_photon_response(sample, 40.015, -105.2705);
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].name, "Chautauqua Park");
        assert_eq!(places[0].subtitle, "Baseline Rd, Boulder, Colorado");
        assert!(places[0].distance_m > 1500.0);
    }

    #[test]
    fn parses_osrm_turn_by_turn_route_and_progress() {
        let sample = br#"{
          "code": "Ok",
          "routes": [{
            "distance": 2400.0,
            "duration": 300.0,
            "geometry": {
              "coordinates": [[-105.2705, 40.0150], [-105.2705, 40.0100], [-105.2800, 40.0100], [-105.2927, 40.0044]]
            },
            "legs": [{
              "steps": [
                {
                  "name": "Broadway",
                  "distance": 555.0,
                  "maneuver": { "type": "depart", "modifier": "straight", "location": [-105.2705, 40.0150] }
                },
                {
                  "name": "Baseline Rd",
                  "distance": 810.0,
                  "maneuver": { "type": "turn", "modifier": "right", "location": [-105.2705, 40.0100] }
                },
                {
                  "name": "Flagstaff Rd",
                  "distance": 0.0,
                  "maneuver": { "type": "arrive", "modifier": "straight", "location": [-105.2927, 40.0044] }
                }
              ]
            }]
          }]
        }"#;

        let route = parse_osrm_route(sample, "Chautauqua Park").expect("valid osrm");
        assert!(!route.is_offline);
        assert_eq!(route.coordinates.len(), 4);
        assert_eq!(route.steps.len(), 3);
        assert_eq!(route.next_maneuver, "Turn right onto Baseline Rd");
        assert_eq!(route.next_icon, "right");
        assert_eq!(route.then_maneuver, "Arrive at Chautauqua Park");

        let gps = GpsFix {
            lat: 40.0149,
            lon: -105.2705,
            fix_mode: 3,
            connected: true,
            ..GpsFix::default()
        };
        let progress = compute_route_progress(&route, &gps);
        assert_eq!(progress.next_maneuver, "Turn right onto Baseline Rd");
        assert_eq!(progress.next_icon, "right");
        assert!(progress.remaining_distance_m > 1800.0);
        assert!(progress.next_turn_distance_m > 400.0);
    }

    #[test]
    fn mock_driver_parks_when_idle_and_follows_route_with_forward_bearing() {
        let mut driver = MockDriver::default();
        assert!(!driver.is_moving());
        let parked_a = driver.step(0.5);
        let parked_b = driver.step(0.5);
        assert_eq!(parked_a.speed_ms, Some(0.0));
        assert!((parked_a.lat - parked_b.lat).abs() < 1e-12);
        assert!((parked_a.lon - parked_b.lon).abs() < 1e-12);
        assert_eq!(parked_a.heading_deg, parked_b.heading_deg);

        // L-shaped route: East ~500m, then North ~400m
        driver.set_route(Some(MockRouteTrack {
            id: "route-1".to_string(),
            coords: vec![
                [-105.2785, 40.0150],
                [-105.2726, 40.0150],
                [-105.2726, 40.0186],
            ],
            point_speeds_ms: Vec::new(),
        }));
        assert!(driver.is_moving());

        let start = driver.current_fix();
        let h_east = start.heading_deg.expect("heading");
        assert!((h_east - 90.0).abs() < 2.0, "expected ~90 deg East, got {h_east}");

        let f1 = driver.step(1.0);
        assert!(f1.speed_ms.unwrap_or(0.0) > 10.0);
        assert!(f1.lon > start.lon, "expected eastward travel along segment 1");

        // Advance around the corner onto northbound segment
        for _ in 0..80 {
            driver.step(0.5);
        }
        let mid_north = driver.current_fix();
        if driver.is_moving() {
            let h_north = mid_north.heading_deg.expect("north heading");
            assert!(
                h_north < 25.0 || h_north > 335.0,
                "expected ~0 deg North after turn, got {h_north}"
            );
        }

        // Complete route and verify clean park at destination
        for _ in 0..120 {
            driver.step(0.5);
        }
        assert!(!driver.is_moving());
        let arrived = driver.step(0.5);
        assert_eq!(arrived.speed_ms, Some(0.0));
        assert!((arrived.lat - 40.0186).abs() < 1e-5);
        assert!((arrived.lon - (-105.2726)).abs() < 1e-5);
    }

    #[tokio::test]
    async fn search_places_empty_and_clear_search_increment_seq_and_reset_results() {
        let app = make_test_app(std::env::temp_dir());
        let mut rx = app.ui_events_tx.subscribe();
        let handle = crate::bridge::RuntimeHandle {
            http_addr: app.cfg.http_addr.clone(),
            ws_addr: app.cfg.ws_addr.clone(),
            inner: app.clone(),
        };

        handle.search_places("   ".to_string());
        match rx.recv().await.unwrap() {
            RuntimeUiEvent::SearchResultsUpdated(v) => assert!(v.is_empty()),
            other => panic!("unexpected event: {other:?}"),
        }
        match rx.recv().await.unwrap() {
            RuntimeUiEvent::SearchBusy(b) => assert!(!b),
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(app.state.lock().unwrap().search_request_seq, 1);

        handle.clear_search();
        match rx.recv().await.unwrap() {
            RuntimeUiEvent::SearchResultsUpdated(v) => assert!(v.is_empty()),
            other => panic!("unexpected event: {other:?}"),
        }
        match rx.recv().await.unwrap() {
            RuntimeUiEvent::SearchBusy(b) => assert!(!b),
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(app.state.lock().unwrap().search_request_seq, 2);

        // A debounced search canceled immediately by clear_search never fires SearchBusy(true).
        handle.search_places_debounced("Chautauqua".to_string(), 80);
        assert_eq!(app.state.lock().unwrap().search_request_seq, 3);
        handle.clear_search();
        assert_eq!(app.state.lock().unwrap().search_request_seq, 4);
        match rx.recv().await.unwrap() {
            RuntimeUiEvent::SearchResultsUpdated(v) => assert!(v.is_empty()),
            other => panic!("unexpected event: {other:?}"),
        }
        match rx.recv().await.unwrap() {
            RuntimeUiEvent::SearchBusy(b) => assert!(!b),
            other => panic!("unexpected event: {other:?}"),
        }
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        assert!(
            matches!(rx.try_recv(), Err(tokio::sync::broadcast::error::TryRecvError::Empty)),
            "superseded debounced search must not emit events"
        );
    }

    #[test]
    fn route_index_long_route_progress_is_accurate_and_fast() {
        // 30,000-point synthetic cross-country route with 120 steps (~250 coords per step)
        let n = 30_000usize;
        let coords: Vec<[f64; 2]> = (0..n)
            .map(|i| {
                let t = i as f64 / (n - 1) as f64;
                [-122.4 + t * 48.0, 37.7 + (t * 6.0).sin() * 2.5]
            })
            .collect();
        let total_dist: f64 = coords
            .windows(2)
            .map(|w| haversine_meters(w[0][1], w[0][0], w[1][1], w[1][0]))
            .sum();

        let step_count = 120usize;
        let mut steps = Vec::with_capacity(step_count);
        for s in 0..step_count {
            let idx = (s * (n - 1)) / (step_count - 1);
            let next_idx = (((s + 1) * (n - 1)) / (step_count - 1)).min(n - 1);
            let seg_dist = haversine_meters(
                coords[idx][1],
                coords[idx][0],
                coords[next_idx][1],
                coords[next_idx][0],
            );
            steps.push(RouteStep {
                instruction: format!("Step {s}"),
                street_name: format!("US-{s}"),
                maneuver_type: if s == step_count - 1 {
                    "arrive".to_string()
                } else {
                    "turn".to_string()
                },
                modifier: "right".to_string(),
                icon_key: if s == step_count - 1 {
                    "arrive".to_string()
                } else {
                    "right".to_string()
                },
                distance_m: seg_dist,
                location: coords[idx],
                ..RouteStep::default()
            });
        }

        let route = ActiveRoute {
            destination_name: "New York".to_string(),
            distance_m: total_dist,
            eta_minutes: 2400,
            next_maneuver: "Head East".to_string(),
            next_street: "US-1".to_string(),
            coordinates: coords.clone(),
            duration_s: 144_000.0,
            next_icon: "right".to_string(),
            next_turn_distance_m: 1000.0,
            then_maneuver: "Step 2".to_string(),
            then_icon: "right".to_string(),
            steps,
            is_offline: false,
            ..ActiveRoute::default()
        };

        let index = RouteIndex::build(&route);
        assert_eq!(index.world_coords.len(), n);
        assert_eq!(index.cum_dist_m.len(), n);
        assert_eq!(index.step_coords.len(), step_count);
        assert!(index.min_wx < index.max_wx);

        let mid_idx = 15_000usize;
        let gps = GpsFix {
            lat: coords[mid_idx][1],
            lon: coords[mid_idx][0],
            fix_mode: 3,
            connected: true,
            ..GpsFix::default()
        };
        let p = compute_route_progress_indexed(&route, &index, &gps, 14_980);
        assert_eq!(p.closest_coord_idx, mid_idx);
        assert!(p.upcoming_step_idx >= 55 && p.upcoming_step_idx <= 65);
        let baseline = compute_route_progress(&route, &gps);
        assert_eq!(baseline.closest_coord_idx, p.closest_coord_idx);
        assert_eq!(baseline.upcoming_step_idx, p.upcoming_step_idx);
    }

    #[tokio::test]
    async fn web_preview_routes_serve_html_frames_and_input() {
        let app = make_test_app(std::env::temp_dir());
        let handle = RuntimeHandle {
            http_addr: app.cfg.http_addr.clone(),
            ws_addr: app.cfg.ws_addr.clone(),
            inner: app.clone(),
        };
        let mut input_rx = handle.subscribe_preview_input();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = build_http_router(app);
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let (status, _head, html_body) =
            raw_http_request(addr, "GET /preview HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await;
        assert_eq!(status, 200);
        assert!(String::from_utf8_lossy(&html_body).contains("<canvas id=\"screen\""));
        assert!(!handle.preview_has_active_viewer());

        let body_json = r#"{"kind":"pointer_down","x":0.5,"y":0.25}"#;
        let req = format!(
            "POST /preview/input HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body_json.len(),
            body_json
        );
        let (post_status, _, _) = raw_http_request(addr, &req).await;
        assert_eq!(post_status, 204);
        assert!(handle.preview_has_active_viewer());
        match input_rx.recv().await.unwrap() {
            PreviewInputEvent::PointerDown { x, y } => {
                assert!((x - 0.5).abs() < 1e-5 && (y - 0.25).abs() < 1e-5);
            }
            other => panic!("unexpected input event: {other:?}"),
        }

        handle.publish_preview_jpeg(vec![0xFF, 0xD8, 0xFF, 0xD9]);
        let (img_status, img_head, img_body) = raw_http_request(
            addr,
            "GET /preview/frame.jpg?after=0 HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert_eq!(img_status, 200);
        assert!(img_head.to_ascii_lowercase().contains("x-frame-seq: 1"));
        assert_eq!(img_body, vec![0xFF, 0xD8, 0xFF, 0xD9]);
    }

    #[test]
    fn parses_alternatives_multi_leg_lanes_and_options_ranking() {
        let osrm_json = br#"{
          "code": "Ok",
          "routes": [
            {
              "distance": 12000.0,
              "duration": 600.0,
              "geometry": { "type": "LineString", "coordinates": [[-105.278, 40.015], [-105.260, 40.015], [-105.250, 40.025]] },
              "legs": [
                {
                  "summary": "E-470 Tollway",
                  "steps": [
                    {
                      "name": "Canyon Blvd",
                      "distance": 400.0,
                      "maneuver": { "type": "depart", "modifier": "straight", "location": [-105.278, 40.015] },
                      "intersections": [
                        { "classes": [] },
                        { "lanes": [
                          { "valid": false, "indications": ["left"] },
                          { "valid": true, "indications": ["straight"] },
                          { "valid": true, "indications": ["straight", "right"] }
                        ]}
                      ]
                    },
                    {
                      "name": "E-470 Express Toll",
                      "destinations": "Denver Airport; Pena Blvd",
                      "distance": 6000.0,
                      "maneuver": { "type": "turn", "modifier": "right", "location": [-105.260, 40.015] },
                      "intersections": [{ "classes": ["toll", "motorway"] }]
                    }
                  ]
                },
                {
                  "summary": "Baseline Rd",
                  "steps": [
                    {
                      "name": "Baseline Rd",
                      "exits": "14B",
                      "distance": 5600.0,
                      "maneuver": { "type": "off ramp", "modifier": "slight right", "location": [-105.250, 40.025] },
                      "intersections": [{ "lanes": [{ "valid": true, "indications": ["slight right"] }] }]
                    }
                  ]
                }
              ]
            },
            {
              "distance": 14500.0,
              "duration": 780.0,
              "geometry": { "type": "LineString", "coordinates": [[-105.278, 40.015], [-105.250, 40.025]] },
              "legs": [
                {
                  "summary": "Arapahoe Rd",
                  "steps": [
                    { "name": "Arapahoe Rd", "distance": 14500.0, "maneuver": { "type": "depart", "modifier": "straight", "location": [-105.278, 40.015] } }
                  ]
                }
              ]
            }
          ]
        }"#;

        let wps = vec![RouteWaypoint {
            name: "Coffee Stop".into(),
            lat: 40.015,
            lon: -105.260,
        }];
        let routes = parse_osrm_routes(osrm_json, "Denver", &wps);
        assert_eq!(routes.len(), 2);
        assert!(routes[0].has_tolls);
        assert!(routes[0].has_highways);
        assert!(!routes[1].has_tolls);
        assert_eq!(routes[0].summary, "Via E-470 Tollway · Baseline Rd");
        assert_eq!(routes[0].steps.len(), 3);
        assert_eq!(routes[0].steps[1].exit_info, "Denver Airport");
        assert_eq!(routes[0].steps[2].exit_info, "Exit 14B");
        assert_eq!(routes[0].steps[1].lanes.len(), 3);
        assert!(!routes[0].steps[1].lanes[0].valid);
        assert!(routes[0].steps[1].lanes[2].valid);
        assert_eq!(routes[0].steps[1].lanes[2].indication, "right");

        let ranked = rank_routes_for_options(
            routes,
            RouteOptions {
                avoid_tolls: true,
                avoid_highways: false,
            },
        );
        assert_eq!(ranked[0].summary, "Via Arapahoe Rd");
    }

    #[test]
    fn segment_projection_snaps_vehicle_and_computes_cross_track_and_arrival() {
        let route = ActiveRoute {
            destination_name: "Test Dest".to_string(),
            distance_m: 1000.0,
            eta_minutes: 2,
            next_maneuver: "Head E".to_string(),
            next_street: "Canyon".to_string(),
            coordinates: vec![[-105.2800, 40.0150], [-105.2700, 40.0150]],
            duration_s: 120.0,
            ..Default::default()
        };
        let index = RouteIndex::build(&route);
        // Vehicle ~18m north of midpoint between -105.2800 and -105.2700
        let off_fix = GpsFix {
            lat: 40.01516,
            lon: -105.2750,
            heading_deg: Some(85.0),
            speed_ms: Some(12.0),
            ..Default::default()
        };
        let prog = compute_route_progress_indexed(&route, &index, &off_fix, 0);
        assert!(
            (prog.snapped_lat - 40.0150).abs() < 1e-5,
            "expected snapped_lat onto E-W road, got {}",
            prog.snapped_lat
        );
        assert!((prog.cross_track_m - 17.8).abs() < 2.5);
        assert!((prog.snapped_bearing_deg - 90.0).abs() < 1.5);
        assert!(!prog.arrived);

        let end_fix = GpsFix {
            lat: 40.0150,
            lon: -105.2701,
            heading_deg: Some(90.0),
            speed_ms: Some(2.0),
            ..Default::default()
        };
        let end_prog = compute_route_progress_indexed(&route, &index, &end_fix, 0);
        assert!(end_prog.arrived);
    }

    #[test]
    fn off_route_tracker_debounces_reroutes_and_respects_cooldown() {
        let mut tracker = OffRouteTracker::default();
        assert_eq!(
            tracker.evaluate(1, 1000, false, false, 60.0, Some(90.0), 90.0, 12.0),
            OffRouteAction::OffRoutePending
        );
        // Recovered before 2.5s -> stays OnRoute
        assert_eq!(
            tracker.evaluate(1, 2200, false, false, 10.0, Some(90.0), 90.0, 12.0),
            OffRouteAction::OnRoute
        );
        // Sustained > 45m for >= 2.5s -> triggers Reroute
        assert_eq!(
            tracker.evaluate(1, 3000, false, false, 52.0, Some(90.0), 90.0, 12.0),
            OffRouteAction::OffRoutePending
        );
        assert_eq!(
            tracker.evaluate(1, 5600, false, false, 55.0, Some(90.0), 90.0, 12.0),
            OffRouteAction::Reroute
        );
        // Cooldown (< 8s) blocks immediate second reroute
        assert_eq!(
            tracker.evaluate(1, 9000, false, false, 120.0, Some(270.0), 90.0, 12.0),
            OffRouteAction::OffRoutePending
        );
        // Wrong-way after cooldown (> 22m + 180 deg offset) reroutes once sustained
        assert_eq!(
            tracker.evaluate(1, 14_000, false, false, 30.0, Some(270.0), 90.0, 12.0),
            OffRouteAction::OffRoutePending
        );
        assert_eq!(
            tracker.evaluate(1, 16_600, false, false, 30.0, Some(270.0), 90.0, 12.0),
            OffRouteAction::Reroute
        );
    }

    #[test]
    fn parses_speed_limits_from_mapbox_maxspeed_and_osrm_classes() {
        let json = br#"{
          "code": "Ok",
          "routes": [{
            "distance": 5000.0,
            "duration": 200.0,
            "geometry": { "type": "LineString", "coordinates": [[-105.28, 40.01], [-105.25, 40.02], [-105.22, 40.03]] },
            "legs": [{
              "summary": "US 36",
              "annotation": {
                "maxspeed": [{ "speed": 55, "unit": "mph" }, { "speed": 105, "unit": "km/h" }]
              },
              "steps": [
                {
                  "name": "Denver-Boulder Turnpike",
                  "ref": "US 36",
                  "distance": 3000.0,
                  "duration": 100.0,
                  "geometry": { "type": "LineString", "coordinates": [[-105.28, 40.01], [-105.25, 40.02]] },
                  "maneuver": { "type": "depart", "modifier": "straight", "location": [-105.28, 40.01] },
                  "intersections": [{ "classes": ["motorway"] }]
                },
                {
                  "name": "Local St",
                  "distance": 2000.0,
                  "duration": 150.0,
                  "maneuver": { "type": "turn", "modifier": "left", "location": [-105.25, 40.02] },
                  "intersections": [{ "classes": [] }]
                }
              ]
            }]
          }]
        }"#;
        let route = parse_osrm_route(json, "Boulder").expect("route");
        assert_eq!(route.steps[0].speed_limit_mph, Some(55));
        assert_eq!(route.steps[1].speed_limit_mph, Some(35));
    }

    #[test]
    fn places_store_persists_home_work_favorites_and_recents_atomically() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("gx470-places-test-{nanos}"));
        let path = dir.join("places.json");

        let mut store = PlacesStore::load_or_default(&path);
        assert!(store.home.is_some());
        assert!(store.work.is_none());
        assert_eq!(store.favorites.len(), 2);

        store.set_work(SavedPlace::new("work", "Work", "1700 Lincoln St, Denver", 39.743, -104.986));
        assert!(store.toggle_favorite(SavedPlace::from_coords(
            "fav",
            "Red Rocks",
            "Morrison, CO",
            39.6654,
            -105.2057,
        )));
        assert!(store.is_favorite(39.6654, -105.2057));
        assert_eq!(store.favorites.len(), 3);

        for i in 0..15 {
            store.record_recent(SavedPlace::from_coords(
                "rec",
                format!("Trail {i}"),
                "CO",
                40.0 + f64::from(i) * 0.01,
                -105.2,
            ));
        }
        assert_eq!(store.recents.len(), 12);

        store.save(&path).expect("save places.json");
        let reloaded = PlacesStore::load_or_default(&path);
        assert_eq!(
            reloaded.work.as_ref().map(|p| p.subtitle.as_str()),
            Some("1700 Lincoln St, Denver")
        );
        assert!(reloaded.is_favorite(39.6654, -105.2057));
        assert_eq!(reloaded.recents.len(), 12);

        // Toggle off existing favorite by nearby coordinates (< 45m)
        let mut reloaded = reloaded;
        assert!(!reloaded.toggle_favorite(SavedPlace::from_coords(
            "fav",
            "Red Rocks",
            "Morrison, CO",
            39.66545,
            -105.2057,
        )));
        assert!(!reloaded.is_favorite(39.6654, -105.2057));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn http_places_endpoint_and_reverse_geocode_parser() {
        let rev_json = br#"{
          "type": "FeatureCollection",
          "features": [{
            "type": "Feature",
            "geometry": { "type": "Point", "coordinates": [-105.2942, 40.0048] },
            "properties": { "name": "Panorama Trail", "county": "Boulder", "state": "Colorado", "osm_value": "path" }
          }]
        }"#;
        let places = parse_photon_response(rev_json, 40.015, -105.278);
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].name, "Panorama Trail");
        assert!(places[0].subtitle.contains("Boulder"));

        let app = make_test_app(std::env::temp_dir().join("gx470-nonexistent-maps"));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = build_http_router(app);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let (status, _, body) = raw_http_request(
            addr,
            &format!("GET /api/places HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert_eq!(status, 200);
        let parsed: PlacesStore = serde_json::from_slice(&body).expect("json places");
        assert!(parsed.home.is_some());
        assert!(!parsed.favorites.is_empty());

        server.abort();
    }

    #[test]
    fn voice_prompt_engine_thresholds_dedup_and_modes() {
        let mut engine = VoicePromptEngine::default();
        // Beyond 1700m: silent
        assert_eq!(
            engine.evaluate(1, 2200.0, "Turn right onto Pearl St", None, None),
            None
        );

        // Advance stage (~1 mile / 1400m) -> Routine
        let (msg1, urg1) = engine
            .evaluate(1, 1400.0, "Turn right onto Pearl St", None, None)
            .expect("1 mile prompt");
        assert_eq!(urg1, VoiceUrgency::Routine);
        assert!(msg1.contains("In 1 mile"));
        assert!(msg1.contains("turn right onto Pearl St"));

        // Duplicate distance inside same stage does not repeat
        assert_eq!(
            engine.evaluate(1, 900.0, "Turn right onto Pearl St", None, None),
            None
        );

        // 500ft stage -> Alert + chained short 'then' step
        let (msg2, urg2) = engine
            .evaluate(
                1,
                145.0,
                "Turn right onto Pearl St",
                Some("Turn left onto 15th St"),
                Some(90.0),
            )
            .expect("500ft prompt");
        assert_eq!(urg2, VoiceUrgency::Alert);
        assert!(msg2.contains("In 500 feet"));
        assert!(msg2.contains("then turn left onto 15th St"));

        // Imminent stage (<=45m) -> Alert
        let (msg3, urg3) = engine
            .evaluate(1, 30.0, "Turn right onto Pearl St", None, None)
            .expect("imminent prompt");
        assert_eq!(urg3, VoiceUrgency::Alert);
        assert_eq!(msg3, "Turn right onto Pearl St now");

        // Mode filtering checks
        assert!(VoiceMode::On.should_speak(VoiceUrgency::Routine));
        assert!(VoiceMode::On.should_speak(VoiceUrgency::Alert));
        assert!(!VoiceMode::AlertsOnly.should_speak(VoiceUrgency::Routine));
        assert!(VoiceMode::AlertsOnly.should_speak(VoiceUrgency::Alert));
        assert!(!VoiceMode::Muted.should_speak(VoiceUrgency::Alert));
    }

    #[test]
    fn voice_intent_parser_covers_navigation_stops_and_settings() {
        assert_eq!(parse_voice_intent("Hey Tesla, take me home!"), Some(VoiceIntent::NavigateHome));
        assert_eq!(parse_voice_intent("go to work"), Some(VoiceIntent::NavigateWork));
        assert_eq!(
            parse_voice_intent("Navigate to Red Rocks Amphitheatre"),
            Some(VoiceIntent::NavigateTo("Red Rocks Amphitheatre".into()))
        );
        assert_eq!(
            parse_voice_intent("Add coffee along the route"),
            Some(VoiceIntent::AddStop("coffee".into()))
        );
        assert_eq!(
            parse_voice_intent("add stop Starbucks"),
            Some(VoiceIntent::AddStop("Starbucks".into()))
        );
        assert_eq!(parse_voice_intent("mute guidance"), Some(VoiceIntent::SetVoiceMode(VoiceMode::Muted)));
        assert_eq!(parse_voice_intent("alerts only"), Some(VoiceIntent::SetVoiceMode(VoiceMode::AlertsOnly)));
        assert_eq!(parse_voice_intent("avoid tolls"), Some(VoiceIntent::SetAvoidTolls(true)));
        assert_eq!(parse_voice_intent("cancel navigation"), Some(VoiceIntent::CancelRoute));
    }

    #[test]
    fn parses_mapbox_congestion_and_detour_minutes() {
        let json = br#"{
          "code": "Ok",
          "routes": [{
            "distance": 1200.0,
            "duration": 95.0,
            "geometry": {
              "type": "LineString",
              "coordinates": [[-105.280, 40.015], [-105.275, 40.015], [-105.270, 40.015], [-105.265, 40.015]]
            },
            "legs": [{
              "summary": "Arapahoe Rd",
              "annotation": {
                "congestion": ["low", "heavy", "severe"]
              },
              "steps": [{
                "name": "Arapahoe Rd",
                "distance": 1200.0,
                "duration": 95.0,
                "maneuver": { "type": "depart", "modifier": "straight", "location": [-105.280, 40.015] }
              }]
            }]
          }]
        }"#;
        let route = parse_osrm_route(json, "Boulder").expect("mapbox route");
        assert_eq!(route.segment_congestion, vec![0, 2, 3]);

        // Place directly on the route -> +1 min
        let (d_on, min_on) = estimate_route_detour_minutes(&route, 0, 40.015, -105.275);
        assert!(d_on < 5.0);
        assert_eq!(min_on, 1);

        // Place ~1.1km (~0.01 deg lat) off route -> several extra minutes
        let (d_off, min_off) = estimate_route_detour_minutes(&route, 0, 40.025, -105.275);
        assert!(d_off > 900.0);
        assert!(min_off >= 4);
    }

    #[tokio::test]
    async fn http_voice_transcript_executes_command_and_updates_status() {
        let app = make_test_app(std::env::temp_dir().join("gx470-nonexistent-voice"));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = build_http_router(app.clone());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let payload = br#"{"transcript":"alerts only"}"#;
        let req = format!(
            "POST /api/voice/transcript HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            std::str::from_utf8(payload).unwrap()
        );
        let (status, _, body) = raw_http_request(addr, &req).await;
        assert_eq!(status, 200);
        let resp: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(resp["accepted"], true);
        assert_eq!(resp["intent"], "voice_mode");

        let (st_code, _, st_body) = raw_http_request(
            addr,
            &format!("GET /api/status HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert_eq!(st_code, 200);
        let status_json: serde_json::Value = serde_json::from_slice(&st_body).expect("status");
        assert_eq!(status_json["voiceMode"], "alerts");

        server.abort();
    }

    #[test]
    fn parses_mapbox_searchbox_and_geocode_v6_responses() {
        let searchbox_json = br#"{
          "type": "FeatureCollection",
          "features": [
            {
              "type": "Feature",
              "geometry": { "type": "Point", "coordinates": [-105.2755, 40.0085] },
              "properties": {
                "mapbox_id": "poi.123",
                "name": "Starbucks",
                "full_address": "1352 College Avenue, Boulder, Colorado 80302, United States",
                "place_formatted": "Boulder, Colorado 80302, United States",
                "poi_category": ["coffee shop", "cafe"]
              }
            },
            {
              "type": "Feature",
              "geometry": { "type": "Point", "coordinates": [-105.2785, 40.0159] },
              "properties": {
                "mapbox_id": "addr.456",
                "name": "1212 Canyon Boulevard",
                "full_address": "1212 Canyon Boulevard, Boulder, Colorado 80302, United States",
                "place_formatted": "Boulder, Colorado 80302, United States",
                "feature_type": "address"
              }
            }
          ]
        }"#;
        let places = parse_mapbox_search_response(searchbox_json, 40.015, -105.278);
        assert_eq!(places.len(), 2);
        assert_eq!(places[0].id, "poi.123");
        assert_eq!(places[0].name, "Starbucks");
        assert_eq!(places[0].subtitle, "1352 College Avenue, Boulder, Colorado 80302");
        assert_eq!(places[0].category, "coffee shop");

        // Address result strips redundant repeating street name from subtitle
        assert_eq!(places[1].name, "1212 Canyon Boulevard");
        assert_eq!(places[1].subtitle, "Boulder, Colorado 80302");
        assert_eq!(places[1].category, "address");
    }

    #[test]
    fn mapbox_tile_style_urls_cache_keys_and_zoom_limits() {
        assert_eq!(TileStyle::VectorDark.cache_key_for(false), "esri-dark-base-v2");
        assert_eq!(TileStyle::VectorDark.cache_key_for(true), "mb-dark-v11-2x");
        assert_eq!(TileStyle::VectorLight.cache_key_for(true), "mb-light-v11-2x");
        assert_eq!(TileStyle::Satellite.cache_key_for(true), "mb-sat-streets-2x");
        assert_eq!(TileStyle::Topo.cache_key_for(true), "mb-outdoors-2x");

        assert_eq!(TileStyle::VectorDark.max_zoom_for(false), 16);
        assert_eq!(TileStyle::VectorDark.max_zoom_for(true), 18);

        let url = TileStyle::VectorDark.url_for(15, 6802, 12405, Some("pk.test-token"));
        assert_eq!(
            url,
            "https://api.mapbox.com/styles/v1/mapbox/dark-v11/tiles/256/15/6802/12405@2x?access_token=pk.test-token"
        );
        let fallback = TileStyle::VectorDark.url_for(15, 6802, 12405, None);
        assert!(fallback.contains("arcgisonline.com"));

        let dir = std::env::temp_dir();
        assert!(!TileCache::new_with_mapbox(dir.clone(), None).uses_mapbox());
        assert!(!TileCache::new_with_mapbox(dir.clone(), Some("   ".into())).uses_mapbox());
        assert!(TileCache::new_with_mapbox(dir, Some("pk.test-token".into())).uses_mapbox());
    }

    #[test]
    fn parses_mapbox_traffic_delay_and_clear_status() {
        let heavy_json = br#"{
          "code": "Ok",
          "routes": [{
            "distance": 16000.0,
            "duration": 1500.0,
            "duration_typical": 960.0,
            "geometry": { "type": "LineString", "coordinates": [[-105.28, 40.01], [-105.10, 39.95]] },
            "legs": [{
              "summary": "US-36 E",
              "annotation": { "congestion": ["low", "heavy"] },
              "steps": [{ "name": "US-36", "distance": 16000.0, "maneuver": { "type": "depart", "modifier": "straight", "location": [-105.28, 40.01] } }]
            }]
          }]
        }"#;
        let heavy = parse_osrm_route(heavy_json, "Denver").expect("heavy route");
        assert!(heavy.has_traffic_data);
        assert_eq!(heavy.traffic_delay_minutes, 9);
        assert_eq!(heavy.traffic_badge(), ("heavy", "+9 min traffic".to_string()));

        let clear_json = br#"{
          "code": "Ok",
          "routes": [{
            "distance": 8000.0,
            "duration": 600.0,
            "duration_typical": 590.0,
            "geometry": { "type": "LineString", "coordinates": [[-105.28, 40.01], [-105.20, 40.01]] },
            "legs": [{
              "summary": "Arapahoe Rd",
              "annotation": { "congestion": ["low", "low"] },
              "steps": [{ "name": "Arapahoe Rd", "distance": 8000.0, "maneuver": { "type": "depart", "modifier": "straight", "location": [-105.28, 40.01] } }]
            }]
          }]
        }"#;
        let clear = parse_osrm_route(clear_json, "Lafayette").expect("clear route");
        assert!(clear.has_traffic_data);
        assert_eq!(clear.traffic_delay_minutes, 0);
        assert_eq!(clear.traffic_badge(), ("clear", "Clear traffic".to_string()));
    }

    #[test]
    fn decodes_valhalla_polyline6_and_parses_valhalla_route() {
        // Precision-6 encoded points: (40.015000, -105.278000) -> (40.016000, -105.270000)
        // Lat1=40015000 (idx*2=80030000 -> `g{p`nA`), Lon1=-105278000 -> `xiyjdD`
        let encode6 = |pts: &[[f64; 2]]| -> String {
            let mut s = String::new();
            let mut plat = 0_i64;
            let mut plon = 0_i64;
            let mut push_val = |v: i64| {
                let mut u = if v < 0 { !(v << 1) } else { v << 1 };
                while u >= 0x20 {
                    s.push((((u & 0x1f) | 0x20) as u8 + 63) as char);
                    u >>= 5;
                }
                s.push((u as u8 + 63) as char);
            };
            for pt in pts {
                let lat = (pt[1] * 1e6).round() as i64;
                let lon = (pt[0] * 1e6).round() as i64;
                push_val(lat - plat);
                push_val(lon - plon);
                plat = lat;
                plon = lon;
            }
            s
        };

        let sample = vec![[-105.278, 40.015], [-105.274, 40.0155], [-105.270, 40.016]];
        let shape = encode6(&sample);
        let decoded = decode_polyline6(&shape);
        assert_eq!(decoded.len(), 3);
        assert!((decoded[0][0] - (-105.278)).abs() < 1e-5);
        assert!((decoded[2][1] - 40.016).abs() < 1e-5);

        let valhalla_json = serde_json::json!({
            "trip": {
                "units": "miles",
                "summary": { "length": 1.5, "time": 180.0 },
                "legs": [{
                    "shape": shape,
                    "maneuvers": [
                        {
                            "type": 1,
                            "instruction": "Drive east on Canyon Blvd.",
                            "street_names": ["Canyon Blvd"],
                            "length": 0.9,
                            "time": 110.0,
                            "begin_shape_index": 0
                        },
                        {
                            "type": 10,
                            "instruction": "Turn right onto 28th St.",
                            "street_names": ["28th St"],
                            "length": 0.6,
                            "time": 70.0,
                            "begin_shape_index": 1
                        }
                    ]
                }]
            },
            "alternates": [{
                "trip": {
                    "units": "miles",
                    "summary": { "length": 1.8, "time": 210.0 },
                    "legs": [{
                        "shape": shape,
                        "maneuvers": [
                            { "type": 1, "instruction": "Head north", "street_names": ["Pearl St"], "length": 1.8, "time": 210.0, "begin_shape_index": 0 }
                        ]
                    }]
                }
            }]
        });
        let bytes = serde_json::to_vec(&valhalla_json).unwrap();
        let routes = parse_valhalla_routes(&bytes, "28th St", &[]);
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].eta_minutes, 3);
        assert_eq!(routes[0].steps.len(), 2);
        assert_eq!(routes[0].next_street, "28th St");
        assert!((routes[0].distance_m - 2414.0).abs() < 5.0);
    }

    #[test]
    fn places_store_offline_search_matches_home_work_favorites_and_recents() {
        let mut store = PlacesStore::seeded_default();
        store.set_work(SavedPlace::new("work", "Office", "1700 Lincoln St, Denver", 39.743, -104.986));
        store.record_recent(SavedPlace::new("rec-1", "Pearl Street Mall", "Downtown Boulder", 40.018, -105.279));

        let bldr = store.search_local("chautauqua", 40.015, -105.278);
        assert_eq!(bldr.len(), 1);
        assert_eq!(bldr[0].name, "Chautauqua Park");

        let denver = store.search_local("lincoln", 40.015, -105.278);
        assert_eq!(denver.len(), 1);
        assert_eq!(denver[0].category, "work");

        let recent = store.search_local("pearl", 40.015, -105.278);
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].category, "recent");
    }

    #[test]
    fn corridor_tile_keys_bounds_count_and_deduplicates() {
        let coords: Vec<[f64; 2]> = (0..120)
            .map(|i| [-105.28 + (i as f64) * 0.003, 40.015 - (i as f64) * 0.002])
            .collect();
        let keys = TileCache::corridor_tile_keys(&coords, TileStyle::VectorDark, true);
        assert!(!keys.is_empty());
        assert!(keys.len() <= 48);
        let unique: std::collections::HashSet<_> = keys.iter().copied().collect();
        assert_eq!(unique.len(), keys.len());
    }
}
