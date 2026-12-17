// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gx470_runtime::gpsd::GpsFix;
use gx470_runtime::map_state::{ActiveRoute, MapLayer, haversine_meters};
use gx470_runtime::routing::RouteIndex;
use gx470_runtime::tiles::{DecodedTile, TileCache, TileKey, TileStyle, lat_lon_to_world};
use rayon::prelude::*;
use slint::{Image, SharedPixelBuffer};
use tiny_skia::{
    Color, GradientStop, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Point, RadialGradient,
    SpreadMode, Stroke, Transform,
};

pub const DEFAULT_FOLLOW_ZOOM: f64 = 15.5;
pub const MIN_ZOOM: f64 = 3.5;
pub const MAX_ZOOM: f64 = 18.0;
pub const TILT_3D: f32 = 0.62;
const ANCHOR_Y_3D: f32 = 0.56;
const ANCHOR_Y_2D: f32 = 0.50;
const HORIZON_D_CLIP: f64 = 0.14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedMarkerKind {
    Home,
    Work,
    Favorite,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SavedMapMarker {
    pub kind: SavedMarkerKind,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraMode {
    Follow3D,
    FollowNorth2D,
    FreePan,
    RouteOverview,
}

#[derive(Debug, Clone)]
pub struct MapCamera {
    pub center_wx: f64,
    pub center_wy: f64,
    pub zoom: f64,
    pub bearing_deg: f64,
    pub tilt: f32,
    pub anchor_y_frac: f32,

    pub target_wx: f64,
    pub target_wy: f64,
    pub target_zoom: f64,
    pub target_bearing_deg: f64,
    pub target_tilt: f32,
    pub target_anchor_y_frac: f32,

    pub vel_x: f64,
    pub vel_y: f64,
    pub mode: CameraMode,
    pub dragging: bool,

    pub vehicle_wx: f64,
    pub vehicle_wy: f64,
    pub vehicle_heading_deg: f64,

    pub auto_zoom_target: f64,
    pub manual_zoom_until: Option<Instant>,
    pub snapped_wx: Option<f64>,
    pub snapped_wy: Option<f64>,
    pub snapped_heading_deg: Option<f64>,
}

impl Default for MapCamera {
    fn default() -> Self {
        let (wx, wy) = lat_lon_to_world(40.015_975, -105.278_528);
        Self {
            center_wx: wx,
            center_wy: wy,
            zoom: DEFAULT_FOLLOW_ZOOM,
            bearing_deg: 74.3,
            tilt: TILT_3D,
            anchor_y_frac: ANCHOR_Y_3D,
            target_wx: wx,
            target_wy: wy,
            target_zoom: DEFAULT_FOLLOW_ZOOM,
            target_bearing_deg: 74.3,
            target_tilt: TILT_3D,
            target_anchor_y_frac: ANCHOR_Y_3D,
            vel_x: 0.0,
            vel_y: 0.0,
            mode: CameraMode::Follow3D,
            dragging: false,
            vehicle_wx: wx,
            vehicle_wy: wy,
            vehicle_heading_deg: 74.3,
            auto_zoom_target: DEFAULT_FOLLOW_ZOOM,
            manual_zoom_until: None,
            snapped_wx: None,
            snapped_wy: None,
            snapped_heading_deg: None,
        }
    }
}

fn shortest_angle_delta(from_deg: f64, to_deg: f64) -> f64 {
    let mut d = (to_deg - from_deg).rem_euclid(360.0);
    if d > 180.0 {
        d -= 360.0;
    }
    d
}

impl MapCamera {
    pub fn set_follow_3d(&mut self, is_3d: bool, gps: &GpsFix) {
        self.vel_x = 0.0;
        self.vel_y = 0.0;
        if is_3d {
            self.mode = CameraMode::Follow3D;
            self.target_tilt = TILT_3D;
            self.target_anchor_y_frac = ANCHOR_Y_3D;
            self.target_bearing_deg = gps.heading_deg.unwrap_or(0.0);
        } else {
            self.mode = CameraMode::FollowNorth2D;
            self.target_tilt = 0.0;
            self.target_anchor_y_frac = ANCHOR_Y_2D;
            self.target_bearing_deg = 0.0;
        }
        let (wx, wy) = lat_lon_to_world(gps.lat, gps.lon);
        self.target_wx = wx;
        self.target_wy = wy;
        if self.target_zoom < 12.0 {
            self.target_zoom = DEFAULT_FOLLOW_ZOOM;
        }
    }

    pub fn snap_follow_3d(&mut self, gps: &GpsFix) {
        self.set_follow_3d(true, gps);
        self.center_wx = self.target_wx;
        self.center_wy = self.target_wy;
        self.zoom = self.target_zoom;
        self.bearing_deg = self.target_bearing_deg;
        self.tilt = self.target_tilt;
        self.anchor_y_frac = self.target_anchor_y_frac;
        self.vehicle_wx = self.target_wx;
        self.vehicle_wy = self.target_wy;
        self.vehicle_heading_deg = self.target_bearing_deg;
    }

    pub fn recenter(&mut self, gps: &GpsFix) {
        self.manual_zoom_until = None;
        let keep_3d = self.target_tilt > 0.1 || self.mode != CameraMode::FollowNorth2D;
        self.set_follow_3d(keep_3d, gps);
    }

    pub fn zoom_by(&mut self, delta: f64) {
        self.target_zoom = (self.target_zoom + delta).clamp(MIN_ZOOM, MAX_ZOOM);
        self.manual_zoom_until = Some(Instant::now() + Duration::from_secs(14));
    }

    pub fn compute_adaptive_zoom(
        speed_mph: f64,
        next_turn_dist_m: Option<f64>,
        next_turn_is_maneuver: bool,
    ) -> f64 {
        let s = speed_mph.max(0.0);
        let base = if s <= 15.0 {
            16.1
        } else if s <= 40.0 {
            16.1 - ((s - 15.0) / 25.0) * 0.9
        } else if s <= 70.0 {
            15.2 - ((s - 40.0) / 30.0) * 1.3
        } else {
            13.8
        };
        let target = if next_turn_is_maneuver
            && let Some(dist_m) = next_turn_dist_m
            && dist_m < 300.0
        {
            let t = ((300.0 - dist_m) / 250.0).clamp(0.0, 1.0);
            base + (16.35 - base).max(0.0) * t
        } else {
            base
        };
        target.clamp(13.6, 16.5)
    }

    pub fn set_nav_dynamics(
        &mut self,
        speed_mph: f64,
        next_turn_dist_m: Option<f64>,
        next_turn_is_maneuver: bool,
        snapped: Option<(f64, f64, f64)>,
    ) {
        self.auto_zoom_target =
            Self::compute_adaptive_zoom(speed_mph, next_turn_dist_m, next_turn_is_maneuver);
        if let Some((lat, lon, heading_deg)) = snapped {
            let (wx, wy) = lat_lon_to_world(lat, lon);
            self.snapped_wx = Some(wx);
            self.snapped_wy = Some(wy);
            self.snapped_heading_deg = Some(heading_deg);
        } else {
            self.snapped_wx = None;
            self.snapped_wy = None;
            self.snapped_heading_deg = None;
        }
    }

    /// Smoothly flattens 3D pitch to flat 2D below zoom 11.5 so zoomed-out views stay crisp & fast.
    #[inline]
    pub fn effective_tilt(&self) -> f32 {
        let fade = ((self.zoom - 9.0) / 2.5).clamp(0.0, 1.0) as f32;
        self.tilt * fade
    }

    /// Matches anchor vertical position cleanly with `effective_tilt()`.
    #[inline]
    pub fn effective_anchor_y_frac(&self) -> f32 {
        if self.tilt <= 1e-4 {
            return ANCHOR_Y_2D;
        }
        let frac = (self.effective_tilt() / self.tilt).clamp(0.0, 1.0);
        ANCHOR_Y_2D + (self.anchor_y_frac - ANCHOR_Y_2D) * frac
    }

    /// Returns true during rapid zoom/tilt transitions or fast ballistic flings.
    #[inline]
    pub fn is_fast_transition(&self) -> bool {
        (self.target_zoom - self.zoom).abs() > 0.30
            || (self.target_tilt - self.tilt).abs() > 0.06
            || self.vel_x.abs() > 120.0
            || self.vel_y.abs() > 120.0
    }

    /// Converts screen pixel coordinates `(sx, sy)` inside `(w, h)` to Mercator world `(wx, wy)`.
    pub fn screen_to_world(&self, sx: f32, sy: f32, w: f32, h: f32) -> (f64, f64) {
        let h_f = f64::from(h.max(1.0));
        let anchor_x = f64::from(w) * 0.5;
        let anchor_y = h_f * f64::from(self.effective_anchor_y_frac());
        let u = (f64::from(sx) - anchor_x) / h_f;
        let v = (f64::from(sy) - anchor_y) / h_f;

        let k = f64::from(self.effective_tilt());
        let denom = (1.0 + v * k).max(0.18);
        let gr = u / denom;
        let gf = -v / denom;

        let b = self.bearing_deg.to_radians();
        let (sin_b, cos_b) = b.sin_cos();
        let pixels_per_world = 256.0 * 2.0_f64.powf(self.zoom) * (f64::from(w.max(1.0)) / 540.0);
        let scale = h_f / pixels_per_world;

        let dw_x = (gr * cos_b + gf * sin_b) * scale;
        let dw_y = (gr * sin_b - gf * cos_b) * scale;
        ((self.center_wx + dw_x).rem_euclid(1.0), (self.center_wy + dw_y).clamp(0.0, 1.0))
    }

    /// Projects Mercator world `(wx, wy)` onto screen pixels `(sx, sy)` plus perspective depth `d`.
    pub fn world_to_ground(&self, wx: f64, wy: f64, w: f32, h: f32) -> (f64, f64, f64) {
        let h_f = f64::from(h.max(1.0));
        let pixels_per_world = 256.0 * 2.0_f64.powf(self.zoom) * (f64::from(w.max(1.0)) / 540.0);
        let inv_scale = pixels_per_world / h_f;

        let mut dw_x = wx - self.center_wx;
        if dw_x > 0.5 {
            dw_x -= 1.0;
        } else if dw_x < -0.5 {
            dw_x += 1.0;
        }
        let dw_y = wy - self.center_wy;

        let dx = dw_x * inv_scale;
        let dy = dw_y * inv_scale;

        let b = self.bearing_deg.to_radians();
        let (sin_b, cos_b) = b.sin_cos();
        let gr = dx * cos_b + dy * sin_b;
        let gf = dx * sin_b - dy * cos_b;
        let d = 1.0 + gf * f64::from(self.effective_tilt());
        (gr, gf, d)
    }

    pub fn world_to_screen(&self, wx: f64, wy: f64, w: f32, h: f32) -> Option<(f32, f32)> {
        let (gr, gf, d) = self.world_to_ground(wx, wy, w, h);
        if d <= HORIZON_D_CLIP {
            return None;
        }
        let h_f = f64::from(h.max(1.0));
        let anchor_x = f64::from(w) * 0.5;
        let anchor_y = h_f * f64::from(self.effective_anchor_y_frac());
        let u = gr / d;
        let v = -gf / d;
        Some(((anchor_x + u * h_f) as f32, (anchor_y + v * h_f) as f32))
    }

    /// Pans the map 1:1 with finger drag in screen coordinates.
    pub fn pan_by_pixels(&mut self, dx: f32, dy: f32, w: f32, h: f32) {
        if w <= 1.0 || h <= 1.0 {
            return;
        }
        let anchor_x = w * 0.5;
        let anchor_y = h * self.effective_anchor_y_frac();
        let (nwx, nwy) = self.screen_to_world(anchor_x - dx, anchor_y - dy, w, h);
        self.center_wx = nwx;
        self.center_wy = nwy;
        self.target_wx = nwx;
        self.target_wy = nwy;
        self.mode = CameraMode::FreePan;
    }

    /// Pans the map so the ground location touched at `(from_x, from_y)` stays locked under `(to_x, to_y)`.
    pub fn pan_from_to(
        &mut self,
        from_x: f32,
        from_y: f32,
        to_x: f32,
        to_y: f32,
        w: f32,
        h: f32,
    ) {
        if w <= 1.0 || h <= 1.0 {
            return;
        }
        let fy = from_y.clamp(h * 0.22, h);
        let ty = to_y.clamp(h * 0.22, h);
        let (wx0, wy0) = self.screen_to_world(from_x, fy, w, h);
        let (wx1, wy1) = self.screen_to_world(to_x, ty, w, h);
        let mut dwx = wx0 - wx1;
        if dwx > 0.5 {
            dwx -= 1.0;
        } else if dwx < -0.5 {
            dwx += 1.0;
        }
        let dwy = wy0 - wy1;
        self.center_wx = (self.center_wx + dwx).rem_euclid(1.0);
        self.center_wy = (self.center_wy + dwy).clamp(0.0, 1.0);
        self.target_wx = self.center_wx;
        self.target_wy = self.center_wy;
        self.mode = CameraMode::FreePan;
    }

    /// Frames multiple Mercator route bounds inside the viewport between `top_pad_frac` and `1.0 - bottom_pad_frac`.
    pub fn fit_routes_bounds(
        &mut self,
        boxes: &[(f64, f64, f64, f64)],
        w: f32,
        h: f32,
        top_pad_frac: f32,
        bottom_pad_frac: f32,
    ) {
        if boxes.is_empty() {
            return;
        }
        let mut min_wx = 1.0_f64;
        let mut max_wx = 0.0_f64;
        let mut min_wy = 1.0_f64;
        let mut max_wy = 0.0_f64;
        for &(x0, x1, y0, y1) in boxes {
            min_wx = min_wx.min(x0);
            max_wx = max_wx.max(x1);
            min_wy = min_wy.min(y0);
            max_wy = max_wy.max(y1);
        }

        let span_x = (max_wx - min_wx).max(0.000_08);
        let span_y = (max_wy - min_wy).max(0.000_08);
        let visible_y_frac = (1.0 - top_pad_frac - bottom_pad_frac).clamp(0.22, 0.86);
        let usable_w = f64::from((w * 0.76).max(120.0));
        let usable_h = f64::from((h * visible_y_frac).max(120.0));
        let scale_factor = f64::from(w.max(1.0)) / 540.0;

        let zx = (usable_w / (256.0 * scale_factor * span_x)).log2();
        let zy = (usable_h / (256.0 * scale_factor * span_y)).log2();
        let fit_z = zx.min(zy).clamp(MIN_ZOOM, 16.0);

        let mid_wx = (min_wx + max_wx) * 0.5;
        let mid_wy = (min_wy + max_wy) * 0.5;
        let target_center_frac = f64::from(top_pad_frac) + f64::from(visible_y_frac) * 0.5;
        let pixels_per_world = 256.0 * 2.0_f64.powf(fit_z) * scale_factor;
        let y_shift = ((0.50 - target_center_frac) * f64::from(h.max(1.0))) / pixels_per_world;

        self.mode = CameraMode::RouteOverview;
        self.vel_x = 0.0;
        self.vel_y = 0.0;
        self.target_wx = mid_wx;
        self.target_wy = (mid_wy + y_shift).clamp(0.0, 1.0);
        self.target_zoom = fit_z;
        self.target_bearing_deg = 0.0;
        self.target_tilt = 0.0;
        self.target_anchor_y_frac = ANCHOR_Y_2D;
    }

    /// Frames precomputed Mercator route bounds inside the viewport with comfortable card margins.
    pub fn fit_route_bounds(
        &mut self,
        min_wx: f64,
        max_wx: f64,
        min_wy: f64,
        max_wy: f64,
        w: f32,
        h: f32,
    ) {
        self.fit_routes_bounds(&[(min_wx, max_wx, min_wy, max_wy)], w, h, 0.20, 0.36);
    }

    /// Frames an active route inside the viewport with comfortable top/bottom card margins.
    pub fn fit_route(&mut self, route: &ActiveRoute, w: f32, h: f32) {
        if route.coordinates.is_empty() {
            return;
        }
        let mut min_wx = 1.0_f64;
        let mut max_wx = 0.0_f64;
        let mut min_wy = 1.0_f64;
        let mut max_wy = 0.0_f64;
        for pt in &route.coordinates {
            let (wx, wy) = lat_lon_to_world(pt[1], pt[0]);
            min_wx = min_wx.min(wx);
            max_wx = max_wx.max(wx);
            min_wy = min_wy.min(wy);
            max_wy = max_wy.max(wy);
        }
        self.fit_route_bounds(min_wx, max_wx, min_wy, max_wy, w, h);
    }

    /// Advances critically damped camera springs and pan inertia. Returns `true` if changed.
    pub fn tick(&mut self, dt_s: f64, gps: &GpsFix, viewport: (f32, f32)) -> bool {
        let dt = dt_s.clamp(0.001, 0.1);
        let mut moved = false;

        match self.mode {
            CameraMode::Follow3D => {
                let (wx, wy) = match (self.snapped_wx, self.snapped_wy) {
                    (Some(sx), Some(sy)) => (sx, sy),
                    _ => lat_lon_to_world(gps.lat, gps.lon),
                };
                self.target_wx = wx;
                self.target_wy = wy;
                if let Some(hdg) = self.snapped_heading_deg.or(gps.heading_deg) {
                    self.target_bearing_deg = hdg;
                }
                self.target_tilt = TILT_3D;
                self.target_anchor_y_frac = ANCHOR_Y_3D;
                if self.manual_zoom_until.is_none_or(|t| Instant::now() >= t) {
                    let dz = self.auto_zoom_target - self.target_zoom;
                    if dz.abs() > 0.015 {
                        let k_auto = 1.0 - (-1.8 * dt).exp();
                        self.target_zoom =
                            (self.target_zoom + dz * k_auto).clamp(MIN_ZOOM, MAX_ZOOM);
                    }
                }
            }
            CameraMode::FollowNorth2D => {
                let (wx, wy) = lat_lon_to_world(gps.lat, gps.lon);
                self.target_wx = wx;
                self.target_wy = wy;
                self.target_bearing_deg = 0.0;
                self.target_tilt = 0.0;
                self.target_anchor_y_frac = ANCHOR_Y_2D;
            }
            CameraMode::FreePan => {
                if !self.dragging && (self.vel_x.abs() > 8.0 || self.vel_y.abs() > 8.0) {
                    let dx = (self.vel_x * dt) as f32;
                    let dy = (self.vel_y * dt) as f32;
                    self.pan_by_pixels(dx, dy, viewport.0.max(300.0), viewport.1.max(300.0));
                    let decay = (-7.5 * dt).exp();
                    self.vel_x *= decay;
                    self.vel_y *= decay;
                    moved = true;
                } else if !self.dragging {
                    self.vel_x = 0.0;
                    self.vel_y = 0.0;
                }
            }
            CameraMode::RouteOverview => {}
        }

        let k_fast = 1.0 - (-11.0 * dt).exp();
        let mut dwx = self.target_wx - self.center_wx;
        if dwx > 0.5 {
            dwx -= 1.0;
        } else if dwx < -0.5 {
            dwx += 1.0;
        }
        let dwy = self.target_wy - self.center_wy;
        if dwx.abs() > 1e-9 || dwy.abs() > 1e-9 {
            self.center_wx = (self.center_wx + dwx * k_fast).rem_euclid(1.0);
            self.center_wy = (self.center_wy + dwy * k_fast).clamp(0.0, 1.0);
            moved = true;
        }

        let dz = self.target_zoom - self.zoom;
        if dz.abs() > 0.001 {
            self.zoom += dz * k_fast;
            moved = true;
        } else if dz != 0.0 {
            self.zoom = self.target_zoom;
        }

        let db = shortest_angle_delta(self.bearing_deg, self.target_bearing_deg);
        if db.abs() > 0.05 {
            self.bearing_deg = (self.bearing_deg + db * k_fast).rem_euclid(360.0);
            moved = true;
        } else if db.abs() > 1e-4 {
            self.bearing_deg = self.target_bearing_deg.rem_euclid(360.0);
        }

        let dtilt = self.target_tilt - self.tilt;
        if dtilt.abs() > 0.002 {
            self.tilt += dtilt * (k_fast as f32);
            moved = true;
        } else if dtilt != 0.0 {
            self.tilt = self.target_tilt;
        }

        let da = self.target_anchor_y_frac - self.anchor_y_frac;
        if da.abs() > 0.001 {
            self.anchor_y_frac += da * (k_fast as f32);
            moved = true;
        } else if da != 0.0 {
            self.anchor_y_frac = self.target_anchor_y_frac;
        }

        // Smoothly interpolate vehicle chevron in lockstep with camera springs so it never leaps
        let (v_target_wx, v_target_wy) = match (self.snapped_wx, self.snapped_wy) {
            (Some(sx), Some(sy)) => (sx, sy),
            _ => lat_lon_to_world(gps.lat, gps.lon),
        };
        let mut v_dwx = v_target_wx - self.vehicle_wx;
        if v_dwx > 0.5 {
            v_dwx -= 1.0;
        } else if v_dwx < -0.5 {
            v_dwx += 1.0;
        }
        let v_dwy = v_target_wy - self.vehicle_wy;
        if v_dwx.abs() > 1e-9 || v_dwy.abs() > 1e-9 {
            self.vehicle_wx = (self.vehicle_wx + v_dwx * k_fast).rem_euclid(1.0);
            self.vehicle_wy = (self.vehicle_wy + v_dwy * k_fast).clamp(0.0, 1.0);
            moved = true;
        } else if v_dwx != 0.0 || v_dwy != 0.0 {
            self.vehicle_wx = v_target_wx;
            self.vehicle_wy = v_target_wy;
        }

        if let Some(hdg) = self.snapped_heading_deg.or(gps.heading_deg) {
            let vdb = shortest_angle_delta(self.vehicle_heading_deg, hdg);
            if vdb.abs() > 0.05 {
                self.vehicle_heading_deg = (self.vehicle_heading_deg + vdb * k_fast).rem_euclid(360.0);
                moved = true;
            } else if vdb.abs() > 1e-4 {
                self.vehicle_heading_deg = hdg.rem_euclid(360.0);
            }
        }

        moved
    }
}

// 50% linear + 50% smoothstep curve to preserve stroke crispness when warping 256px tiles
const SHARP_WEIGHT: [u32; 256] = {
    let mut lut = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let v = i as u64;
        let lin_q24 = v << 16;
        let smooth_q24 = 3 * 256 * v * v - 2 * v * v * v;
        let avg_q24 = (lin_q24 + smooth_q24) >> 1;
        let w = ((avg_q24 + (1 << 15)) >> 16) as u32;
        lut[i] = if w > 256 { 256 } else { w };
        i += 1;
    }
    lut
};

#[inline]
fn sample_tile_nearest(tile: &DecodedTile, u: f32, v: f32) -> [u8; 4] {
    let tx = ((u.clamp(0.0, 0.9999) * tile.width as f32) as u32).min(tile.width - 1);
    let ty = ((v.clamp(0.0, 0.9999) * tile.height as f32) as u32).min(tile.height - 1);
    let idx = (ty as usize * tile.width as usize + tx as usize) * 4;
    let rgba = &tile.rgba;
    [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]]
}

