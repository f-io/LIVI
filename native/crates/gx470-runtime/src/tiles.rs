// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{Semaphore, broadcast};
use tracing::debug;

const MAX_MERCATOR_LAT: f64 = 85.051_128_78;
const MAX_MEM_TILES: usize = 384;
const RETRY_COOLDOWN: Duration = Duration::from_secs(30);

/// Map tile styles supported by the native renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TileStyle {
    VectorDark,
    VectorDarkLabels,
    VectorLight,
    VectorLightLabels,
    Satellite,
    SatelliteLabels,
    Topo,
}

impl TileStyle {
    pub fn cache_key_for(self, mapbox: bool) -> &'static str {
        if mapbox {
            match self {
                Self::VectorDark => "mb-dark-v11-2x",
                Self::VectorLight => "mb-light-v11-2x",
                Self::Satellite => "mb-sat-streets-2x",
                Self::Topo => "mb-outdoors-2x",
                Self::VectorDarkLabels => "esri-dark-ref",
                Self::VectorLightLabels => "esri-light-ref",
                Self::SatelliteLabels => "esri-trans",
            }
        } else {
            match self {
                Self::VectorDark => "esri-dark-base-v2",
                Self::VectorDarkLabels => "esri-dark-ref",
                Self::VectorLight => "esri-light-base",
                Self::VectorLightLabels => "esri-light-ref",
                Self::Satellite => "esri-sat",
                Self::SatelliteLabels => "esri-trans",
                Self::Topo => "esri-topo",
            }
        }
    }

    pub fn cache_key(self) -> &'static str {
        self.cache_key_for(false)
    }

    pub fn max_zoom_for(self, mapbox: bool) -> u8 {
        if mapbox {
            match self {
                Self::VectorDark | Self::VectorLight | Self::Satellite | Self::Topo => 18,
                Self::VectorDarkLabels | Self::VectorLightLabels | Self::SatelliteLabels => 16,
            }
        } else {
            match self {
                Self::VectorDark
                | Self::VectorDarkLabels
                | Self::VectorLight
                | Self::VectorLightLabels
                | Self::SatelliteLabels => 16,
                Self::Satellite | Self::Topo => 18,
            }
        }
    }

    pub fn max_zoom(self) -> u8 {
        self.max_zoom_for(false)
    }

    pub fn url_for(self, z: u8, x: u32, y: u32, mapbox_token: Option<&str>) -> String {
        if let Some(token) = mapbox_token.map(str::trim).filter(|t| !t.is_empty())
            && let Some(mb_style) = match self {
                Self::VectorDark => Some("dark-v11"),
                Self::VectorLight => Some("light-v11"),
                Self::Satellite => Some("satellite-streets-v12"),
                Self::Topo => Some("outdoors-v12"),
                Self::VectorDarkLabels | Self::VectorLightLabels | Self::SatelliteLabels => None,
            }
        {
            return format!(
                "https://api.mapbox.com/styles/v1/mapbox/{mb_style}/tiles/256/{z}/{x}/{y}@2x?access_token={token}"
            );
        }
        let svc = match self {
            Self::VectorDark => "Canvas/World_Dark_Gray_Base",
            Self::VectorDarkLabels => "Canvas/World_Dark_Gray_Reference",
            Self::VectorLight => "Canvas/World_Light_Gray_Base",
            Self::VectorLightLabels => "Canvas/World_Light_Gray_Reference",
            Self::Satellite => "World_Imagery",
            Self::SatelliteLabels => "Reference/World_Transportation",
            Self::Topo => "World_Topo_Map",
        };
        format!(
            "https://server.arcgisonline.com/ArcGIS/rest/services/{svc}/MapServer/tile/{z}/{y}/{x}"
        )
    }

    pub fn url(self, z: u8, x: u32, y: u32) -> String {
        self.url_for(z, x, y, None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    pub style: TileStyle,
    pub z: u8,
    pub x: u32,
    pub y: u32,
}

/// Decoded straight-alpha RGBA8 raster tile.
#[derive(Clone)]
pub struct DecodedTile {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
    pub has_opaque_pixels: bool,
}

/// Converts `(lat, lon)` to normalized Web Mercator world coordinates `(wx, wy) in [0, 1]`.
pub fn lat_lon_to_world(lat: f64, lon: f64) -> (f64, f64) {
    let clamped_lat = lat.clamp(-MAX_MERCATOR_LAT, MAX_MERCATOR_LAT);
    let wx = ((lon + 180.0) / 360.0).rem_euclid(1.0);
    let lat_rad = clamped_lat.to_radians();
    let sin_lat = lat_rad.sin();
    let wy = 0.5 - ((1.0 + sin_lat) / (1.0 - sin_lat)).ln() / (4.0 * PI);
    (wx, wy.clamp(0.0, 1.0))
}

/// Converts normalized Web Mercator world coordinates `(wx, wy)` back to `(lat, lon)`.
pub fn world_to_lat_lon(wx: f64, wy: f64) -> (f64, f64) {
    let lon = wx.rem_euclid(1.0) * 360.0 - 180.0;
    let n = PI - 2.0 * PI * wy.clamp(0.0, 1.0);
    let lat = (0.5 * (n.exp() - (-n).exp())).atan().to_degrees();
    (lat, lon)
}

struct CacheEntry {
    tile: DecodedTile,
    last_used: u64,
}

struct TileCacheInner {
    mem: HashMap<TileKey, CacheEntry>,
    access_tick: u64,
    in_flight: HashSet<TileKey>,
    failed_at: HashMap<TileKey, Instant>,
}

/// Non-blocking RAM + disk tile cache backed by Mapbox `@2x` navigation styles or Esri ArcGIS.
pub struct TileCache {
    cache_dir: PathBuf,
    mapbox_token: Option<Arc<String>>,
    inner: Arc<Mutex<TileCacheInner>>,
    fetch_sem: Arc<Semaphore>,
    client: reqwest::Client,
    tile_ready_tx: broadcast::Sender<TileKey>,
}

impl Default for TileCache {
    fn default() -> Self {
        let dir = std::env::var("GX470_TILE_CACHE_DIR")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
                PathBuf::from(home).join(".cache/gx470/tiles")
            });
        Self::new(dir)
    }
}

