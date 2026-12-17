// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response as WsResponse};
use tracing::{debug, info, warn};

use crate::gpsd::{GpsFix, GpsdConfig, MockDriver, MockDriverCmd, MockRouteTrack, run_gpsd_loop};
use crate::map_state::{
    ActiveRoute, DroppedPin, MapClientEvent, MapCommand, MapLayer, QueuedDestination,
    RouteOptions, RouteWaypoint, SearchPlace, haversine_meters,
};
use crate::places::{PlacesStore, SavedPlace};
use crate::routing::{
    OffRouteAction, OffRouteTracker, RouteIndex, compute_route_alternatives,
    compute_route_progress_indexed, estimate_route_detour_minutes, reverse_geocode,
    search_places as fetch_places, search_places_along_route,
};
use crate::tiles::{TileCache, TileStyle};
use crate::voice::{
    TtsSpeaker, VoiceIntent, VoiceMode, VoicePromptEngine, VoiceUrgency,
    capture_whisper_transcript, parse_voice_intent,
};
use crate::ytm::{YtmCommand, YtmExtensionEvent, YtmSnapshot};

const INDEX_HTML: &str = include_str!("../../../../gx470/web/map/index.html");
const MAP_JS: &str = include_str!("../../../../gx470/web/map/map.js");
const MAP_CSS: &str = include_str!("../../../../gx470/web/map/map.css");

const PREVIEW_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1, maximum-scale=1, user-scalable=no" />
<title>GX 470 Headunit — Live Web Preview</title>
<style>
  * { box-sizing: border-box; margin: 0; padding: 0; }
  html, body {
    width: 100%;
    height: 100%;
    overflow: hidden;
    background: #09090d;
    display: flex;
    align-items: center;
    justify-content: center;
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    color: #e4e4e7;
  }
  .bezel {
    position: relative;
    width: min(calc(100vw - 24px), calc((100vh - 24px) * 540 / 960));
    aspect-ratio: 540 / 960;
    border-radius: 26px;
    padding: 4px;
    background: linear-gradient(180deg, #27272f 0%, #14141a 100%);
    box-shadow: 0 24px 60px rgba(0, 0, 0, 0.72), 0 0 0 1px rgba(255, 255, 255, 0.08);
  }
  #screen {
    display: block;
    width: 100%;
    height: 100%;
    border-radius: 22px;
    background: #08080b;
    touch-action: none;
    user-select: none;
    -webkit-user-select: none;
    outline: none;
    cursor: default;
  }
  #status {
    position: absolute;
    left: 50%;
    top: 50%;
    transform: translate(-50%, -50%);
    font-size: 13px;
    color: #a1a1aa;
    pointer-events: none;
    background: rgba(16, 16, 21, 0.88);
    padding: 10px 16px;
    border-radius: 12px;
    border: 1px solid rgba(255, 255, 255, 0.12);
  }
  #status.hidden { display: none; }
</style>
</head>
<body>
  <div class="bezel">
    <canvas id="screen" tabindex="0"></canvas>
    <div id="status">Connecting to GX 470 Headunit…</div>
  </div>
  <script>
  (function () {
    const canvas = document.getElementById('screen');
    const statusEl = document.getElementById('status');
    const ctx = canvas.getContext('2d', { alpha: false });
    const basePath = window.location.pathname.replace(/\/preview\/?$/, '/preview');

    let seq = 0;
    let pointerDown = false;
    let sending = false;
    let pendingMove = null;
    const queue = [];

    function normPos(e) {
      const r = canvas.getBoundingClientRect();
      const x = r.width > 0 ? Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)) : 0;
      const y = r.height > 0 ? Math.min(1, Math.max(0, (e.clientY - r.top) / r.height)) : 0;
      return { x, y };
    }

    async function flushInput() {
      if (sending) return;
      sending = true;
      try {
        while (queue.length > 0 || pendingMove !== null) {
          const ev = queue.length > 0 ? queue.shift() : pendingMove;
          if (ev === pendingMove) pendingMove = null;
          await fetch(basePath + '/input', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(ev),
            keepalive: true
          }).catch(() => {});
        }
      } finally {
        sending = false;
      }
    }

    function sendEvent(ev) {
      if (ev.kind === 'pointer_move') {
        pendingMove = ev;
      } else {
        if (pendingMove !== null) {
          queue.push(pendingMove);
          pendingMove = null;
        }
        queue.push(ev);
      }
      flushInput();
    }

    canvas.addEventListener('pointerdown', (e) => {
      if (e.button !== 0 && e.pointerType === 'mouse') return;
      canvas.focus({ preventScroll: true });
      try { canvas.setPointerCapture(e.pointerId); } catch (_) {}
      pointerDown = true;
      const p = normPos(e);
      sendEvent({ kind: 'pointer_down', x: p.x, y: p.y });
    });

    canvas.addEventListener('pointermove', (e) => {
      if (!pointerDown && e.pointerType === 'mouse' && e.buttons === 0) return;
      const p = normPos(e);
      sendEvent({ kind: 'pointer_move', x: p.x, y: p.y });
    });

    function endPointer(e) {
      if (!pointerDown) return;
      pointerDown = false;
      const p = normPos(e);
      sendEvent({ kind: 'pointer_up', x: p.x, y: p.y });
    }

    canvas.addEventListener('pointerup', endPointer);
    canvas.addEventListener('pointercancel', endPointer);
    canvas.addEventListener('pointerleave', () => {
      if (!pointerDown) sendEvent({ kind: 'pointer_exit' });
    });

    canvas.addEventListener('wheel', (e) => {
      e.preventDefault();
      const p = normPos(e);
      const scale = e.deltaMode === 1 ? 16 : 1;
      sendEvent({
        kind: 'scroll',
        x: p.x,
        y: p.y,
        delta_x: -e.deltaX * scale,
        delta_y: -e.deltaY * scale
      });
    }, { passive: false });

    function forwardKey(e, down) {
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      const special = ['Backspace', 'Enter', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Escape', 'Tab'];
      if (e.key.length === 1 || special.includes(e.key)) {
        e.preventDefault();
        sendEvent({ kind: 'key', key: e.key, down });
      }
    }

    canvas.addEventListener('keydown', (e) => forwardKey(e, true));
    canvas.addEventListener('keyup', (e) => forwardKey(e, false));

    async function pumpFrames() {
      while (true) {
        try {
          const resp = await fetch(basePath + '/frame.jpg?after=' + seq, { cache: 'no-store' });
          if (resp.status === 200) {
            const nextSeq = Number(resp.headers.get('X-Frame-Seq') || '0');
            const blob = await resp.blob();
            const bmp = await createImageBitmap(blob);
            if (canvas.width !== bmp.width || canvas.height !== bmp.height) {
              canvas.width = bmp.width;
              canvas.height = bmp.height;
            }
            ctx.drawImage(bmp, 0, 0);
            bmp.close();
            if (nextSeq > seq) seq = nextSeq;
            statusEl.classList.add('hidden');
            continue;
          }
        } catch (_) {}
        await new Promise((r) => setTimeout(r, 250));
      }
    }

    window.addEventListener('load', () => { pumpFrames(); });
  })();
  </script>
</body>
</html>
"#;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Configuration for the local GX 470 HTTP/WebSocket runtime bridge.
#[derive(Debug, Clone)]
pub struct BridgeConfig {
    pub http_addr: String,
    pub ws_addr: String,
    pub pmtiles_dir: PathBuf,
    pub places_path: PathBuf,
    pub mock_gps: bool,
    pub gpsd_addr: String,
    pub livi_telemetry_addr: Option<String>,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        Self {
            http_addr: "127.0.0.1:18470".to_string(),
            ws_addr: "127.0.0.1:18471".to_string(),
            pmtiles_dir: PathBuf::from(&home).join(".local/share/gx470/maps"),
            places_path: PathBuf::from(home).join(".local/share/gx470/places.json"),
            mock_gps: false,
            gpsd_addr: "127.0.0.1:2947".to_string(),
            livi_telemetry_addr: None,
        }
    }
}

/// Events emitted to `gx470-ui` whenever GPS, MapLibre, Route Queue, or YTM state changes.
#[derive(Debug, Clone)]
pub enum RuntimeUiEvent {
    GpsUpdated(GpsFix),
    MapStateChanged {
        connected: bool,
        has_pmtiles: bool,
        layer: MapLayer,
        pitch: f64,
        follow: bool,
        zoom: f64,
    },
    RouteUpdated {
        active_route: Option<ActiveRoute>,
        queued_dest: Option<QueuedDestination>,
        queue_len: usize,
    },
    RoutePreviewUpdated {
        routes: Vec<ActiveRoute>,
        selected_idx: usize,
        waypoints: Vec<RouteWaypoint>,
        options: RouteOptions,
    },
    SearchResultsUpdated(Vec<SearchPlace>),
    SearchBusy(bool),
    RouteCalculating(Option<String>),
    Rerouting(bool),
    RouteArrived {
        destination_name: String,
        distance_label: String,
    },
    WaypointReached {
        name: String,
        remaining_stops: usize,
    },
    PlacesUpdated(PlacesStore),
    DroppedPinUpdated(Option<DroppedPin>),
    VoiceModeChanged(VoiceMode),
    VoicePrompt {
        text: String,
        is_alert: bool,
    },
    VoiceListeningChanged {
        listening: bool,
        status: String,
    },
    YtmUpdated(YtmSnapshot),
}

#[derive(Debug)]
pub struct BridgeState {
    pub dark: bool,
    pub layer: MapLayer,
    pub follow: bool,
    pub pitch: f64,
    pub zoom: f64,
    pub map_clients: usize,
    pub has_pmtiles: bool,
    pub ytm_clients: usize,
    pub route_queue: Vec<QueuedDestination>,
    pub active_route: Option<ActiveRoute>,
    pub active_route_gen: u64,
    pub preview_routes: Vec<ActiveRoute>,
    pub preview_selected_idx: usize,
    pub preview_dest: Option<(String, f64, f64)>,
    pub waypoints: Vec<RouteWaypoint>,
    pub route_options: RouteOptions,
    pub route_request_seq: u64,
    pub search_request_seq: u64,
    pub ytm_snapshot: YtmSnapshot,
    pub pmtiles_files: Vec<String>,
    pub places: PlacesStore,
    pub dropped_pin: Option<DroppedPin>,
    pub pin_request_seq: u64,
    pub voice_mode: VoiceMode,
    pub voice_listening: bool,
    pub latest_gps: GpsFix,
}