#[inline]
fn sample_tile_bilinear(tile: &DecodedTile, u: f32, v: f32) -> [u8; 4] {
    let w = tile.width as f32;
    let h = tile.height as f32;
    let fx = (u.clamp(0.0, 0.9999) * w - 0.5).clamp(0.0, (tile.width - 1) as f32);
    let fy = (v.clamp(0.0, 0.9999) * h - 0.5).clamp(0.0, (tile.height - 1) as f32);

    let x0 = fx as u32;
    let y0 = fy as u32;
    let x1 = (x0 + 1).min(tile.width - 1);
    let y1 = (y0 + 1).min(tile.height - 1);

    let rx = (((fx - x0 as f32) * 256.0) as u32).min(255) as usize;
    let ry = (((fy - y0 as f32) * 256.0) as u32).min(255) as usize;
    let tx = SHARP_WEIGHT[rx];
    let ty = SHARP_WEIGHT[ry];
    let itx = 256 - tx;
    let ity = 256 - ty;

    let stride = tile.width as usize * 4;
    let i00 = y0 as usize * stride + x0 as usize * 4;
    let i10 = y0 as usize * stride + x1 as usize * 4;
    let i01 = y1 as usize * stride + x0 as usize * 4;
    let i11 = y1 as usize * stride + x1 as usize * 4;

    let rgba = &tile.rgba;
    let w00 = itx * ity;
    let w10 = tx * ity;
    let w01 = itx * ty;
    let w11 = tx * ty;

    let blend = |ch: usize| -> u8 {
        let sum = u32::from(rgba[i00 + ch]) * w00
            + u32::from(rgba[i10 + ch]) * w10
            + u32::from(rgba[i01 + ch]) * w01
            + u32::from(rgba[i11 + ch]) * w11;
        (sum >> 16) as u8
    };

    [blend(0), blend(1), blend(2), blend(3)]
}

