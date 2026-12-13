// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use livi_net::port::HCI;
use livi_net::tunnel::{self, PACKET_MAX};
const BTPROTO_HCI: libc::c_int = 1;
const HCI_CHANNEL_USER: u16 = 1;
const RESET: [u8; 4] = [0x01, 0x03, 0x0c, 0x00];
const RESET_WAIT_MS: i32 = 2000;
const DEV: u16 = 0;
const IFACE: &str = "hci0";
const HCI_EVT_PKT: u8 = 0x04;
const EV_CONN_COMPLETE: u8 = 0x03;
const EV_CONN_REQUEST: u8 = 0x04;
const EV_DISCONN_COMPLETE: u8 = 0x05;
const LINK_ACL: u8 = 0x01;
const POLL_MS: i32 = 200;
const GIVE_UP: std::time::Duration = std::time::Duration::from_secs(3);
const CONTROLLER_TRIES: u32 = 120;
const CONTROLLER_POLL: std::time::Duration = std::time::Duration::from_millis(500);

#[repr(C)]
struct SockaddrHci {
    family: libc::sa_family_t,
    dev: u16,
    channel: u16,
}

pub fn probe() -> ExitCode {
    let _ = crate::hci::down(DEV);
    let taken = claim();
    let held = taken.is_ok();
    drop(taken);
    let _ = crate::hci::up(DEV);
    if held {
        println!("[bt] {IFACE} can be claimed exclusively, the tunnel is possible");
        ExitCode::SUCCESS
    } else {
        eprintln!("[bt] {IFACE} cannot be claimed");
        ExitCode::FAILURE
    }
}

pub fn run() -> ExitCode {
    let listener = match TcpListener::bind(("0.0.0.0", HCI)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[btd] bind :{HCI}: {e}");
            return ExitCode::FAILURE;
        }
    };
    if !await_controller() {
        eprintln!("[btd] {IFACE} never appeared");
        return ExitCode::FAILURE;
    }
    println!("[btd] listening on :{HCI}");
    let _ = crate::hci::up(DEV);
    let (arrivals, mut hosts) = crate::host::queue();
    std::thread::spawn(move || {
        for stream in livi_net::bridge::from_usb(&listener) {
            arrivals.arrive(stream);
        }
    });
    while let Some(stream) = hosts.next() {
        let _ = stream.set_nodelay(true);
        if let Err(e) = tunnel::notice_loss(&stream, Some(GIVE_UP)) {
            eprintln!("[btd] tunnel timeout: {e}");
        }
        if let Err(e) = crate::hci::down(DEV) {
            eprintln!("[btd] {IFACE} down: {e}");
        }
        match claim() {
            Ok(hci) => {
                println!("[btd] {IFACE} claimed, tunnelling");
                pump(File::from(hci), stream);
                if hosts.waiting() {
                    println!("[btd] a new host takes over {IFACE}");
                    continue;
                }
                println!("[btd] host gone, giving {IFACE} back");
                if let Err(e) = reset() {
                    eprintln!("[btd] {IFACE} reset: {e}");
                }
            }
            Err(e) => eprintln!("[btd] {IFACE}: {e}"),
        }
        if let Err(e) = crate::hci::up(DEV) {
            eprintln!("[btd] {IFACE} up: {e}");
        }
    }
    ExitCode::SUCCESS
}

fn await_controller() -> bool {
    let path = format!("/sys/class/bluetooth/{IFACE}");
    for _ in 0..CONTROLLER_TRIES {
        if std::path::Path::new(&path).exists() {
            return true;
        }
        std::thread::sleep(CONTROLLER_POLL);
    }
    false
}

pub fn reset() -> Result<(), String> {
    crate::hci::down(DEV).map_err(|e| format!("down: {e}"))?;
    let mut dev = File::from(claim()?);
    dev.write_all(&RESET).map_err(|e| e.to_string())?;
    if !readable(dev.as_raw_fd(), RESET_WAIT_MS) {
        return Err("no answer".into());
    }
    Ok(())
}