impl TileCache {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self::new_with_mapbox(cache_dir, std::env::var("GX470_MAPBOX_TOKEN").ok())
    }

    pub fn new_with_mapbox(cache_dir: PathBuf, mapbox_token: Option<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(6))
            .user_agent("GX470-OS/1.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let (tile_ready_tx, _) = broadcast::channel(256);
        let cleaned_token = mapbox_token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .map(Arc::new);
        Self {
            cache_dir,
            mapbox_token: cleaned_token,
            inner: Arc::new(Mutex::new(TileCacheInner {
                mem: HashMap::new(),
                access_tick: 0,
                in_flight: HashSet::new(),
                failed_at: HashMap::new(),
            })),
            fetch_sem: Arc::new(Semaphore::new(16)),
            client,
            tile_ready_tx,
        }
    }

    pub fn uses_mapbox(&self) -> bool {
        self.mapbox_token.is_some()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<TileKey> {
        self.tile_ready_tx.subscribe()
    }

    pub fn insert_for_test(&self, key: TileKey, tile: DecodedTile) {
        let mut guard = self.inner.lock().expect("tile cache lock");
        Self::insert_locked(&mut guard, key, tile);
    }

    fn insert_locked(inner: &mut TileCacheInner, key: TileKey, tile: DecodedTile) {
        inner.access_tick += 1;
        let tick = inner.access_tick;
        inner.mem.insert(
            key,
            CacheEntry {
                tile,
                last_used: tick,
            },
        );
        if inner.mem.len() > MAX_MEM_TILES {
            let excess = inner.mem.len() - MAX_MEM_TILES;
            let mut entries: Vec<(TileKey, u64)> =
                inner.mem.iter().map(|(k, v)| (*k, v.last_used)).collect();
            entries.sort_by_key(|(_, tick)| *tick);
            for (old_key, _) in entries.into_iter().take(excess) {
                inner.mem.remove(&old_key);
            }
        }
    }

    fn lookup_locked(
        guard: &mut TileCacheInner,
        tick: u64,
        key: TileKey,
    ) -> Option<(DecodedTile, f32, f32, f32)> {
        if let Some(entry) = guard.mem.get_mut(&key) {
            entry.last_used = tick;
            return Some((entry.tile.clone(), 0.0, 0.0, 1.0));
        }

        for dz in 1..=4u8 {
            if key.z < dz {
                break;
            }
            let pkey = TileKey {
                style: key.style,
                z: key.z - dz,
                x: key.x >> dz,
                y: key.y >> dz,
            };
            if let Some(entry) = guard.mem.get_mut(&pkey) {
                entry.last_used = tick;
                let tiles_across = 1u32 << dz;
                let sub_scale = 1.0 / (tiles_across as f32);
                let mask = tiles_across - 1;
                let sub_u0 = ((key.x & mask) as f32) * sub_scale;
                let sub_v0 = ((key.y & mask) as f32) * sub_scale;
                return Some((entry.tile.clone(), sub_u0, sub_v0, sub_scale));
            }
        }
        None
    }

    /// Returns an exact cached tile `(tile, 0.0, 0.0, 1.0)` or walks up to 4 parent zoom levels
    /// returning `(parent_tile, sub_u0, sub_v0, sub_scale)` so zooming/panning never flashes blank.
    pub fn get_or_parent(&self, key: TileKey) -> Option<(DecodedTile, f32, f32, f32)> {
        let mut guard = self.inner.lock().expect("tile cache lock");
        guard.access_tick += 1;
        let tick = guard.access_tick;
        Self::lookup_locked(&mut guard, tick, key)
    }

    /// Resolves a batch of tile keys under a single mutex acquisition for zero lock contention during rendering.
    pub fn resolve_batch(&self, keys: &[TileKey]) -> Vec<Option<(DecodedTile, f32, f32, f32)>> {
        let mut guard = self.inner.lock().expect("tile cache lock");
        guard.access_tick += 1;
        let tick = guard.access_tick;
        keys.iter()
            .map(|&k| Self::lookup_locked(&mut guard, tick, k))
            .collect()
    }

    /// Schedules an asynchronous disk-or-HTTP fetch for `key` if not already cached or in flight.
    pub fn request_tile(&self, rt: &tokio::runtime::Handle, key: TileKey) {
        let uses_mapbox = self.uses_mapbox();
        if key.z > key.style.max_zoom_for(uses_mapbox) {
            return;
        }
        let max_coord = 1u32.checked_shl(u32::from(key.z)).unwrap_or(1);
        if key.x >= max_coord || key.y >= max_coord {
            return;
        }

        {
            let mut guard = self.inner.lock().expect("tile cache lock");
            if guard.mem.contains_key(&key) || guard.in_flight.contains(&key) {
                return;
            }
            if let Some(&failed_at) = guard.failed_at.get(&key)
                && failed_at.elapsed() < RETRY_COOLDOWN
            {
                return;
            }
            guard.in_flight.insert(key);
        }

        let inner = self.inner.clone();
        let sem = self.fetch_sem.clone();
        let client = self.client.clone();
        let tx = self.tile_ready_tx.clone();
        let mapbox_token = self.mapbox_token.clone();
        let disk_path = self
            .cache_dir
            .join(key.style.cache_key_for(uses_mapbox))
            .join(key.z.to_string())
            .join(key.x.to_string())
            .join(format!("{}.tile", key.y));

        rt.spawn(async move {
            let result =
                fetch_or_load_tile(&client, &sem, &disk_path, key, mapbox_token).await;
            {
                let mut guard = inner.lock().expect("tile cache lock");
                guard.in_flight.remove(&key);
                match result {
                    Ok(tile) => {
                        guard.failed_at.remove(&key);
                        Self::insert_locked(&mut guard, key, tile);
                        let _ = tx.send(key);
                    }
                    Err(err) => {
                        debug!(?key, %err, "Tile fetch failed");
                        guard.failed_at.insert(key, Instant::now());
                    }
                }
            }
        });
    }

    /// Computes a compact deduplicated list of corridor tile keys along `coords` for offline resilience.
    pub fn corridor_tile_keys(
        coords: &[[f64; 2]],
        style: TileStyle,
        uses_mapbox: bool,
    ) -> Vec<TileKey> {
        if coords.is_empty() {
            return Vec::new();
        }
        let max_z = style.max_zoom_for(uses_mapbox);
        let mut keys = Vec::new();
        let mut seen = HashSet::new();

        let mut push_coord = |lon: f64, lat: f64, z: u8| -> bool {
            let z = z.min(max_z).max(3);
            let (wx, wy) = lat_lon_to_world(lat, lon);
            let n = (1u32 << z) as f64;
            let tx = (wx * n).floor().clamp(0.0, n - 1.0) as u32;
            let ty = (wy * n).floor().clamp(0.0, n - 1.0) as u32;
            let key = TileKey {
                style,
                z,
                x: tx,
                y: ty,
            };
            if keys.len() < 48 && seen.insert(key) {
                keys.push(key);
            }
            keys.len() >= 48
        };

        let stride = (coords.len() / 24).max(1);
        for pt in coords.iter().step_by(stride) {
            if push_coord(pt[0], pt[1], 12) || push_coord(pt[0], pt[1], 14) {
                break;
            }
        }
        if let Some(first) = coords.first() {
            push_coord(first[0], first[1], 15);
        }
        if let Some(last) = coords.last() {
            push_coord(last[0], last[1], 15);
        }
        keys
    }

    /// Prefetches up to 48 corridor tiles into RAM/disk cache when starting a route.
    pub fn prefetch_route_corridor(
        &self,
        rt: &tokio::runtime::Handle,
        coords: &[[f64; 2]],
        style: TileStyle,
    ) {
        let keys = Self::corridor_tile_keys(coords, style, self.uses_mapbox());
        if keys.is_empty() {
            return;
        }
        let resolved = self.resolve_batch(&keys);
        for (key, res) in keys.into_iter().zip(resolved) {
            if res.as_ref().is_none_or(|(_, _, _, sc)| *sc < 0.99) {
                self.request_tile(rt, key);
            }
        }
    }
}

