// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

//! The Bluetrum AB5301B runs the bluetooth profiles itself. livi-core owns its UART and passes on:
//! `AT#` text lines out and two-letter replies back as cmd d4, the RFCOMM bytes of a phone's iAP2
//! or android auto channel both ways as cmd d6, at most 240 per frame.
//!
//! Replies: `AD` the phone's address, `MZ` the chip's own, `UU` a service the phone offers, `SV` an
//! iAP2 channel is open, `SW` an android auto one. Once a phone is connected the accessory speaks
//! iAP2 first and the chip opens the RFCOMM channel for it. Some firmware wants `AT#SP<address><uuid>`.
//! Some firmware passes the channel's bytes as hex lines instead, `SI` in and `AT#SG` out.
//! `AT#CD` drops the connected phone, as the stock firmware does once it has moved on.
//!
//! The chip holds one phone at a time: `IB` and `AD` bring it, `IA` takes it away. It reconnects the
//! phone it held last on its own, before LIVI's access point is up. `AT#CD` also stops that until the
//! chip restarts, so LIVI drops it at boot and pages with `AT#CC` (no address, the phone it held last)
//! once the access point is up.
//!
//! The chip has one channel and does not say whose it is, so a phone that leaves iAP2 unanswered
//! gets it as android auto.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use livi_core_proto::module::{CHIP, HOST, frame, next_frame};
use tokio::runtime::Handle;

use livi_base::hex::mac;
use livi_base::run::BT_MAC;

use super::{Kind, Profiles, Session, debug};

const LINE: u8 = 0xd4;
const DATA: u8 = 0xd6;
const HEX_CHUNK: usize = 100;
const IAP2: &str = "00000000DECAFADEDECADEAFDECACAFE";
const TICK: Duration = Duration::from_secs(1);

fn address(hex: &str) -> Option<[u8; 6]> {
    livi_base::hex::decode(hex.get(hex.len().checked_sub(12)?..)?)?
        .try_into()
        .ok()
}

struct Ab5301 {
    port: Mutex<UnixStream>,
    hex: AtomicBool,
}

impl Ab5301 {
    fn frame(&self, cmd: u8, data: &[u8]) -> bool {
        self.port
            .lock()
            .unwrap()
            .write_all(&frame(HOST, cmd, data))
            .is_ok()
    }

    fn at(&self, line: &str) -> bool {
        self.frame(LINE, format!("AT#{line}\r\n").as_bytes())
    }
}

impl super::Chip for Ab5301 {
    fn send(&self, _to: Kind, bytes: &[u8]) -> bool {
        if self.hex.load(Ordering::Relaxed) {
            bytes.chunks(HEX_CHUNK).all(|c| {
                let line: String = c.iter().map(|b| format!("{b:02X}")).collect();
                self.at(&format!("SG{line}"))
            })
        } else {
            self.frame(DATA, bytes)
        }
    }

    fn open_iap2(&self, peer: &str) -> bool {
        self.at(&format!("SP{}{IAP2}", peer.replace(':', "")))
    }

    fn drop_phone(&self) -> bool {
        self.at("CD")
    }

    fn page(&self) -> bool {
        self.at("CC")
    }
}

fn line(session: &mut Session, chip: &Ab5301, line: &str) {
    let (code, rest) = line.split_at(line.len().min(2));
    if code != "SI" && debug() {
        println!("[ab5301] {line}");
    }
    match code {
        "AD" => {
            if let Some(addr) = address(rest) {
                session.phone(addr);
                session.guess_carplay();
            }
        }
        "IA" => session.gone(),
        "UU" if rest.eq_ignore_ascii_case(IAP2) => session.offers_iap2(),
        "SI" => {
            chip.hex.store(true, Ordering::Relaxed);
            if let Some(bytes) = unhex(rest) {
                session.data(&bytes);
            }
        }
        // The chip writes its own address lowest byte first.
        "MZ" => {
            if let Some(mut addr) = address(rest) {
                addr.reverse();
                session.own(addr);
                if let Err(e) = std::fs::write(BT_MAC, format!("{}\n", mac(&addr))) {
                    eprintln!("[ab5301] {BT_MAC}: {e}");
                }
            }
        }
        "SV" => session.open(Kind::Carplay),
        "SW" => session.open(Kind::AndroidAuto),
        _ => {}
    }
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok())
        .collect()
}

pub(super) fn serve(
    socket: &PathBuf,
    name: &str,
    wifi: &str,
    rt: &Handle,
    profiles: Profiles,
) -> Result<(), String> {
    let port = UnixStream::connect(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    let mut from = port.try_clone().map_err(|e| e.to_string())?;
    from.set_read_timeout(Some(TICK))
        .map_err(|e| e.to_string())?;
    let chip = Arc::new(Ab5301 {
        port: Mutex::new(port),
        hex: AtomicBool::new(false),
    });
    let mut session = Session::new(chip.clone(), rt, profiles);
    if !crate::dongle::ap_on(wifi) {
        println!("[ab5301] access point not up, the chip's own reconnect stops");
        chip.at("CD");
    }
    chip.at(&format!("MM{name}"));
    for line in ["MY", "MZ", "CY"] {
        chip.at(line);
    }
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        match from.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
        while let Some(f) = next_frame(&mut buf) {
            let (dir, cmd, data) = (f[1], f[2], &f[4..f.len() - 1]);
            match (dir, cmd) {
                (CHIP, LINE) => String::from_utf8_lossy(data)
                    .split(['\r', '\n'])
                    .filter(|l| !l.is_empty())
                    .for_each(|l| line(&mut session, &chip, l)),
                (CHIP, DATA) => session.data(data),
                _ => {}
            }
        }
        session.tick();
    }
    Err("livi-core closed the chip's bluetooth".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_frame_splits_off_whole() {
        let mut buf = vec![0xff, 0x02, 0x81, 0xd4, 0x02, b'S', b'V'];
        buf.push(buf[2..].iter().fold(0, |x, b| x ^ b));
        assert_eq!(
            next_frame(&mut buf).map(|f| f[4..6].to_vec()),
            Some(b"SV".to_vec())
        );
        assert!(buf.is_empty());
    }

    #[test]
    fn an_address_is_the_last_twelve_digits() {
        assert_eq!(
            address("4100000000B7AD"),
            Some([0x00, 0x00, 0x00, 0x00, 0xb7, 0xad])
        );
        assert_eq!(address("B7AD"), None);
    }
}
