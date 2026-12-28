// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_base::hex::rgb;
use livi_core_proto::config::{Config, HandDriveType};
use livi_core_proto::state::Screen;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Projection,
    Media,
    Dashboard,
    Camera,
    Settings,
}

pub const TABS: [Tab; 5] = [
    Tab::Projection,
    Tab::Media,
    Tab::Dashboard,
    Tab::Camera,
    Tab::Settings,
];

impl Tab {
    pub fn path(self) -> &'static str {
        match self {
            Self::Projection => "/",
            Self::Media => "/media",
            Self::Dashboard => "/dashboard",
            Self::Camera => "/camera",
            Self::Settings => "/settings",
        }
    }

    pub fn shown(self, config: &Config, screen: Screen) -> bool {
        match self {
            Self::Projection | Self::Settings => screen == Screen::Main,
            Self::Media => *config.media.get(screen),
            Self::Dashboard => *config.dashboard.get(screen),
            Self::Camera => *config.camera.get(screen) && !config.camera_id.is_empty(),
        }
    }

    fn holds(self, path: &str) -> bool {
        path.strip_prefix(self.path())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub tabs: Vec<Tab>,
    pub right_hand: bool,
    pub dark: bool,
    pub primary: Option<[u8; 3]>,
    pub highlight: Option<[u8; 3]>,
    pub background: Option<[u8; 3]>,
    pub text: Option<[u8; 3]>,
    pub zoom: f32,
    pub stream: (i32, i32),
    pub language: String,
}

pub fn tabs(config: &Config, screen: Screen) -> Vec<Tab> {
    TABS.into_iter()
        .filter(|t| t.shown(config, screen))
        .collect()
}

pub fn start_path<'a>(config: &Config, wanted: &'a str) -> &'a str {
    if tabs(config, Screen::Main).iter().any(|t| t.holds(wanted)) {
        wanted
    } else {
        Tab::Projection.path()
    }
}

pub const MIN_UI_HEIGHT: f32 = 292.0;

pub const REFERENCE_PPI: f32 = 140.0;

pub fn dpi_scale((w, h): (f32, f32), screen_mm: Option<(u32, u32)>) -> f32 {
    let Some((w_mm, h_mm)) = screen_mm else {
        return 1.0;
    };
    let inches = (w_mm as f32).hypot(h_mm as f32) / 25.4;
    let ppi = w.hypot(h) / inches;
    ((ppi / REFERENCE_PPI * 4.0).round() / 4.0).clamp(1.0, 3.0)
}

pub fn ui_scale(base: f32, zoom: f32, physical_height: f32) -> f32 {
    let height = physical_height / base.max(f32::EPSILON);
    let fit = if height > 0.0 {
        (height / MIN_UI_HEIGHT).min(1.0)
    } else {
        1.0
    };
    base * zoom * fit
}

pub fn whole_scale(scale: f32, (w, h): (u32, u32)) -> f32 {
    let back = |s: f32, n: u32| (n as f32 / s * s) as u32 == n;
    let mut s = scale;
    for _ in 0..64 {
        if back(s, w) && back(s, h) {
            return s;
        }
        s = s.next_down();
    }
    scale
}

pub fn look(config: &Config) -> Look {
    let dark = config.dark_mode;
    let pick = |on_dark: &Option<String>, on_light: &Option<String>| {
        if dark { on_dark } else { on_light }
            .as_deref()
            .and_then(rgb)
    };
    let positive = |v: u32, fallback: i32| if v > 0 { v as i32 } else { fallback };
    Look {
        tabs: tabs(config, Screen::Main),
        right_hand: config.hand == HandDriveType::Rhd,
        dark,
        primary: pick(&config.primary_color_dark, &config.primary_color_light),
        highlight: pick(&config.highlight_color_dark, &config.highlight_color_light),
        background: pick(
            &config.background_color_dark,
            &config.background_color_light,
        ),
        text: pick(&config.text_color_dark, &config.text_color_light),
        zoom: if config.ui_zoom_percent > 0 {
            config.ui_zoom_percent as f32 / 100.0
        } else {
            1.0
        },
        stream: (
            positive(config.projection_width, 1280),
            positive(config.projection_height, 720),
        ),
        language: config.language.clone(),
    }
}

#[cfg(test)]
mod tests {
    use livi_core_proto::config::defaults;

    use super::*;

    #[test]
    fn tabs_follow_the_config() {
        let mut config = defaults();
        config.dashboard.main = false;
        config.media.main = true;
        config.camera.main = true;
        config.camera_id.clear();
        assert_eq!(
            tabs(&config, Screen::Main),
            vec![Tab::Projection, Tab::Media, Tab::Settings]
        );
        config.dashboard.main = true;
        config.camera_id = "cam0".into();
        assert_eq!(
            tabs(&config, Screen::Main),
            vec![
                Tab::Projection,
                Tab::Media,
                Tab::Dashboard,
                Tab::Camera,
                Tab::Settings
            ]
        );
    }

    #[test]
    fn the_other_screens_show_only_what_is_routed_there() {
        let mut config = defaults();
        config.media.aux = true;
        config.dashboard.aux = false;
        config.camera.aux = true;
        config.camera_id.clear();
        assert_eq!(tabs(&config, Screen::Aux), vec![Tab::Media]);
        config.dashboard.aux = true;
        config.camera_id = "cam0".into();
        assert_eq!(
            tabs(&config, Screen::Aux),
            vec![Tab::Media, Tab::Dashboard, Tab::Camera]
        );
    }

    #[test]
    fn a_start_page_without_its_tab_falls_back_home() {
        let mut config = defaults();
        config.media.main = true;
        config.dashboard.main = false;
        assert_eq!(start_path(&config, "/media/cd"), "/media/cd");
        assert_eq!(start_path(&config, "/"), "/");
        assert_eq!(start_path(&config, "/dashboard"), "/");
        config.media.main = false;
        assert_eq!(start_path(&config, "/media/cd"), "/");
    }

    #[test]
    fn the_scale_zooms_and_shrinks_below_the_minimum_height() {
        assert_eq!(ui_scale(2.0, 1.0, 1440.0), 2.0);
        assert_eq!(ui_scale(1.0, 1.5, 1440.0), 1.5);
        assert_eq!(ui_scale(1.0, 0.8, 720.0), 0.8);
        assert_eq!(ui_scale(1.0, 1.0, 146.0), 0.5);
        assert_eq!(ui_scale(2.0, 1.0, 292.0), 1.0);
        assert_eq!(ui_scale(1.0, 1.0, 0.0), 1.0);
    }

    #[test]
    fn the_scale_keeps_the_physical_size_whole() {
        for step in 0..=200 {
            let scale = 1.0 + step as f32 * 0.01;
            for size in [(3840, 2160), (1920, 1080), (1280, 720), (800, 480)] {
                let s = whole_scale(scale, size);
                assert!((s - scale).abs() < 1e-5);
                assert_eq!((size.0 as f32 / s * s) as u32, size.0);
                assert_eq!((size.1 as f32 / s * s) as u32, size.1);
            }
        }
    }

    #[test]
    fn colors_and_zoom() {
        let mut config = defaults();
        config.dark_mode = true;
        config.primary_color_dark = Some("#00ADAD".into());
        config.ui_zoom_percent = 200;
        config.hand = HandDriveType::Rhd;
        let l = look(&config);
        assert_eq!(l.primary, Some([0, 0xad, 0xad]));
        assert_eq!(l.zoom, 2.0);
        assert!(l.right_hand);
    }
}