async fn fetch_or_load_tile(
    client: &reqwest::Client,
    sem: &Semaphore,
    disk_path: &PathBuf,
    key: TileKey,
    mapbox_token: Option<Arc<String>>,
) -> Result<DecodedTile, String> {
    let uses_mapbox = mapbox_token.is_some();
    if let Ok(bytes) = tokio::fs::read(disk_path).await {
        let style = key.style;
        if let Ok(Ok(decoded)) =
            tokio::task::spawn_blocking(move || decode_tile_bytes(style, &bytes, uses_mapbox))
                .await
        {
            return Ok(decoded);
        }
    }

    let _permit = sem
        .acquire()
        .await
        .map_err(|e| format!("semaphore error: {e}"))?;

    let url = key
        .style
        .url_for(key.z, key.x, key.y, mapbox_token.as_deref().map(String::as_str));
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("http get: {}", e.without_url()))?;

    if !resp.status().is_success() {
        return Err(format!("http status {}", resp.status()));
    }

    let bytes = resp.bytes().await.map_err(|e| format!("read bytes: {e}"))?;
    let style = key.style;
    let decoded = tokio::task::spawn_blocking({
        let raw = bytes.clone();
        move || decode_tile_bytes(style, &raw, uses_mapbox)
    })
    .await
    .map_err(|e| format!("decode join: {e}"))??;

    if let Some(parent) = disk_path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    let tmp = disk_path.with_extension("tmp");
    if tokio::fs::write(&tmp, &bytes).await.is_ok() {
        let _ = tokio::fs::rename(&tmp, disk_path).await;
    }

    Ok(decoded)
}

