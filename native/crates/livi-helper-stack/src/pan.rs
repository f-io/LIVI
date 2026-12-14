// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::fs::File;
use std::io::{self, Read, Write};
use std::net::Ipv4Addr;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use tokio::sync::watch;

use crate::gateway::{self, Gateway, Phones};
use crate::wifi_ap::run_cmd;

pub const BRIDGE: &str = "livi-pan";
const ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 10, 20, 1);
const TAP: &[u8] = b"livi-pan%d";
const TUN: &str = "/dev/net/tun";
const QUEUE: &str = "32";
const SEND_BUFFER: usize = 16 * 1024;
const FRAME_MAX: usize = 1600;
const POLL: Duration = Duration::from_secs(2);

fn ip(args: &[&str]) -> io::Result<()> {
    let out = Command::new(livi_base::sys::tool("ip"))
        .args(args)
        .stdout(Stdio::null())
        .output()?;
    if out.status.success() {
        return Ok(());
    }
    Err(io::Error::other(
        String::from_utf8_lossy(&out.stderr).trim().to_string(),
    ))
}

struct Bridge;

impl Bridge {
    fn up() -> io::Result<Self> {
        let sys = Path::new("/sys/class/net").join(BRIDGE);
        if !sys.exists() {
            ip(&["link", "add", "name", BRIDGE, "type", "bridge"])?;
        }
        let bridge = Self;
        std::fs::write(sys.join("bridge/forward_delay"), "0")?;
        ip(&["addr", "replace", &format!("{ADDRESS}/24"), "dev", BRIDGE])?;
        ip(&["link", "set", BRIDGE, "up"])?;
        let zone = format!("--change-interface={BRIDGE}");
        run_cmd("firewall-cmd", &["--zone=trusted", &zone]);
        Ok(bridge)
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = ip(&["link", "del", BRIDGE]);
    }
}

fn serve(config: &Path) -> io::Result<(Gateway, Bridge)> {
    let bridge = Bridge::up()?;
    let gateway = gateway::serve(
        gateway::BLUETOOTH,
        Phones {
            iface: BRIDGE.into(),
            address: ADDRESS,
        },
        config.with_file_name("dhcp-leases-bluetooth"),
        gateway::shares_in(config.to_path_buf()),
    );
    Ok((gateway, bridge))
}

pub async fn follow(config: PathBuf, offered: watch::Sender<bool>) {
    let mut shares = gateway::shares_in(config.clone());
    let mut served = None;
    loop {
        let on = shares().any();
        if on && served.is_none() {
            match serve(&config) {
                Ok(up) => served = Some(up),
                Err(e) => {
                    eprintln!("[pan] no internet over bluetooth: {e}");
                    return;
                }
            }
        }
        offered.send_if_modified(|was| std::mem::replace(was, on) != on);
        tokio::time::sleep(POLL).await;
    }
}

fn tap() -> io::Result<(File, String)> {
    let file = File::options().read(true).write(true).open(TUN)?;
    // SAFETY: all-zero is a valid ifreq.
    let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
    for (to, from) in req.ifr_name.iter_mut().zip(TAP) {
        *to = *from as libc::c_char;
    }
    req.ifr_ifru.ifru_flags = (libc::IFF_TAP | libc::IFF_NO_PI) as libc::c_short;
    // SAFETY: the kernel reads and fills one ifreq behind this pointer.
    if unsafe { libc::ioctl(file.as_raw_fd(), libc::TUNSETIFF as _, &mut req) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let name = req.ifr_name.iter().take_while(|c| **c != 0);
    Ok((file, name.map(|c| *c as u8 as char).collect()))
}

pub fn attach(phone: String, frames: UnixDatagram) {
    std::thread::spawn(move || match carry(&frames) {
        Ok(()) => println!("[pan] {phone} left the internet over bluetooth"),
        Err(e) => {
            eprintln!("[pan] {phone} gets no internet over bluetooth: {e}");
            let _ = frames.send(&[]);
        }
    });
}

fn carry(frames: &UnixDatagram) -> io::Result<()> {
    let (tap, name) = tap()?;
    ip(&[
        "link",
        "set",
        &name,
        "txqueuelen",
        QUEUE,
        "master",
        BRIDGE,
        "up",
    ])?;
    socket2::SockRef::from(frames).set_send_buffer_size(SEND_BUFFER)?;
    std::thread::scope(|threads| {
        threads.spawn(|| {
            let mut buf = [0u8; FRAME_MAX];
            while let Ok(n) = (&tap).read(&mut buf) {
                if frames.send(&buf[..n]).is_err() {
                    break;
                }
            }
            let _ = frames.send(&[]);
        });
        let mut buf = [0u8; FRAME_MAX];
        while let Ok(n) = frames.recv(&mut buf) {
            if n == 0 {
                break;
            }
            let _ = (&tap).write(&buf[..n]);
        }
        let _ = ip(&["link", "del", &name]);
    });
    Ok(())
}