impl BridgeState {
    pub fn new(pmtiles_files: Vec<String>) -> Self {
        Self {
            dark: true,
            layer: MapLayer::Vector,
            follow: true,
            pitch: 55.0,
            zoom: 15.2,
            map_clients: 0,
            has_pmtiles: !pmtiles_files.is_empty(),
            ytm_clients: 0,
            route_queue: Vec::new(),
            active_route: None,
            active_route_gen: 0,
            preview_routes: Vec::new(),
            preview_selected_idx: 0,
            preview_dest: None,
            waypoints: Vec::new(),
            route_options: RouteOptions::default(),
            route_request_seq: 0,
            search_request_seq: 0,
            ytm_snapshot: YtmSnapshot::demo_default(),
            pmtiles_files,
            places: PlacesStore::seeded_default(),
            dropped_pin: None,
            pin_request_seq: 0,
            voice_mode: VoiceMode::On,
            voice_listening: false,
            latest_gps: GpsFix::default(),
        }
    }
}

/// Input event forwarded from `/preview/input` in the integrated web browser to `gx470-ui`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PreviewInputEvent {
    PointerDown { x: f32, y: f32 },
    PointerMove { x: f32, y: f32 },
    PointerUp { x: f32, y: f32 },
    PointerExit,
    Scroll { x: f32, y: f32, delta_x: f32, delta_y: f32 },
    Key { key: String, down: bool },
}

/// Coordinates JPEG frame publishing & input forwarding for the live `/preview` web mirror.
#[derive(Clone)]
pub struct PreviewBridge {
    pub frame_tx: watch::Sender<(u64, Arc<Vec<u8>>)>,
    _frame_keepalive: watch::Receiver<(u64, Arc<Vec<u8>>)>,
    pub input_tx: broadcast::Sender<PreviewInputEvent>,
    pub last_viewer_ms: Arc<AtomicU64>,
}

impl Default for PreviewBridge {
    fn default() -> Self {
        let (frame_tx, frame_rx) = watch::channel((0, Arc::new(Vec::new())));
        let (input_tx, _) = broadcast::channel(256);
        Self {
            frame_tx,
            _frame_keepalive: frame_rx,
            input_tx,
            last_viewer_ms: Arc::new(AtomicU64::new(0)),
        }
    }
}

#[derive(Clone)]
pub struct BridgeAppState {
    pub cfg: BridgeConfig,
    pub state: Arc<Mutex<BridgeState>>,
    pub gps_rx: watch::Receiver<GpsFix>,
    pub map_cmd_tx: broadcast::Sender<MapCommand>,
    pub ytm_cmd_tx: broadcast::Sender<YtmCommand>,
    pub ui_events_tx: broadcast::Sender<RuntimeUiEvent>,
    pub tiles: Arc<TileCache>,
    pub http_client: reqwest::Client,
    pub rt: tokio::runtime::Handle,
    pub mock_route_tx: watch::Sender<Option<MockRouteTrack>>,
    pub mock_cmd_tx: mpsc::UnboundedSender<MockDriverCmd>,
    pub preview: PreviewBridge,
    pub tts: TtsSpeaker,
}

fn emit_voice_prompt(app: &BridgeAppState, text: String, urgency: VoiceUrgency) {
    let cleaned = text.trim().to_string();
    if cleaned.is_empty() {
        return;
    }
    let mode = app.state.lock().expect("bridge state lock").voice_mode;
    if !mode.should_speak(urgency) {
        return;
    }
    let _ = app.ui_events_tx.send(RuntimeUiEvent::VoicePrompt {
        text: cleaned.clone(),
        is_alert: urgency == VoiceUrgency::Alert,
    });
    app.tts.speak(&cleaned);
}

fn build_mock_route_track(route: &ActiveRoute) -> MockRouteTrack {
    let idx = RouteIndex::build(route);
    let mut point_speeds_ms = vec![12.5_f64; route.coordinates.len()];
    if !route.steps.is_empty() && idx.step_coords.len() == route.steps.len() {
        for (s_idx, st) in route.steps.iter().enumerate() {
            let start_c = idx.step_coords[s_idx];
            let end_c = idx
                .step_coords
                .get(s_idx + 1)
                .copied()
                .unwrap_or(route.coordinates.len());
            let spd_ms = st
                .speed_limit_mph
                .map(|mph| (f64::from(mph) * 0.447_04).clamp(8.5, 30.0))
                .unwrap_or(12.5);
            for slot in &mut point_speeds_ms[start_c..end_c.min(route.coordinates.len())] {
                *slot = spd_ms;
            }
        }
    }
    MockRouteTrack {
        id: format!(
            "{}-{}-{}",
            route.destination_name,
            route.coordinates.len(),
            now_ms()
        ),
        coords: route.coordinates.clone(),
        point_speeds_ms,
    }
}

/// Handle held by `gx470-ui` to query state, subscribe to events, and drive MapLibre / YTM.
#[derive(Clone)]
pub struct RuntimeHandle {
    pub http_addr: String,
    pub ws_addr: String,
    pub inner: BridgeAppState,
}

impl RuntimeHandle {
    pub fn from_app(app: BridgeAppState) -> Self {
        Self {
            http_addr: app.cfg.http_addr.clone(),
            ws_addr: app.cfg.ws_addr.clone(),
            inner: app,
        }
    }

    pub fn http_url(&self) -> String {
        format!("http://{}/map", self.http_addr)
    }

    pub fn ws_url(&self) -> String {
        format!("ws://{}", self.ws_addr)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeUiEvent> {
        self.inner.ui_events_tx.subscribe()
    }

    pub fn preview_has_active_viewer(&self) -> bool {
        let last = self.inner.preview.last_viewer_ms.load(Ordering::Relaxed);
        last > 0 && now_ms().saturating_sub(last) < 2500
    }

    pub fn publish_preview_jpeg(&self, jpeg: Vec<u8>) {
        let bytes = Arc::new(jpeg);
        self.inner.preview.frame_tx.send_modify(|st| {
            st.0 = st.0.wrapping_add(1).max(1);
            st.1 = bytes;
        });
    }

    pub fn subscribe_preview_input(&self) -> broadcast::Receiver<PreviewInputEvent> {
        self.inner.preview.input_tx.subscribe()
    }

    pub fn tile_cache(&self) -> Arc<TileCache> {
        self.inner.tiles.clone()
    }

    pub fn tokio_handle(&self) -> &tokio::runtime::Handle {
        &self.inner.rt
    }

    pub fn current_gps(&self) -> GpsFix {
        self.inner.gps_rx.borrow().clone()
    }

    pub fn pmtiles_files(&self) -> Vec<String> {
        self.inner
            .state
            .lock()
            .expect("bridge state lock")
            .pmtiles_files
            .clone()
    }

    pub fn snapshot_ytm(&self) -> YtmSnapshot {
        self.inner
            .state
            .lock()
            .expect("bridge state lock")
            .ytm_snapshot
            .clone()
    }

    pub fn queued_destination(&self) -> Option<QueuedDestination> {
        self.inner
            .state
            .lock()
            .expect("bridge state lock")
            .route_queue
            .first()
            .cloned()
    }

    pub fn active_route(&self) -> Option<ActiveRoute> {
        self.inner
            .state
            .lock()
            .expect("bridge state lock")
            .active_route
            .clone()
    }

    pub fn map_connected(&self) -> bool {
        self.inner
            .state
            .lock()
            .expect("bridge state lock")
            .map_clients
            > 0
    }

    pub fn set_theme(&self, dark: bool) {
        {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.dark = dark;
        }
        let _ = self.inner.map_cmd_tx.send(MapCommand::SetTheme { dark });
    }

    pub fn set_layer(&self, layer: MapLayer) {
        let ev = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.layer = layer;
            RuntimeUiEvent::MapStateChanged {
                connected: st.map_clients > 0,
                has_pmtiles: st.has_pmtiles,
                layer: st.layer,
                pitch: st.pitch,
                follow: st.follow,
                zoom: st.zoom,
            }
        };
        let _ = self.inner.ui_events_tx.send(ev);
        let _ = self.inner.map_cmd_tx.send(MapCommand::SetLayer {
            layer: layer.as_str().to_string(),
        });
    }