fn grade_tesla_night_pixel(px: &mut [u8]) {
    let r = f32::from(px[0]);
    let g = f32::from(px[1]);
    let b = f32::from(px[2]);
    let l = 0.299 * r + 0.587 * g + 0.114 * b;
    let tl = if l <= 62.0 {
        12.0 + (l / 62.0) * 14.0
    } else if l <= 118.0 {
        26.0 + ((l - 62.0) / 56.0) * 50.0
    } else {
        76.0 + ((l - 118.0) / 110.0).min(1.0) * 168.0
    };

    if l < 1.0 {
        px[0] = (tl * 0.91).clamp(0.0, 255.0) as u8;
        px[1] = (tl * 0.97).clamp(0.0, 255.0) as u8;
        px[2] = (tl * 1.09).clamp(0.0, 255.0) as u8;
    } else {
        let scale = tl / l;
        px[0] = (r * scale * 0.91).clamp(0.0, 255.0) as u8;
        px[1] = (g * scale * 0.97).clamp(0.0, 255.0) as u8;
        px[2] = (b * scale * 1.09).clamp(0.0, 255.0) as u8;
    }
}

/// Shifts neutral `mapbox/dark-v11` into cool Tesla obsidian while preserving sharp label halos.
fn grade_mapbox_dark_pixel(px: &mut [u8]) {
    let r = f32::from(px[0]);
    let g = f32::from(px[1]);
    let b = f32::from(px[2]);
    let l = 0.299 * r + 0.587 * g + 0.114 * b;
    let (tl, cr, cg, cb) = if l <= 18.0 {
        (l * 0.78, 0.93, 0.97, 1.05)
    } else if l <= 44.0 {
        let t = (l - 18.0) / 26.0;
        (14.0 + t * 11.0, 0.91, 0.97, 1.09)
    } else if l <= 105.0 {
        let t = (l - 44.0) / 61.0;
        (25.0 + t * 63.0, 0.91, 0.97, 1.10)
    } else {
        let t = ((l - 105.0) / 135.0).min(1.0);
        (88.0 + t * 148.0, 0.96, 0.98, 1.03)
    };
    if l < 1.0 {
        px[0] = (tl * cr).clamp(0.0, 255.0) as u8;
        px[1] = (tl * cg).clamp(0.0, 255.0) as u8;
        px[2] = (tl * cb).clamp(0.0, 255.0) as u8;
    } else {
        let scale = tl / l;
        px[0] = (r * scale * cr).clamp(0.0, 255.0) as u8;
        px[1] = (g * scale * cg).clamp(0.0, 255.0) as u8;
        px[2] = (b * scale * cb).clamp(0.0, 255.0) as u8;
    }
}

