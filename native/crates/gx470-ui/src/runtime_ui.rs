// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use gx470_canbox::state::SteeringKey;
use gx470_runtime::bridge::{BridgeConfig, PreviewInputEvent, RuntimeHandle, RuntimeUiEvent};
use gx470_runtime::gpsd::GpsFix;
use gx470_runtime::map_state::{
    ActiveRoute, DroppedPin, MapLayer, QueuedDestination, RouteOptions, RouteWaypoint,
    SearchPlace, haversine_meters,
};
use gx470_runtime::places::{PlacesStore, SavedPlace};
use gx470_runtime::routing::{RouteIndex, compute_route_progress, compute_route_progress_indexed};
use gx470_runtime::tiles::{TileCache, lat_lon_to_world, world_to_lat_lon};
use gx470_runtime::ytm::{YtmCommand, YtmSnapshot};
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, Timer, TimerMode, VecModel};
use tiny_skia::Pixmap;

use crate::map_renderer::{
    CameraMode, MapCamera, SavedMapMarker, SavedMarkerKind, render_map_image,
};
use crate::{
    AppWindow, Gx470MapState, Gx470State, Gx470YtmState, GxTheme, Keyboard, KeyboardMode,
    MapAltRouteItem, MapLaneItem, MapSavedPlaceItem, MapSearchItem, MapStepItem,
    MapWaypointItem, Page, YtmPlaylistItem, YtmTrackItem, clock,
};

static RUNTIME_HANDLE: OnceLock<Mutex<Option<RuntimeHandle>>> = OnceLock::new();
static YTM_ACTIVE: AtomicBool = AtomicBool::new(true);
static VOICE_PROMPT_SEQ: AtomicU64 = AtomicU64::new(0);

struct MapRendererState {
    camera: MapCamera,
    pixmap: Pixmap,
    tiles: Arc<TileCache>,
    rt: tokio::runtime::Handle,
    layer: MapLayer,
    dark: bool,
    gps: GpsFix,
    active_route: Option<Arc<ActiveRoute>>,
    route_index: Option<Arc<RouteIndex>>,
    preview_routes: Vec<(Arc<ActiveRoute>, Arc<RouteIndex>)>,
    preview_selected_idx: usize,
    preview_sig: Option<(String, usize, usize, u32)>,
    dropped_pin: Option<(f64, f64)>,
    places: PlacesStore,
    last_search_places: Vec<SearchPlace>,
    closest_coord_idx: usize,
    last_upcoming_step_idx: Option<usize>,
    dirty: bool,
    viewport: (f32, f32),
    last_tick: Instant,
    last_render: Instant,
    drag_prev: Option<(f32, f32, Instant)>,
    press_origin: Option<(f32, f32)>,
    press_moved: bool,
    press_seq: u64,
    camera_snapped_gps: bool,
}

thread_local! {
    static MAP_STATE: RefCell<Option<MapRendererState>> = const { RefCell::new(None) };
    static MAP_TIMER: RefCell<Option<Timer>> = const { RefCell::new(None) };
    static PREVIEW_TIMER: RefCell<Option<Timer>> = const { RefCell::new(None) };
}

fn map_web_key_text(key: &str) -> Option<slint::SharedString> {
    match key {
        "Backspace" => Some(Key::Backspace.into()),
        "Enter" => Some(Key::Return.into()),
        "ArrowLeft" => Some(Key::LeftArrow.into()),
        "ArrowRight" => Some(Key::RightArrow.into()),
        "ArrowUp" => Some(Key::UpArrow.into()),
        "ArrowDown" => Some(Key::DownArrow.into()),
        "Escape" => Some(Key::Escape.into()),
        "Tab" => Some(Key::Tab.into()),
        s if s.chars().count() == 1 => Some(s.into()),
        _ => None,
    }
}

fn dispatch_preview_input(ui: &AppWindow, ev: PreviewInputEvent) {
    let win = ui.window();
    let size = win.size().to_logical(win.scale_factor());
    let to_pos = |x: f32, y: f32| {
        LogicalPosition::new(
            x.clamp(0.0, 1.0) * size.width.max(1.0),
            y.clamp(0.0, 1.0) * size.height.max(1.0),
        )
    };
    match ev {
        PreviewInputEvent::PointerDown { x, y } => {
            win.dispatch_event(WindowEvent::PointerPressed {
                position: to_pos(x, y),
                button: PointerEventButton::Left,
            });
        }
        PreviewInputEvent::PointerMove { x, y } => {
            win.dispatch_event(WindowEvent::PointerMoved {
                position: to_pos(x, y),
            });
        }
        PreviewInputEvent::PointerUp { x, y } => {
            win.dispatch_event(WindowEvent::PointerReleased {
                position: to_pos(x, y),
                button: PointerEventButton::Left,
            });
        }
        PreviewInputEvent::PointerExit => {
            win.dispatch_event(WindowEvent::PointerExited);
        }
        PreviewInputEvent::Scroll {
            x,
            y,
            delta_x,
            delta_y,
        } => {
            win.dispatch_event(WindowEvent::PointerScrolled {
                position: to_pos(x, y),
                delta_x,
                delta_y,
            });
        }
        PreviewInputEvent::Key { key, down } => {
            if let Some(text) = map_web_key_text(&key) {
                if down {
                    win.dispatch_event(WindowEvent::KeyPressed { text });
                } else {
                    win.dispatch_event(WindowEvent::KeyReleased { text });
                }
            }
        }
    }
}

fn runtime_slot() -> &'static Mutex<Option<RuntimeHandle>> {
    RUNTIME_HANDLE.get_or_init(|| Mutex::new(None))
}

pub fn set_ytm_active(active: bool) {
    YTM_ACTIVE.store(active, Ordering::Relaxed);
}

pub fn notify_theme(dark: bool) {
    if let Ok(guard) = runtime_slot().lock()
        && let Some(ref handle) = *guard
    {
        handle.set_theme(dark);
    }
    MAP_STATE.with_borrow_mut(|slot| {
        if let Some(st) = slot {
            st.dark = dark;
            st.dirty = true;
        }
    });
}

/// Routes GX 470 steering wheel media keys to YouTube Music when YTM is active.
/// Returns `true` if handled so LIVI core does not double-trigger CarPlay/AUX media.
pub fn handle_steering_key(key: SteeringKey) -> bool {
    if !YTM_ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    let handle = {
        let Ok(guard) = runtime_slot().lock() else {
            return false;
        };
        guard.clone()
    };
    let Some(handle) = handle else {
        return false;
    };
    let snap = handle.snapshot_ytm();
    if !snap.connected && !snap.now_playing.playing {
        return false;
    }
    let cmd = match key {
        SteeringKey::SeekUp => YtmCommand::Next,
        SteeringKey::SeekDown => YtmCommand::Prev,
        SteeringKey::Voice => YtmCommand::PlayPause,
        _ => return false,
    };
    handle.send_ytm_command(cmd);
    true
}

fn format_with_commas(n: i32) -> String {
    let neg = n < 0;
    let digits = n.abs().to_string();
    let mut out = String::with_capacity(digits.len() + 2);
    for (i, ch) in digits.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    let mut formatted: String = out.chars().rev().collect();
    if neg {
        formatted.insert(0, '-');
    }
    formatted
}

fn map_lane_icon(ind: &str) -> &str {
    match ind {
        "left" | "right" | "slight-left" | "slight-right" | "sharp-left" | "sharp-right"
        | "uturn" => ind,
        _ => "straight",
    }
}

fn sync_gps_to_slint(ui: &AppWindow, fix: &GpsFix) {
    let g = ui.global::<Gx470MapState>();
    g.set_gps_has_fix(fix.has_fix());
    g.set_speed_num(format!("{:.0}", fix.speed_mph()).into());
    g.set_heading_cardinal(fix.compass_cardinal().into());
    g.set_elevation_text(format!("{} ft", format_with_commas(fix.elevation_ft())).into());
    g.set_gps_sat_text(fix.satellites_used.to_string().into());
}

struct SyncRouteOutcome {
    closest_idx: usize,
    snapped: Option<(f64, f64, f64)>,
    next_turn_dist_m: Option<f64>,
    next_turn_is_maneuver: bool,
}