    pub fn set_follow_pitch(&self, follow: bool, pitch: f64) {
        let ev = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.follow = follow;
            st.pitch = pitch;
            RuntimeUiEvent::MapStateChanged {
                connected: st.map_clients > 0,
                has_pmtiles: st.has_pmtiles,
                layer: st.layer,
                pitch: st.pitch,
                follow: st.follow,
                zoom: st.zoom,
            }
        };
        let _ = self.inner.ui_events_tx.send(ev);
        let _ = self
            .inner
            .map_cmd_tx
            .send(MapCommand::SetFollow { follow, pitch });
    }

    pub fn zoom(&self, delta: f64) {
        let _ = self.inner.map_cmd_tx.send(MapCommand::Zoom { delta });
    }

    pub fn recenter(&self) {
        let ev = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.follow = true;
            RuntimeUiEvent::MapStateChanged {
                connected: st.map_clients > 0,
                has_pmtiles: st.has_pmtiles,
                layer: st.layer,
                pitch: st.pitch,
                follow: st.follow,
                zoom: st.zoom,
            }
        };
        let _ = self.inner.ui_events_tx.send(ev);
        let _ = self.inner.map_cmd_tx.send(MapCommand::Recenter);
    }

    pub fn start_queued_route(&self) {
        let (req_seq, dest, ui_ev) = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            let Some(dest) = st.route_queue.first().cloned() else {
                return;
            };
            st.route_queue.remove(0);
            st.route_request_seq = st.route_request_seq.wrapping_add(1);
            st.active_route = None;
            st.active_route_gen = st.active_route_gen.wrapping_add(1);
            let ui_ev = RuntimeUiEvent::RouteUpdated {
                active_route: None,
                queued_dest: st.route_queue.first().cloned(),
                queue_len: st.route_queue.len(),
            };
            (st.route_request_seq, dest, ui_ev)
        };
        let _ = self.inner.mock_route_tx.send(None);
        let _ = self.inner.map_cmd_tx.send(MapCommand::SetRoute { route: None });
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::RouteCalculating(Some(dest.name.clone())));
        let _ = self.inner.ui_events_tx.send(ui_ev);
        self.spawn_osrm_route(req_seq, dest.name, dest.lat, dest.lon);
    }

    pub fn dismiss_queued_route(&self) {
        let ui_ev = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            if !st.route_queue.is_empty() {
                st.route_queue.remove(0);
            }
            RuntimeUiEvent::RouteUpdated {
                active_route: st.active_route.clone(),
                queued_dest: st.route_queue.first().cloned(),
                queue_len: st.route_queue.len(),
            }
        };
        let _ = self.inner.ui_events_tx.send(ui_ev);
    }

    pub fn clear_route(&self) {
        let _ = self.inner.mock_route_tx.send(None);
        let (prev_ev, ui_ev) = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.route_request_seq = st.route_request_seq.wrapping_add(1);
            st.active_route = None;
            st.active_route_gen = st.active_route_gen.wrapping_add(1);
            st.preview_routes.clear();
            st.preview_selected_idx = 0;
            st.preview_dest = None;
            st.waypoints.clear();
            let prev_ev = RuntimeUiEvent::RoutePreviewUpdated {
                routes: Vec::new(),
                selected_idx: 0,
                waypoints: Vec::new(),
                options: st.route_options,
            };
            let ui_ev = RuntimeUiEvent::RouteUpdated {
                active_route: None,
                queued_dest: st.route_queue.first().cloned(),
                queue_len: st.route_queue.len(),
            };
            (prev_ev, ui_ev)
        };
        let _ = self.inner.ui_events_tx.send(RuntimeUiEvent::Rerouting(false));
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::RouteCalculating(None));
        let _ = self.inner.ui_events_tx.send(prev_ev);
        let _ = self.inner.ui_events_tx.send(ui_ev);
        let _ = self
            .inner
            .map_cmd_tx
            .send(MapCommand::SetRoute { route: None });
    }

    pub fn preview_route(&self, name: String, lat: f64, lon: f64) {
        let (req_seq, opts, prev_ev, ui_ev, places_ev, pin_cleared) = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.route_request_seq = st.route_request_seq.wrapping_add(1);
            st.active_route = None;
            st.active_route_gen = st.active_route_gen.wrapping_add(1);
            st.preview_routes.clear();
            st.preview_selected_idx = 0;
            st.waypoints.clear();
            st.preview_dest = Some((name.clone(), lat, lon));
            st.places.record_recent(SavedPlace::from_coords(
                "rec",
                name.clone(),
                format!("{lat:.4}, {lon:.4}"),
                lat,
                lon,
            ));
            let snapshot = st.places.clone();
            let _ = snapshot.save(&self.inner.cfg.places_path);
            let pin_cleared = if st.dropped_pin.take().is_some() {
                st.pin_request_seq = st.pin_request_seq.wrapping_add(1);
                true
            } else {
                false
            };
            let opts = st.route_options;
            let prev_ev = RuntimeUiEvent::RoutePreviewUpdated {
                routes: Vec::new(),
                selected_idx: 0,
                waypoints: Vec::new(),
                options: opts,
            };
            let ui_ev = RuntimeUiEvent::RouteUpdated {
                active_route: None,
                queued_dest: st.route_queue.first().cloned(),
                queue_len: st.route_queue.len(),
            };
            (
                st.route_request_seq,
                opts,
                prev_ev,
                ui_ev,
                RuntimeUiEvent::PlacesUpdated(snapshot),
                pin_cleared,
            )
        };
        let _ = self.inner.mock_route_tx.send(None);
        let _ = self.inner.ui_events_tx.send(RuntimeUiEvent::Rerouting(false));
        let _ = self.inner.map_cmd_tx.send(MapCommand::SetRoute { route: None });
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::RouteCalculating(Some(name.clone())));
        if pin_cleared {
            let _ = self
                .inner
                .ui_events_tx
                .send(RuntimeUiEvent::DroppedPinUpdated(None));
        }
        let _ = self.inner.ui_events_tx.send(places_ev);
        let _ = self.inner.ui_events_tx.send(prev_ev);
        let _ = self.inner.ui_events_tx.send(ui_ev);
        self.spawn_preview_routes(req_seq, name, lat, lon, Vec::new(), opts);
    }

    pub fn places_snapshot(&self) -> PlacesStore {
        self.inner
            .state
            .lock()
            .expect("bridge state lock")
            .places
            .clone()
    }

    fn save_and_emit_places(&self, mutator: impl FnOnce(&mut PlacesStore)) {
        let snap = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            mutator(&mut st.places);
            let snap = st.places.clone();
            let _ = snap.save(&self.inner.cfg.places_path);
            snap
        };
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::PlacesUpdated(snap));
    }

    pub fn set_home_place(&self, name: String, subtitle: String, lat: f64, lon: f64) {
        let sub = if subtitle.trim().is_empty() {
            name.clone()
        } else {
            subtitle
        };
        self.save_and_emit_places(|places| {
            places.set_home(SavedPlace::new("home", "Home", sub, lat, lon));
        });
    }

    pub fn set_work_place(&self, name: String, subtitle: String, lat: f64, lon: f64) {
        let sub = if subtitle.trim().is_empty() {
            name.clone()
        } else {
            subtitle
        };
        self.save_and_emit_places(|places| {
            places.set_work(SavedPlace::new("work", "Work", sub, lat, lon));
        });
    }

    pub fn toggle_favorite(&self, name: String, subtitle: String, lat: f64, lon: f64) {
        let sub = if subtitle.trim().is_empty() {
            format!("{lat:.4}, {lon:.4}")
        } else {
            subtitle
        };
        self.save_and_emit_places(|places| {
            places.toggle_favorite(SavedPlace::from_coords("fav", name, sub, lat, lon));
        });
    }

    pub fn remove_favorite(&self, id: String) {
        self.save_and_emit_places(|places| {
            places.remove_favorite(&id);
        });
    }

    pub fn remove_recent(&self, id: String) {
        self.save_and_emit_places(|places| {
            places.remove_recent(&id);
        });
    }

    pub fn navigate_home(&self) -> bool {
        let home = {
            let st = self.inner.state.lock().expect("bridge state lock");
            st.places.home.clone()
        };
        if let Some(p) = home {
            self.preview_route("Home".to_string(), p.lat, p.lon);
            true
        } else {
            false
        }
    }

    pub fn navigate_work(&self) -> bool {
        let work = {
            let st = self.inner.state.lock().expect("bridge state lock");
            st.places.work.clone()
        };
        if let Some(p) = work {
            self.preview_route("Work".to_string(), p.lat, p.lon);
            true
        } else {
            false
        }
    }

    pub fn drop_pin(&self, lat: f64, lon: f64) {
        let gps = self.current_gps();
        let dist_m = haversine_meters(gps.lat, gps.lon, lat, lon);
        let initial = DroppedPin {
            name: "Dropped Pin".to_string(),
            subtitle: format!("{lat:.5}, {lon:.5}"),
            lat,
            lon,
            resolving: true,
            distance_m: dist_m,
        };
        let seq = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.pin_request_seq = st.pin_request_seq.wrapping_add(1);
            st.dropped_pin = Some(initial.clone());
            st.pin_request_seq
        };
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::DroppedPinUpdated(Some(initial)));

        let inner = self.inner.clone();
        self.inner.rt.spawn(async move {
            let place = reverse_geocode(&inner.http_client, lat, lon, gps.lat, gps.lon).await;
            let resolved = DroppedPin {
                name: place.name,
                subtitle: place.subtitle,
                lat,
                lon,
                resolving: false,
                distance_m: place.distance_m,
            };
            {
                let mut st = inner.state.lock().expect("bridge state lock");
                if st.pin_request_seq != seq {
                    return;
                }
                st.dropped_pin = Some(resolved.clone());
            }
            let _ = inner
                .ui_events_tx
                .send(RuntimeUiEvent::DroppedPinUpdated(Some(resolved)));
        });
    }

    pub fn select_saved_pin(&self, place: SavedPlace) {
        let gps = self.current_gps();
        let dist_m = haversine_meters(gps.lat, gps.lon, place.lat, place.lon);
        let pin = DroppedPin {
            name: place.name,
            subtitle: place.subtitle,
            lat: place.lat,
            lon: place.lon,
            resolving: false,
            distance_m: dist_m,
        };
        {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.pin_request_seq = st.pin_request_seq.wrapping_add(1);
            st.dropped_pin = Some(pin.clone());
        }
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::DroppedPinUpdated(Some(pin)));
    }

    pub fn clear_dropped_pin(&self) {
        let changed = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.pin_request_seq = st.pin_request_seq.wrapping_add(1);
            st.dropped_pin.take().is_some()
        };
        if changed {
            let _ = self
                .inner
                .ui_events_tx
                .send(RuntimeUiEvent::DroppedPinUpdated(None));
        }
    }

    pub fn select_preview_route(&self, idx: usize) {
        let ev = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            if st.preview_routes.is_empty() {
                return;
            }
            st.preview_selected_idx = idx.min(st.preview_routes.len() - 1);
            RuntimeUiEvent::RoutePreviewUpdated {
                routes: st.preview_routes.clone(),
                selected_idx: st.preview_selected_idx,
                waypoints: st.waypoints.clone(),
                options: st.route_options,
            }
        };
        let _ = self.inner.ui_events_tx.send(ev);
    }

    pub fn start_preview_route(&self) {
        let (chosen, tile_style, prev_ev, ui_ev) = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            let idx = st
                .preview_selected_idx
                .min(st.preview_routes.len().saturating_sub(1));
            let Some(chosen) = st.preview_routes.get(idx).cloned() else {
                return;
            };
            st.preview_routes.clear();
            st.preview_selected_idx = 0;
            st.preview_dest = None;
            st.active_route = Some(chosen.clone());
            st.active_route_gen = st.active_route_gen.wrapping_add(1);
            let prev_ev = RuntimeUiEvent::RoutePreviewUpdated {
                routes: Vec::new(),
                selected_idx: 0,
                waypoints: st.waypoints.clone(),
                options: st.route_options,
            };
            let ui_ev = RuntimeUiEvent::RouteUpdated {
                active_route: st.active_route.clone(),
                queued_dest: st.route_queue.first().cloned(),
                queue_len: st.route_queue.len(),
            };
            (
                chosen,
                tile_style_for_state(st.layer, st.dark),
                prev_ev,
                ui_ev,
            )
        };
        let (msg, urg) = VoicePromptEngine::default().route_start_prompt(
            &chosen.destination_name,
            chosen.eta_minutes,
            &chosen.next_maneuver,
        );
        if !chosen.is_offline {
            self.inner
                .tiles
                .prefetch_route_corridor(&self.inner.rt, &chosen.coordinates, tile_style);
        }
        let track = build_mock_route_track(&chosen);
        let _ = self.inner.mock_route_tx.send(Some(track));
        let _ = self.inner.ui_events_tx.send(RuntimeUiEvent::Rerouting(false));
        let _ = self.inner.ui_events_tx.send(prev_ev);
        let _ = self.inner.ui_events_tx.send(ui_ev);
        let _ = self
            .inner
            .map_cmd_tx
            .send(MapCommand::SetRoute { route: Some(chosen) });
        emit_voice_prompt(&self.inner, msg, urg);
    }

    pub fn cancel_preview_route(&self) {
        let ev = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.route_request_seq = st.route_request_seq.wrapping_add(1);
            st.preview_routes.clear();
            st.preview_selected_idx = 0;
            st.preview_dest = None;
            st.waypoints.clear();
            RuntimeUiEvent::RoutePreviewUpdated {
                routes: Vec::new(),
                selected_idx: 0,
                waypoints: Vec::new(),
                options: st.route_options,
            }
        };
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::RouteCalculating(None));
        let _ = self.inner.ui_events_tx.send(ev);
    }

    pub fn set_route_options(&self, options: RouteOptions) {
        enum Action {
            None,
            RecomputePreview(u64, String, f64, f64, Vec<RouteWaypoint>, RouteOptions),
            RecomputeActive(u64, String, f64, f64, Vec<RouteWaypoint>, RouteOptions),
        }
        let action = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.route_options = options;
            if let Some((name, lat, lon)) = st.preview_dest.clone() {
                st.route_request_seq = st.route_request_seq.wrapping_add(1);
                Action::RecomputePreview(
                    st.route_request_seq,
                    name,
                    lat,
                    lon,
                    st.waypoints.clone(),
                    options,
                )
            } else if let Some((name, lat, lon)) = st
                .active_route
                .as_ref()
                .map(|r| (r.destination_name.clone(), r.dest_lat, r.dest_lon))
            {
                st.route_request_seq = st.route_request_seq.wrapping_add(1);
                Action::RecomputeActive(
                    st.route_request_seq,
                    name,
                    lat,
                    lon,
                    st.waypoints.clone(),
                    options,
                )
            } else {
                Action::None
            }
        };
        match action {
            Action::None => {}
            Action::RecomputePreview(seq, name, lat, lon, wps, opts) => {
                let _ = self
                    .inner
                    .ui_events_tx
                    .send(RuntimeUiEvent::RouteCalculating(Some(name.clone())));
                self.spawn_preview_routes(seq, name, lat, lon, wps, opts);
            }
            Action::RecomputeActive(seq, name, lat, lon, wps, opts) => {
                let _ = self
                    .inner
                    .ui_events_tx
                    .send(RuntimeUiEvent::RouteCalculating(Some(name.clone())));
                self.spawn_active_route(seq, name, lat, lon, wps, opts);
            }
        }
    }

    pub fn add_waypoint(&self, wp: RouteWaypoint) {
        self.mutate_waypoints(move |wps| {
            if wps.len() < 5 {
                wps.push(wp);
            }
        });
    }

    pub fn remove_waypoint(&self, idx: usize) {
        self.mutate_waypoints(move |wps| {
            if idx < wps.len() {
                wps.remove(idx);
            }
        });
    }

    fn mutate_waypoints(&self, f: impl FnOnce(&mut Vec<RouteWaypoint>)) {
        enum Action {
            None,
            RecomputePreview(u64, String, f64, f64, Vec<RouteWaypoint>, RouteOptions),
            RecomputeActive(u64, String, f64, f64, Vec<RouteWaypoint>, RouteOptions),
        }
        let action = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            f(&mut st.waypoints);
            if let Some((name, lat, lon)) = st.preview_dest.clone() {
                st.route_request_seq = st.route_request_seq.wrapping_add(1);
                Action::RecomputePreview(
                    st.route_request_seq,
                    name,
                    lat,
                    lon,
                    st.waypoints.clone(),
                    st.route_options,
                )
            } else if let Some((name, lat, lon)) = st
                .active_route
                .as_ref()
                .map(|r| (r.destination_name.clone(), r.dest_lat, r.dest_lon))
            {
                st.route_request_seq = st.route_request_seq.wrapping_add(1);
                Action::RecomputeActive(
                    st.route_request_seq,
                    name,
                    lat,
                    lon,
                    st.waypoints.clone(),
                    st.route_options,
                )
            } else {
                Action::None
            }
        };
        match action {
            Action::None => {}
            Action::RecomputePreview(seq, name, lat, lon, wps, opts) => {
                let _ = self
                    .inner
                    .ui_events_tx
                    .send(RuntimeUiEvent::RouteCalculating(Some(name.clone())));
                self.spawn_preview_routes(seq, name, lat, lon, wps, opts);
            }
            Action::RecomputeActive(seq, name, lat, lon, wps, opts) => {
                let _ = self
                    .inner
                    .ui_events_tx
                    .send(RuntimeUiEvent::RouteCalculating(Some(name.clone())));
                self.spawn_active_route(seq, name, lat, lon, wps, opts);
            }
        }
    }

    pub fn start_quick_route(&self, name: &str, lat: f64, lon: f64) {
        self.preview_route(name.to_string(), lat, lon);
    }

    pub fn navigate_to(&self, name: String, lat: f64, lon: f64) {
        let (req_seq, opts, ui_ev, places_ev, pin_cleared) = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.route_request_seq = st.route_request_seq.wrapping_add(1);
            st.active_route = None;
            st.active_route_gen = st.active_route_gen.wrapping_add(1);
            st.preview_routes.clear();
            st.preview_selected_idx = 0;
            st.preview_dest = None;
            st.waypoints.clear();
            st.places.record_recent(SavedPlace::from_coords(
                "rec",
                name.clone(),
                format!("{lat:.4}, {lon:.4}"),
                lat,
                lon,
            ));
            let snapshot = st.places.clone();
            let _ = snapshot.save(&self.inner.cfg.places_path);
            let pin_cleared = if st.dropped_pin.take().is_some() {
                st.pin_request_seq = st.pin_request_seq.wrapping_add(1);
                true
            } else {
                false
            };
            let ui_ev = RuntimeUiEvent::RouteUpdated {
                active_route: None,
                queued_dest: st.route_queue.first().cloned(),
                queue_len: st.route_queue.len(),
            };
            (
                st.route_request_seq,
                st.route_options,
                ui_ev,
                RuntimeUiEvent::PlacesUpdated(snapshot),
                pin_cleared,
            )
        };
        let _ = self.inner.mock_route_tx.send(None);
        let _ = self.inner.map_cmd_tx.send(MapCommand::SetRoute { route: None });
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::RouteCalculating(Some(name.clone())));
        if pin_cleared {
            let _ = self
                .inner
                .ui_events_tx
                .send(RuntimeUiEvent::DroppedPinUpdated(None));
        }
        let _ = self.inner.ui_events_tx.send(places_ev);
        let _ = self.inner.ui_events_tx.send(ui_ev);
        self.spawn_active_route(req_seq, name, lat, lon, Vec::new(), opts);
    }

    fn spawn_preview_routes(
        &self,
        req_seq: u64,
        name: String,
        lat: f64,
        lon: f64,
        waypoints: Vec<RouteWaypoint>,
        options: RouteOptions,
    ) {
        let gps = self.current_gps();
        let inner = self.inner.clone();
        self.inner.rt.spawn(async move {
            let routes = compute_route_alternatives(
                &inner.http_client,
                &gps,
                &name,
                lat,
                lon,
                &waypoints,
                options,
            )
            .await;
            let ev = {
                let mut st = inner.state.lock().expect("bridge state lock");
                if st.route_request_seq != req_seq {
                    return;
                }
                st.preview_routes = routes.clone();
                st.preview_selected_idx = 0;
                RuntimeUiEvent::RoutePreviewUpdated {
                    routes,
                    selected_idx: 0,
                    waypoints: st.waypoints.clone(),
                    options: st.route_options,
                }
            };
            let _ = inner
                .ui_events_tx
                .send(RuntimeUiEvent::RouteCalculating(None));
            let _ = inner.ui_events_tx.send(ev);
        });
    }

    fn spawn_osrm_route(&self, req_seq: u64, name: String, lat: f64, lon: f64) {
        let opts = self
            .inner
            .state
            .lock()
            .expect("bridge state lock")
            .route_options;
        self.spawn_active_route(req_seq, name, lat, lon, Vec::new(), opts);
    }

    fn spawn_active_route(
        &self,
        req_seq: u64,
        name: String,
        lat: f64,
        lon: f64,
        waypoints: Vec<RouteWaypoint>,
        options: RouteOptions,
    ) {
        let gps = self.current_gps();
        spawn_active_route_inner(
            self.inner.clone(),
            gps,
            req_seq,
            name,
            lat,
            lon,
            waypoints,
            options,
            true,
        );
    }

    pub fn search_places(&self, query: String) {
        self.search_places_internal(query, 0, false);
    }

    pub fn search_places_debounced(&self, query: String, delay_ms: u64) {
        self.search_places_internal(query, delay_ms, false);
    }

    pub fn search_places_along_route_debounced(&self, query: String, delay_ms: u64) {
        self.search_places_internal(query, delay_ms, true);
    }

    fn search_places_internal(&self, query: String, delay_ms: u64, along_route: bool) {
        let trimmed = query.trim().to_string();
        let seq = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.search_request_seq = st.search_request_seq.wrapping_add(1);
            st.search_request_seq
        };
        if trimmed.is_empty() {
            let _ = self
                .inner
                .ui_events_tx
                .send(RuntimeUiEvent::SearchResultsUpdated(Vec::new()));
            let _ = self
                .inner
                .ui_events_tx
                .send(RuntimeUiEvent::SearchBusy(false));
            return;
        }
        let gps = self.current_gps();
        let route_for_corridor = if along_route {
            let st = self.inner.state.lock().expect("bridge state lock");
            st.active_route.clone().or_else(|| {
                let idx = st
                    .preview_selected_idx
                    .min(st.preview_routes.len().saturating_sub(1));
                st.preview_routes.get(idx).cloned()
            })
        } else {
            None
        };
        let inner = self.inner.clone();
        if delay_ms == 0 {
            let _ = inner.ui_events_tx.send(RuntimeUiEvent::SearchBusy(true));
        }
        self.inner.rt.spawn(async move {
            if delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                let current = {
                    let st = inner.state.lock().expect("bridge state lock");
                    st.search_request_seq
                };
                if current != seq {
                    return;
                }
                let _ = inner.ui_events_tx.send(RuntimeUiEvent::SearchBusy(true));
            }
            let mut places = if let Some(ref route) = route_for_corridor {
                search_places_along_route(&inner.http_client, &trimmed, route, gps.lat, gps.lon)
                    .await
            } else {
                fetch_places(&inner.http_client, &trimmed, gps.lat, gps.lon).await
            };
            if places.is_empty() {
                let st = inner.state.lock().expect("bridge state lock");
                places = st.places.search_local(&trimmed, gps.lat, gps.lon);
                if let Some(ref route) = route_for_corridor {
                    for p in &mut places {
                        p.detour_minutes =
                            Some(estimate_route_detour_minutes(route, 0, p.lat, p.lon).1);
                    }
                }
            }
            let current = {
                let st = inner.state.lock().expect("bridge state lock");
                st.search_request_seq
            };
            if current != seq {
                return;
            }
            let _ = inner
                .ui_events_tx
                .send(RuntimeUiEvent::SearchResultsUpdated(places));
            let _ = inner.ui_events_tx.send(RuntimeUiEvent::SearchBusy(false));
        });
    }

    pub fn voice_mode(&self) -> VoiceMode {
        self.inner.state.lock().expect("bridge state lock").voice_mode
    }

    pub fn set_voice_mode(&self, mode: VoiceMode) {
        {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.voice_mode = mode;
        }
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::VoiceModeChanged(mode));
        let _ = self.inner.ui_events_tx.send(RuntimeUiEvent::VoicePrompt {
            text: mode.label().to_string(),
            is_alert: false,
        });
        if mode != VoiceMode::Muted {
            self.inner.tts.speak(mode.label());
        }
    }

    pub fn cycle_voice_mode(&self) -> VoiceMode {
        let next = {
            let st = self.inner.state.lock().expect("bridge state lock");
            st.voice_mode.cycle()
        };
        self.set_voice_mode(next);
        next
    }

    pub fn start_voice_listening(&self) {
        {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.voice_listening = true;
        }
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::VoiceListeningChanged {
                listening: true,
                status: "Listening — speak or tap a command".to_string(),
            });
        let handle = self.clone();
        self.inner.rt.spawn(async move {
            let Some(transcript) = capture_whisper_transcript().await else {
                return;
            };
            let still_listening = handle
                .inner
                .state
                .lock()
                .expect("bridge state lock")
                .voice_listening;
            if still_listening {
                handle.execute_voice_transcript(transcript);
            }
        });
    }

    pub fn cancel_voice_listening(&self) {
        {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.voice_listening = false;
        }
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::VoiceListeningChanged {
                listening: false,
                status: String::new(),
            });
    }

    pub fn execute_voice_transcript(&self, transcript: String) -> Option<&'static str> {
        let trimmed = transcript.trim().to_string();
        let Some(intent) = parse_voice_intent(&trimmed) else {
            {
                let mut st = self.inner.state.lock().expect("bridge state lock");
                st.voice_listening = false;
            }
            let _ = self
                .inner
                .ui_events_tx
                .send(RuntimeUiEvent::VoiceListeningChanged {
                    listening: false,
                    status: "Didn't catch a command".to_string(),
                });
            return None;
        };

        {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.voice_listening = false;
        }
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::VoiceListeningChanged {
                listening: false,
                status: String::new(),
            });

        match intent {
            VoiceIntent::CancelRoute => {
                self.clear_route();
                emit_voice_prompt(&self.inner, "Navigation cancelled".into(), VoiceUrgency::Alert);
                Some("cancel")
            }
            VoiceIntent::SetVoiceMode(mode) => {
                self.set_voice_mode(mode);
                Some("voice_mode")
            }
            VoiceIntent::SetAvoidTolls(avoid) => {
                let mut opts = self
                    .inner
                    .state
                    .lock()
                    .expect("bridge state lock")
                    .route_options;
                opts.avoid_tolls = avoid;
                self.set_route_options(opts);
                let msg = if avoid {
                    "Avoiding tolls"
                } else {
                    "Tolls allowed"
                };
                emit_voice_prompt(&self.inner, msg.to_string(), VoiceUrgency::Routine);
                Some("avoid_tolls")
            }
            VoiceIntent::SetAvoidHighways(avoid) => {
                let mut opts = self
                    .inner
                    .state
                    .lock()
                    .expect("bridge state lock")
                    .route_options;
                opts.avoid_highways = avoid;
                self.set_route_options(opts);
                let msg = if avoid {
                    "Avoiding highways"
                } else {
                    "Highways allowed"
                };
                emit_voice_prompt(&self.inner, msg.to_string(), VoiceUrgency::Routine);
                Some("avoid_highways")
            }
            VoiceIntent::NavigateHome => {
                if self.navigate_home() {
                    emit_voice_prompt(&self.inner, "Routing to Home".into(), VoiceUrgency::Routine);
                } else {
                    emit_voice_prompt(
                        &self.inner,
                        "Home address is not set".into(),
                        VoiceUrgency::Alert,
                    );
                }
                Some("navigate_home")
            }
            VoiceIntent::NavigateWork => {
                if self.navigate_work() {
                    emit_voice_prompt(&self.inner, "Routing to Work".into(), VoiceUrgency::Routine);
                } else {
                    emit_voice_prompt(
                        &self.inner,
                        "Work address is not set".into(),
                        VoiceUrgency::Alert,
                    );
                }
                Some("navigate_work")
            }
            VoiceIntent::NavigateTo(query) => {
                let gps = self.current_gps();
                let handle = self.clone();
                let _ = self.inner.ui_events_tx.send(RuntimeUiEvent::VoicePrompt {
                    text: format!("Searching for {query}..."),
                    is_alert: false,
                });
                self.inner.rt.spawn(async move {
                    let places =
                        fetch_places(&handle.inner.http_client, &query, gps.lat, gps.lon).await;
                    if let Some(first) = places.into_iter().next() {
                        handle.navigate_to(first.name, first.lat, first.lon);
                    } else {
                        emit_voice_prompt(
                            &handle.inner,
                            format!("No results found for {query}"),
                            VoiceUrgency::Alert,
                        );
                    }
                });
                Some("navigate_to")
            }
            VoiceIntent::AddStop(query) => {
                let gps = self.current_gps();
                let corridor_route = {
                    let st = self.inner.state.lock().expect("bridge state lock");
                    st.active_route.clone().or_else(|| {
                        let idx = st
                            .preview_selected_idx
                            .min(st.preview_routes.len().saturating_sub(1));
                        st.preview_routes.get(idx).cloned()
                    })
                };
                let handle = self.clone();
                let _ = self.inner.ui_events_tx.send(RuntimeUiEvent::VoicePrompt {
                    text: format!("Searching stops for {query}..."),
                    is_alert: false,
                });
                self.inner.rt.spawn(async move {
                    if let Some(route) = corridor_route {
                        let places = search_places_along_route(
                            &handle.inner.http_client,
                            &query,
                            &route,
                            gps.lat,
                            gps.lon,
                        )
                        .await;
                        if let Some(first) = places.into_iter().next() {
                            let detour = first.detour_label();
                            let name = first.name.clone();
                            handle.add_waypoint(RouteWaypoint {
                                name: first.name,
                                lat: first.lat,
                                lon: first.lon,
                            });
                            let msg = if detour.is_empty() {
                                format!("Adding stop {name}")
                            } else {
                                format!("Adding stop {name}, {detour} detour")
                            };
                            emit_voice_prompt(&handle.inner, msg, VoiceUrgency::Routine);
                        } else {
                            emit_voice_prompt(
                                &handle.inner,
                                format!("No stops found for {query}"),
                                VoiceUrgency::Alert,
                            );
                        }
                    } else {
                        let places =
                            fetch_places(&handle.inner.http_client, &query, gps.lat, gps.lon).await;
                        if let Some(first) = places.into_iter().next() {
                            handle.navigate_to(first.name, first.lat, first.lon);
                        } else {
                            emit_voice_prompt(
                                &handle.inner,
                                format!("No results found for {query}"),
                                VoiceUrgency::Alert,
                            );
                        }
                    }
                });
                Some("add_stop")
            }
        }
    }

    pub fn clear_search(&self) {
        {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            st.search_request_seq = st.search_request_seq.wrapping_add(1);
        }
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::SearchResultsUpdated(Vec::new()));
        let _ = self
            .inner
            .ui_events_tx
            .send(RuntimeUiEvent::SearchBusy(false));
    }

    pub fn send_ytm_command(&self, cmd: YtmCommand) {
        let maybe_snapshot = {
            let mut st = self.inner.state.lock().expect("bridge state lock");
            if st.ytm_clients == 0 {
                st.ytm_snapshot.apply_local_command(&cmd);
                Some(st.ytm_snapshot.clone())
            } else {
                None
            }
        };
        if let Some(snap) = maybe_snapshot {
            let _ = self.inner.ui_events_tx.send(RuntimeUiEvent::YtmUpdated(snap));
        }
        let _ = self.inner.ytm_cmd_tx.send(cmd);
    }
}

