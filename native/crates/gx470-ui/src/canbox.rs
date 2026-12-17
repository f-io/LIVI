// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gx470_canbox::debounce::{DEFAULT_OVERPASS_DEBOUNCE, HeadlightDebouncer};
use gx470_canbox::livi_bridge::{LiviTelemetryPush, push_livi_http, push_livi_key};
use gx470_canbox::mock::MockCanbox;
use gx470_canbox::protocol::{DecodedEvent, ProtocolProfile};
use gx470_canbox::serial::{SerialConfig, run_serial_canbox};
use gx470_canbox::state::{ClimateCommand, ClimateState, VehicleTelemetry};
use slint::ComponentHandle;
use tokio::sync::{broadcast, mpsc};

use crate::{AppWindow, Gx470State, GxTheme, Page, runtime_ui};

/// Tracks the screen active before Reverse gear was engaged so it can be restored cleanly.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ReverseTracker {
    saved: Option<(bool, bool, Page)>,
}

impl ReverseTracker {
    pub fn enter_reverse(&mut self, current: (bool, bool, Page)) -> (bool, bool, Page) {
        if self.saved.is_none() && (current.2 != Page::Camera || current.0 || current.1) {
            self.saved = Some(current);
        }
        (false, false, Page::Camera)
    }

    pub fn exit_reverse(&mut self, current_page: Page) -> Option<(bool, bool, Page)> {
        let prev = self.saved.take();
        if current_page == Page::Camera {
            Some(prev.unwrap_or((true, false, Page::Media)))
        } else {
            None
        }
    }
}

thread_local! {
    static PREV_BEFORE_REVERSE: RefCell<ReverseTracker> = const { RefCell::new(ReverseTracker { saved: None }) };
}

fn sync_climate_to_slint(ui: &AppWindow, c: &ClimateState) {
    let g = ui.global::<Gx470State>();
    g.set_ac_power(c.power);
    g.set_ac_on(c.ac_on);
    g.set_auto_on(c.auto_on);
    g.set_dual_on(c.dual_on);
    g.set_recirc_on(c.recirc_on);
    g.set_front_defrost(c.front_defrost);
    g.set_rear_defrost(c.rear_defrost);
    g.set_fan_speed(i32::from(c.fan_speed));
    g.set_driver_temp(ClimateState::format_temp(c.driver_temp_f).into());
    g.set_passenger_temp(ClimateState::format_temp(c.passenger_temp_f).into());
    g.set_airflow_label(c.airflow.label().into());
    if let Some(ext) = c.outside_temp_f {
        g.set_outside_temp(format!("{ext}°F").into());
    }
}

fn sync_telemetry_to_slint(ui: &AppWindow, tel: &VehicleTelemetry) {
    let g = ui.global::<Gx470State>();
    g.set_trans_temp(format!("{}°F", tel.trans_temp_f).into());
    g.set_coolant_temp(format!("{}°F", tel.coolant_temp_f).into());
    g.set_battery_volts(format!("{:.1}V", tel.battery_v).into());

    let vitals = tel.assess_vitals();
    g.set_trans_fill(vitals.trans.fill_ratio);
    g.set_coolant_fill(vitals.coolant.fill_ratio);
    g.set_battery_fill(vitals.battery.fill_ratio);
    g.set_trans_alert(vitals.trans.level.as_i32());
    g.set_coolant_alert(vitals.coolant.level.as_i32());
    g.set_battery_alert(vitals.battery.level.as_i32());
    g.set_vitals_alert(vitals.highest.as_i32());
    g.set_vitals_alert_text(vitals.summary.into());

    g.set_headlights_on(tel.headlights_on);
    g.set_reverse_gear(tel.reverse_gear);
    let gear_label = if tel.reverse_gear {
        "R"
    } else {
        tel.gear.label()
    };
    g.set_gear_label(gear_label.into());
}

pub fn parse_climate_cmd(name: &str) -> Option<ClimateCommand> {
    match name {
        "power" => Some(ClimateCommand::PowerToggle),
        "ac" => Some(ClimateCommand::AcToggle),
        "auto" => Some(ClimateCommand::AutoToggle),
        "dual" => Some(ClimateCommand::DualToggle),
        "recirc" => Some(ClimateCommand::RecircToggle),
        "front_defrost" => Some(ClimateCommand::FrontDefrostToggle),
        "rear_defrost" => Some(ClimateCommand::RearDefrostToggle),
        "fan_up" => Some(ClimateCommand::FanUp),
        "fan_down" => Some(ClimateCommand::FanDown),
        "driver_up" => Some(ClimateCommand::DriverTempUp),
        "driver_down" => Some(ClimateCommand::DriverTempDown),
        "pass_up" => Some(ClimateCommand::PassengerTempUp),
        "pass_down" => Some(ClimateCommand::PassengerTempDown),
        "mode_cycle" => Some(ClimateCommand::ModeCycle),
        _ => None,
    }
}