fn sync_route_to_slint(
    ui: &AppWindow,
    active_route: Option<&ActiveRoute>,
    route_index: Option<&RouteIndex>,
    queued_dest: &Option<QueuedDestination>,
    gps: &GpsFix,
    prev_closest_idx: usize,
    last_upcoming_step_idx: &mut Option<usize>,
    force_steps: bool,
) -> SyncRouteOutcome {
    let g = ui.global::<Gx470MapState>();
    let mut outcome = SyncRouteOutcome {
        closest_idx: 0,
        snapped: None,
        next_turn_dist_m: None,
        next_turn_is_maneuver: false,
    };

    match active_route {
        Some(route) => {
            let progress = if let Some(idx) = route_index {
                compute_route_progress_indexed(route, idx, gps, prev_closest_idx)
            } else {
                compute_route_progress(route, gps)
            };
            outcome.closest_idx = progress.closest_coord_idx;
            if !route.is_offline && progress.cross_track_m <= 28.0 {
                outcome.snapped = Some((
                    progress.snapped_lat,
                    progress.snapped_lon,
                    progress.snapped_bearing_deg,
                ));
            }
            outcome.next_turn_dist_m = Some(progress.next_turn_distance_m);
            outcome.next_turn_is_maneuver =
                progress.next_icon != "straight" && progress.next_icon != "arrive";

            let limit_mph = progress.speed_limit_mph.unwrap_or(0);
            g.set_speed_limit_mph(i32::try_from(limit_mph).unwrap_or(0));
            let over_speed = progress
                .speed_limit_mph
                .is_some_and(|lim| gps.speed_mph() > f64::from(lim) + 5.0);
            g.set_over_speed(over_speed);

            g.set_route_active(true);
            g.set_route_dest(route.destination_name.clone().into());
            g.set_route_maneuver(progress.next_maneuver.into());
            g.set_route_street(progress.next_street.into());
            g.set_route_turn_dist(
                ActiveRoute::format_distance_imperial(progress.next_turn_distance_m).into(),
            );
            g.set_route_icon(progress.next_icon.into());
            g.set_then_maneuver(progress.then_maneuver.into());
            g.set_then_icon(progress.then_icon.into());
            g.set_route_arrival(clock::arrival_text(progress.remaining_minutes).into());
            g.set_route_eta(
                if progress.remaining_minutes >= 60 {
                    format!(
                        "{} hr {} min",
                        progress.remaining_minutes / 60,
                        progress.remaining_minutes % 60
                    )
                } else {
                    format!("{} min", progress.remaining_minutes.max(1))
                }
                .into(),
            );
            g.set_route_distance(
                ActiveRoute::format_distance_imperial(progress.remaining_distance_m).into(),
            );
            let (tr_sev, tr_lbl) = route.traffic_badge();
            g.set_route_traffic_severity(tr_sev.into());
            g.set_route_traffic_label(tr_lbl.into());
            g.set_route_offline(route.is_offline);

            if force_steps || *last_upcoming_step_idx != Some(progress.upcoming_step_idx) {
                *last_upcoming_step_idx = Some(progress.upcoming_step_idx);
                let steps: Vec<MapStepItem> = route
                    .steps
                    .iter()
                    .skip(progress.upcoming_step_idx)
                    .map(|st| MapStepItem {
                        instruction: st.instruction.clone().into(),
                        street: st.street_name.clone().into(),
                        distance: st.distance_label().into(),
                        icon: st.icon_key.clone().into(),
                    })
                    .collect();
                g.set_route_steps(ModelRc::from(Rc::new(VecModel::from(steps))));

                g.set_route_exit_info(progress.exit_info.clone().into());
                let lanes: Vec<MapLaneItem> = progress
                    .lanes
                    .iter()
                    .take(7)
                    .map(|l| MapLaneItem {
                        icon: map_lane_icon(&l.indication).into(),
                        active: l.valid,
                    })
                    .collect();
                g.set_route_lanes(ModelRc::from(Rc::new(VecModel::from(lanes))));
                if force_steps {
                    let wps: Vec<MapWaypointItem> = route
                        .waypoints
                        .iter()
                        .enumerate()
                        .map(|(i, wp)| MapWaypointItem {
                            idx: i as i32,
                            name: wp.name.clone().into(),
                        })
                        .collect();
                    g.set_active_waypoints(ModelRc::from(Rc::new(VecModel::from(wps))));
                }
            }
        }
        None => {
            *last_upcoming_step_idx = None;
            g.set_route_active(false);
            g.set_route_dest("".into());
            g.set_route_maneuver("".into());
            g.set_route_street("".into());
            g.set_route_turn_dist("".into());
            g.set_route_icon("straight".into());
            g.set_then_maneuver("".into());
            g.set_then_icon("".into());
            g.set_route_arrival("".into());
            g.set_route_eta("".into());
            g.set_route_distance("".into());
            g.set_route_traffic_severity("".into());
            g.set_route_traffic_label("".into());
            g.set_route_offline(false);
            g.set_steps_open(false);
            g.set_route_exit_info("".into());
            g.set_speed_limit_mph(0);
            g.set_over_speed(false);
            g.set_rerouting(false);
            if force_steps {
                g.set_route_steps(ModelRc::from(Rc::new(VecModel::<MapStepItem>::default())));
                g.set_route_lanes(ModelRc::from(Rc::new(VecModel::<MapLaneItem>::default())));
                g.set_active_waypoints(ModelRc::from(Rc::new(
                    VecModel::<MapWaypointItem>::default(),
                )));
            }
        }
    }

    match queued_dest {
        Some(dest) => {
            g.set_has_queued_dest(true);
            g.set_queued_dest_name(dest.name.clone().into());
        }
        None => {
            g.set_has_queued_dest(false);
            g.set_queued_dest_name("".into());
        }
    }

    outcome
}

fn sync_search_results_to_slint(ui: &AppWindow, places: &[SearchPlace], store: &PlacesStore) {
    let items: Vec<MapSearchItem> = places
        .iter()
        .map(|p| MapSearchItem {
            id: p.id.clone().into(),
            name: p.name.clone().into(),
            subtitle: p.subtitle.clone().into(),
            distance: p.distance_label().into(),
            detour: p.detour_label().into(),
            lat: p.lat as f32,
            lon: p.lon as f32,
            is_favorite: store.is_favorite(p.lat, p.lon),
        })
        .collect();
    ui.global::<Gx470MapState>()
        .set_search_results(ModelRc::from(Rc::new(VecModel::from(items))));
}

fn sync_places_to_slint(ui: &AppWindow, store: &PlacesStore, gps: &GpsFix) {
    let g = ui.global::<Gx470MapState>();
    g.set_has_home(store.home.is_some());
    g.set_home_subtitle(
        store
            .home
            .as_ref()
            .map(|h| h.subtitle.as_str())
            .unwrap_or("")
            .into(),
    );
    g.set_has_work(store.work.is_some());
    g.set_work_subtitle(
        store
            .work
            .as_ref()
            .map(|w| w.subtitle.as_str())
            .unwrap_or("")
            .into(),
    );

    let to_item = |p: &gx470_runtime::places::SavedPlace| MapSavedPlaceItem {
        id: p.id.clone().into(),
        name: p.name.clone().into(),
        subtitle: p.subtitle.clone().into(),
        distance: ActiveRoute::format_distance_imperial(haversine_meters(
            gps.lat, gps.lon, p.lat, p.lon,
        ))
        .into(),
        lat: p.lat as f32,
        lon: p.lon as f32,
        is_favorite: store.is_favorite(p.lat, p.lon),
    };

    let favs: Vec<MapSavedPlaceItem> = store.favorites.iter().map(to_item).collect();
    let recs: Vec<MapSavedPlaceItem> = store.recents.iter().map(to_item).collect();
    g.set_saved_favorites(ModelRc::from(Rc::new(VecModel::from(favs))));
    g.set_saved_recents(ModelRc::from(Rc::new(VecModel::from(recs))));

    if g.get_has_dropped_pin() {
        let plat = f64::from(g.get_pin_lat());
        let plon = f64::from(g.get_pin_lon());
        g.set_pin_is_favorite(store.is_favorite(plat, plon));
    }
}

