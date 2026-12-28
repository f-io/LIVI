// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use super::*;

impl Projection {
    pub(super) fn apply_settings(&mut self) {
        self.apply_due = None;
        if let Some(at) = self.clock.take(now_s()) {
            tokio::spawn(async move {
                if crate::gnss::clock::set(at).await {
                    livi_base::time::confirm_clock();
                    println!("[clock] set by hand");
                }
            });
        }
        self.take_effect(self.hub.config());
    }

    pub(super) fn apply_when_idle(&mut self) {
        let (config, applied) = (self.hub.config(), self.hub.applied_config());
        let next = apply::held(&config, &applied, !self.sessions.is_empty());
        let clock = self.clock.any();
        self.hub
            .update(|s| s.system.apply_pending = clock || next != config);
        self.apply_due = (next != applied).then(|| tokio::time::Instant::now() + APPLY_AFTER_QUIET);
    }

    pub(super) fn hold_clock(&mut self, pick: crate::gnss::clock::Pick) {
        self.clock.pick(now_s(), pick);
        self.apply_when_idle();
    }

    pub(super) fn apply_idle(&mut self) {
        self.apply_due = None;
        let next = apply::held(
            &self.hub.config(),
            &self.hub.applied_config(),
            !self.sessions.is_empty(),
        );
        self.take_effect(next);
    }

    fn take_effect(&mut self, next: Config) {
        if let Some((before, after)) = self.hub.apply(next) {
            if self.sessions.is_empty() {
                if helper::starts_differently(&before, &after) {
                    println!(
                        "[core] settings applied with no phone connected, the helper restarts"
                    );
                    self.helper_restart.notify_one();
                }
            } else if apply::restarts_sessions(&before, &after) {
                println!("[core] applying the settings: helper restart, phones reconnect");
                self.helper_restart.notify_one();
                self.cp.send(CpCmd::DropSessions);
            }
        }
        self.apply_when_idle();
    }

    pub(super) fn activity(&self, change: impl FnOnce(&mut Activity)) {
        if let Some(activity) = &self.activity {
            activity.send_modify(change);
        }
    }

    pub(super) fn follow_phone(&mut self, choice: PhoneChoice) -> bool {
        match choice {
            PhoneChoice::Layout(layout) => self.cluster.follow(&layout, None),
            PhoneChoice::Palette { layout, palette } => {
                self.cluster.follow(&layout, Some(&palette))
            }
            PhoneChoice::Appearance(preference) => {
                let appearance = match preference {
                    Appearance::Automatic => AppearancePreference::Automatic,
                    Appearance::Light => AppearancePreference::Light,
                    Appearance::Dark => AppearancePreference::Dark,
                };
                let changed = self.cluster.appearance != appearance;
                self.cluster.appearance = appearance;
                changed
            }
        }
    }

    pub(super) fn on_local_video(&mut self, local: Option<VideoPlayback>) {
        if self.local_video != local {
            self.local_video = local;
            self.publish();
        }
    }

    pub(super) fn on_state(&mut self, cfg: Config, signals: Map<String, Value>) {
        let camera = self.reverse_camera();
        if cfg != self.config_seen {
            self.on_config(&cfg);
            let language = cfg.language != self.config_seen.language;
            let theme = cfg.car_play_theme != self.config_seen.car_play_theme;
            if theme {
                self.follow_theme(&cfg);
            }
            let arranged = self.cluster.arrange(&cfg.dashboard_layouts);
            self.config_seen = cfg;
            if language || theme || arranged {
                self.publish();
            }
            self.apply_when_idle();
        }
        if signals != self.signals_seen {
            self.aa_signals.left_hand_drive =
                self.config_seen.hand == livi_core_proto::config::HandDriveType::Lhd;
            let allowed = self.cp_signals.video_allowed();
            self.cp_signals
                .follow(&self.signals_seen, &signals, &self.cp);
            self.aa_signals
                .follow(&self.signals_seen, &signals, &self.aa);
            if let Some(reversing) = reversing(&signals) {
                self.reversing = reversing;
            }
            self.signals_seen = signals;
            if self.cp_signals.video_allowed() != allowed {
                self.publish();
            }
        }
        self.camera_follows(camera);
    }

    pub(super) fn on_config(&mut self, cfg: &Config) {
        let next = Levels::from(cfg);
        for kind in [
            AudioKind::Media,
            AudioKind::Alert,
            AudioKind::Speech,
            AudioKind::Call,
        ] {
            let (prev, to) = (self.levels.get(kind), next.get(kind).clamp(0.0, 1.0));
            if (prev - to).abs() < 0.0001 {
                continue;
            }
            match kind {
                AudioKind::Media => self.levels.music = to,
                AudioKind::Alert => self.levels.nav = to,
                AudioKind::Speech => self.levels.voice = to,
                AudioKind::Call => self.levels.call = to,
            }
            self.push_level(kind, if prev > to { RAMP_DOWN_MS } else { RAMP_UP_MS });
        }
        self.cp.send(CpCmd::NightModes(cfg.night_modes()));
        self.bindings = cfg.bindings.clone();
        self.stream_volumes_to_phone();
    }
}

pub(super) fn local_video(files: &livi_core_proto::state::Files) -> Option<VideoPlayback> {
    files.video.then(|| VideoPlayback {
        playing: files.playing,
        position_ms: f64::from(files.elapsed_ms),
        duration_ms: (files.duration_ms > 0).then(|| f64::from(files.duration_ms)),
    })
}

pub(super) fn now_s() -> i64 {
    (livi_base::time::unix_ms() / 1000.0) as i64
}
