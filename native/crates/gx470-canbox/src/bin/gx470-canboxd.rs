use gx470_canbox::livi_bridge::{push_livi_http, push_livi_key, write_livi_climate_file, LiviTelemetryPush};
use gx470_canbox::mock::MockCanbox;
use gx470_canbox::protocol::{DecodedEvent, ProtocolProfile};
use gx470_canbox::serial::{run_serial_canbox, SerialConfig};
use gx470_canbox::state::{ClimateCommand, VehicleTelemetry};
use std::path::PathBuf;
use tokio::sync::{broadcast, mpsc};

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut mock_mode = false;
    let mut port = "/dev/ttyUSB0".to_string();
    let mut profile = ProtocolProfile::RaiseToyota;
    let mut livi_addr: Option<String> = None;
    let mut livi_file: Option<PathBuf> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--mock" => mock_mode = true,
            "--port" if i + 1 < args.len() => {
                port = args[i + 1].clone();
                i += 1;
            }
            "--profile" if i + 1 < args.len() => {
                profile = match args[i + 1].as_str() {
                    "simplesoft" => ProtocolProfile::SimpleSoftToyota,
                    _ => ProtocolProfile::RaiseToyota,
                };
                i += 1;
            }
            "--livi-http" if i + 1 < args.len() => {
                livi_addr = Some(args[i + 1].clone());
                i += 1;
            }
            "--livi-file" if i + 1 < args.len() => {
                livi_file = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--help" | "-h" => {
                println!(
                    "gx470-canboxd [--mock] [--port /dev/ttyUSB0] [--profile raise|simplesoft] [--livi-http 127.0.0.1:4000] [--livi-file state/climate.json]"
                );
                return;
            }
            _ => {}
        }
        i += 1;
    }

    if mock_mode {
        let mut sim = MockCanbox::new(profile);
        println!("[mock] Initial state: {:?}", sim.climate);
        sim.apply_command(ClimateCommand::DriverTempUp);
        for log in &sim.logs {
            println!("[{:?}] {} -> {}", log.direction, log.hex_string(), log.summary);
        }
        if let Some(ref f) = livi_file {
            if let Err(e) = write_livi_climate_file(f, &sim.climate).await {
                eprintln!("Failed to write LIVI climate file: {e}");
            }
        }
        return;
    }

    let (_cmd_tx, cmd_rx) = mpsc::channel(32);
    let (_raw_tx, raw_rx) = mpsc::channel(32);
    let (event_tx, mut event_rx) = broadcast::channel(64);
    let (log_tx, mut log_rx) = broadcast::channel(64);

    let cfg = SerialConfig::new(port, profile);
    tokio::spawn(run_serial_canbox(cfg, cmd_rx, raw_rx, event_tx, log_tx));

    let tel = VehicleTelemetry::default();

    loop {
        tokio::select! {
            Ok(log) = log_rx.recv() => {
                println!("[{:?}] {} | {}", log.direction, log.hex_string(), log.summary);
            }
            Ok(ev) = event_rx.recv() => {
                match ev {
                    DecodedEvent::Climate(last_climate) => {
                        if let Some(ref f) = livi_file {
                            let _ = write_livi_climate_file(f, &last_climate).await;
                        }
                        if let Some(ref addr) = livi_addr {
                            let push = LiviTelemetryPush::from_gx470(&last_climate, &tel);
                            if let Ok(json) = serde_json::to_string(&push) {
                                let _ = push_livi_http(addr, &json).await;
                            }
                        }
                    }
                    DecodedEvent::Steering(k) => {
                        if let Some(ref addr) = livi_addr {
                            let _ = push_livi_key(addr, k).await;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}