pub fn scan_pmtiles_dir(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("pmtiles") {
                path.file_name().and_then(|n| n.to_str()).map(str::to_string)
            } else {
                None
            }
        })
        .collect();
    files.sort();
    files
}

fn is_safe_pmtiles_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && name.ends_with(".pmtiles")
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusResponse {
    dark: bool,
    layer: String,
    follow: bool,
    pitch: f64,
    zoom: f64,
    map_clients: usize,
    ytm_clients: usize,
    pmtiles_files: Vec<String>,
    gps: GpsFix,
    route_queue: Vec<QueuedDestination>,
    voice_mode: String,
    voice_listening: bool,
    mapbox_enabled: bool,
    active_route: Option<ActiveRoute>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RouteQueuePost {
    #[serde(default)]
    id: Option<String>,
    name: String,
    lat: f64,
    lon: f64,
    #[serde(default)]
    source: Option<String>,
}

async fn serve_map_html() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn serve_map_js() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/javascript; charset=utf-8"),
        )],
        MAP_JS,
    )
}

async fn serve_map_css() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/css; charset=utf-8"),
        )],
        MAP_CSS,
    )
}

async fn get_status(State(app): State<BridgeAppState>) -> Json<StatusResponse> {
    let gps = app.gps_rx.borrow().clone();
    let st = app.state.lock().expect("bridge state lock");
    Json(StatusResponse {
        dark: st.dark,
        layer: st.layer.as_str().to_string(),
        follow: st.follow,
        pitch: st.pitch,
        zoom: st.zoom,
        map_clients: st.map_clients,
        ytm_clients: st.ytm_clients,
        pmtiles_files: st.pmtiles_files.clone(),
        gps,
        route_queue: st.route_queue.clone(),
        voice_mode: st.voice_mode.as_str().to_string(),
        voice_listening: st.voice_listening,
        mapbox_enabled: app.tiles.uses_mapbox(),
        active_route: st.active_route.clone(),
    })
}

