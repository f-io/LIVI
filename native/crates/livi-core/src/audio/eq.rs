// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_core_proto::config::Config;
use livi_core_proto::state::State;
use livi_media::output::Output;
use livi_output_proto::eq::Profile;
use tokio::sync::watch;

pub fn active(cfg: &Config) -> Option<Profile> {
    cfg.eq_profiles.get(&cfg.eq_profile).map(|p| p.dsp())
}

pub async fn follow(mut state: watch::Receiver<State>, gst: Output) {
    let mut told = None;
    loop {
        let now = active(&state.borrow_and_update().config);
        if now != told {
            gst.set_audio_eq(now.as_ref());
            told = now;
        }
        if state.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use livi_core_proto::config::{EqFilter, EqKind, EqProfile, defaults};
    use livi_output_proto::eq::BandKind;

    #[test]
    fn only_the_named_profile_is_active() {
        let mut cfg = defaults();
        assert_eq!(active(&cfg), None);
        let mut car = EqProfile::default();
        car.filters.insert(
            "1".into(),
            EqFilter {
                kind: EqKind::LowShelf,
                gain_db: -6.0,
                ..EqFilter::default()
            },
        );
        car.delay_left_ms = 1.2;
        cfg.eq_profiles.insert("Car".into(), car);
        assert_eq!(active(&cfg), None);
        cfg.eq_profile = "Car".into();
        let p = active(&cfg).unwrap();
        assert_eq!(p.bands[0].kind, BandKind::LowShelf);
        assert_eq!(p.delay_ms, [1.2, 0.0]);
        assert!(!p.high_pass.on);
    }

    #[test]
    fn a_profile_reads_from_sparse_json() {
        let p: EqProfile = serde_json::from_value(serde_json::json!({
            "filters": {"1": {"kind": "highShelf", "freq": 8000, "gainDb": 2}},
            "highPass": {"on": true, "freq": 60, "shape": "linkwitzRiley"}
        }))
        .unwrap();
        assert_eq!(p.filters["1"].q, 1.0);
        assert!(p.filters["1"].on);
        assert_eq!(p.high_pass.slope_db, 24);
        assert_eq!(p.low_pass.freq, 20_000.0);
    }
}