/// Edge-thresholded 3x3 micro-unsharp mask run once at decode time to crisp JPEG street labels.
fn apply_micro_sharpen(rgba: &mut [u8], w: usize, h: usize, amount: f32, threshold: i32) {
    if w < 3 || h < 3 {
        return;
    }
    let src = rgba.to_vec();
    let stride = w * 4;
    for y in 1..(h - 1) {
        let row = y * stride;
        for x in 1..(w - 1) {
            let base = row + x * 4;
            for ch in 0..3 {
                let idx = base + ch;
                let center = i32::from(src[idx]);
                let avg = (i32::from(src[idx - 4])
                    + i32::from(src[idx + 4])
                    + i32::from(src[idx - stride])
                    + i32::from(src[idx + stride]))
                    >> 2;
                let diff = center - avg;
                if diff.abs() > threshold {
                    rgba[idx] = (center as f32 + diff as f32 * amount)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

fn decode_tile_bytes(style: TileStyle, bytes: &[u8], mapbox: bool) -> Result<DecodedTile, String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("image decode: {e}"))?;
    let mut rgba8 = img.to_rgba8();
    let (width, height) = rgba8.dimensions();
    if width == 0 || height == 0 {
        return Err("empty tile image".to_string());
    }
    if mapbox {
        if matches!(style, TileStyle::VectorDark) {
            for px in rgba8.as_mut().chunks_exact_mut(4) {
                grade_mapbox_dark_pixel(px);
            }
        }
    } else {
        match style {
            TileStyle::VectorDark => {
                for px in rgba8.as_mut().chunks_exact_mut(4) {
                    grade_tesla_night_pixel(px);
                }
                apply_micro_sharpen(rgba8.as_mut(), width as usize, height as usize, 0.45, 6);
            }
            TileStyle::VectorLight | TileStyle::Topo => {
                apply_micro_sharpen(rgba8.as_mut(), width as usize, height as usize, 0.45, 6);
            }
            TileStyle::VectorDarkLabels => {
                for px in rgba8.as_mut().chunks_exact_mut(4) {
                    if px[3] > 0 {
                        px[0] = (f32::from(px[0]) * 1.25).clamp(0.0, 255.0) as u8;
                        px[1] = (f32::from(px[1]) * 1.25).clamp(0.0, 255.0) as u8;
                        px[2] = (f32::from(px[2]) * 1.25).clamp(0.0, 255.0) as u8;
                    }
                }
            }
            TileStyle::VectorLightLabels | TileStyle::SatelliteLabels | TileStyle::Satellite => {}
        }
    }

    // Premultiply overlay labels so bilinear sampling never bleeds dark fringes from empty pixels.
    if matches!(
        style,
        TileStyle::VectorDarkLabels | TileStyle::VectorLightLabels | TileStyle::SatelliteLabels
    ) {
        for px in rgba8.as_mut().chunks_exact_mut(4) {
            let a = u16::from(px[3]);
            if a == 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
            } else if a < 255 {
                px[0] = ((u16::from(px[0]) * a + 127) / 255) as u8;
                px[1] = ((u16::from(px[1]) * a + 127) / 255) as u8;
                px[2] = ((u16::from(px[2]) * a + 127) / 255) as u8;
            }
        }
    }

    let has_opaque_pixels = rgba8.as_raw().chunks_exact(4).any(|px| px[3] > 0);
    Ok(DecodedTile {
        width,
        height,
        rgba: Arc::new(rgba8.into_raw()),
        has_opaque_pixels,
    })
}