async fn get_route_queue(State(app): State<BridgeAppState>) -> Json<Vec<QueuedDestination>> {
    let st = app.state.lock().expect("bridge state lock");
    Json(st.route_queue.clone())
}

async fn post_route_queue(
    State(app): State<BridgeAppState>,
    Json(req): Json<RouteQueuePost>,
) -> (StatusCode, Json<QueuedDestination>) {
    let ts = now_ms();
    let item = QueuedDestination {
        id: req.id.unwrap_or_else(|| format!("dest-{ts}")),
        name: req.name,
        lat: req.lat,
        lon: req.lon,
        source: req.source.unwrap_or_else(|| "phone".to_string()),
        queued_at_ms: ts,
    };
    let ev = {
        let mut st = app.state.lock().expect("bridge state lock");
        st.route_queue.push(item.clone());
        RuntimeUiEvent::RouteUpdated {
            active_route: st.active_route.clone(),
            queued_dest: st.route_queue.first().cloned(),
            queue_len: st.route_queue.len(),
        }
    };
    let _ = app.ui_events_tx.send(ev);
    (StatusCode::CREATED, Json(item))
}

async fn delete_route_queue(
    State(app): State<BridgeAppState>,
    AxumPath(id): AxumPath<String>,
) -> StatusCode {
    let (removed, ev) = {
        let mut st = app.state.lock().expect("bridge state lock");
        let before = st.route_queue.len();
        st.route_queue.retain(|d| d.id != id);
        let removed = st.route_queue.len() != before;
        let ev = RuntimeUiEvent::RouteUpdated {
            active_route: st.active_route.clone(),
            queued_dest: st.route_queue.first().cloned(),
            queue_len: st.route_queue.len(),
        };
        (removed, ev)
    };
    if removed {
        let _ = app.ui_events_tx.send(ev);
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

fn parse_byte_range(header_val: &str, total: u64) -> Option<(u64, u64)> {
    let spec = header_val.strip_prefix("bytes=")?;
    let (start_s, end_s) = spec.split_once('-')?;
    if total == 0 {
        return None;
    }
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if end_s.is_empty() {
        total - 1
    } else {
        end_s.parse::<u64>().ok()?.min(total - 1)
    };
    (start <= end).then_some((start, end))
}

async fn serve_pmtiles(
    State(app): State<BridgeAppState>,
    AxumPath(name): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !is_safe_pmtiles_name(&name) {
        return (StatusCode::BAD_REQUEST, "invalid pmtiles filename").into_response();
    }
    let path = app.cfg.pmtiles_dir.join(&name);
    let Ok(mut file) = File::open(&path).await else {
        return (StatusCode::NOT_FOUND, "pmtiles archive not found").into_response();
    };
    let Ok(meta) = file.metadata().await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "metadata error").into_response();
    };
    let total = meta.len();

    if let Some(range_hdr) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        let Some((start, end)) = parse_byte_range(range_hdr, total) else {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                .body(Body::empty())
                .unwrap_or_else(|_| StatusCode::RANGE_NOT_SATISFIABLE.into_response());
        };
        let len = (end - start + 1) as usize;
        if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
            return (StatusCode::INTERNAL_SERVER_ERROR, "seek failed").into_response();
        }
        let mut buf = vec![0u8; len];
        if file.read_exact(&mut buf).await.is_err() {
            return (StatusCode::INTERNAL_SERVER_ERROR, "read failed").into_response();
        }
        return Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{total}"))
            .header(header::CONTENT_LENGTH, len.to_string())
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .body(Body::from(Bytes::from(buf)))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let mut buf = Vec::with_capacity(total as usize);
    if file.read_to_end(&mut buf).await.is_err() {
        return (StatusCode::INTERNAL_SERVER_ERROR, "read failed").into_response();
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, total.to_string())
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Body::from(Bytes::from(buf)))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn serve_vendor(
    State(app): State<BridgeAppState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let path = app.cfg.pmtiles_dir.join("vendor").join(&name);
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = if name.ends_with(".js") {
        "application/javascript; charset=utf-8"
    } else if name.ends_with(".css") {
        "text/css; charset=utf-8"
    } else {
        "application/octet-stream"
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Body::from(Bytes::from(bytes)))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[derive(Deserialize)]
struct PreviewFrameQuery {
    #[serde(default)]
    after: Option<u64>,
}

async fn serve_preview_html() -> Html<&'static str> {
    Html(PREVIEW_HTML)
}