#[inline]
fn sample_overlay_bilinear(tile: &DecodedTile, u: f32, v: f32) -> Option<[u8; 4]> {
    if !tile.has_opaque_pixels {
        return None;
    }
    let w = tile.width as f32;
    let h = tile.height as f32;
    let fx = (u.clamp(0.0, 0.9999) * w - 0.5).clamp(0.0, (tile.width - 1) as f32);
    let fy = (v.clamp(0.0, 0.9999) * h - 0.5).clamp(0.0, (tile.height - 1) as f32);

    let x0 = fx as u32;
    let y0 = fy as u32;
    let x1 = (x0 + 1).min(tile.width - 1);
    let y1 = (y0 + 1).min(tile.height - 1);

    let stride = tile.width as usize * 4;
    let i00 = y0 as usize * stride + x0 as usize * 4;
    let i10 = y0 as usize * stride + x1 as usize * 4;
    let i01 = y1 as usize * stride + x0 as usize * 4;
    let i11 = y1 as usize * stride + x1 as usize * 4;

    let rgba = &tile.rgba;
    if (rgba[i00 + 3] | rgba[i10 + 3] | rgba[i01 + 3] | rgba[i11 + 3]) == 0 {
        return None;
    }

    let rx = (((fx - x0 as f32) * 256.0) as u32).min(255) as usize;
    let ry = (((fy - y0 as f32) * 256.0) as u32).min(255) as usize;
    let tx = SHARP_WEIGHT[rx];
    let ty = SHARP_WEIGHT[ry];
    let itx = 256 - tx;
    let ity = 256 - ty;
    let w00 = itx * ity;
    let w10 = tx * ity;
    let w01 = itx * ty;
    let w11 = tx * ty;

    let blend = |ch: usize| -> u8 {
        let sum = u32::from(rgba[i00 + ch]) * w00
            + u32::from(rgba[i10 + ch]) * w10
            + u32::from(rgba[i01 + ch]) * w01
            + u32::from(rgba[i11 + ch]) * w11;
        (sum >> 16) as u8
    };

    Some([blend(0), blend(1), blend(2), blend(3)])
}

type ResolvedTile = Option<(DecodedTile, f32, f32, f32)>;

fn overlay_style(layer: MapLayer, dark: bool) -> Option<TileStyle> {
    match layer {
        MapLayer::Vector => Some(if dark {
            TileStyle::VectorDarkLabels
        } else {
            TileStyle::VectorLightLabels
        }),
        MapLayer::Satellite => Some(TileStyle::SatelliteLabels),
        MapLayer::Topo => None,
    }
}

#[inline]
fn row_mip_zoom(tile_z: u8, denom: f64) -> u8 {
    let drop = if denom < 0.28 {
        2u8
    } else if denom < 0.50 {
        1u8
    } else {
        0u8
    };
    tile_z.saturating_sub(drop).max(3)
}