pub fn next_theme_mode(current: &str) -> &'static str {
    match current {
        "auto" => "light",
        "light" => "dark",
        _ => "auto",
    }
}

pub fn theme_mode_dark_state(mode: &str, headlights_on: bool, current_dark: bool) -> bool {
    match mode {
        "light" => false,
        "dark" => true,
        _ => {
            let _ = current_dark;
            headlights_on
        }
    }
}

/// Switches automatically to `Page::Camera` on reverse and restores the prior screen afterward.
pub(crate) fn handle_reverse_gear(ui: &AppWindow, on: bool, fallback_gear: &str) {
    let g = ui.global::<Gx470State>();
    g.set_reverse_gear(on);
    if on {
        g.set_gear_label("R".into());
        let (show_home, show_map, next_page) = PREV_BEFORE_REVERSE.with_borrow_mut(|t| {
            t.enter_reverse((g.get_show_home(), g.get_show_map(), ui.get_page()))
        });
        g.set_show_home(show_home);
        g.set_show_map(show_map);
        if ui.get_page() != next_page {
            crate::choose(ui, next_page);
        }
    } else {
        g.set_gear_label(fallback_gear.into());
        let restore = PREV_BEFORE_REVERSE.with_borrow_mut(|t| t.exit_reverse(ui.get_page()));
        if let Some((was_home, was_map, prev_page)) = restore {
            g.set_show_home(was_home);
            g.set_show_map(was_map);
            crate::choose(ui, prev_page);
        }
    }
}

fn push_climate_to_livi(
    rt: &tokio::runtime::Handle,
    addr: &str,
    c: &ClimateState,
    tel: &VehicleTelemetry,
) {
    let push = LiviTelemetryPush::from_gx470(c, tel);
    if let Ok(json) = serde_json::to_string(&push) {
        let addr = addr.to_string();
        rt.spawn(async move {
            let _ = tokio::time::timeout(
                Duration::from_millis(400),
                push_livi_http(&addr, &json),
            )
            .await;
        });
    }
}

fn commit_headlight_theme(
    ui: &AppWindow,
    settled_on: bool,
    sim: &Arc<Mutex<MockCanbox>>,
) {
    if let Ok(mut guard) = sim.lock() {
        guard.telemetry.headlights_on = settled_on;
    }
    let g = ui.global::<Gx470State>();
    g.set_headlights_on(settled_on);
    if g.get_theme_mode() == "auto" {
        crate::apply_gx_theme(ui, settled_on);
    }
}

