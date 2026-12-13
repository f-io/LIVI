// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres & Contributors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::{Arc, Mutex};

use gx470_canbox::livi_bridge::{push_livi_http, LiviTelemetryPush};
use gx470_canbox::mock::MockCanbox;
use gx470_canbox::protocol::{DecodedEvent, ProtocolProfile};
use gx470_canbox::serial::{run_serial_canbox, SerialConfig};
use gx470_canbox::state::{ClimateCommand, ClimateState, VehicleTelemetry};
use slint::ComponentHandle;
use tokio::sync::{broadcast, mpsc};

use crate::{AppWindow, Gx470State};

fn sync_to_slint(ui: &AppWindow, c: &ClimateState) {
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

fn parse_cmd(name: &str) -> Option<ClimateCommand> {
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

fn push_climate_to_livi(rt: &tokio::runtime::Handle, addr: &str, c: &ClimateState, tel: &VehicleTelemetry) {
    let push = LiviTelemetryPush::from_gx470(c, tel);
    if let Ok(json) = serde_json::to_string(&push) {
        let addr = addr.to_string();
        rt.spawn(async move {
            let _ = push_livi_http(&addr, &json).await;
        });
    }
}

pub fn wire(ui: &AppWindow) {
    let serial_port = std::env::var("GX470_CANBOX_PORT").ok().filter(|s| !s.is_empty());
    let profile = match std::env::var("GX470_CANBOX_PROFILE").as_deref() {
        Ok("simplesoft") => ProtocolProfile::SimpleSoftToyota,
        _ => ProtocolProfile::RaiseToyota,
    };
    let telemetry_addr = std::env::var("GX470_LIVI_TELEMETRY_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:4000".to_string());

    let Ok(rt) = tokio::runtime::Runtime::new() else {
        return;
    };
    let rt_handle = rt.handle().clone();
    // Keep the runtime alive for the lifetime of the UI process.
    std::mem::forget(rt);

    let sim = Arc::new(Mutex::new(MockCanbox::new(profile)));
    {
        let guard = sim.lock().expect("mock lock");
        sync_to_slint(ui, &guard.climate);
        ui.global::<Gx470State>().set_mode_label(
            if serial_port.is_some() { "UART" } else { "MOCK" }.into(),
        );
    }

    let (cmd_tx, cmd_rx) = mpsc::channel::<ClimateCommand>(32);
    let (_raw_tx, raw_rx) = mpsc::channel::<Vec<u8>>(16);
    let (event_tx, mut event_rx) = broadcast::channel::<DecodedEvent>(64);
    let (log_tx, _log_rx) = broadcast::channel(64);

    if let Some(port) = serial_port.clone() {
        let weak = ui.as_weak();
        let addr = telemetry_addr.clone();
        let rt_for_rx = rt_handle.clone();
        rt_handle.spawn(run_serial_canbox(
            SerialConfig::new(port, profile),
            cmd_rx,
            raw_rx,
            event_tx,
            log_tx,
        ));
        rt_handle.spawn(async move {
            let tel = VehicleTelemetry::default();
            while let Ok(ev) = event_rx.recv().await {
                if let DecodedEvent::Climate(c) = ev {
                    push_climate_to_livi(&rt_for_rx, &addr, &c, &tel);
                    let w = weak.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(u) = w.upgrade() {
                            sync_to_slint(&u, &c);
                        }
                    });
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
            let Some(cmd) = parse_cmd(name.as_str()) else {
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
                sync_to_slint(&u, &state);
                push_climate_to_livi(&handle, &addr, &state, &tel);
            }
        });
    }

    {
        let weak = ui.as_weak();
        let sim_ref = sim.clone();
        let tx = cmd_tx;
        let is_serial = serial_port.is_some();
        let addr = telemetry_addr;
        let handle = rt_handle;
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
                sync_to_slint(&u, &state);
                push_climate_to_livi(&handle, &addr, &state, &tel);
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
}