fn sync_dropped_pin_to_slint(ui: &AppWindow, pin: Option<&DroppedPin>, store: &PlacesStore) {
    let g = ui.global::<Gx470MapState>();
    match pin {
        Some(p) => {
            g.set_has_dropped_pin(true);
            g.set_pin_name(p.name.clone().into());
            g.set_pin_subtitle(p.subtitle.clone().into());
            g.set_pin_distance(ActiveRoute::format_distance_imperial(p.distance_m).into());
            g.set_pin_lat(p.lat as f32);
            g.set_pin_lon(p.lon as f32);
            g.set_pin_is_favorite(store.is_favorite(p.lat, p.lon));
            g.set_pin_resolving(p.resolving);
        }
        None => {
            g.set_has_dropped_pin(false);
            g.set_pin_name("".into());
            g.set_pin_subtitle("".into());
            g.set_pin_distance("".into());
            g.set_pin_is_favorite(false);
            g.set_pin_resolving(false);
        }
    }
}

fn sync_ytm_to_slint(ui: &AppWindow, snap: &YtmSnapshot) {
    let g = ui.global::<Gx470YtmState>();
    g.set_connected(snap.connected);
    g.set_title(snap.now_playing.title.clone().into());
    g.set_artist(snap.now_playing.artist.clone().into());
    g.set_album(snap.now_playing.album.clone().into());
    g.set_playlist(snap.now_playing.playlist.clone().into());
    g.set_playing(snap.now_playing.playing);

    let dur = snap.now_playing.duration_sec;
    let elapsed = snap.now_playing.elapsed_sec.min(dur.max(snap.now_playing.elapsed_sec));
    let progress = if dur > 0 {
        (elapsed as f32 / dur as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    g.set_progress(progress);
    g.set_elapsed_text(YtmSnapshot::format_clock(elapsed).into());
    let rem = dur.saturating_sub(elapsed);
    g.set_remaining_text(format!("-{}", YtmSnapshot::format_clock(rem)).into());
    g.set_active_queue_index(i32::try_from(snap.active_queue_index).unwrap_or(0));

    let playlists: Vec<YtmPlaylistItem> = snap
        .playlists
        .iter()
        .map(|p| YtmPlaylistItem {
            id: p.id.clone().into(),
            title: p.title.clone().into(),
            subtitle: p.subtitle.clone().into(),
        })
        .collect();
    g.set_playlists(ModelRc::from(Rc::new(VecModel::from(playlists))));

    let queue: Vec<YtmTrackItem> = snap
        .queue
        .iter()
        .map(|t| YtmTrackItem {
            id: t.id.clone().into(),
            title: t.title.clone().into(),
            artist: t.artist.clone().into(),
            duration: t.duration.clone().into(),
        })
        .collect();
    g.set_queue(ModelRc::from(Rc::new(VecModel::from(queue))));

    let search_results: Vec<YtmTrackItem> = snap
        .search_results
        .iter()
        .map(|t| YtmTrackItem {
            id: t.id.clone().into(),
            title: t.title.clone().into(),
            artist: t.artist.clone().into(),
            duration: t.duration.clone().into(),
        })
        .collect();
    g.set_search_results(ModelRc::from(Rc::new(VecModel::from(search_results))));
}

fn build_saved_markers(store: &PlacesStore) -> Vec<SavedMapMarker> {
    let mut out = Vec::with_capacity(2 + store.favorites.len());
    if let Some(ref h) = store.home {
        out.push(SavedMapMarker {
            kind: SavedMarkerKind::Home,
            lat: h.lat,
            lon: h.lon,
        });
    }
    if let Some(ref w) = store.work {
        out.push(SavedMapMarker {
            kind: SavedMarkerKind::Work,
            lat: w.lat,
            lon: w.lon,
        });
    }
    for fav in &store.favorites {
        out.push(SavedMapMarker {
            kind: SavedMarkerKind::Favorite,
            lat: fav.lat,
            lon: fav.lon,
        });
    }
    out
}

fn render_map_now(ui: &AppWindow, force: bool) {
    let show_map = ui.global::<Gx470State>().get_show_map();
    if !show_map && !force {
        return;
    }
    let scale_factor = ui.window().scale_factor();
    MAP_STATE.with_borrow_mut(|slot| {
        let Some(st) = slot else {
            return;
        };
        resize_pixmap_for_viewport(st, st.viewport.0, st.viewport.1, scale_factor);
        let now = Instant::now();
        let dt = now.duration_since(st.last_tick).as_secs_f64();
        st.last_tick = now;

        let pixmap_dims = (st.pixmap.width() as f32, st.pixmap.height() as f32);
        let moved = st.camera.tick(dt, &st.gps, pixmap_dims);
        if !moved && !st.dirty && !force {
            return;
        }
        st.dirty = false;
        st.last_render = now;

        let mut alt_refs: Vec<(&ActiveRoute, &RouteIndex)> = Vec::new();
        let (route_ref, index_ref, closest_idx) = if let Some(ref r) = st.active_route {
            (
                Some(r.as_ref()),
                st.route_index.as_deref(),
                st.closest_coord_idx,
            )
        } else if !st.preview_routes.is_empty() {
            let sel = st.preview_selected_idx.min(st.preview_routes.len() - 1);
            for (i, (r, idx)) in st.preview_routes.iter().enumerate() {
                if i != sel {
                    alt_refs.push((r.as_ref(), idx.as_ref()));
                }
            }
            (
                Some(st.preview_routes[sel].0.as_ref()),
                Some(st.preview_routes[sel].1.as_ref()),
                0,
            )
        } else {
            (None, None, 0)
        };

        let saved_markers = build_saved_markers(&st.places);
        let img = render_map_image(
            &mut st.pixmap,
            &st.camera,
            &st.tiles,
            &st.rt,
            st.layer,
            st.dark,
            route_ref,
            index_ref,
            &alt_refs,
            closest_idx,
            &saved_markers,
            st.dropped_pin,
        );

        let g = ui.global::<Gx470MapState>();
        g.set_map_frame(img);
        g.set_has_map_frame(true);
        g.set_follow_gps(matches!(
            st.camera.mode,
            CameraMode::Follow3D | CameraMode::FollowNorth2D
        ));
        g.set_is_3d(st.camera.target_tilt > 0.1);
        g.set_route_overview(st.camera.mode == CameraMode::RouteOverview);
    });
}

fn resize_pixmap_for_viewport(st: &mut MapRendererState, lw: f32, lh: f32, scale_factor: f32) {
    if lw < 20.0 || lh < 20.0 {
        return;
    }
    st.viewport = (lw, lh);
    let scale = scale_factor.clamp(1.0, 2.0);
    let target_w = (lw * scale).round().clamp(320.0, 1080.0) as u32;
    let target_h = ((f64::from(target_w) * f64::from(lh) / f64::from(lw)).round() as u32)
        .clamp(240, 1600);
    if st.pixmap.width() != target_w || st.pixmap.height() != target_h {
        if let Some(pm) = Pixmap::new(target_w, target_h) {
            st.pixmap = pm;
            st.dirty = true;
        }
    }
}

fn apply_runtime_event(ui: &AppWindow, ev: RuntimeUiEvent) {
    match ev {
        RuntimeUiEvent::GpsUpdated(fix) => {
            sync_gps_to_slint(ui, &fix);
            let route_info = MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    if !st.camera_snapped_gps && fix.has_fix() && st.camera.mode == CameraMode::Follow3D {
                        st.camera.snap_follow_3d(&fix);
                        st.camera_snapped_gps = true;
                    }
                    let pose_changed = (st.gps.lat - fix.lat).abs() > 1e-7
                        || (st.gps.lon - fix.lon).abs() > 1e-7
                        || st.gps.heading_deg != fix.heading_deg;
                    st.gps = fix.clone();
                    if pose_changed {
                        st.dirty = true;
                    }
                    return st.active_route.as_ref().map(|r| {
                        (
                            r.clone(),
                            st.route_index.clone(),
                            st.closest_coord_idx,
                            st.last_upcoming_step_idx,
                        )
                    });
                }
                None
            });
            if let Some((route, route_index, prev_closest, mut last_step)) = route_info {
                let queued = runtime_slot()
                    .lock()
                    .ok()
                    .and_then(|g| g.as_ref().and_then(|h| h.queued_destination()));
                let out = sync_route_to_slint(
                    ui,
                    Some(route.as_ref()),
                    route_index.as_deref(),
                    &queued,
                    &fix,
                    prev_closest,
                    &mut last_step,
                    false,
                );
                MAP_STATE.with_borrow_mut(|slot| {
                    if let Some(st) = slot {
                        st.closest_coord_idx = out.closest_idx;
                        st.last_upcoming_step_idx = last_step;
                        st.camera.set_nav_dynamics(
                            fix.speed_mph(),
                            out.next_turn_dist_m,
                            out.next_turn_is_maneuver,
                            out.snapped,
                        );
                    }
                });
            } else {
                MAP_STATE.with_borrow_mut(|slot| {
                    if let Some(st) = slot {
                        st.camera
                            .set_nav_dynamics(fix.speed_mph(), None, false, None);
                    }
                });
            }
        }
        RuntimeUiEvent::MapStateChanged {
            connected: _,
            has_pmtiles: _,
            layer,
            pitch: _,
            follow: _,
            zoom: _,
        } => {
            ui.global::<Gx470MapState>().set_layer(layer.as_str().into());
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.layer = layer;
                    st.dirty = true;
                }
            });
            render_map_now(ui, false);
        }
        RuntimeUiEvent::RouteUpdated {
            active_route,
            queued_dest,
            queue_len: _,
        } => {
            let route_arc = active_route.map(Arc::new);
            let index_arc = route_arc.as_ref().map(|r| Arc::new(RouteIndex::build(r)));
            let gps = MAP_STATE
                .with_borrow(|slot| slot.as_ref().map(|s| s.gps.clone()))
                .unwrap_or_default();
            let mut last_step = None;
            let out = sync_route_to_slint(
                ui,
                route_arc.as_deref(),
                index_arc.as_deref(),
                &queued_dest,
                &gps,
                0,
                &mut last_step,
                true,
            );
            if route_arc.is_some() {
                let g = ui.global::<Gx470MapState>();
                g.set_preview_open(false);
                g.set_route_arrived(false);
                g.set_arrived_dest("".into());
            }
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    if route_arc.is_some() {
                        st.preview_routes.clear();
                        st.preview_sig = None;
                    }
                    st.active_route = route_arc;
                    st.route_index = index_arc;
                    st.closest_coord_idx = out.closest_idx;
                    st.last_upcoming_step_idx = last_step;
                    st.camera.set_nav_dynamics(
                        gps.speed_mph(),
                        out.next_turn_dist_m,
                        out.next_turn_is_maneuver,
                        out.snapped,
                    );
                    st.dirty = true;
                }
            });
            render_map_now(ui, false);
        }
        RuntimeUiEvent::RoutePreviewUpdated {
            routes,
            selected_idx,
            waypoints,
            options,
        } => {
            let indexed: Vec<(Arc<ActiveRoute>, Arc<RouteIndex>)> = routes
                .into_iter()
                .map(|r| {
                    let r_arc = Arc::new(r);
                    let idx_arc = Arc::new(RouteIndex::build(&r_arc));
                    (r_arc, idx_arc)
                })
                .collect();

            let g = ui.global::<Gx470MapState>();
            g.set_avoid_tolls(options.avoid_tolls);
            g.set_avoid_highways(options.avoid_highways);
            let wp_items: Vec<MapWaypointItem> = waypoints
                .iter()
                .enumerate()
                .map(|(i, wp)| MapWaypointItem {
                    idx: i as i32,
                    name: wp.name.clone().into(),
                })
                .collect();
            g.set_preview_waypoints(ModelRc::from(Rc::new(VecModel::from(wp_items))));

            let new_sig = indexed.first().map(|(r, _)| {
                (
                    r.destination_name.clone(),
                    indexed.len(),
                    waypoints.len(),
                    r.distance_m.round() as u32,
                )
            });

            if indexed.is_empty() {
                g.set_preview_open(false);
                g.set_preview_dest("".into());
                g.set_preview_routes(ModelRc::from(Rc::new(
                    VecModel::<MapAltRouteItem>::default(),
                )));
            } else {
                let sel = selected_idx.min(indexed.len() - 1);
                g.set_preview_open(true);
                g.set_preview_dest(indexed[sel].0.destination_name.clone().into());
                let best_eta = indexed
                    .iter()
                    .map(|(r, _)| r.eta_minutes)
                    .min()
                    .unwrap_or(0);
                let items: Vec<MapAltRouteItem> = indexed
                    .iter()
                    .enumerate()
                    .map(|(i, (r, _))| {
                        let base_label = if r.is_offline {
                            "Offline direct path".to_string()
                        } else if !r.summary.is_empty() {
                            let raw = r.summary.trim();
                            let s = raw
                                .strip_prefix("Via ")
                                .or_else(|| raw.strip_prefix("via "))
                                .unwrap_or(raw);
                            format!("via {s}")
                        } else {
                            format!("Route {}", i + 1)
                        };
                        let label = if r.has_tolls && !base_label.contains("Toll") {
                            format!("{base_label} · Tolls")
                        } else {
                            base_label
                        };
                        let diff_min = r.eta_minutes.saturating_sub(best_eta);
                        let delta = if r.is_offline {
                            "Direct".to_string()
                        } else if i == 0 || diff_min == 0 {
                            if r.has_tolls && options.avoid_tolls {
                                "Toll".to_string()
                            } else {
                                "Best".to_string()
                            }
                        } else {
                            format!("+{diff_min} min")
                        };
                        let (tr_sev, tr_lbl) = r.traffic_badge();
                        MapAltRouteItem {
                            idx: i as i32,
                            label: label.into(),
                            eta: r.eta_label().into(),
                            distance: r.distance_label().into(),
                            delta: delta.into(),
                            traffic_label: tr_lbl.into(),
                            traffic_severity: tr_sev.into(),
                            selected: i == sel,
                            has_tolls: r.has_tolls,
                            has_highways: r.has_highways,
                            offline: r.is_offline,
                        }
                    })
                    .collect();
                g.set_preview_routes(ModelRc::from(Rc::new(VecModel::from(items))));
            }

            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    let should_fit = !indexed.is_empty()
                        && (new_sig != st.preview_sig
                            || st.camera.mode != CameraMode::RouteOverview);
                    if should_fit {
                        let boxes: Vec<(f64, f64, f64, f64)> = indexed
                            .iter()
                            .map(|(_, idx)| (idx.min_wx, idx.max_wx, idx.min_wy, idx.max_wy))
                            .collect();
                        let bw = st.pixmap.width() as f32;
                        let bh = st.pixmap.height() as f32;
                        st.camera.fit_routes_bounds(&boxes, bw, bh, 0.08, 0.52);
                    }
                    st.preview_routes = indexed;
                    st.preview_selected_idx = selected_idx;
                    st.preview_sig = new_sig;
                    st.dirty = true;
                }
            });
            render_map_now(ui, false);
        }
        RuntimeUiEvent::SearchResultsUpdated(places) => {
            let store = MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.last_search_places = places.clone();
                    st.places.clone()
                } else {
                    PlacesStore::seeded_default()
                }
            });
            sync_search_results_to_slint(ui, &places, &store);
        }
        RuntimeUiEvent::PlacesUpdated(store) => {
            let (gps, last_places) = MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.places = store.clone();
                    (st.gps.clone(), st.last_search_places.clone())
                } else {
                    (GpsFix::default(), Vec::new())
                }
            });
            sync_places_to_slint(ui, &store, &gps);
            if !last_places.is_empty() {
                sync_search_results_to_slint(ui, &last_places, &store);
            }
        }
        RuntimeUiEvent::DroppedPinUpdated(pin) => {
            let store = MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.dropped_pin = pin.as_ref().map(|p| (p.lat, p.lon));
                    st.dirty = true;
                    st.places.clone()
                } else {
                    PlacesStore::seeded_default()
                }
            });
            sync_dropped_pin_to_slint(ui, pin.as_ref(), &store);
            render_map_now(ui, false);
        }
        RuntimeUiEvent::SearchBusy(busy) => {
            ui.global::<Gx470MapState>().set_search_busy(busy);
        }
        RuntimeUiEvent::RouteCalculating(dest) => {
            let g = ui.global::<Gx470MapState>();
            g.set_route_calculating(dest.is_some());
            g.set_route_calculating_dest(dest.unwrap_or_default().into());
        }
        RuntimeUiEvent::Rerouting(on) => {
            ui.global::<Gx470MapState>().set_rerouting(on);
        }
        RuntimeUiEvent::RouteArrived {
            destination_name, ..
        } => {
            let g = ui.global::<Gx470MapState>();
            g.set_rerouting(false);
            g.set_route_arrived(true);
            g.set_arrived_dest(destination_name.into());
        }
        RuntimeUiEvent::WaypointReached {
            name,
            remaining_stops,
        } => {
            let msg = if remaining_stops == 0 {
                format!("Reached stop · {name}")
            } else {
                format!("Reached stop · {name} ({remaining_stops} left)")
            };
            ui.global::<Gx470MapState>().set_waypoint_toast(msg.into());
            let weak = ui.as_weak();
            Timer::single_shot(Duration::from_secs(4), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.global::<Gx470MapState>().set_waypoint_toast("".into());
                }
            });
        }
        RuntimeUiEvent::YtmUpdated(snap) => sync_ytm_to_slint(ui, &snap),
        RuntimeUiEvent::VoiceModeChanged(mode) => {
            ui.global::<Gx470MapState>()
                .set_voice_mode(mode.as_str().into());
        }
        RuntimeUiEvent::VoicePrompt { text, .. } => {
            let g = ui.global::<Gx470MapState>();
            g.set_voice_prompt(text.into());
            let seq = VOICE_PROMPT_SEQ.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            let weak = ui.as_weak();
            Timer::single_shot(Duration::from_millis(4500), move || {
                if VOICE_PROMPT_SEQ.load(Ordering::Relaxed) == seq
                    && let Some(ui) = weak.upgrade()
                {
                    ui.global::<Gx470MapState>().set_voice_prompt("".into());
                }
            });
        }
        RuntimeUiEvent::VoiceListeningChanged { listening, status } => {
            let g = ui.global::<Gx470MapState>();
            g.set_voice_listening(listening);
            g.set_voice_status(status.into());
        }
    }
}

