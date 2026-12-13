use crate::protocol::{encode_climate_command, encode_climate_status, ProtocolProfile};
use crate::state::{
    AirflowMode, ClimateCommand, ClimateState, FrameDirection, RawFrameLog, VehicleTelemetry,
};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Stateful simulator of a 2009 GX470 AC Amplifier + Raise/SimpleSoft decoder box.
#[derive(Debug, Clone)]
pub struct MockCanbox {
    pub profile: ProtocolProfile,
    pub climate: ClimateState,
    pub telemetry: VehicleTelemetry,
    pub logs: Vec<RawFrameLog>,
}

impl MockCanbox {
    pub fn new(profile: ProtocolProfile) -> Self {
        let mut sim = Self {
            profile,
            climate: ClimateState::default(),
            telemetry: VehicleTelemetry::default(),
            logs: Vec::new(),
        };
        sim.emit_rx_status("Initial GX470 climate state");
        sim
    }

    pub fn apply_command(&mut self, cmd: ClimateCommand) -> &ClimateState {
        // Log outgoing TX command frames
        for frame in encode_climate_command(self.profile, cmd) {
            self.push_log(
                FrameDirection::Tx,
                frame.encode(),
                format!("CMD {:?} ({})", cmd, self.profile.label()),
            );
        }

        match cmd {
            ClimateCommand::PowerToggle => {
                self.climate.power = !self.climate.power;
                if !self.climate.power {
                    self.climate.fan_speed = 0;
                    self.climate.auto_on = false;
                } else if self.climate.fan_speed == 0 {
                    self.climate.fan_speed = 3;
                }
            }
            ClimateCommand::AcToggle => {
                self.climate.power = true;
                self.climate.ac_on = !self.climate.ac_on;
            }
            ClimateCommand::AutoToggle => {
                self.climate.power = true;
                self.climate.auto_on = !self.climate.auto_on;
                if self.climate.auto_on {
                    self.climate.front_defrost = false;
                    self.climate.fan_speed = 3;
                    self.climate.airflow = AirflowMode::FaceFeet;
                }
            }
            ClimateCommand::DualToggle => {
                self.climate.dual_on = !self.climate.dual_on;
                if !self.climate.dual_on {
                    self.climate.passenger_temp_f = self.climate.driver_temp_f;
                }
            }
            ClimateCommand::RecircToggle => {
                self.climate.recirc_on = !self.climate.recirc_on;
            }
            ClimateCommand::FrontDefrostToggle => {
                self.climate.power = true;
                self.climate.front_defrost = !self.climate.front_defrost;
                if self.climate.front_defrost {
                    self.climate.auto_on = false;
                    self.climate.ac_on = true;
                    self.climate.recirc_on = false;
                    self.climate.airflow = AirflowMode::Defrost;
                    if self.climate.fan_speed < 4 {
                        self.climate.fan_speed = 5;
                    }
                } else {
                    self.climate.airflow = AirflowMode::FaceFeet;
                }
            }
            ClimateCommand::RearDefrostToggle => {
                self.climate.rear_defrost = !self.climate.rear_defrost;
            }
            ClimateCommand::FanUp => {
                self.climate.power = true;
                self.climate.auto_on = false;
                self.climate.fan_speed = (self.climate.fan_speed + 1).min(7);
            }
            ClimateCommand::FanDown => {
                self.climate.auto_on = false;
                if self.climate.fan_speed > 1 {
                    self.climate.fan_speed -= 1;
                } else {
                    self.climate.fan_speed = 0;
                    self.climate.power = false;
                }
            }
            ClimateCommand::SetFanSpeed(lvl) => {
                let lvl = lvl.min(7);
                self.climate.auto_on = false;
                self.climate.fan_speed = lvl;
                self.climate.power = lvl > 0;
            }
            ClimateCommand::DriverTempUp => {
                self.climate.power = true;
                self.climate.driver_temp_f = (self.climate.driver_temp_f + 1).min(86);
                if !self.climate.dual_on {
                    self.climate.passenger_temp_f = self.climate.driver_temp_f;
                }
            }
            ClimateCommand::DriverTempDown => {
                self.climate.power = true;
                self.climate.driver_temp_f = self.climate.driver_temp_f.saturating_sub(1).max(64);
                if !self.climate.dual_on {
                    self.climate.passenger_temp_f = self.climate.driver_temp_f;
                }
            }
            ClimateCommand::PassengerTempUp => {
                self.climate.power = true;
                self.climate.dual_on = true;
                self.climate.passenger_temp_f = (self.climate.passenger_temp_f + 1).min(86);
            }
            ClimateCommand::PassengerTempDown => {
                self.climate.power = true;
                self.climate.dual_on = true;
                self.climate.passenger_temp_f =
                    self.climate.passenger_temp_f.saturating_sub(1).max(64);
            }
            ClimateCommand::ModeCycle => {
                self.climate.power = true;
                self.climate.auto_on = false;
                self.climate.front_defrost = false;
                self.climate.airflow = self.climate.airflow.cycle_next();
            }
            ClimateCommand::SetAirflow(mode) => {
                self.climate.power = true;
                self.climate.auto_on = false;
                self.climate.front_defrost = mode == AirflowMode::Defrost;
                self.climate.airflow = mode;
            }
        }

        self.emit_rx_status("AC amp status update");
        &self.climate
    }

    pub fn emit_rx_status(&mut self, summary: impl Into<String>) {
        let frame = encode_climate_status(&self.climate);
        self.push_log(FrameDirection::Rx, frame.encode(), summary);
    }

    fn push_log(&mut self, direction: FrameDirection, bytes: Vec<u8>, summary: impl Into<String>) {
        self.logs.push(RawFrameLog {
            direction,
            timestamp_ms: now_ms(),
            bytes,
            summary: summary.into(),
        });
        if self.logs.len() > 200 {
            let drain = self.logs.len() - 200;
            self.logs.drain(0..drain);
        }
    }
}