/// Renders a full-bleed 2.5D tile + anti-aliased route(s) + Tesla arrow frame into `pixmap`.
#[allow(clippy::too_many_arguments)]
pub fn render_map_image(
    pixmap: &mut Pixmap,
    camera: &MapCamera,
    tiles: &TileCache,
    rt: &tokio::runtime::Handle,
    layer: MapLayer,
    dark: bool,
    route: Option<&ActiveRoute>,
    route_index: Option<&RouteIndex>,
    alt_routes: &[(&ActiveRoute, &RouteIndex)],
    closest_coord_idx: usize,
    saved_markers: &[SavedMapMarker],
    dropped_pin: Option<(f64, f64)>,
) -> Image {
    let w = pixmap.width();
    let h = pixmap.height();
    let w_f = w as f32;
    let h_f = h as f32;

    let style = match layer {
        MapLayer::Vector => {
            if dark {
                TileStyle::VectorDark
            } else {
                TileStyle::VectorLight
            }
        }
        MapLayer::Satellite => TileStyle::Satellite,
        MapLayer::Topo => TileStyle::Topo,
    };
    let uses_mapbox = tiles.uses_mapbox();
    let opt_overlay = if uses_mapbox {
        None
    } else {
        overlay_style(layer, dark)
    };
    let max_z = f64::from(style.max_zoom_for(uses_mapbox));
    let z_bias = if uses_mapbox { 0.25 } else { 0.85 };

    let tile_z = (camera.zoom + z_bias).floor().clamp(3.0, max_z) as u8;
    let h_d = f64::from(h.max(1));
    let eff_tilt = camera.effective_tilt();
    let eff_anchor_y = camera.effective_anchor_y_frac();
    let anchor_x_f = w_f * 0.5;
    let anchor_y_f = h_f * eff_anchor_y;
    let k = f64::from(eff_tilt);
    let zoom_jumping = (camera.target_zoom - camera.zoom).abs() > 0.45;

    // 1. Prefetch target-destination tiles when flying across zooms, or coarse parent tiles at steady zoom
    if zoom_jumping {
        let dest_z = (camera.target_zoom + z_bias).floor().clamp(3.0, max_z) as u8;
        let dest_n_i = (1u32 << dest_z) as i64;
        let dest_max_i = dest_n_i - 1;
        let dtx = (camera.target_wx * dest_n_i as f64).floor().clamp(0.0, dest_max_i as f64) as i64;
        let dty = (camera.target_wy * dest_n_i as f64).floor().clamp(0.0, dest_max_i as f64) as i64;

        let mut jump_keys = Vec::with_capacity(20);
        let cz = dest_z.saturating_sub(2).max(3);
        let cn = (1u32 << cz) as f64;
        let cmax = (1u32 << cz).saturating_sub(1) as f64;
        jump_keys.push(TileKey {
            style,
            z: cz,
            x: (camera.target_wx * cn).floor().clamp(0.0, cmax) as u32,
            y: (camera.target_wy * cn).floor().clamp(0.0, cmax) as u32,
        });
        for dy in -1..=1i64 {
            let ny = (dty + dy).clamp(0, dest_max_i) as u32;
            for dx in -1..=1i64 {
                let nx = (dtx + dx).rem_euclid(dest_n_i) as u32;
                jump_keys.push(TileKey {
                    style,
                    z: dest_z,
                    x: nx,
                    y: ny,
                });
            }
        }
        if let Some(ostyle) = opt_overlay {
            let lz = dest_z.min(ostyle.max_zoom());
            let dz = dest_z - lz;
            let l_n_i = (1u32 << lz) as i64;
            let l_max_i = l_n_i - 1;
            let ltx0 = dtx >> dz;
            let lty0 = dty >> dz;
            for dy in -1..=1i64 {
                let ny = (lty0 + dy).clamp(0, l_max_i) as u32;
                for dx in -1..=1i64 {
                    let nx = (ltx0 + dx).rem_euclid(l_n_i) as u32;
                    let key = TileKey {
                        style: ostyle,
                        z: lz,
                        x: nx,
                        y: ny,
                    };
                    if !jump_keys.contains(&key) {
                        jump_keys.push(key);
                    }
                }
            }
        }
        let resolved = tiles.resolve_batch(&jump_keys);
        for (key, res) in jump_keys.iter().zip(resolved.iter()) {
            if res.as_ref().is_none_or(|(_, _, _, sc)| *sc < 0.99) {
                tiles.request_tile(rt, *key);
            }
        }
    } else {
        let coarse_z = tile_z.saturating_sub(2).max(3);
        let coarse_n = (1u32 << coarse_z) as f64;
        let coarse_max = (1u32 << coarse_z).saturating_sub(1);
        let mut coarse_keys: Vec<TileKey> = Vec::new();
        for iy in 0..9 {
            let sy = h_f * (iy as f32 / 8.0);
            for ix in 0..7 {
                let sx = w_f * (ix as f32 / 6.0);
                let (wx, wy) = camera.screen_to_world(sx, sy, w_f, h_f);
                let tx = (wx * coarse_n).floor().clamp(0.0, f64::from(coarse_max)) as u32;
                let ty = (wy * coarse_n).floor().clamp(0.0, f64::from(coarse_max)) as u32;
                let key = TileKey {
                    style,
                    z: coarse_z,
                    x: tx,
                    y: ty,
                };
                if !coarse_keys.contains(&key) {
                    coarse_keys.push(key);
                }
            }
        }
        let coarse_resolved = tiles.resolve_batch(&coarse_keys);
        for (key, resolved) in coarse_keys.iter().zip(coarse_resolved.iter()) {
            if resolved.as_ref().is_none_or(|(_, _, _, sc)| *sc < 0.99) {
                tiles.request_tile(rt, *key);
            }
        }
    }

    // 2. Frustum-exact nearest-first collector (compact 7x9 in 2D, 11x15 in 3D)
    let (grid_x, grid_y) = if eff_tilt < 0.05 { (7usize, 9usize) } else { (11, 15) };
    let mut tile_dists: HashMap<(u8, u32, u32), f64> = HashMap::new();
    let mut all_base_set: HashSet<TileKey> = HashSet::new();
    let mut mip_levels_present: HashSet<u8> = HashSet::new();

    for iy in 0..grid_y {
        let sy = h_f * (iy as f32 / (grid_y - 1) as f32);
        let v = (f64::from(sy) - f64::from(anchor_y_f)) / h_d;
        let denom = (1.0 + v * k).max(0.18);
        let rz = row_mip_zoom(tile_z, denom);
        mip_levels_present.insert(rz);
        let tiles_n_i = (1u32 << rz) as i64;
        let rn = tiles_n_i as f64;
        let rmax = (1u32 << rz).saturating_sub(1);

        for ix in 0..grid_x {
            let sx = w_f * (ix as f32 / (grid_x - 1) as f32);
            let (wx, wy) = camera.screen_to_world(sx, sy, w_f, h_f);
            let tx = (wx * rn).floor().clamp(0.0, f64::from(rmax)) as u32;
            let ty = (wy * rn).floor().clamp(0.0, f64::from(rmax)) as u32;
            let dx = f64::from(sx - anchor_x_f);
            let dy = f64::from(sy - anchor_y_f);
            let dist2 = dx * dx + dy * dy;
            tile_dists
                .entry((rz, tx, ty))
                .and_modify(|best| *best = best.min(dist2))
                .or_insert(dist2);
        }
    }

    let mut ordered_tiles: Vec<((u8, u32, u32), f64)> = tile_dists.into_iter().collect();
    ordered_tiles.sort_by(|a, b| a.1.total_cmp(&b.1));

    // Pre-expand 1-ring around sampled tiles + neighbor mip levels so parallel scanlines need zero Mutex calls
    let multi_mip = mip_levels_present.len() > 1;
    for &((rz, tx, ty), _) in &ordered_tiles {
        let tiles_n_i = (1u32 << rz) as i64;
        let rmax_i = tiles_n_i - 1;
        for dy in -1..=1i64 {
            let ny = (i64::from(ty) + dy).clamp(0, rmax_i) as u32;
            for dx in -1..=1i64 {
                let nx = (i64::from(tx) + dx).rem_euclid(tiles_n_i) as u32;
                all_base_set.insert(TileKey {
                    style,
                    z: rz,
                    x: nx,
                    y: ny,
                });
            }
        }
        if multi_mip {
            for &other_z in &mip_levels_present {
                if other_z == rz || other_z > rz + 1 {
                    continue;
                }
                let (otx, oty) = if other_z < rz {
                    let dz = rz - other_z;
                    (tx >> dz, ty >> dz)
                } else {
                    (tx << 1, ty << 1)
                };
                let o_n_i = (1u32 << other_z) as i64;
                let o_max_i = o_n_i - 1;
                for dy in -1..=1i64 {
                    let ny = (i64::from(oty) + dy).clamp(0, o_max_i) as u32;
                    for dx in -1..=1i64 {
                        let nx = (i64::from(otx) + dx).rem_euclid(o_n_i) as u32;
                        all_base_set.insert(TileKey {
                            style,
                            z: other_z,
                            x: nx,
                            y: ny,
                        });
                    }
                }
            }
        }
    }

    let base_keys: Vec<TileKey> = all_base_set.into_iter().collect();
    let base_resolved = tiles.resolve_batch(&base_keys);
    let mut base_grid: HashMap<(u8, u32, u32), ResolvedTile> =
        HashMap::with_capacity(base_keys.len());
    for (key, res) in base_keys.into_iter().zip(base_resolved.into_iter()) {
        base_grid.insert((key.z, key.x, key.y), res);
    }

    if !zoom_jumping {
        let mut base_reqs = 0usize;
        for &((rz, tx, ty), _) in &ordered_tiles {
            let resolved = base_grid.get(&(rz, tx, ty)).and_then(|e| e.as_ref());
            if resolved.is_none_or(|(_, _, _, sc)| *sc < 0.99) && base_reqs < 40 {
                tiles.request_tile(
                    rt,
                    TileKey {
                        style,
                        z: rz,
                        x: tx,
                        y: ty,
                    },
                );
                base_reqs += 1;
            }
        }
    }

    // Batch-resolve overlay tiles once and request missing ones in nearest-first order
    let mut label_grid: HashMap<(u8, u32, u32), ResolvedTile> = HashMap::new();
    if let Some(ostyle) = opt_overlay {
        let mut ordered_labels: Vec<(u8, u32, u32)> = Vec::new();
        let mut seen_ordered: HashSet<(u8, u32, u32)> = HashSet::new();
        for &((rz, tx, ty), _) in &ordered_tiles {
            let lz = rz.min(ostyle.max_zoom());
            let dz = rz - lz;
            let ltx = tx >> dz;
            let lty = ty >> dz;
            if seen_ordered.insert((lz, ltx, lty)) {
                ordered_labels.push((lz, ltx, lty));
            }
        }

        let mut all_label_set: HashSet<TileKey> = HashSet::new();
        for &(lz, ltx, lty) in &ordered_labels {
            let l_n_i = (1u32 << lz) as i64;
            let l_max_i = l_n_i - 1;
            for dy in -1..=1i64 {
                let ny = (i64::from(lty) + dy).clamp(0, l_max_i) as u32;
                for dx in -1..=1i64 {
                    let nx = (i64::from(ltx) + dx).rem_euclid(l_n_i) as u32;
                    all_label_set.insert(TileKey {
                        style: ostyle,
                        z: lz,
                        x: nx,
                        y: ny,
                    });
                }
            }
        }
        // Cover all keys implied by all base_grid entries as well
        for &(rz, tx, ty) in base_grid.keys() {
            let lz = rz.min(ostyle.max_zoom());
            let dz = rz - lz;
            all_label_set.insert(TileKey {
                style: ostyle,
                z: lz,
                x: tx >> dz,
                y: ty >> dz,
            });
        }

        let label_keys: Vec<TileKey> = all_label_set.into_iter().collect();
        let label_resolved = tiles.resolve_batch(&label_keys);
        label_grid.reserve(label_keys.len());
        for (key, res) in label_keys.into_iter().zip(label_resolved.into_iter()) {
            label_grid.insert((key.z, key.x, key.y), res);
        }

        if !zoom_jumping {
            let mut label_reqs = 0usize;
            for (lz, ltx, lty) in ordered_labels {
                let lres = label_grid.get(&(lz, ltx, lty)).and_then(|e| e.as_ref());
                if lres.is_none_or(|(_, _, _, sc)| *sc < 0.99) && label_reqs < 32 {
                    tiles.request_tile(
                        rt,
                        TileKey {
                            style: ostyle,
                            z: lz,
                            x: ltx,
                            y: lty,
                        },
                    );
                    label_reqs += 1;
                }
            }
        }
    }

    let bg = if dark {
        [12u8, 16, 24]
    } else {
        [226u8, 231, 237]
    };
    let grid_line = if dark {
        [22u8, 29, 42]
    } else {
        [208u8, 216, 228]
    };
    let horizon = if layer == MapLayer::Satellite || dark {
        [9u8, 13, 21]
    } else {
        [220u8, 228, 238]
    };

    let anchor_x = f64::from(w) * 0.5;
    let anchor_y = h_d * f64::from(eff_anchor_y);
    let b = camera.bearing_deg.to_radians();
    let (sin_b, cos_b) = b.sin_cos();
    let pixels_per_world = 256.0 * 2.0_f64.powf(camera.zoom) * (f64::from(w.max(1)) / 540.0);
    let world_per_h = h_d / pixels_per_world;

    let horizon_rows = if eff_tilt > 0.05 {
        (h_f * 0.16) as u32
    } else {
        0
    };
    let fast_mode = camera.dragging || camera.is_fast_transition();
    let block_2x2 = fast_mode && w >= 800;
    let row_bytes = w as usize * 4;

    let render_scanline = |py: u32, row_slice: &mut [u8], step_x: usize| {
        let v = (f64::from(py) - anchor_y) / h_d;
        let denom = (1.0 + v * k).max(0.18);
        let gf = -v / denom;
        let inv_denom_h = 1.0 / (h_d * denom);

        let row_z = row_mip_zoom(tile_z, denom);
        let row_tiles_n = (1u32 << row_z) as f64;
        let row_max_idx = (1u32 << row_z) - 1;

        let row_label_z = opt_overlay.map(|o| row_z.min(o.max_zoom()));
        let row_label_max = row_label_z.map(|lz| (1u32 << lz) - 1).unwrap_or(0);
        let label_scale_from_base = row_label_z
            .map(|lz| 1.0 / f64::from(1u32 << (row_z - lz)))
            .unwrap_or(1.0);

        let dw_x_row_base = (gf * sin_b) * world_per_h;
        let dw_y_row_base = (-gf * cos_b) * world_per_h;

        let step_gr = inv_denom_h;
        let dw_x_step = step_gr * cos_b * world_per_h;
        let dw_y_step = step_gr * sin_b * world_per_h;

        let u0 = (-anchor_x) * inv_denom_h;
        let wx0 = camera.center_wx + dw_x_row_base + (u0 * cos_b) * world_per_h;
        let wy0 = camera.center_wy + dw_y_row_base + (u0 * sin_b) * world_per_h;

        let mut gx = wx0.rem_euclid(1.0) * row_tiles_n;
        let mut gy = wy0 * row_tiles_n;
        let dgx = dw_x_step * row_tiles_n * (step_x as f64);
        let dgy = dw_y_step * row_tiles_n * (step_x as f64);

        let fog_fa: u16 = if horizon_rows > 0 && py < horizon_rows {
            let t = 1.0 - (py as f32 / horizon_rows as f32);
            ((t * t * 0.88).clamp(0.0, 0.90) * 255.0) as u16
        } else {
            0
        };
        let fog_inv = 255 - fog_fa;

        let mut last_base_coord: Option<(u32, u32)> = None;
        let mut last_base: &ResolvedTile = &None;
        let mut last_label_coord: Option<(u32, u32)> = None;
        let mut last_label: &ResolvedTile = &None;

        let mut px = 0u32;
        while px < w {
            if gx >= row_tiles_n {
                gx -= row_tiles_n;
            } else if gx < 0.0 {
                gx += row_tiles_n;
            }

            let mut rgb = if gy < 0.0 || gy >= row_tiles_n {
                bg
            } else {
                let tx = (gx.floor() as u32).min(row_max_idx);
                let ty = (gy.floor() as u32).min(row_max_idx);

                if last_base_coord != Some((tx, ty)) {
                    last_base_coord = Some((tx, ty));
                    last_base = base_grid.get(&(row_z, tx, ty)).unwrap_or(&None);
                }

                let u = (gx - f64::from(tx)) as f32;
                let tv = (gy - f64::from(ty)) as f32;

                    let mut pixel_rgb = if let Some((tile, tu0, tv0, sc)) = last_base {
                        let su = tu0 + u * *sc;
                        let sv = tv0 + tv * *sc;
                        let s = if fast_mode {
                            sample_tile_nearest(tile, su, sv)
                        } else {
                            sample_tile_bilinear(tile, su, sv)
                        };
                        [s[0], s[1], s[2]]
                    } else {
                        let near_edge = u < 0.02 || tv < 0.02;
                        if near_edge { grid_line } else { bg }
                    };

                    if let Some(lz) = row_label_z {
                        let lgx = gx * label_scale_from_base;
                        let lgy = gy * label_scale_from_base;
                        let ltx = (lgx.floor() as u32).min(row_label_max);
                        let lty = (lgy.floor() as u32).min(row_label_max);

                        if last_label_coord != Some((ltx, lty)) {
                            last_label_coord = Some((ltx, lty));
                            last_label = label_grid.get(&(lz, ltx, lty)).unwrap_or(&None);
                        }

                        if let Some((ltile, lu0, lv0, lsc)) = last_label
                            && ltile.has_opaque_pixels
                        {
                            let lu = lu0 + (lgx - f64::from(ltx)) as f32 * *lsc;
                            let ltv = lv0 + (lgy - f64::from(lty)) as f32 * *lsc;
                            let sampled = if fast_mode {
                                let p = sample_tile_nearest(ltile, lu, ltv);
                                (p[3] > 0).then_some(p)
                            } else {
                                sample_overlay_bilinear(ltile, lu, ltv)
                            };
                        if let Some(lpx) = sampled {
                            // Overlay tiles are premultiplied RGBA; exact SourceOver onto opaque bg.
                            let inv = 255 - u16::from(lpx[3]);
                            pixel_rgb[0] = lpx[0]
                                .saturating_add(((u16::from(pixel_rgb[0]) * inv + 127) / 255) as u8);
                            pixel_rgb[1] = lpx[1]
                                .saturating_add(((u16::from(pixel_rgb[1]) * inv + 127) / 255) as u8);
                            pixel_rgb[2] = lpx[2]
                                .saturating_add(((u16::from(pixel_rgb[2]) * inv + 127) / 255) as u8);
                        }
                    }
                }
                pixel_rgb
            };

            if fog_fa > 0 {
                rgb[0] = ((u16::from(horizon[0]) * fog_fa + u16::from(rgb[0]) * fog_inv) / 255)
                    as u8;
                rgb[1] = ((u16::from(horizon[1]) * fog_fa + u16::from(rgb[1]) * fog_inv) / 255)
                    as u8;
                rgb[2] = ((u16::from(horizon[2]) * fog_fa + u16::from(rgb[2]) * fog_inv) / 255)
                    as u8;
            }

            let out_idx = px as usize * 4;
            row_slice[out_idx] = rgb[0];
            row_slice[out_idx + 1] = rgb[1];
            row_slice[out_idx + 2] = rgb[2];
            row_slice[out_idx + 3] = 255;

            if step_x == 2 && px + 1 < w {
                row_slice[out_idx + 4] = rgb[0];
                row_slice[out_idx + 5] = rgb[1];
                row_slice[out_idx + 6] = rgb[2];
                row_slice[out_idx + 7] = 255;
            }

            gx += dgx;
            gy += dgy;
            px += step_x as u32;
        }
    };

    // Parallel scanline homography tile rasterizer (2x2 decimation while dragging HiDPI, full native when settled)
    if block_2x2 {
        let data = pixmap.data_mut();
        data.par_chunks_exact_mut(row_bytes * 2)
            .enumerate()
            .for_each(|(pair_idx, pair_slice)| {
                let (row0, row1) = pair_slice.split_at_mut(row_bytes);
                render_scanline((pair_idx as u32) * 2, row0, 2);
                row1.copy_from_slice(row0);
            });
        if h % 2 == 1 {
            let start = (h as usize - 1) * row_bytes;
            render_scanline(h - 1, &mut data[start..start + row_bytes], 2);
        }
    } else {
        pixmap
            .data_mut()
            .par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(|(py_u, row_slice)| {
                render_scanline(py_u as u32, row_slice, 1);
            });
    }

    // Vector overlays via tiny-skia (unselected alternatives first, then selected glow + ribbon + waypoints + arrow)
    for &(_alt_route, alt_idx) in alt_routes {
        draw_alt_route_overlay(pixmap, camera, alt_idx, dark, w_f, h_f);
    }
    if let Some(active) = route {
        draw_route_overlay(pixmap, camera, active, route_index, closest_coord_idx, dark, w_f, h_f);
    }
    if !saved_markers.is_empty() {
        draw_saved_place_markers(
            pixmap,
            camera,
            saved_markers,
            dropped_pin,
            route,
            dark,
            w_f,
            h_f,
        );
    }
    if let Some((pin_lat, pin_lon)) = dropped_pin {
        draw_dropped_pin(pixmap, camera, pin_lat, pin_lon, w_f, h_f);
    }
    draw_vehicle_arrow(pixmap, camera, dark, w_f, h_f);

    let buf = SharedPixelBuffer::clone_from_slice(pixmap.data(), w, h);
    Image::from_rgba8_premultiplied(buf)
}