pub fn wire(ui: &AppWindow, rt: &tokio::runtime::Handle, preview: bool) -> RuntimeHandle {
    let mut cfg = BridgeConfig::default();
    if let Ok(addr) = std::env::var("GX470_HTTP_ADDR")
        && !addr.is_empty()
    {
        cfg.http_addr = addr;
    }
    if let Ok(addr) = std::env::var("GX470_WS_ADDR")
        && !addr.is_empty()
    {
        cfg.ws_addr = addr;
    }
    if let Ok(dir) = std::env::var("GX470_PMTILES_DIR")
        && !dir.is_empty()
    {
        cfg.pmtiles_dir = PathBuf::from(dir);
    }
    if let Ok(path) = std::env::var("GX470_PLACES_PATH")
        && !path.is_empty()
    {
        cfg.places_path = PathBuf::from(path);
    }
    if let Ok(addr) = std::env::var("GX470_GPSD_ADDR")
        && !addr.is_empty()
    {
        cfg.gpsd_addr = addr;
    }
    cfg.mock_gps = preview || std::env::var("GX470_GPS_MOCK").is_ok_and(|v| v == "1");
    cfg.livi_telemetry_addr = if preview {
        None
    } else {
        match std::env::var("GX470_LIVI_TELEMETRY_ADDR") {
            Ok(v) if v.is_empty() => None,
            Ok(v) => Some(v),
            Err(_) => Some("127.0.0.1:4000".to_string()),
        }
    };

    let handle = gx470_runtime::bridge::start(rt, cfg);
    if let Ok(mut guard) = runtime_slot().lock() {
        *guard = Some(handle.clone());
    }

    let init_gps = handle.current_gps();
    let tiles = handle.tile_cache();
    let init_scale = ui.window().scale_factor().clamp(1.0, 2.0);
    let init_w = (540.0 * init_scale).round().clamp(320.0, 1080.0) as u32;
    let init_h = (740.0 * init_scale).round().clamp(240.0, 1600.0) as u32;
    let initial_pixmap = Pixmap::new(init_w, init_h).expect("initial map pixmap");
    let initial_dark = ui.global::<GxTheme>().get_dark();
    let mut initial_cam = MapCamera::default();
    let camera_snapped_gps = if init_gps.has_fix() {
        initial_cam.snap_follow_3d(&init_gps);
        true
    } else {
        initial_cam.set_follow_3d(true, &init_gps);
        false
    };

    let init_route = handle.active_route().map(Arc::new);
    let init_route_index = init_route.as_ref().map(|r| Arc::new(RouteIndex::build(r)));
    let mut init_last_step = None;
    let init_outcome = sync_route_to_slint(
        ui,
        init_route.as_deref(),
        init_route_index.as_deref(),
        &handle.queued_destination(),
        &init_gps,
        0,
        &mut init_last_step,
        true,
    );
    initial_cam.set_nav_dynamics(
        init_gps.speed_mph(),
        init_outcome.next_turn_dist_m,
        init_outcome.next_turn_is_maneuver,
        init_outcome.snapped,
    );

    let init_places = handle.places_snapshot();
    sync_places_to_slint(ui, &init_places, &init_gps);

    MAP_STATE.with_borrow_mut(|slot| {
        *slot = Some(MapRendererState {
            camera: initial_cam,
            pixmap: initial_pixmap,
            tiles: tiles.clone(),
            rt: rt.clone(),
            layer: MapLayer::Vector,
            dark: initial_dark,
            gps: init_gps.clone(),
            active_route: init_route,
            route_index: init_route_index,
            preview_routes: Vec::new(),
            preview_selected_idx: 0,
            preview_sig: None,
            dropped_pin: None,
            places: init_places,
            last_search_places: Vec::new(),
            closest_coord_idx: init_outcome.closest_idx,
            last_upcoming_step_idx: init_last_step,
            dirty: true,
            viewport: (540.0, 740.0),
            last_tick: Instant::now(),
            last_render: Instant::now(),
            drag_prev: None,
            press_origin: None,
            press_moved: false,
            press_seq: 0,
            camera_snapped_gps,
        });
    });

    let map_st = ui.global::<Gx470MapState>();
    map_st.set_layer("vector".into());
    map_st.set_is_3d(true);
    map_st.set_follow_gps(true);

    sync_gps_to_slint(ui, &init_gps);
    sync_ytm_to_slint(ui, &handle.snapshot_ytm());

    // Subscribe to tile completion notifications (coalesced into 16ms frame loop)
    {
        let mut tile_rx = tiles.subscribe();
        let weak = ui.as_weak();
        let pending = Arc::new(AtomicBool::new(false));
        rt.spawn(async move {
            loop {
                match tile_rx.recv().await {
                    Ok(_) => {
                        if !pending.swap(true, Ordering::AcqRel) {
                            let p = pending.clone();
                            let w = weak.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                p.store(false, Ordering::Release);
                                if w.upgrade().is_some() {
                                    MAP_STATE.with_borrow_mut(|slot| {
                                        if let Some(st) = slot {
                                            st.dirty = true;
                                        }
                                    });
                                }
                            });
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    // Subscribe to runtime events (GPS, Route, Search, YTM)
    {
        let mut rx = handle.subscribe();
        let weak = ui.as_weak();
        rt.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        let w = weak.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ui) = w.upgrade() {
                                apply_runtime_event(&ui, ev);
                            }
                        });
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    // 60fps Map animation/spring loop (idles cheaply when show-map is false)
    {
        let timer = Timer::default();
        let weak = ui.as_weak();
        timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
        MAP_TIMER.with_borrow_mut(|t| *t = Some(timer));
    }

    // Pan & Zoom gestures
    {
        let weak = ui.as_weak();
        map_st.on_viewport_resized(move |lw, lh| {
            let sf = weak
                .upgrade()
                .map(|ui| ui.window().scale_factor())
                .unwrap_or(1.0);
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    resize_pixmap_for_viewport(st, lw, lh, sf);
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let h = handle.clone();
        map_st.on_pan_start(move |lx, ly| {
            let seq = MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.camera.dragging = true;
                    st.camera.vel_x = 0.0;
                    st.camera.vel_y = 0.0;
                    st.drag_prev = Some((lx, ly, Instant::now()));
                    st.press_origin = Some((lx, ly));
                    st.press_moved = false;
                    st.press_seq = st.press_seq.wrapping_add(1);
                    Some(st.press_seq)
                } else {
                    None
                }
            });
            if let Some(seq) = seq {
                let h_timer = h.clone();
                Timer::single_shot(Duration::from_millis(520), move || {
                    let drop_coords = MAP_STATE.with_borrow_mut(|slot| {
                        let st = slot.as_mut()?;
                        if st.press_seq != seq || st.press_origin.is_none() || st.press_moved {
                            return None;
                        }
                        st.press_origin = None;
                        st.camera.dragging = false;
                        st.drag_prev = None;
                        let bw = st.pixmap.width() as f32;
                        let bh = st.pixmap.height() as f32;
                        let sx = lx * bw / st.viewport.0.max(1.0);
                        let sy = ly * bh / st.viewport.1.max(1.0);
                        let (wx, wy) = st.camera.screen_to_world(sx, sy, bw, bh);
                        Some(world_to_lat_lon(wx, wy))
                    });
                    if let Some((lat, lon)) = drop_coords {
                        h_timer.drop_pin(lat, lon);
                    }
                });
            }
        });
    }
    {
        let weak = ui.as_weak();
        map_st.on_pan_move(move |lx, ly| {
            let mut should_render_now = false;
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    if let Some((ox, oy)) = st.press_origin
                        && (lx - ox).hypot(ly - oy) > 10.0
                    {
                        st.press_moved = true;
                    }
                    let now = Instant::now();
                    if let Some((px, py, pt)) = st.drag_prev {
                        let scale_x = st.pixmap.width() as f32 / st.viewport.0.max(1.0);
                        let scale_y = st.pixmap.height() as f32 / st.viewport.1.max(1.0);
                        let bw = st.pixmap.width() as f32;
                        let bh = st.pixmap.height() as f32;
                        st.camera.pan_from_to(
                            px * scale_x,
                            py * scale_y,
                            lx * scale_x,
                            ly * scale_y,
                            bw,
                            bh,
                        );

                        let dx = (lx - px) * scale_x;
                        let dy = (ly - py) * scale_y;
                        let dt = now.duration_since(pt).as_secs_f64().max(0.004);
                        let inst_vx = f64::from(dx) / dt;
                        let inst_vy = f64::from(dy) / dt;
                        st.camera.vel_x = st.camera.vel_x * 0.45 + inst_vx * 0.55;
                        st.camera.vel_y = st.camera.vel_y * 0.45 + inst_vy * 0.55;
                        st.dirty = true;
                        should_render_now = st.last_render.elapsed() >= Duration::from_millis(14);
                    }
                    st.drag_prev = Some((lx, ly, now));
                }
            });
            if should_render_now && let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let h = handle.clone();
        let weak = ui.as_weak();
        map_st.on_pan_end(move |lx, ly| {
            enum TapAction {
                SavedPlace(SavedPlace),
                AltRoute(usize),
            }
            let tap_action = MAP_STATE.with_borrow_mut(|slot| {
                let st = slot.as_mut()?;
                let clean_tap = !st.press_moved && st.press_origin.is_some();
                let action = if clean_tap {
                    let bw = st.pixmap.width() as f32;
                    let bh = st.pixmap.height() as f32;
                    let tap_sx = lx * bw / st.viewport.0.max(1.0);
                    let tap_sy = ly * bh / st.viewport.1.max(1.0);
                    let hit_r = 28.0 * (bw / 540.0).clamp(0.75, 2.5);

                    let mut best_place: Option<(f32, SavedPlace)> = None;
                    for p in [st.places.home.as_ref(), st.places.work.as_ref()]
                        .into_iter()
                        .flatten()
                        .chain(st.places.favorites.iter())
                    {
                        let (wx, wy) = lat_lon_to_world(p.lat, p.lon);
                        if let Some((sx, sy)) = st.camera.world_to_screen(wx, wy, bw, bh) {
                            let d = (sx - tap_sx).hypot(sy - tap_sy);
                            if d <= hit_r
                                && best_place
                                    .as_ref()
                                    .is_none_or(|(best_d, _)| d < *best_d)
                            {
                                best_place = Some((d, p.clone()));
                            }
                        }
                    }

                    if let Some((_, place)) = best_place {
                        Some(TapAction::SavedPlace(place))
                    } else if !st.preview_routes.is_empty() {
                        let mut best_alt: Option<(f32, usize)> = None;
                        for (idx, (_, r_idx)) in st.preview_routes.iter().enumerate() {
                            if idx == st.preview_selected_idx || r_idx.world_coords.is_empty() {
                                continue;
                            }
                            let stride = (r_idx.world_coords.len() / 64).max(1);
                            for &(wx, wy) in r_idx.world_coords.iter().step_by(stride) {
                                if let Some((sx, sy)) = st.camera.world_to_screen(wx, wy, bw, bh) {
                                    let d = (sx - tap_sx).hypot(sy - tap_sy);
                                    if d <= hit_r
                                        && best_alt
                                            .as_ref()
                                            .is_none_or(|(best_d, _)| d < *best_d)
                                    {
                                        best_alt = Some((d, idx));
                                    }
                                }
                            }
                        }
                        best_alt.map(|(_, idx)| TapAction::AltRoute(idx))
                    } else {
                        None
                    }
                } else {
                    None
                };

                st.press_origin = None;
                st.press_moved = false;
                st.press_seq = st.press_seq.wrapping_add(1);
                st.camera.dragging = false;
                if let Some((_, _, pt)) = st.drag_prev
                    && pt.elapsed() > Duration::from_millis(80)
                {
                    st.camera.vel_x = 0.0;
                    st.camera.vel_y = 0.0;
                }
                st.drag_prev = None;
                st.dirty = true;
                action
            });
            match tap_action {
                Some(TapAction::SavedPlace(place)) => h.select_saved_pin(place),
                Some(TapAction::AltRoute(idx)) => h.select_preview_route(idx),
                None => {}
            }
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let weak = ui.as_weak();
        map_st.on_double_tap_zoom(move || {
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.camera.zoom_by(1.0);
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let weak = ui.as_weak();
        map_st.on_wheel_zoom(move |delta_y| {
            let mut should_render_now = false;
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.camera.zoom_by((f64::from(delta_y) * 0.004).clamp(-0.6, 0.6));
                    st.dirty = true;
                    should_render_now = st.last_render.elapsed() >= Duration::from_millis(14);
                }
            });
            if should_render_now && let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }

    // Layer, 3D/2D, Zoom, Recenter, Overview callbacks
    {
        let h = handle.clone();
        map_st.on_set_layer(move |layer| {
            h.set_layer(MapLayer::from_str_lossy(layer.as_str()));
        });
    }
    {
        let weak = ui.as_weak();
        map_st.on_toggle_3d(move || {
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    let next_3d = st.camera.target_tilt < 0.1;
                    st.camera.set_follow_3d(next_3d, &st.gps);
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let weak = ui.as_weak();
        map_st.on_zoom_in(move || {
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.camera.zoom_by(1.0);
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let weak = ui.as_weak();
        map_st.on_zoom_out(move || {
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.camera.zoom_by(-1.0);
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let weak = ui.as_weak();
        map_st.on_recenter(move || {
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.camera.recenter(&st.gps);
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let weak = ui.as_weak();
        map_st.on_toggle_overview(move || {
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    if st.camera.mode == CameraMode::RouteOverview {
                        st.camera.set_follow_3d(true, &st.gps);
                    } else if let Some(ref idx) = st.route_index {
                        let bw = st.pixmap.width() as f32;
                        let bh = st.pixmap.height() as f32;
                        st.camera
                            .fit_route_bounds(idx.min_wx, idx.max_wx, idx.min_wy, idx.max_wy, bw, bh);
                    } else if let Some(ref route) = st.active_route {
                        let bw = st.pixmap.width() as f32;
                        let bh = st.pixmap.height() as f32;
                        st.camera.fit_route(route, bw, bh);
                    }
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }

    // Search & Route callbacks
    {
        let h = handle.clone();
        map_st.on_search_submit(move |q| {
            h.search_places(q.to_string());
        });
    }
    {
        let h = handle.clone();
        map_st.on_search_autocomplete(move |q| {
            let trimmed = q.trim();
            if trimmed.chars().count() < 2 {
                h.clear_search();
            } else {
                h.search_places_debounced(trimmed.to_string(), 200);
            }
        });
    }
    {
        let h = handle.clone();
        map_st.on_clear_search(move || {
            h.clear_search();
        });
    }
    {
        let weak = ui.as_weak();
        map_st.on_type_char(move |ch| {
            if let Some(ui) = weak.upgrade() {
                let win = ui.window();
                win.dispatch_event(WindowEvent::KeyPressed { text: ch.clone() });
                win.dispatch_event(WindowEvent::KeyReleased { text: ch });
            }
        });
    }
    {
        let h = handle.clone();
        let weak = ui.as_weak();
        map_st.on_voice_search(move || {
            let mut turn_on = true;
            if let Some(ui) = weak.upgrade() {
                let g = ui.global::<Gx470MapState>();
                turn_on = !g.get_voice_listening();
                if turn_on && g.get_search_open() {
                    g.set_keyboard_open(false);
                }
            }
            if turn_on {
                h.start_voice_listening();
            } else {
                h.cancel_voice_listening();
            }
        });
    }
    {
        let h = handle.clone();
        map_st.on_cancel_voice(move || {
            h.cancel_voice_listening();
        });
    }
    {
        let h = handle.clone();
        map_st.on_cycle_voice_mode(move || {
            h.cycle_voice_mode();
        });
    }
    {
        let h = handle.clone();
        map_st.on_submit_voice_command(move |cmd| {
            h.execute_voice_transcript(cmd.to_string());
        });
    }
    {
        let h = handle.clone();
        map_st.on_search_along_route(move |q| {
            let trimmed = q.trim();
            if trimmed.chars().count() < 2 {
                h.clear_search();
            } else {
                h.search_places_along_route_debounced(trimmed.to_string(), 200);
            }
        });
    }
    {
        let h = handle.clone();
        let weak = ui.as_weak();
        map_st.on_select_place(move |name, lat, lon| {
            h.navigate_to(name.to_string(), f64::from(lat), f64::from(lon));
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.camera.set_follow_3d(true, &st.gps);
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let h = handle.clone();
        let weak = ui.as_weak();
        map_st.on_preview_place(move |name, lat, lon| {
            h.preview_route(name.to_string(), f64::from(lat), f64::from(lon));
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let h = handle.clone();
        map_st.on_select_alt_route(move |idx| {
            if let Ok(i) = usize::try_from(idx) {
                h.select_preview_route(i);
            }
        });
    }
    {
        let h = handle.clone();
        let weak = ui.as_weak();
        map_st.on_start_preview(move || {
            h.start_preview_route();
            if let Some(ui) = weak.upgrade() {
                let g = ui.global::<Gx470MapState>();
                g.set_route_arrived(false);
                g.set_arrived_dest("".into());
                g.set_rerouting(false);
                g.set_waypoint_toast("".into());
            }
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.preview_routes.clear();
                    st.preview_sig = None;
                    st.camera.set_follow_3d(true, &st.gps);
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let h = handle.clone();
        let weak = ui.as_weak();
        map_st.on_cancel_preview(move || {
            h.cancel_preview_route();
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.preview_routes.clear();
                    st.preview_sig = None;
                    st.camera.set_follow_3d(true, &st.gps);
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let h = handle.clone();
        let weak = ui.as_weak();
        map_st.on_toggle_avoid_tolls(move || {
            if let Some(ui) = weak.upgrade() {
                let g = ui.global::<Gx470MapState>();
                let next = !g.get_avoid_tolls();
                g.set_avoid_tolls(next);
                h.set_route_options(RouteOptions {
                    avoid_tolls: next,
                    avoid_highways: g.get_avoid_highways(),
                });
            }
        });
    }
    {
        let h = handle.clone();
        let weak = ui.as_weak();
        map_st.on_toggle_avoid_highways(move || {
            if let Some(ui) = weak.upgrade() {
                let g = ui.global::<Gx470MapState>();
                let next = !g.get_avoid_highways();
                g.set_avoid_highways(next);
                h.set_route_options(RouteOptions {
                    avoid_tolls: g.get_avoid_tolls(),
                    avoid_highways: next,
                });
            }
        });
    }
    {
        let h = handle.clone();
        map_st.on_add_stop(move |name, lat, lon| {
            h.add_waypoint(RouteWaypoint {
                name: name.to_string(),
                lat: f64::from(lat),
                lon: f64::from(lon),
            });
        });
    }
    {
        let h = handle.clone();
        map_st.on_remove_stop(move |idx| {
            if let Ok(i) = usize::try_from(idx) {
                h.remove_waypoint(i);
            }
        });
    }
    {
        let h = handle.clone();
        let weak = ui.as_weak();
        map_st.on_quick_route(move |preset| {
            match preset.as_str() {
                "trailhead" => {
                    h.preview_route("Flagstaff Mtn Trailhead".to_string(), 39.9968, -105.3075)
                }
                "home" => {
                    if !h.navigate_home() {
                        h.preview_route("Home Garage".to_string(), 40.0255, -105.2520);
                    }
                }
                other => h.preview_route(other.to_string(), 40.0044, -105.2927),
            }
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let h = handle.clone();
        map_st.on_start_queued_route(move || h.start_queued_route());
    }
    {
        let h = handle.clone();
        map_st.on_dismiss_queued_route(move || h.dismiss_queued_route());
    }
    {
        let h = handle.clone();
        let weak = ui.as_weak();
        map_st.on_clear_route(move || {
            h.clear_route();
            if let Some(ui) = weak.upgrade() {
                let g = ui.global::<Gx470MapState>();
                g.set_route_arrived(false);
                g.set_arrived_dest("".into());
                g.set_rerouting(false);
                g.set_waypoint_toast("".into());
            }
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.camera.set_follow_3d(true, &st.gps);
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }
    {
        let h = handle.clone();
        let weak = ui.as_weak();
        map_st.on_dismiss_arrived(move || {
            h.clear_route();
            if let Some(ui) = weak.upgrade() {
                let g = ui.global::<Gx470MapState>();
                g.set_route_arrived(false);
                g.set_arrived_dest("".into());
                g.set_rerouting(false);
                g.set_waypoint_toast("".into());
            }
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.camera.set_follow_3d(true, &st.gps);
                    st.dirty = true;
                }
            });
            if let Some(ui) = weak.upgrade() {
                render_map_now(&ui, false);
            }
        });
    }

    {
        let h = handle.clone();
        map_st.on_toggle_favorite(move |name, subtitle, lat, lon| {
            h.toggle_favorite(
                name.to_string(),
                subtitle.to_string(),
                f64::from(lat),
                f64::from(lon),
            );
        });
    }
    {
        let h = handle.clone();
        map_st.on_set_home_place(move |name, subtitle, lat, lon| {
            h.set_home_place(
                name.to_string(),
                subtitle.to_string(),
                f64::from(lat),
                f64::from(lon),
            );
        });
    }
    {
        let h = handle.clone();
        map_st.on_set_work_place(move |name, subtitle, lat, lon| {
            h.set_work_place(
                name.to_string(),
                subtitle.to_string(),
                f64::from(lat),
                f64::from(lon),
            );
        });
    }
    {
        let h = handle.clone();
        map_st.on_remove_favorite(move |id| h.remove_favorite(id.to_string()));
    }
    {
        let h = handle.clone();
        map_st.on_remove_recent(move |id| h.remove_recent(id.to_string()));
    }
    {
        let h = handle.clone();
        map_st.on_clear_pin(move || h.clear_dropped_pin());
    }
    {
        let h = handle.clone();
        map_st.on_navigate_home(move || {
            h.navigate_home();
        });
    }
    {
        let h = handle.clone();
        map_st.on_navigate_work(move || {
            h.navigate_work();
        });
    }

    // Optional deterministic demo mode for snapshot inspection
    match std::env::var("GX470_UI_MAP_DEMO").ok().as_deref() {
        Some("route") => {
            handle.navigate_to("Chautauqua Park".to_string(), 40.0044, -105.2927);
        }
        Some("preview") | Some("cp5-preview") => {
            handle.preview_route("Denver".to_string(), 39.7392, -104.9903);
        }
        Some("lanes") => {
            handle.navigate_to("Denver".to_string(), 39.7392, -104.9903);
        }
        Some("lanes-left") => {
            map_st.set_nav_card_dock_right(false);
            handle.navigate_to("Denver".to_string(), 39.7392, -104.9903);
        }
        Some("arrived") => {
            handle.navigate_to("Chautauqua Park".to_string(), 40.0044, -105.2927);
            let weak = ui.as_weak();
            Timer::single_shot(Duration::from_millis(1500), move || {
                if let Some(ui) = weak.upgrade() {
                    let g = ui.global::<Gx470MapState>();
                    g.set_route_active(true);
                    g.set_route_arrived(true);
                    g.set_arrived_dest("Chautauqua Park".into());
                }
            });
        }
        Some("pin") => {
            handle.drop_pin(40.0162, -105.2760);
        }
        Some("saved") => {
            map_st.set_search_mode("".into());
            map_st.set_keyboard_open(false);
            map_st.set_search_open(true);
        }
        Some("voice") => {
            handle.start_voice_listening();
        }
        Some("voice-nav") => {
            handle.navigate_to("Denver".to_string(), 39.7392, -104.9903);
            let weak = ui.as_weak();
            Timer::single_shot(Duration::from_millis(1650), move || {
                MAP_STATE.with_borrow_mut(|slot| {
                    if let Some(st) = slot
                        && let Some(route_arc) = st.active_route.as_ref()
                        && route_arc.segment_congestion.is_empty()
                    {
                        let mut updated = (**route_arc).clone();
                        let seg_count = updated.coordinates.len().saturating_sub(1);
                        if seg_count > 0 {
                            let mut cong = vec![0u8; seg_count];
                            for (i, c) in cong.iter_mut().enumerate() {
                                let p = (i * 100) / seg_count;
                                *c = if (20..38).contains(&p) {
                                    1
                                } else if (38..58).contains(&p) {
                                    2
                                } else if (58..72).contains(&p) {
                                    3
                                } else {
                                    0
                                };
                            }
                            updated.segment_congestion = cong;
                            st.active_route = Some(Arc::new(updated));
                            st.dirty = true;
                        }
                    }
                });
                if let Some(ui) = weak.upgrade() {
                    let g = ui.global::<Gx470MapState>();
                    g.set_voice_prompt("In 500 feet, turn right onto Arapahoe Ave".into());
                    render_map_now(&ui, true);
                }
            });
        }
        Some("sat") => {
            handle.set_layer(MapLayer::Satellite);
            map_st.set_layer("satellite".into());
            MAP_STATE.with_borrow_mut(|slot| {
                if let Some(st) = slot {
                    st.layer = MapLayer::Satellite;
                    st.dirty = true;
                }
            });
        }
        Some("search") => {
            map_st.set_search_open(true);
            map_st.set_search_query("Boulder".into());
            map_st.set_keyboard_open(true);
            ui.global::<Keyboard>().invoke_open(KeyboardMode::Text);
            handle.search_places("Boulder".to_string());
        }
        _ => {}
    }

    // Initial render
    render_map_now(ui, std::env::var("LIVI_UI_PAGE").as_deref() == Ok("map"));

    // YouTube Music callbacks
    let ytm_st = ui.global::<Gx470YtmState>();
    {
        let h = handle.clone();
        ytm_st.on_play_pause(move || {
            set_ytm_active(true);
            h.send_ytm_command(YtmCommand::PlayPause);
        });
    }
    {
        let h = handle.clone();
        ytm_st.on_prev(move || {
            set_ytm_active(true);
            h.send_ytm_command(YtmCommand::Prev);
        });
    }
    {
        let h = handle.clone();
        ytm_st.on_next(move || {
            set_ytm_active(true);
            h.send_ytm_command(YtmCommand::Next);
        });
    }
    {
        let h = handle.clone();
        ytm_st.on_seek(move |fraction| {
            set_ytm_active(true);
            h.send_ytm_command(YtmCommand::Seek { fraction });
        });
    }
    {
        let h = handle.clone();
        ytm_st.on_play_playlist(move |id| {
            set_ytm_active(true);
            h.send_ytm_command(YtmCommand::PlayPlaylist { id: id.to_string() });
        });
    }
    {
        let h = handle.clone();
        ytm_st.on_play_queue(move |idx| {
            set_ytm_active(true);
            if let Ok(index) = usize::try_from(idx) {
                h.send_ytm_command(YtmCommand::PlayQueueIndex { index });
            }
        });
    }
    {
        let h = handle.clone();
        ytm_st.on_search(move |query| {
            set_ytm_active(true);
            h.send_ytm_command(YtmCommand::Search {
                query: query.to_string(),
            });
        });
    }
    {
        let h = handle.clone();
        ytm_st.on_play_search(move |id| {
            set_ytm_active(true);
            h.send_ytm_command(YtmCommand::PlayTrack { id: id.to_string() });
        });
    }
    {
        let weak = ui.as_weak();
        ytm_st.on_switch_to_bt(move || {
            set_ytm_active(false);
            if let Some(ui) = weak.upgrade() {
                ui.global::<Gx470YtmState>().set_active(false);
                crate::choose(&ui, Page::Media);
            }
        });
    }
    {
        let weak = ui.as_weak();
        ytm_st.on_set_active(move |on| {
            set_ytm_active(on);
            if let Some(ui) = weak.upgrade() {
                ui.global::<Gx470YtmState>().set_active(on);
            }
        });
    }

    // Live interactive browser preview mirror (`/preview` on :18470)
    if preview || std::env::var("GX470_UI_WEB_PREVIEW").is_ok_and(|v| v == "1") {
        let preview_timer = Timer::default();
        let weak = ui.as_weak();
        let h_stream = handle.clone();
        let rt_stream = rt.clone();
        let encoding = Arc::new(AtomicBool::new(false));
        preview_timer.start(TimerMode::Repeated, Duration::from_millis(33), move || {
            if !h_stream.preview_has_active_viewer() || encoding.load(Ordering::Acquire) {
                return;
            }
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let Ok(buf) = ui.window().take_snapshot() else {
                return;
            };
            let w = buf.width();
            let h = buf.height();
            if w == 0 || h == 0 {
                return;
            }
            let raw = buf.as_bytes().to_vec();
            encoding.store(true, Ordering::Release);
            let enc_flag = encoding.clone();
            let h_pub = h_stream.clone();
            rt_stream.spawn_blocking(move || {
                let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
                for px in raw.chunks_exact(4) {
                    rgb.push(px[0]);
                    rgb.push(px[1]);
                    rgb.push(px[2]);
                }
                let mut jpeg = Vec::with_capacity((w as usize) * (h as usize) / 2);
                if JpegEncoder::new_with_quality(&mut jpeg, 85)
                    .write_image(&rgb, w, h, ExtendedColorType::Rgb8)
                    .is_ok()
                {
                    h_pub.publish_preview_jpeg(jpeg);
                }
                enc_flag.store(false, Ordering::Release);
            });
        });
        PREVIEW_TIMER.with_borrow_mut(|t| *t = Some(preview_timer));

        let mut input_rx = handle.subscribe_preview_input();
        let weak = ui.as_weak();
        rt.spawn(async move {
            loop {
                match input_rx.recv().await {
                    Ok(ev) => {
                        let w = weak.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ui) = w.upgrade() {
                                dispatch_preview_input(&ui, ev);
                            }
                        });
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    handle
}