fn jpeg_frame_response(seq: u64, bytes: Arc<Vec<u8>>) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/jpeg")
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Frame-Seq", seq.to_string())
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Body::from(Bytes::from(bytes.as_ref().clone())))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn serve_preview_frame(
    State(app): State<BridgeAppState>,
    Query(query): Query<PreviewFrameQuery>,
) -> Response {
    app.preview.last_viewer_ms.store(now_ms(), Ordering::Relaxed);
    let after_seq = query.after.unwrap_or(0);
    let mut rx = app.preview.frame_tx.subscribe();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);

    loop {
        let cur = rx.borrow_and_update().clone();
        if !cur.1.is_empty() && cur.0 > after_seq {
            return jpeg_frame_response(cur.0, cur.1);
        }
        match tokio::time::timeout_at(deadline, rx.changed()).await {
            Ok(Ok(())) => continue,
            Ok(Err(_)) | Err(_) => {
                let latest = rx.borrow().clone();
                if !latest.1.is_empty() {
                    return jpeg_frame_response(latest.0, latest.1);
                }
                return StatusCode::NO_CONTENT.into_response();
            }
        }
    }
}

async fn post_preview_input(
    State(app): State<BridgeAppState>,
    Json(ev): Json<PreviewInputEvent>,
) -> StatusCode {
    app.preview.last_viewer_ms.store(now_ms(), Ordering::Relaxed);
    let _ = app.preview.input_tx.send(ev);
    StatusCode::NO_CONTENT
}

async fn post_dev_off_route(State(app): State<BridgeAppState>) -> StatusCode {
    if !app.cfg.mock_gps {
        return StatusCode::NOT_FOUND;
    }
    let _ = app.mock_cmd_tx.send(MockDriverCmd::NudgeOffRoute { meters: 120.0 });
    StatusCode::OK
}