pub fn wire(ui: &AppWindow, rt_handle: &tokio::runtime::Handle, preview: bool) {
    let serial_port = std::env::var("GX470_CANBOX_PORT")
        .ok()
        .filter(|s| !s.is_empty());
    let profile = match std::env::var("GX470_CANBOX_PROFILE").as_deref() {
        Ok("simplesoft") => ProtocolProfile::SimpleSoftToyota,
        _ => ProtocolProfile::RaiseToyota,
    };
    let telemetry_addr = std::env::var("GX470_LIVI_TELEMETRY_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:4000".to_string());
    let debounce_ms = std::env::var("GX470_HEADLIGHT_DEBOUNCE_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_OVERPASS_DEBOUNCE);

    let sim = Arc::new(Mutex::new(MockCanbox::new(profile)));
    {
        let mut guard = sim.lock().expect("mock lock");
        match std::env::var("GX470_UI_VITALS_DEMO").ok().as_deref() {
            Some("warn") => {
                guard.telemetry.trans_temp_f = 220;
                guard.telemetry.coolant_temp_f = 214;
                guard.telemetry.battery_v = 12.1;
            }
            Some("critical") => {
                guard.telemetry.trans_temp_f = 242;
                guard.telemetry.coolant_temp_f = 229;
                guard.telemetry.battery_v = 11.4;
            }
            _ => {}
        }
        sync_climate_to_slint(ui, &guard.climate);
        sync_telemetry_to_slint(ui, &guard.telemetry);
        ui.global::<Gx470State>().set_mode_label(
            if serial_port.is_some() {
                "UART"
            } else {
                "MOCK"
            }
            .into(),
        );
    }

    let (cmd_tx, cmd_rx) = mpsc::channel::<ClimateCommand>(32);
    let (_raw_tx, raw_rx) = mpsc::channel::<Vec<u8>>(16);
    let (event_tx, mut event_rx) = broadcast::channel::<DecodedEvent>(64);
    let (log_tx, _log_rx) = broadcast::channel(64);

    if let Some(port) = serial_port.clone() {
        rt_handle.spawn(run_serial_canbox(
            SerialConfig::new(port, profile),
            cmd_rx,
            raw_rx,
            event_tx.clone(),
            log_tx,
        ));
    }

    // Unified event handler for UART + simulated CAN events (with debounced 0x14 headlights & 0x24 reverse)
    {
        let weak = ui.as_weak();
        let addr = telemetry_addr.clone();
        let rt_for_rx = rt_handle.clone();
        let sim_for_rx = sim.clone();
        rt_handle.spawn(async move {
            let mut latest_climate = ClimateState::default();
            let mut latest_tel = VehicleTelemetry::default();
            let mut debouncer = HeadlightDebouncer::new(latest_tel.headlights_on, debounce_ms);

            loop {
                let sleep_fut = async {
                    if let Some(deadline) = debouncer.next_deadline() {
                        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                };

                tokio::select! {
                    _ = sleep_fut => {
                        if let Some(settled) = debouncer.poll(Instant::now()) {
                            latest_tel.headlights_on = settled;
                            if !preview {
                                push_climate_to_livi(&rt_for_rx, &addr, &latest_climate, &latest_tel);
                            }
                            let w = weak.clone();
                            let s = sim_for_rx.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(u) = w.upgrade() {
                                    commit_headlight_theme(&u, settled, &s);
                                }
                            });
                        }
                    }
                    res = event_rx.recv() => {
                        let ev = match res {
                            Ok(ev) => ev,
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => break,
                        };
                        match ev {
                            DecodedEvent::Climate(c) => {
                                latest_climate = c.clone();
                                if !preview {
                                    push_climate_to_livi(&rt_for_rx, &addr, &latest_climate, &latest_tel);
                                }
                                let w = weak.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(u) = w.upgrade() {
                                        sync_climate_to_slint(&u, &c);
                                    }
                                });
                            }
                            DecodedEvent::Headlights(on) => {
                                if let Some(settled) = debouncer.feed(on, Instant::now()) {
                                    latest_tel.headlights_on = settled;
                                    if !preview {
                                        push_climate_to_livi(&rt_for_rx, &addr, &latest_climate, &latest_tel);
                                    }
                                    let w = weak.clone();
                                    let s = sim_for_rx.clone();
                                    let _ = slint::invoke_from_event_loop(move || {
                                        if let Some(u) = w.upgrade() {
                                            commit_headlight_theme(&u, settled, &s);
                                        }
                                    });
                                }
                            }
                            DecodedEvent::ReverseGear(on) => {
                                latest_tel.reverse_gear = on;
                                if let Ok(mut guard) = sim_for_rx.lock() {
                                    guard.telemetry.reverse_gear = on;
                                }
                                if !preview {
                                    push_climate_to_livi(&rt_for_rx, &addr, &latest_climate, &latest_tel);
                                }
                                let fallback = latest_tel.gear.label().to_string();
                                let w = weak.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(u) = w.upgrade() {
                                        handle_reverse_gear(&u, on, &fallback);
                                    }
                                });
                            }
                            DecodedEvent::Steering(key) => {
                                if !runtime_ui::handle_steering_key(key) && !preview {
                                    let addr_c = addr.clone();
                                    rt_for_rx.spawn(async move {
                                        let _ = tokio::time::timeout(
                                            Duration::from_millis(400),
                                            push_livi_key(&addr_c, key),
                                        )
                                        .await;
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        });
    }

    let g = ui.global::<Gx470State>();
    {
        let weak = ui.as_weak();
        let sim_ref = sim.clone();
        let tx = cmd_tx.clone();
        let is_serial = serial_port.is_some();
        let addr = telemetry_addr.clone();
        let handle = rt_handle.clone();
        g.on_climate_cmd(move |name| {
            let Some(cmd) = parse_climate_cmd(name.as_str()) else {
                return;
            };
            if is_serial {
                let _ = tx.try_send(cmd);
            } else if let Some(u) = weak.upgrade() {
                let (state, tel) = {
                    let mut guard = sim_ref.lock().expect("mock lock");
                    let s = guard.apply_command(cmd).clone();
                    (s, guard.telemetry.clone())
                };
                sync_climate_to_slint(&u, &state);
                if !preview {
                    push_climate_to_livi(&handle, &addr, &state, &tel);
                }
            }
        });
    }

    {
        let weak = ui.as_weak();
        let sim_ref = sim;
        let tx = cmd_tx;
        let is_serial = serial_port.is_some();
        let addr = telemetry_addr;
        let handle = rt_handle.clone();
        g.on_set_fan_speed(move |lvl| {
            let cmd = ClimateCommand::SetFanSpeed(lvl.clamp(0, 7) as u8);
            if is_serial {
                let _ = tx.try_send(cmd);
            } else if let Some(u) = weak.upgrade() {
                let (state, tel) = {
                    let mut guard = sim_ref.lock().expect("mock lock");
                    let s = guard.apply_command(cmd).clone();
                    (s, guard.telemetry.clone())
                };
                sync_climate_to_slint(&u, &state);
                if !preview {
                    push_climate_to_livi(&handle, &addr, &state, &tel);
                }
            }
        });
    }

    {
        let weak = ui.as_weak();
        g.on_toggle_dashcam(move || {
            if let Some(u) = weak.upgrade() {
                let st = u.global::<Gx470State>();
                st.set_dashcam_rec(!st.get_dashcam_rec());
            }
        });
    }

    {
        let weak = ui.as_weak();
        g.on_cycle_theme_mode(move || {
            if let Some(u) = weak.upgrade() {
                let st = u.global::<Gx470State>();
                let next = next_theme_mode(st.get_theme_mode().as_str());
                st.set_theme_mode(next.into());
                let cur_dark = u.global::<GxTheme>().get_dark();
                let dark = theme_mode_dark_state(next, st.get_headlights_on(), cur_dark);
                crate::apply_gx_theme(&u, dark);
            }
        });
    }

    {
        let tx = event_tx.clone();
        g.on_simulate_reverse(move |on| {
            let _ = tx.send(DecodedEvent::ReverseGear(on));
        });
    }

    {
        let tx = event_tx;
        g.on_simulate_headlights(move |on| {
            let _ = tx.send(DecodedEvent::Headlights(on));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_climate_commands() {
        assert_eq!(parse_climate_cmd("power"), Some(ClimateCommand::PowerToggle));
        assert_eq!(
            parse_climate_cmd("driver_up"),
            Some(ClimateCommand::DriverTempUp)
        );
        assert_eq!(
            parse_climate_cmd("mode_cycle"),
            Some(ClimateCommand::ModeCycle)
        );
        assert_eq!(parse_climate_cmd("unknown"), None);
    }

    #[test]
    fn cycles_theme_modes_and_resolves_dark_state() {
        assert_eq!(next_theme_mode("auto"), "light");
        assert_eq!(next_theme_mode("light"), "dark");
        assert_eq!(next_theme_mode("dark"), "auto");

        assert!(!theme_mode_dark_state("light", true, true));
        assert!(theme_mode_dark_state("dark", false, false));
        assert!(theme_mode_dark_state("auto", true, false));
        assert!(!theme_mode_dark_state("auto", false, true));
    }

    #[test]
    fn reverse_tracker_switches_to_camera_and_restores_previous_state() {
        let mut tracker = ReverseTracker::default();

        // Enter reverse while on Map view
        let next = tracker.enter_reverse((false, true, Page::Media));
        assert_eq!(next, (false, false, Page::Camera));

        // Duplicate ReverseGear(true) frames must not clobber saved state
        let dup = tracker.enter_reverse((false, false, Page::Camera));
        assert_eq!(dup, (false, false, Page::Camera));

        // Exit reverse while on Camera restores Map view
        let restored = tracker.exit_reverse(Page::Camera);
        assert_eq!(restored, Some((false, true, Page::Media)));

        // Exiting reverse after user already manually left Camera does not force-switch
        tracker.enter_reverse((true, false, Page::Media));
        assert_eq!(tracker.exit_reverse(Page::Settings), None);
    }
}