fn claim() -> Result<OwnedFd, String> {
    // SAFETY: socket takes plain ints.
    let raw = unsafe {
        libc::socket(
            libc::AF_BLUETOOTH,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            BTPROTO_HCI,
        )
    };
    if raw < 0 {
        return Err(format!("socket: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: raw is a fresh socket fd owned by nothing else.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let addr = SockaddrHci {
        family: libc::AF_BLUETOOTH as libc::sa_family_t,
        dev: DEV,
        channel: HCI_CHANNEL_USER,
    };
    // SAFETY: fd is open for the call and addr is a repr(C) sockaddr_hci of the size passed.
    let bound = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            &raw const addr as *const libc::sockaddr,
            size_of::<SockaddrHci>() as libc::socklen_t,
        )
    };
    if bound < 0 {
        return Err(format!("bind: {}", std::io::Error::last_os_error()));
    }
    Ok(fd)
}

fn pump(dev: File, stream: TcpStream) {
    let (Ok(out), Ok(reader)) = (stream.try_clone(), dev.try_clone()) else {
        eprintln!("[btd] cannot split the tunnel");
        return;
    };
    led_signal(livi_base::run::LED_BT_HOST, true);
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let up = std::thread::spawn(move || out_bound(reader, out, &flag));
    in_bound(dev, &stream);
    stop.store(true, Ordering::Relaxed);
    let _ = stream.shutdown(std::net::Shutdown::Both);
    let _ = up.join();
    led_signal("bt-connected", false);
    led_signal("bt-paging", false);
    led_signal(livi_base::run::LED_BT_HOST, false);
}

fn out_bound(dev: File, mut out: TcpStream, stop: &AtomicBool) {
    let mut buf = [0u8; PACKET_MAX];
    let mut links = HashSet::new();
    while !stop.load(Ordering::Relaxed) {
        if !readable(dev.as_raw_fd(), POLL_MS) {
            continue;
        }
        let n = match (&dev).read(&mut buf) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e) => {
                eprintln!("[btd] read hci0: {e}");
                return;
            }
        };
        watch_link(&buf[..n], &mut links);
        if let Err(e) = out.write_all(&tunnel::frame(&buf[..n])) {
            eprintln!("[btd] send: {e}");
            return;
        }
    }
}

fn watch_link(pkt: &[u8], links: &mut HashSet<u16>) {
    if pkt.first() != Some(&HCI_EVT_PKT) || pkt.len() < 6 {
        return;
    }
    let handle = u16::from_le_bytes([pkt[4], pkt[5]]) & 0x0fff;
    match pkt[1] {
        EV_CONN_REQUEST if pkt.get(12) == Some(&LINK_ACL) => led_signal("bt-paging", true),
        EV_CONN_COMPLETE => {
            led_signal("bt-paging", false);
            if pkt[3] == 0x00 && pkt.get(12) == Some(&LINK_ACL) {
                links.insert(handle);
                led_signal("bt-connected", true);
            }
        }
        EV_DISCONN_COMPLETE if pkt[3] == 0x00 => {
            links.remove(&handle);
            if links.is_empty() {
                led_signal("bt-connected", false);
            }
        }
        _ => {}
    }
}

fn led_signal(name: &str, on: bool) {
    let path = format!("{}/{name}", livi_base::run::LED_DIR);
    if on {
        let _ = std::fs::create_dir_all(livi_base::run::LED_DIR);
        let _ = std::fs::write(&path, "");
    } else {
        let _ = std::fs::remove_file(&path);
    }
}

fn in_bound(mut dev: File, stream: &TcpStream) {
    let mut input = stream;
    let mut buf = [0u8; PACKET_MAX];
    loop {
        let n = match tunnel::receive(&mut input, &mut buf) {
            Ok(n) => n,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::UnexpectedEof {
                    eprintln!("[btd] receive: {e}");
                }
                return;
            }
        };
        if let Err(e) = dev.write_all(&buf[..n]) {
            if e.raw_os_error() != Some(libc::EINVAL) {
                eprintln!("[btd] write {IFACE}: {e}");
                return;
            }
            eprintln!("[btd] {IFACE} refused a packet of type {:#04x}", buf[0]);
        }
    }
}

fn readable(fd: RawFd, ms: i32) -> bool {
    let mut p = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: p is one valid pollfd for the call.
    unsafe { libc::poll(&raw mut p, 1, ms) > 0 }
}