async fn get_places(State(app): State<BridgeAppState>) -> Json<PlacesStore> {
    let st = app.state.lock().expect("bridge state lock");
    Json(st.places.clone())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VoiceTranscriptPost {
    transcript: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VoiceTranscriptResponse {
    accepted: bool,
    intent: Option<String>,
    transcript: String,
}

async fn post_voice_transcript(
    State(app): State<BridgeAppState>,
    Json(req): Json<VoiceTranscriptPost>,
) -> Json<VoiceTranscriptResponse> {
    let intent = RuntimeHandle::from_app(app)
        .execute_voice_transcript(req.transcript.clone())
        .map(str::to_string);
    Json(VoiceTranscriptResponse {
        accepted: intent.is_some(),
        intent,
        transcript: req.transcript,
    })
}

/// Builds the Axum HTTP router for MapLibre assets, live web preview, status, route queue, and `.pmtiles` ranges.
pub fn build_http_router(app: BridgeAppState) -> Router {
    Router::new()
        .route("/", get(serve_map_html))
        .route("/preview", get(serve_preview_html))
        .route("/preview/frame.jpg", get(serve_preview_frame))
        .route("/preview/input", post(post_preview_input))
        .route("/api/dev/off-route", post(post_dev_off_route))
        .route("/api/places", get(get_places))
        .route("/api/voice/transcript", post(post_voice_transcript))
        .route("/map", get(serve_map_html))
        .route("/map.js", get(serve_map_js))
        .route("/map.css", get(serve_map_css))
        .route("/api/status", get(get_status))
        .route(
            "/api/route-queue",
            get(get_route_queue).post(post_route_queue),
        )
        .route("/api/route-queue/{id}", delete(delete_route_queue))
        .route("/tiles/{name}", get(serve_pmtiles))
        .route("/vendor/{name}", get(serve_vendor))
        .with_state(app)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WsRoute {
    Map,
    Ytm,
}

/// Handles a single incoming TCP stream on the WebSocket server (`/ws/map` or `/ws/ytm`).
pub async fn handle_ws_stream(stream: TcpStream, app: BridgeAppState) {
    let mut chosen: Option<WsRoute> = None;
    let ws_stream = match accept_hdr_async(stream, |req: &Request, resp: WsResponse| {
        match req.uri().path() {
            "/ws/map" => {
                chosen = Some(WsRoute::Map);
                Ok(resp)
            }
            "/ws/ytm" => {
                chosen = Some(WsRoute::Ytm);
                Ok(resp)
            }
            _ => {
                let err: ErrorResponse =
                    tokio_tungstenite::tungstenite::http::Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(Some("unknown websocket path".to_string()))
                        .unwrap_or_else(|_| ErrorResponse::new(None));
                Err(err)
            }
        }
    })
    .await
    {
        Ok(ws) => ws,
        Err(err) => {
            debug!(%err, "WebSocket handshake rejected");
            return;
        }
    };

    match chosen {
        Some(WsRoute::Map) => run_map_ws_client(ws_stream, app).await,
        Some(WsRoute::Ytm) => run_ytm_ws_client(ws_stream, app).await,
        None => {}
    }
}

async fn run_map_ws_client(
    ws: tokio_tungstenite::WebSocketStream<TcpStream>,
    app: BridgeAppState,
) {
    let (mut sink, mut stream) = ws.split();
    let mut cmd_rx = app.map_cmd_tx.subscribe();

    let (init_cmds, connected_ev) = {
        let mut st = app.state.lock().expect("bridge state lock");
        st.map_clients += 1;
        let gps = app.gps_rx.borrow().clone();
        let init = vec![
            MapCommand::SetTheme { dark: st.dark },
            MapCommand::SetLayer {
                layer: st.layer.as_str().to_string(),
            },
            MapCommand::SetFollow {
                follow: st.follow,
                pitch: st.pitch,
            },
            MapCommand::GpsUpdate {
                lat: gps.lat,
                lon: gps.lon,
                heading_deg: gps.heading_deg.unwrap_or(0.0),
                speed_ms: gps.speed_ms.unwrap_or(0.0),
            },
            MapCommand::SetRoute {
                route: st.active_route.clone(),
            },
        ];
        let ev = RuntimeUiEvent::MapStateChanged {
            connected: true,
            has_pmtiles: st.has_pmtiles,
            layer: st.layer,
            pitch: st.pitch,
            follow: st.follow,
            zoom: st.zoom,
        };
        (init, ev)
    };
    let _ = app.ui_events_tx.send(connected_ev);

    for cmd in init_cmds {
        if let Ok(json) = serde_json::to_string(&cmd)
            && sink.send(Message::text(json)).await.is_err()
        {
            decrement_map_clients(&app);
            return;
        }
    }

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    Ok(cmd) => {
                        if let Ok(json) = serde_json::to_string(&cmd)
                            && sink.send(Message::text(json)).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            msg = stream.next() => {
                match msg {
                    Some(Ok(Message::Text(txt))) => {
                        if let Ok(ev) = serde_json::from_str::<MapClientEvent>(txt.as_str()) {
                            let ui_ev = {
                                let mut st = app.state.lock().expect("bridge state lock");
                                match ev {
                                    MapClientEvent::Ready { has_pmtiles, active_layer } => {
                                        st.has_pmtiles = has_pmtiles || !st.pmtiles_files.is_empty();
                                        if !active_layer.is_empty() {
                                            st.layer = MapLayer::from_str_lossy(&active_layer);
                                        }
                                    }
                                    MapClientEvent::CameraState { zoom, pitch, bearing: _, follow } => {
                                        if zoom.is_finite() && zoom > 0.0 {
                                            st.zoom = zoom;
                                        }
                                        if pitch.is_finite() {
                                            st.pitch = pitch;
                                        }
                                        st.follow = follow;
                                    }
                                }
                                RuntimeUiEvent::MapStateChanged {
                                    connected: st.map_clients > 0,
                                    has_pmtiles: st.has_pmtiles,
                                    layer: st.layer,
                                    pitch: st.pitch,
                                    follow: st.follow,
                                    zoom: st.zoom,
                                }
                            };
                            let _ = app.ui_events_tx.send(ui_ev);
                        }
                    }
                    Some(Ok(Message::Ping(data))) => {
                        if sink.send(Message::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }

    decrement_map_clients(&app);
}

fn decrement_map_clients(app: &BridgeAppState) {
    let ev = {
        let mut st = app.state.lock().expect("bridge state lock");
        st.map_clients = st.map_clients.saturating_sub(1);
        RuntimeUiEvent::MapStateChanged {
            connected: st.map_clients > 0,
            has_pmtiles: st.has_pmtiles,
            layer: st.layer,
            pitch: st.pitch,
            follow: st.follow,
            zoom: st.zoom,
        }
    };
    let _ = app.ui_events_tx.send(ev);
}

async fn run_ytm_ws_client(
    ws: tokio_tungstenite::WebSocketStream<TcpStream>,
    app: BridgeAppState,
) {
    let (mut sink, mut stream) = ws.split();
    let mut cmd_rx = app.ytm_cmd_tx.subscribe();

    let snap_ev = {
        let mut st = app.state.lock().expect("bridge state lock");
        st.ytm_clients += 1;
        st.ytm_snapshot.connected = true;
        RuntimeUiEvent::YtmUpdated(st.ytm_snapshot.clone())
    };
    let _ = app.ui_events_tx.send(snap_ev);

    if let Ok(req_sync) = serde_json::to_string(&YtmCommand::RequestSync) {
        let _ = sink.send(Message::text(req_sync)).await;
    }

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    Ok(cmd) => {
                        if let Ok(json) = serde_json::to_string(&cmd)
                            && sink.send(Message::text(json)).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            msg = stream.next() => {
                match msg {
                    Some(Ok(Message::Text(txt))) => {
                        if let Ok(ev) = serde_json::from_str::<YtmExtensionEvent>(txt.as_str()) {
                            let snap = {
                                let mut st = app.state.lock().expect("bridge state lock");
                                st.ytm_snapshot.connected = true;
                                match ev {
                                    YtmExtensionEvent::StateSync {
                                        now_playing,
                                        playlists,
                                        queue,
                                        active_queue_index,
                                        search_results,
                                    } => {
                                        st.ytm_snapshot.now_playing = now_playing;
                                        if !playlists.is_empty() {
                                            st.ytm_snapshot.playlists = playlists;
                                        }
                                        if !queue.is_empty() {
                                            st.ytm_snapshot.queue = queue;
                                            st.ytm_snapshot.active_queue_index = active_queue_index;
                                        }
                                        if let Some(sr) = search_results {
                                            st.ytm_snapshot.search_results = sr;
                                        }
                                    }
                                    YtmExtensionEvent::PlaybackTick {
                                        now_playing,
                                        playlists,
                                        queue,
                                        active_queue_index,
                                        search_results,
                                    } => {
                                        st.ytm_snapshot.now_playing = now_playing;
                                        if let Some(pl) = playlists
                                            && !pl.is_empty()
                                        {
                                            st.ytm_snapshot.playlists = pl;
                                        }
                                        if let Some(q) = queue
                                            && !q.is_empty()
                                        {
                                            st.ytm_snapshot.queue = q;
                                        }
                                        if let Some(idx) = active_queue_index {
                                            st.ytm_snapshot.active_queue_index = idx;
                                        }
                                        if let Some(sr) = search_results {
                                            st.ytm_snapshot.search_results = sr;
                                        }
                                    }
                                }
                                st.ytm_snapshot.clone()
                            };
                            let _ = app.ui_events_tx.send(RuntimeUiEvent::YtmUpdated(snap));
                        }
                    }
                    Some(Ok(Message::Ping(data))) => {
                        if sink.send(Message::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }

    let snap_ev = {
        let mut st = app.state.lock().expect("bridge state lock");
        st.ytm_clients = st.ytm_clients.saturating_sub(1);
        st.ytm_snapshot.connected = st.ytm_clients > 0;
        RuntimeUiEvent::YtmUpdated(st.ytm_snapshot.clone())
    };
    let _ = app.ui_events_tx.send(snap_ev);
}

fn tile_style_for_state(layer: MapLayer, dark: bool) -> TileStyle {
    match layer {
        MapLayer::Vector => {
            if dark {
                TileStyle::VectorDark
            } else {
                TileStyle::VectorLight
            }
        }
        MapLayer::Satellite => TileStyle::Satellite,
        MapLayer::Topo => TileStyle::Topo,
    }
}

fn spawn_active_route_inner(
    inner: BridgeAppState,
    gps: GpsFix,
    req_seq: u64,
    name: String,
    lat: f64,
    lon: f64,
    waypoints: Vec<RouteWaypoint>,
    options: RouteOptions,
    announce_start: bool,
) {
    let rt = inner.rt.clone();
    rt.spawn(async move {
        let mut routes = compute_route_alternatives(
            &inner.http_client,
            &gps,
            &name,
            lat,
            lon,
            &waypoints,
            options,
        )
        .await;
        let Some(route) = routes.drain(..).next() else {
            let _ = inner.ui_events_tx.send(RuntimeUiEvent::Rerouting(false));
            let _ = inner
                .ui_events_tx
                .send(RuntimeUiEvent::RouteCalculating(None));
            return;
        };
        let (tile_style, ui_ev) = {
            let mut st = inner.state.lock().expect("bridge state lock");
            if st.route_request_seq != req_seq {
                let _ = inner.ui_events_tx.send(RuntimeUiEvent::Rerouting(false));
                return;
            }
            st.active_route = Some(route.clone());
            st.active_route_gen = st.active_route_gen.wrapping_add(1);
            let ts = tile_style_for_state(st.layer, st.dark);
            let ev = RuntimeUiEvent::RouteUpdated {
                active_route: st.active_route.clone(),
                queued_dest: st.route_queue.first().cloned(),
                queue_len: st.route_queue.len(),
            };
            (ts, ev)
        };
        if !route.is_offline {
            inner
                .tiles
                .prefetch_route_corridor(&inner.rt, &route.coordinates, tile_style);
        }
        let start_prompt = if announce_start {
            Some(VoicePromptEngine::default().route_start_prompt(
                &route.destination_name,
                route.eta_minutes,
                &route.next_maneuver,
            ))
        } else {
            None
        };
        let track = build_mock_route_track(&route);
        let _ = inner.mock_route_tx.send(Some(track));
        let _ = inner.ui_events_tx.send(RuntimeUiEvent::Rerouting(false));
        let _ = inner
            .ui_events_tx
            .send(RuntimeUiEvent::RouteCalculating(None));
        let _ = inner.ui_events_tx.send(ui_ev);
        let _ = inner
            .map_cmd_tx
            .send(MapCommand::SetRoute { route: Some(route) });
        if let Some((msg, urg)) = start_prompt {
            emit_voice_prompt(&inner, msg, urg);
        }
    });
}

/// Starts the background `gpsd` loop, HTTP server (`:18470`), and WebSocket server (`:18471`).
pub fn start(rt: &tokio::runtime::Handle, cfg: BridgeConfig) -> RuntimeHandle {
    let pmtiles_files = scan_pmtiles_dir(&cfg.pmtiles_dir);
    let init_gps = if cfg.mock_gps {
        MockDriver::default().current_fix()
    } else {
        GpsFix::default()
    };
    let (gps_tx, gps_rx) = watch::channel(init_gps.clone());
    let (mock_route_tx, mock_route_rx) = watch::channel(None);
    let (mock_cmd_tx, mock_cmd_rx) = mpsc::unbounded_channel();
    let (map_cmd_tx, _) = broadcast::channel(64);
    let (ytm_cmd_tx, _) = broadcast::channel(64);
    let (ui_events_tx, _) = broadcast::channel(128);

    let tiles = Arc::new(TileCache::default());
    let http_client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(6))
        .user_agent("GX470-OS/1.0")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut init_bridge_state = BridgeState::new(pmtiles_files);
    init_bridge_state.places = PlacesStore::load_or_default(&cfg.places_path);
    init_bridge_state.latest_gps = init_gps;

    let app = BridgeAppState {
        cfg: cfg.clone(),
        state: Arc::new(Mutex::new(init_bridge_state)),
        gps_rx: gps_rx.clone(),
        map_cmd_tx: map_cmd_tx.clone(),
        ytm_cmd_tx,
        ui_events_tx: ui_events_tx.clone(),
        tiles,
        http_client,
        rt: rt.clone(),
        mock_route_tx,
        mock_cmd_tx,
        preview: PreviewBridge::default(),
        tts: TtsSpeaker::new(),
    };

    // Spawn gpsd reader / mock loop.
    let gpsd_cfg = GpsdConfig {
        addr: cfg.gpsd_addr.clone(),
        mock: cfg.mock_gps,
    };
    rt.spawn(run_gpsd_loop(
        gpsd_cfg,
        gps_tx,
        cfg.livi_telemetry_addr.clone(),
        mock_route_rx,
        mock_cmd_rx,
    ));

    // Forward GPS updates to UI subscribers, connected MapLibre tabs, and run arrival / off-route supervision.
    let app_for_gps = app.clone();
    let mut gps_watch = gps_rx;
    rt.spawn(async move {
        let mut cached_gen = 0u64;
        let mut cached_route: Option<Arc<ActiveRoute>> = None;
        let mut cached_index: Option<Arc<RouteIndex>> = None;
        let mut closest_idx = 0usize;
        let mut arrived_sent = false;
        let mut reroute_in_flight_gen: Option<u64> = None;
        let mut off_route = OffRouteTracker::default();
        let mut voice_engine = VoicePromptEngine::default();

        while gps_watch.changed().await.is_ok() {
            let fix = gps_watch.borrow_and_update().clone();
            {
                let mut st = app_for_gps.state.lock().expect("bridge state lock");
                st.latest_gps = fix.clone();
                if st.active_route_gen != cached_gen {
                    cached_gen = st.active_route_gen;
                    cached_route = st.active_route.clone().map(Arc::new);
                    cached_index = cached_route
                        .as_ref()
                        .map(|r| Arc::new(RouteIndex::build(r)));
                    closest_idx = 0;
                    arrived_sent = false;
                    reroute_in_flight_gen = None;
                    off_route.reset(cached_gen);
                    voice_engine.reset();
                }
            }
            let _ = app_for_gps
                .ui_events_tx
                .send(RuntimeUiEvent::GpsUpdated(fix.clone()));
            let _ = app_for_gps.map_cmd_tx.send(MapCommand::GpsUpdate {
                lat: fix.lat,
                lon: fix.lon,
                heading_deg: fix.heading_deg.unwrap_or(0.0),
                speed_ms: fix.speed_ms.unwrap_or(0.0),
            });

            if let (Some(route), Some(idx)) = (cached_route.as_ref(), cached_index.as_ref()) {
                let prog = compute_route_progress_indexed(route, idx, &fix, closest_idx);
                closest_idx = prog.closest_coord_idx;

                if prog.reached_waypoint_idx == Some(0) {
                    let wp_ev = {
                        let mut st = app_for_gps.state.lock().expect("bridge state lock");
                        if st.active_route_gen == cached_gen && !st.waypoints.is_empty() {
                            let reached = st.waypoints.remove(0);
                            if let Some(ref mut r) = st.active_route {
                                if !r.waypoints.is_empty() {
                                    r.waypoints.remove(0);
                                }
                                cached_route = Some(Arc::new(r.clone()));
                            }
                            let rem = st.waypoints.len();
                            Some((
                                RuntimeUiEvent::WaypointReached {
                                    name: reached.name,
                                    remaining_stops: rem,
                                },
                                RuntimeUiEvent::RouteUpdated {
                                    active_route: st.active_route.clone(),
                                    queued_dest: st.route_queue.first().cloned(),
                                    queue_len: st.route_queue.len(),
                                },
                            ))
                        } else {
                            None
                        }
                    };
                    if let Some((wp_notice, upd)) = wp_ev {
                        let wp_name = match &wp_notice {
                            RuntimeUiEvent::WaypointReached { name, .. } => name.clone(),
                            _ => String::new(),
                        };
                        let _ = app_for_gps.ui_events_tx.send(wp_notice);
                        let _ = app_for_gps.ui_events_tx.send(upd);
                        let (msg, urg) = voice_engine.waypoint_reached_prompt(&wp_name);
                        emit_voice_prompt(&app_for_gps, msg, urg);
                    }
                } else if prog.arrived && !arrived_sent {
                    arrived_sent = true;
                    let _ = app_for_gps.ui_events_tx.send(RuntimeUiEvent::RouteArrived {
                        destination_name: route.destination_name.clone(),
                        distance_label: route.distance_label(),
                    });
                    let (msg, urg) = voice_engine.arrived_prompt(&route.destination_name);
                    emit_voice_prompt(&app_for_gps, msg, urg);
                } else if reroute_in_flight_gen != Some(cached_gen)
                    && matches!(
                        off_route.evaluate(
                            cached_gen,
                            now_ms(),
                            route.is_offline,
                            prog.arrived,
                            prog.cross_track_m,
                            fix.heading_deg,
                            prog.snapped_bearing_deg,
                            fix.speed_ms.unwrap_or(0.0),
                        ),
                        OffRouteAction::Reroute
                    )
                {
                    let req = {
                        let mut st = app_for_gps.state.lock().expect("bridge state lock");
                        if st.active_route_gen == cached_gen
                            && let Some((name, dlat, dlon)) = st
                                .active_route
                                .as_ref()
                                .map(|r| (r.destination_name.clone(), r.dest_lat, r.dest_lon))
                        {
                            st.route_request_seq = st.route_request_seq.wrapping_add(1);
                            reroute_in_flight_gen = Some(cached_gen);
                            Some((
                                st.route_request_seq,
                                name,
                                dlat,
                                dlon,
                                st.waypoints.clone(),
                                st.route_options,
                            ))
                        } else {
                            None
                        }
                    };
                    if let Some((req_seq, dname, dlat, dlon, wps, opts)) = req {
                        let _ = app_for_gps.ui_events_tx.send(RuntimeUiEvent::Rerouting(true));
                        let (msg, urg) = voice_engine.rerouting_prompt();
                        emit_voice_prompt(&app_for_gps, msg, urg);
                        spawn_active_route_inner(
                            app_for_gps.clone(),
                            fix,
                            req_seq,
                            dname,
                            dlat,
                            dlon,
                            wps,
                            opts,
                            false,
                        );
                    }
                } else if !prog.arrived {
                    let step_inst = route
                        .steps
                        .get(prog.upcoming_step_idx)
                        .map(|s| s.instruction.as_str())
                        .unwrap_or(route.next_maneuver.as_str());
                    let then_step = route.steps.get(prog.upcoming_step_idx + 1);
                    if let Some((msg, urg)) = voice_engine.evaluate(
                        prog.upcoming_step_idx,
                        prog.next_turn_distance_m,
                        step_inst,
                        then_step.map(|s| s.instruction.as_str()),
                        then_step.map(|s| s.distance_m),
                    ) {
                        emit_voice_prompt(&app_for_gps, msg, urg);
                    }
                }
            }
        }
    });

    // Bind HTTP server (gracefully warn if port is occupied).
    let http_addr = cfg.http_addr.clone();
    let http_app = app.clone();
    let http_actual: SocketAddr = http_addr
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 18470)));
    rt.spawn(async move {
        match TcpListener::bind(&http_addr).await {
            Ok(listener) => {
                info!(addr = %http_addr, "gx470-runtime HTTP listening");
                let router = build_http_router(http_app);
                if let Err(err) = axum::serve(listener, router).await {
                    warn!(%err, "gx470-runtime HTTP server stopped");
                }
            }
            Err(err) => {
                warn!(addr = %http_addr, %err, "Failed to bind gx470-runtime HTTP listener");
            }
        }
    });

    // Bind WebSocket server (`/ws/map` & `/ws/ytm`).
    let ws_addr = cfg.ws_addr.clone();
    let ws_app = app.clone();
    rt.spawn(async move {
        match TcpListener::bind(&ws_addr).await {
            Ok(listener) => {
                info!(addr = %ws_addr, "gx470-runtime WebSocket listening");
                loop {
                    match listener.accept().await {
                        Ok((stream, _peer)) => {
                            tokio::spawn(handle_ws_stream(stream, ws_app.clone()));
                        }
                        Err(err) => {
                            warn!(%err, "WebSocket accept error");
                            break;
                        }
                    }
                }
            }
            Err(err) => {
                warn!(addr = %ws_addr, %err, "Failed to bind gx470-runtime WebSocket listener");
            }
        }
    });

    RuntimeHandle {
        http_addr: http_actual.to_string(),
        ws_addr: cfg.ws_addr,
        inner: app,
    }
}
