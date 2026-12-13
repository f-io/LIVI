use crate::protocol::{
    decode_frame, encode_climate_command, DecodedEvent, FrameDecoder, ProtocolProfile,
};
use crate::state::{ClimateCommand, FrameDirection, RawFrameLog};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc};
use tokio_serial::SerialPortBuilderExt;
use tracing::{info, warn};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct SerialConfig {
    pub port_path: String,
    pub baud_rate: u32,
    pub profile: ProtocolProfile,
}

impl SerialConfig {
    pub fn new(port_path: impl Into<String>, profile: ProtocolProfile) -> Self {
        Self {
            port_path: port_path.into(),
            baud_rate: 38_400,
            profile,
        }
    }
}

/// Runs the async UART loop against a physical Raise / SimpleSoft decoder box.
/// Automatically reconnects if the USB-TTL adapter resets or disconnects.
pub async fn run_serial_canbox(
    cfg: SerialConfig,
    mut cmd_rx: mpsc::Receiver<ClimateCommand>,
    mut raw_tx_rx: mpsc::Receiver<Vec<u8>>,
    event_tx: broadcast::Sender<DecodedEvent>,
    log_tx: broadcast::Sender<RawFrameLog>,
) {
    loop {
        match tokio_serial::new(&cfg.port_path, cfg.baud_rate).open_native_async() {
            Ok(mut port) => {
                info!(port = %cfg.port_path, baud = cfg.baud_rate, "Connected to GX470 canbox");
                let mut decoder = FrameDecoder::new();
                let mut read_buf = [0u8; 256];

                loop {
                    tokio::select! {
                        res = port.read(&mut read_buf) => {
                            match res {
                                Ok(0) => break,
                                Ok(n) => {
                                    decoder.push(&read_buf[..n]);
                                    loop {
                                        match decoder.next_frame() {
                                            Ok(Some(frame)) => {
                                                let decoded = decode_frame(&frame);
                                                let _ = log_tx.send(RawFrameLog {
                                                    direction: FrameDirection::Rx,
                                                    timestamp_ms: now_ms(),
                                                    bytes: frame.encode(),
                                                    summary: format!("{decoded:?}"),
                                                });
                                                let _ = event_tx.send(decoded);
                                            }
                                            Ok(None) => break,
                                            Err(err) => {
                                                warn!(%err, "Dropped malformed UART frame");
                                            }
                                        }
                                    }
                                }
                                Err(err) => {
                                    warn!(%err, "Serial read error; reconnecting");
                                    break;
                                }
                            }
                        }
                        Some(cmd) = cmd_rx.recv() => {
                            let frames = encode_climate_command(cfg.profile, cmd);
                            for (i, frame) in frames.iter().enumerate() {
                                let raw = frame.encode();
                                if let Err(err) = port.write_all(&raw).await {
                                    warn!(%err, "Serial write error");
                                    break;
                                }
                                let _ = log_tx.send(RawFrameLog {
                                    direction: FrameDirection::Tx,
                                    timestamp_ms: now_ms(),
                                    bytes: raw,
                                    summary: format!("TX {:?} (part {i})", cmd),
                                });
                                if i == 0 {
                                    tokio::time::sleep(Duration::from_millis(80)).await;
                                }
                            }
                        }
                        Some(raw) = raw_tx_rx.recv() => {
                            if let Err(err) = port.write_all(&raw).await {
                                warn!(%err, "Raw serial write error");
                                break;
                            }
                            let _ = log_tx.send(RawFrameLog {
                                direction: FrameDirection::Tx,
                                timestamp_ms: now_ms(),
                                bytes: raw,
                                summary: "Manual raw TX".to_string(),
                            });
                        }
                    }
                }
            }
            Err(err) => {
                warn!(port = %cfg.port_path, %err, "Failed to open canbox serial port; retrying in 2s");
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}