#[inline]
fn clip_segment_screen(
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    xmin: f32,
    ymin: f32,
    xmax: f32,
    ymax: f32,
) -> Option<(f32, f32, f32, f32)> {
    if !ax.is_finite() || !ay.is_finite() || !bx.is_finite() || !by.is_finite() {
        return None;
    }
    let dx = bx - ax;
    let dy = by - ay;
    let mut t0 = 0.0_f32;
    let mut t1 = 1.0_f32;

    let checks = [
        (-dx, ax - xmin),
        (dx, xmax - ax),
        (-dy, ay - ymin),
        (dy, ymax - ay),
    ];
    for (p, q) in checks {
        if p.abs() <= 1e-6 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    Some((ax + t0 * dx, ay + t0 * dy, ax + t1 * dx, ay + t1 * dy))
}

fn flush_segment(segments: &mut Vec<Vec<(f32, f32)>>, current: &mut Vec<(f32, f32)>) {
    if current.len() >= 2 {
        segments.push(std::mem::take(current));
    } else {
        current.clear();
    }
}

#[allow(clippy::too_many_arguments)]
fn push_screen_seg(
    segments: &mut Vec<Vec<(f32, f32)>>,
    current: &mut Vec<(f32, f32)>,
    a: (f32, f32),
    b: (f32, f32),
    bounds: (f32, f32, f32, f32),
    min_px2: f32,
    force_end: bool,
) {
    let Some((cax, cay, cbx, cby)) =
        clip_segment_screen(a.0, a.1, b.0, b.1, bounds.0, bounds.1, bounds.2, bounds.3)
    else {
        flush_segment(segments, current);
        return;
    };

    let clipped_start = (cax - a.0).abs() > 0.25 || (cay - a.1).abs() > 0.25;
    let clipped_end = (cbx - b.0).abs() > 0.25 || (cby - b.1).abs() > 0.25;

    if clipped_start {
        flush_segment(segments, current);
    }

    if current.is_empty() {
        current.push((cax, cay));
        current.push((cbx, cby));
    } else if let Some(&last) = current.last() {
        let dx = cbx - last.0;
        let dy = cby - last.1;
        if clipped_end || force_end || (dx * dx + dy * dy) >= min_px2 {
            current.push((cbx, cby));
        }
    }

    if clipped_end {
        flush_segment(segments, current);
    }
}

fn project_clipped_polyline(
    camera: &MapCamera,
    world_coords: &[(f64, f64)],
    w: f32,
    h: f32,
) -> Vec<Vec<(f32, f32)>> {
    let mut segments: Vec<Vec<(f32, f32)>> = Vec::new();
    let len = world_coords.len();
    if len < 2 || w <= 1.0 || h <= 1.0 {
        return segments;
    }

    let s = (w / 540.0).clamp(0.75, 2.5);
    let eff_tilt = camera.effective_tilt();
    let eff_anchor_y = camera.effective_anchor_y_frac();
    let h_d = f64::from(h.max(1.0));
    let anchor_x = f64::from(w) * 0.5;
    let anchor_y = h_d * f64::from(eff_anchor_y);
    let pixels_per_world = 256.0 * 2.0_f64.powf(camera.zoom) * (f64::from(w.max(1.0)) / 540.0);
    let world_tol = if eff_tilt < 0.05 {
        1.8 / pixels_per_world
    } else {
        0.45 / pixels_per_world
    };
    let min_px2 = (2.5 * s) * (2.5 * s);
    let pad = 48.0 * s;
    let bounds = (-pad, -pad, w + pad, h + pad);

    let to_pt = |gr: f64, gf: f64, d: f64| -> (f32, f32) {
        ((anchor_x + (gr / d) * h_d) as f32, (anchor_y + (-gf / d) * h_d) as f32)
    };

    let mut current: Vec<(f32, f32)> = Vec::new();
    let mut prev_ground: Option<(f64, f64, f64)> = None;
    let mut last_kept_world: Option<(f64, f64)> = None;

    for (idx, &(wx, wy)) in world_coords.iter().enumerate() {
        let is_end = idx + 1 == len;
        if let Some((lwx, lwy)) = last_kept_world
            && !is_end
            && ((wx - lwx).abs() + (wy - lwy).abs()) < world_tol
        {
            continue;
        }
        last_kept_world = Some((wx, wy));

        let g = camera.world_to_ground(wx, wy, w, h);
        if let Some(pg) = prev_ground {
            let prev_vis = pg.2 > HORIZON_D_CLIP;
            let curr_vis = g.2 > HORIZON_D_CLIP;
            if prev_vis && curr_vis {
                push_screen_seg(
                    &mut segments,
                    &mut current,
                    to_pt(pg.0, pg.1, pg.2),
                    to_pt(g.0, g.1, g.2),
                    bounds,
                    min_px2,
                    is_end,
                );
            } else if prev_vis && !curr_vis {
                let t = ((pg.2 - HORIZON_D_CLIP) / (pg.2 - g.2)).clamp(0.0, 1.0);
                let ig = (
                    pg.0 + (g.0 - pg.0) * t,
                    pg.1 + (g.1 - pg.1) * t,
                    HORIZON_D_CLIP,
                );
                push_screen_seg(
                    &mut segments,
                    &mut current,
                    to_pt(pg.0, pg.1, pg.2),
                    to_pt(ig.0, ig.1, ig.2),
                    bounds,
                    min_px2,
                    true,
                );
                flush_segment(&mut segments, &mut current);
            } else if !prev_vis && curr_vis {
                flush_segment(&mut segments, &mut current);
                let t = ((HORIZON_D_CLIP - pg.2) / (g.2 - pg.2)).clamp(0.0, 1.0);
                let ig = (
                    pg.0 + (g.0 - pg.0) * t,
                    pg.1 + (g.1 - pg.1) * t,
                    HORIZON_D_CLIP,
                );
                push_screen_seg(
                    &mut segments,
                    &mut current,
                    to_pt(ig.0, ig.1, ig.2),
                    to_pt(g.0, g.1, g.2),
                    bounds,
                    min_px2,
                    is_end,
                );
            }
        }
        prev_ground = Some(g);
    }

    flush_segment(&mut segments, &mut current);
    segments
}

fn stroke_segments(
    pixmap: &mut Pixmap,
    segments: &[Vec<(f32, f32)>],
    color: Color,
    width: f32,
    line_join: LineJoin,
) {
    if segments.is_empty() {
        return;
    }
    let mut pb = PathBuilder::new();
    for seg in segments {
        if let Some(&first) = seg.first() {
            pb.move_to(first.0, first.1);
            for &pt in seg.iter().skip(1) {
                pb.line_to(pt.0, pt.1);
            }
        }
    }
    let Some(path) = pb.finish() else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join,
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn draw_alt_route_overlay(
    pixmap: &mut Pixmap,
    camera: &MapCamera,
    route_index: &RouteIndex,
    dark: bool,
    w: f32,
    h: f32,
) {
    if route_index.world_coords.len() < 2 {
        return;
    }
    let s = (w / 540.0).clamp(0.75, 2.5);
    let segs = project_clipped_polyline(camera, &route_index.world_coords, w, h);
    let casing = if dark {
        Color::from_rgba8(30, 41, 59, 210)
    } else {
        Color::from_rgba8(71, 85, 105, 185)
    };
    let core = if dark {
        Color::from_rgba8(100, 116, 139, 210)
    } else {
        Color::from_rgba8(148, 163, 184, 215)
    };
    stroke_segments(pixmap, &segs, casing, 9.5 * s, LineJoin::Round);
    stroke_segments(pixmap, &segs, core, 6.2 * s, LineJoin::Round);
}

#[allow(clippy::too_many_arguments)]
fn draw_congestion_overlay(
    pixmap: &mut Pixmap,
    camera: &MapCamera,
    world_coords: &[(f64, f64)],
    congestion: &[u8],
    split: usize,
    s: f32,
    w: f32,
    h: f32,
) {
    let max_seg = congestion
        .len()
        .min(world_coords.len().saturating_sub(1));
    if split >= max_seg {
        return;
    }

    let mut moderate_segs: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut heavy_segs: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut severe_segs: Vec<Vec<(f32, f32)>> = Vec::new();

    let mut idx = split;
    while idx < max_seg {
        let level = congestion[idx];
        if level == 0 {
            idx += 1;
            continue;
        }
        let run_start = idx;
        while idx + 1 < max_seg && congestion[idx + 1] == level {
            idx += 1;
        }
        let run_end = idx;
        let clipped =
            project_clipped_polyline(camera, &world_coords[run_start..=(run_end + 1)], w, h);
        match level {
            1 => moderate_segs.extend(clipped),
            2 => heavy_segs.extend(clipped),
            _ => severe_segs.extend(clipped),
        }
        idx += 1;
    }

    if !moderate_segs.is_empty() {
        stroke_segments(
            pixmap,
            &moderate_segs,
            Color::from_rgba8(245, 158, 11, 255),
            7.4 * s,
            LineJoin::Round,
        );
    }
    if !heavy_segs.is_empty() {
        stroke_segments(
            pixmap,
            &heavy_segs,
            Color::from_rgba8(239, 68, 68, 255),
            7.4 * s,
            LineJoin::Round,
        );
    }
    if !severe_segs.is_empty() {
        stroke_segments(
            pixmap,
            &severe_segs,
            Color::from_rgba8(185, 28, 28, 255),
            7.6 * s,
            LineJoin::Round,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_route_overlay(
    pixmap: &mut Pixmap,
    camera: &MapCamera,
    route: &ActiveRoute,
    route_index: Option<&RouteIndex>,
    closest_idx: usize,
    dark: bool,
    w: f32,
    h: f32,
) {
    if route.coordinates.len() < 2 {
        return;
    }
    let owned_worlds;
    let world_coords: &[(f64, f64)] = match route_index {
        Some(idx) if idx.world_coords.len() == route.coordinates.len() => &idx.world_coords,
        _ => {
            owned_worlds = route
                .coordinates
                .iter()
                .map(|c| lat_lon_to_world(c[1], c[0]))
                .collect::<Vec<_>>();
            &owned_worlds
        }
    };

    let s = (w / 540.0).clamp(0.75, 2.5);
    let split = closest_idx.min(world_coords.len().saturating_sub(1));

    // Past portion in muted slate
    if split > 0 {
        let past_segs = project_clipped_polyline(camera, &world_coords[..=split], w, h);
        let past_col = if dark {
            Color::from_rgba8(100, 116, 139, 128)
        } else {
            Color::from_rgba8(148, 163, 184, 160)
        };
        stroke_segments(pixmap, &past_segs, past_col, 7.0 * s, LineJoin::Round);
    }

    // Remaining route ribbon (outer glow -> casing -> Tesla cobalt core -> directional chevrons)
    let rem_segs = project_clipped_polyline(camera, &world_coords[split..], w, h);
    let glow = if dark {
        Color::from_rgba8(59, 130, 246, 68)
    } else {
        Color::from_rgba8(37, 99, 235, 52)
    };
    let casing = if dark {
        Color::from_rgba8(14, 48, 98, 235)
    } else {
        Color::from_rgba8(29, 78, 216, 235)
    };
    let core = if dark {
        Color::from_rgba8(78, 166, 255, 255)
    } else {
        Color::from_rgba8(37, 118, 245, 255)
    };

    stroke_segments(pixmap, &rem_segs, glow, 19.0 * s, LineJoin::Bevel);
    stroke_segments(pixmap, &rem_segs, casing, 11.5 * s, LineJoin::Round);
    stroke_segments(pixmap, &rem_segs, core, 7.2 * s, LineJoin::Round);

    draw_congestion_overlay(
        pixmap,
        camera,
        world_coords,
        &route.segment_congestion,
        split,
        s,
        w,
        h,
    );

    // Subtle direction chevrons along visible route segments (bounded to <= 40 chevrons)
    let mut dist_acc = 0.0_f32;
    let mut chevron_count = 0usize;
    let mut chevron_paint = Paint::default();
    chevron_paint.set_color(Color::from_rgba8(255, 255, 255, 200));
    chevron_paint.anti_alias = true;
    let chevron_stroke = Stroke {
        width: 1.7 * s,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };

    'chevrons: for seg in &rem_segs {
        for pair in seg.windows(2) {
            let (ax, ay) = pair[0];
            let (bx, by) = pair[1];
            let dx = bx - ax;
            let dy = by - ay;
            let len = dx.hypot(dy);
            if len < 2.0 {
                continue;
            }
            dist_acc += len;
            if dist_acc >= 76.0 * s {
                dist_acc = 0.0;
                let mx = (ax + bx) * 0.5;
                let my = (ay + by) * 0.5;
                if mx >= 0.0 && mx <= w && my >= 0.0 && my <= h {
                    let angle_deg = dy.atan2(dx).to_degrees() + 90.0;
                    let mut pb = PathBuilder::new();
                    pb.move_to(-3.0 * s, 2.0 * s);
                    pb.line_to(0.0, -2.5 * s);
                    pb.line_to(3.0 * s, 2.0 * s);
                    if let Some(path) = pb.finish() {
                        let xform = Transform::from_rotate(angle_deg).post_translate(mx, my);
                        pixmap.stroke_path(&path, &chevron_paint, &chevron_stroke, xform, None);
                    }
                    chevron_count += 1;
                    if chevron_count >= 40 {
                        break 'chevrons;
                    }
                }
            }
        }
    }

    // Intermediate waypoint markers (warm amber dots with white halo)
    for wp in &route.waypoints {
        let (wwx, wwy) = lat_lon_to_world(wp.lat, wp.lon);
        if let Some((px, py)) = camera.world_to_screen(wwx, wwy, w, h) {
            let mut p_shadow = Paint::default();
            p_shadow.set_color(Color::from_rgba8(0, 0, 0, 90));
            p_shadow.anti_alias = true;
            if let Some(c) = PathBuilder::from_circle(px, py + 1.5 * s, 7.0 * s) {
                pixmap.fill_path(&c, &p_shadow, tiny_skia::FillRule::Winding, Transform::identity(), None);
            }
            let mut p_outer = Paint::default();
            p_outer.set_color(Color::from_rgba8(255, 255, 255, 255));
            p_outer.anti_alias = true;
            if let Some(c) = PathBuilder::from_circle(px, py, 6.8 * s) {
                pixmap.fill_path(&c, &p_outer, tiny_skia::FillRule::Winding, Transform::identity(), None);
            }
            let mut p_inner = Paint::default();
            p_inner.set_color(Color::from_rgba8(200, 169, 126, 255));
            p_inner.anti_alias = true;
            if let Some(c) = PathBuilder::from_circle(px, py, 4.6 * s) {
                pixmap.fill_path(&c, &p_inner, tiny_skia::FillRule::Winding, Transform::identity(), None);
            }
        }
    }

    // Destination marker pin
    if let Some(dest) = route.coordinates.last() {
        let (dwx, dwy) = lat_lon_to_world(dest[1], dest[0]);
        if let Some((px, py)) = camera.world_to_screen(dwx, dwy, w, h) {
            let mut p_shadow = Paint::default();
            p_shadow.set_color(Color::from_rgba8(0, 0, 0, 95));
            p_shadow.anti_alias = true;
            if let Some(c) = PathBuilder::from_circle(px, py + 2.0 * s, 7.5 * s) {
                pixmap.fill_path(&c, &p_shadow, tiny_skia::FillRule::Winding, Transform::identity(), None);
            }

            let mut p_outer = Paint::default();
            p_outer.set_color(Color::from_rgba8(255, 255, 255, 255));
            p_outer.anti_alias = true;
            if let Some(c) = PathBuilder::from_circle(px, py - 8.0 * s, 9.0 * s) {
                pixmap.fill_path(&c, &p_outer, tiny_skia::FillRule::Winding, Transform::identity(), None);
            }

            let mut p_inner = Paint::default();
            p_inner.set_color(Color::from_rgba8(217, 72, 72, 255));
            p_inner.anti_alias = true;
            if let Some(c) = PathBuilder::from_circle(px, py - 8.0 * s, 6.2 * s) {
                pixmap.fill_path(&c, &p_inner, tiny_skia::FillRule::Winding, Transform::identity(), None);
            }
        }
    }
}

fn draw_vehicle_arrow(
    pixmap: &mut Pixmap,
    camera: &MapCamera,
    dark: bool,
    w: f32,
    h: f32,
) {
    let Some((sx, sy)) = camera.world_to_screen(camera.vehicle_wx, camera.vehicle_wy, w, h) else {
        return;
    };

    let s = (w / 540.0).clamp(0.75, 2.5);
    let heading_rel = (camera.vehicle_heading_deg - camera.bearing_deg) as f32;
    let xform = Transform::from_rotate(heading_rel).post_translate(sx, sy);

    // Soft radial Tesla blue positioning halo
    if let Some(shader) = RadialGradient::new(
        Point::from_xy(sx, sy),
        0.0,
        Point::from_xy(sx, sy),
        28.0 * s,
        vec![
            GradientStop::new(0.0, Color::from_rgba8(59, 130, 246, if dark { 115 } else { 85 })),
            GradientStop::new(1.0, Color::from_rgba8(59, 130, 246, 0)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) && let Some(halo) = PathBuilder::from_circle(sx, sy, 28.0 * s)
    {
        let mut paint = Paint::default();
        paint.shader = shader;
        pixmap.fill_path(&halo, &paint, tiny_skia::FillRule::Winding, Transform::identity(), None);
    }

    // Drop shadow under vehicle chevron
    let mut pb = PathBuilder::new();
    pb.move_to(0.0, -15.5 * s);
    pb.line_to(11.5 * s, 11.5 * s);
    pb.line_to(0.0, 6.0 * s);
    pb.line_to(-11.5 * s, 11.5 * s);
    pb.close();
    let Some(arrow_path) = pb.finish() else {
        return;
    };

    let mut shadow_paint = Paint::default();
    shadow_paint.set_color(Color::from_rgba8(0, 0, 0, 110));
    shadow_paint.anti_alias = true;
    let shadow_xform = Transform::from_rotate(heading_rel).post_translate(sx, sy + 3.0 * s);
    pixmap.fill_path(
        &arrow_path,
        &shadow_paint,
        tiny_skia::FillRule::Winding,
        shadow_xform,
        None,
    );

    // Cobalt fill + crisp white rim
    let mut fill_paint = Paint::default();
    fill_paint.set_color(Color::from_rgba8(59, 130, 246, 255));
    fill_paint.anti_alias = true;
    pixmap.fill_path(
        &arrow_path,
        &fill_paint,
        tiny_skia::FillRule::Winding,
        xform,
        None,
    );

    let mut border_paint = Paint::default();
    border_paint.set_color(Color::from_rgba8(255, 255, 255, 255));
    border_paint.anti_alias = true;
    let stroke = Stroke {
        width: 2.5 * s,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pixmap.stroke_path(&arrow_path, &border_paint, &stroke, xform, None);
}

fn draw_dropped_pin(
    pixmap: &mut Pixmap,
    camera: &MapCamera,
    lat: f64,
    lon: f64,
    w: f32,
    h: f32,
) {
    let (wx, wy) = lat_lon_to_world(lat, lon);
    let Some((px, py)) = camera.world_to_screen(wx, wy, w, h) else {
        return;
    };
    let s = (w / 540.0).clamp(0.75, 2.5);

    // Translucent ground ripple ring
    let mut ring_paint = Paint::default();
    ring_paint.set_color(Color::from_rgba8(245, 158, 11, 56));
    ring_paint.anti_alias = true;
    if let Some(ring) = PathBuilder::from_circle(px, py, 16.0 * s) {
        pixmap.fill_path(&ring, &ring_paint, tiny_skia::FillRule::Winding, Transform::identity(), None);
    }

    // Ground contact shadow
    let mut shadow_paint = Paint::default();
    shadow_paint.set_color(Color::from_rgba8(0, 0, 0, 115));
    shadow_paint.anti_alias = true;
    if let Some(c) = PathBuilder::from_circle(px, py + 1.5 * s, 5.5 * s) {
        pixmap.fill_path(&c, &shadow_paint, tiny_skia::FillRule::Winding, Transform::identity(), None);
    }

    // Crisp stem from head down to ground contact point
    let mut stem_pb = PathBuilder::new();
    stem_pb.move_to(px, py - 9.0 * s);
    stem_pb.line_to(px, py);
    if let Some(stem_path) = stem_pb.finish() {
        let mut stem_paint = Paint::default();
        stem_paint.set_color(Color::from_rgba8(255, 255, 255, 255));
        stem_paint.anti_alias = true;
        let stem_stroke = Stroke {
            width: 2.6 * s,
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&stem_path, &stem_paint, &stem_stroke, Transform::identity(), None);
    }

    // Pin head (white rim + amber-coral core)
    let head_y = py - 11.0 * s;
    let mut outer = Paint::default();
    outer.set_color(Color::from_rgba8(255, 255, 255, 255));
    outer.anti_alias = true;
    if let Some(c) = PathBuilder::from_circle(px, head_y, 9.5 * s) {
        pixmap.fill_path(&c, &outer, tiny_skia::FillRule::Winding, Transform::identity(), None);
    }
    let mut inner = Paint::default();
    inner.set_color(Color::from_rgba8(234, 88, 12, 255));
    inner.anti_alias = true;
    if let Some(c) = PathBuilder::from_circle(px, head_y, 6.4 * s) {
        pixmap.fill_path(&c, &inner, tiny_skia::FillRule::Winding, Transform::identity(), None);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_saved_place_markers(
    pixmap: &mut Pixmap,
    camera: &MapCamera,
    markers: &[SavedMapMarker],
    dropped_pin: Option<(f64, f64)>,
    route: Option<&ActiveRoute>,
    dark: bool,
    w: f32,
    h: f32,
) {
    let s = (w / 540.0).clamp(0.75, 2.5);
    let route_dest = route.map(|r| (r.dest_lat, r.dest_lon));

    for m in markers {
        if let Some((plat, plon)) = dropped_pin
            && haversine_meters(m.lat, m.lon, plat, plon) < 25.0
        {
            continue;
        }
        if let Some((dlat, dlon)) = route_dest
            && haversine_meters(m.lat, m.lon, dlat, dlon) < 25.0
        {
            continue;
        }
        let (wx, wy) = lat_lon_to_world(m.lat, m.lon);
        let Some((px, py)) = camera.world_to_screen(wx, wy, w, h) else {
            continue;
        };
        if px < -24.0 || px > w + 24.0 || py < -24.0 || py > h + 24.0 {
            continue;
        }

        let mut p_shadow = Paint::default();
        p_shadow.set_color(Color::from_rgba8(0, 0, 0, 110));
        p_shadow.anti_alias = true;
        if let Some(c) = PathBuilder::from_circle(px, py + 1.8 * s, 12.0 * s) {
            pixmap.fill_path(&c, &p_shadow, tiny_skia::FillRule::Winding, Transform::identity(), None);
        }

        let mut p_ring = Paint::default();
        p_ring.set_color(if dark {
            Color::from_rgba8(248, 250, 252, 235)
        } else {
            Color::from_rgba8(255, 255, 255, 255)
        });
        p_ring.anti_alias = true;
        if let Some(c) = PathBuilder::from_circle(px, py, 11.6 * s) {
            pixmap.fill_path(&c, &p_ring, tiny_skia::FillRule::Winding, Transform::identity(), None);
        }

        let fill_col = match m.kind {
            SavedMarkerKind::Home => Color::from_rgba8(217, 119, 6, 255),
            SavedMarkerKind::Work => Color::from_rgba8(37, 99, 235, 255),
            SavedMarkerKind::Favorite => Color::from_rgba8(234, 179, 8, 255),
        };
        let mut p_fill = Paint::default();
        p_fill.set_color(fill_col);
        p_fill.anti_alias = true;
        if let Some(c) = PathBuilder::from_circle(px, py, 9.6 * s) {
            pixmap.fill_path(&c, &p_fill, tiny_skia::FillRule::Winding, Transform::identity(), None);
        }

        let mut p_glyph = Paint::default();
        p_glyph.set_color(Color::from_rgba8(255, 255, 255, 255));
        p_glyph.anti_alias = true;
        match m.kind {
            SavedMarkerKind::Home => {
                let mut pb = PathBuilder::new();
                pb.move_to(px, py - 5.2 * s);
                pb.line_to(px + 5.2 * s, py - 0.6 * s);
                pb.line_to(px + 3.6 * s, py - 0.6 * s);
                pb.line_to(px + 3.6 * s, py + 4.4 * s);
                pb.line_to(px - 3.6 * s, py + 4.4 * s);
                pb.line_to(px - 3.6 * s, py - 0.6 * s);
                pb.line_to(px - 5.2 * s, py - 0.6 * s);
                pb.close();
                if let Some(path) = pb.finish() {
                    pixmap.fill_path(&path, &p_glyph, tiny_skia::FillRule::Winding, Transform::identity(), None);
                }
            }
            SavedMarkerKind::Work => {
                let mut pb = PathBuilder::new();
                pb.move_to(px - 4.8 * s, py - 2.0 * s);
                pb.line_to(px + 4.8 * s, py - 2.0 * s);
                pb.line_to(px + 4.8 * s, py + 4.2 * s);
                pb.line_to(px - 4.8 * s, py + 4.2 * s);
                pb.close();
                if let Some(path) = pb.finish() {
                    pixmap.fill_path(&path, &p_glyph, tiny_skia::FillRule::Winding, Transform::identity(), None);
                }
                let mut handle_pb = PathBuilder::new();
                handle_pb.move_to(px - 2.0 * s, py - 2.0 * s);
                handle_pb.line_to(px - 2.0 * s, py - 4.0 * s);
                handle_pb.line_to(px + 2.0 * s, py - 4.0 * s);
                handle_pb.line_to(px + 2.0 * s, py - 2.0 * s);
                if let Some(path) = handle_pb.finish() {
                    let st = Stroke {
                        width: 1.4 * s,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&path, &p_glyph, &st, Transform::identity(), None);
                }
            }
            SavedMarkerKind::Favorite => {
                let mut pb = PathBuilder::new();
                for i in 0..10 {
                    let r = if i % 2 == 0 { 5.4 * s } else { 2.3 * s };
                    let ang = -std::f32::consts::FRAC_PI_2
                        + (i as f32) * (std::f32::consts::PI / 5.0);
                    let x = px + r * ang.cos();
                    let y = py + r * ang.sin();
                    if i == 0 {
                        pb.move_to(x, y);
                    } else {
                        pb.line_to(x, y);
                    }
                }
                pb.close();
                if let Some(path) = pb.finish() {
                    pixmap.fill_path(&path, &p_glyph, tiny_skia::FillRule::Winding, Transform::identity(), None);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gx470_runtime::map_state::QueuedDestination;
    use gx470_runtime::map_state::build_offline_route;

    #[test]
    fn homography_world_screen_roundtrip_2d_and_3d() {
        for &tilt in &[0.0_f32, TILT_3D] {
            for &bearing in &[0.0_f64, 90.0, 215.0, 315.0] {
                let mut cam = MapCamera::default();
                cam.tilt = tilt;
                cam.bearing_deg = bearing;
                cam.anchor_y_frac = if tilt > 0.1 { ANCHOR_Y_3D } else { ANCHOR_Y_2D };

                for &(sx, sy) in &[(120.0, 180.0), (270.0, 500.0), (430.0, 720.0)] {
                    let (wx, wy) = cam.screen_to_world(sx, sy, 540.0, 800.0);
                    let (rx, ry) = cam
                        .world_to_screen(wx, wy, 540.0, 800.0)
                        .expect("visible point should invert cleanly");
                    assert!(
                        (rx - sx).abs() < 0.5 && (ry - sy).abs() < 0.5,
                        "roundtrip mismatch tilt={tilt} bearing={bearing}: ({sx},{sy}) -> ({rx},{ry})"
                    );
                }
            }
        }
    }

    #[test]
    fn camera_fit_route_centers_and_zooms_route() {
        let from = GpsFix {
            lat: 40.0150,
            lon: -105.2705,
            ..GpsFix::default()
        };
        let dest = QueuedDestination {
            id: "test".into(),
            name: "Flagstaff".into(),
            lat: 39.9968,
            lon: -105.3075,
            source: "test".into(),
            queued_at_ms: 0,
        };
        let route = build_offline_route(&from, &dest);
        let mut cam = MapCamera::default();
        cam.fit_route(&route, 540.0, 800.0);

        assert_eq!(cam.mode, CameraMode::RouteOverview);
        assert_eq!(cam.target_tilt, 0.0);
        assert_eq!(cam.target_bearing_deg, 0.0);
        assert!(cam.target_zoom >= 11.0 && cam.target_zoom <= 16.2);
    }

    #[test]
    fn pan_from_to_keeps_touched_point_locked_in_3d() {
        let mut cam = MapCamera::default();
        let (sx0, sy0) = (210.0_f32, 420.0_f32);
        let (sx1, sy1) = (310.0_f32, 510.0_f32);
        let before = cam.screen_to_world(sx0, sy0, 540.0, 800.0);
        cam.pan_from_to(sx0, sy0, sx1, sy1, 540.0, 800.0);
        let after = cam.screen_to_world(sx1, sy1, 540.0, 800.0);
        assert_eq!(cam.mode, CameraMode::FreePan);
        assert!(
            (before.0 - after.0).abs() < 1e-10 && (before.1 - after.1).abs() < 1e-10,
            "touched ground point drifted: before={before:?} after={after:?}"
        );
    }

    #[test]
    fn long_coast_to_coast_polyline_decimates_and_clips_cleanly() {
        let coords: Vec<[f64; 2]> = (0..30_000)
            .map(|i| {
                let t = i as f64 / 29_999.0;
                [-122.4 + t * 48.0, 37.7 + (t * 6.0).sin() * 2.5]
            })
            .collect();
        let worlds: Vec<(f64, f64)> = coords
            .iter()
            .map(|c| lat_lon_to_world(c[1], c[0]))
            .collect();

        // Zoomed out overview (4.5) across the whole US
        let mut cam = MapCamera::default();
        let (cwx, cwy) = lat_lon_to_world(39.0, -98.4);
        cam.center_wx = cwx;
        cam.center_wy = cwy;
        cam.zoom = 4.5;
        cam.bearing_deg = 0.0;
        let segs_overview = project_clipped_polyline(&cam, &worlds, 1080.0, 1480.0);
        let verts_overview: usize = segs_overview.iter().map(Vec::len).sum();
        assert!(verts_overview >= 2 && verts_overview < 600, "unexpected overview vertex count: {verts_overview}");

        // Zoomed in on Boulder/start neighborhood (16.0)
        cam.center_wx = worlds[0].0;
        cam.center_wy = worlds[0].1;
        cam.zoom = 16.0;
        let segs_street = project_clipped_polyline(&cam, &worlds, 1080.0, 1480.0);
        let verts_street: usize = segs_street.iter().map(Vec::len).sum();
        assert!(verts_street >= 2 && verts_street < 600, "unexpected street vertex count: {verts_street}");

        let route = ActiveRoute {
            destination_name: "NYC".into(),
            distance_m: 4_500_000.0,
            eta_minutes: 2500,
            next_maneuver: "East".into(),
            next_street: "I-80".into(),
            coordinates: coords,
            duration_s: 150_000.0,
            next_icon: "straight".into(),
            next_turn_distance_m: 500.0,
            then_maneuver: String::new(),
            then_icon: String::new(),
            steps: Vec::new(),
            is_offline: false,
            ..ActiveRoute::default()
        };
        let index = RouteIndex::build(&route);
        let mut pm = Pixmap::new(540, 740).expect("pixmap");
        draw_route_overlay(&mut pm, &cam, &route, Some(&index), 0, true, 540.0, 740.0);
    }

    #[test]
    fn adaptive_zoom_pulls_out_at_highway_speed_and_zooms_in_for_turns() {
        let city = MapCamera::compute_adaptive_zoom(20.0, None, false);
        let hwy = MapCamera::compute_adaptive_zoom(65.0, None, false);
        assert!(city > hwy + 1.0, "expected city={city} > hwy={hwy} + 1.0");
        let turn_close = MapCamera::compute_adaptive_zoom(60.0, Some(80.0), true);
        assert!(
            turn_close > hwy + 1.2,
            "expected close maneuver zoom={turn_close} > highway cruise={hwy}"
        );
    }

    #[test]
    fn road_snapped_target_locks_vehicle_to_route_until_released() {
        let mut cam = MapCamera::default();
        let gps = GpsFix {
            lat: 40.0155,
            lon: -105.2780,
            heading_deg: Some(15.0),
            ..GpsFix::default()
        };
        let (expected_wx, expected_wy) = lat_lon_to_world(40.0160, -105.2750);
        cam.set_nav_dynamics(35.0, Some(400.0), true, Some((40.0160, -105.2750, 90.0)));
        cam.tick(0.05, &gps, (540.0, 800.0));
        assert!((cam.target_wx - expected_wx).abs() < 1e-10);
        assert!((cam.target_wy - expected_wy).abs() < 1e-10);
        assert!((cam.target_bearing_deg - 90.0).abs() < 1e-6);

        cam.set_nav_dynamics(0.0, None, false, None);
        cam.tick(0.05, &gps, (540.0, 800.0));
        let (raw_wx, raw_wy) = lat_lon_to_world(gps.lat, gps.lon);
        assert!((cam.target_wx - raw_wx).abs() < 1e-10);
        assert!((cam.target_wy - raw_wy).abs() < 1e-10);
    }

    #[test]
    fn traffic_congestion_overlay_renders_mixed_severity_runs() {
        let coords = vec![
            [-105.284, 40.015],
            [-105.280, 40.015],
            [-105.276, 40.015],
            [-105.272, 40.015],
        ];
        let route = ActiveRoute {
            destination_name: "Boulder".into(),
            distance_m: 1200.0,
            eta_minutes: 4,
            next_maneuver: "Continue".into(),
            next_street: "Arapahoe Rd".into(),
            coordinates: coords,
            duration_s: 240.0,
            segment_congestion: vec![0, 1, 2],
            ..ActiveRoute::default()
        };
        let mut cam = MapCamera::default();
        let (cw, cy) = lat_lon_to_world(40.015, -105.278);
        cam.center_wx = cw;
        cam.center_wy = cy;
        cam.zoom = 15.0;
        cam.bearing_deg = 0.0;
        cam.tilt = 0.0;

        let mut pm = Pixmap::new(540, 540).expect("pixmap");
        let idx = RouteIndex::build(&route);
        draw_route_overlay(&mut pm, &cam, &route, Some(&idx), 0, true, 540.0, 540.0);

        // Probe just off the 76px directional chevron interval on moderate amber & heavy red segments
        let (m_wx, m_wy) = lat_lon_to_world(40.015, -105.2790);
        let (mx, my) = cam.world_to_screen(m_wx, m_wy, 540.0, 540.0).expect("mod");
        let mod_px = pm.pixel(mx as u32, my as u32).expect("mod px");
        assert!(
            mod_px.red() > 200 && mod_px.green() > 110 && mod_px.blue() < 40,
            "expected amber pixel at ({mx},{my}), got {mod_px:?}"
        );

        let (h_wx, h_wy) = lat_lon_to_world(40.015, -105.2735);
        let (hx, hy) = cam.world_to_screen(h_wx, h_wy, 540.0, 540.0).expect("heavy");
        let hvy_px = pm.pixel(hx as u32, hy as u32).expect("heavy px");
        assert!(
            hvy_px.red() > 200 && hvy_px.green() < 90 && hvy_px.blue() < 90,
            "expected red pixel at ({hx},{hy}), got {hvy_px:?}"
        );
    }

    #[test]
    fn saved_place_markers_render_home_work_and_favorite() {
        let mut cam = MapCamera::default();
        let (cw, cy) = lat_lon_to_world(40.015, -105.278);
        cam.center_wx = cw;
        cam.center_wy = cy;
        cam.zoom = 15.0;
        cam.bearing_deg = 0.0;
        cam.tilt = 0.0;

        let markers = [
            SavedMapMarker {
                kind: SavedMarkerKind::Home,
                lat: 40.016,
                lon: -105.280,
            },
            SavedMapMarker {
                kind: SavedMarkerKind::Work,
                lat: 40.015,
                lon: -105.278,
            },
            SavedMapMarker {
                kind: SavedMarkerKind::Favorite,
                lat: 40.014,
                lon: -105.276,
            },
        ];
        let mut pm = Pixmap::new(540, 540).expect("pixmap");
        draw_saved_place_markers(&mut pm, &cam, &markers, None, None, true, 540.0, 540.0);

        let check_color = |lat: f64, lon: f64, pred: &dyn Fn(u8, u8, u8) -> bool, label: &str| {
            let (wx, wy) = lat_lon_to_world(lat, lon);
            let (sx, sy) = cam.world_to_screen(wx, wy, 540.0, 540.0).expect(label);
            let mut found = false;
            for dx in -8..=8i32 {
                for dy in -8..=8i32 {
                    let px = pm
                        .pixel((sx as i32 + dx).max(0) as u32, (sy as i32 + dy).max(0) as u32)
                        .expect("px");
                    if pred(px.red(), px.green(), px.blue()) {
                        found = true;
                        break;
                    }
                }
            }
            assert!(found, "expected {label} colored marker pixels near ({sx},{sy})");
        };

        check_color(40.016, -105.280, &|r, g, b| r > 180 && g > 90 && b < 40, "Home amber");
        check_color(40.015, -105.278, &|r, g, b| b > 190 && g > 70 && r < 70, "Work blue");
        check_color(40.014, -105.276, &|r, g, b| r > 200 && g > 150 && b < 40, "Favorite gold");
    }
}
