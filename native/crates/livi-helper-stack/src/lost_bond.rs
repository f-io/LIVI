// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

const BTPROTO_HCI: libc::c_int = 1;
const CHANNEL_CONTROL: u16 = 3;
const NO_DEVICE: u16 = 0xffff;
const DEVICE_DISCONNECTED: u16 = 0x000c;
const KEY_MISSING: u8 = 0x04;

#[repr(C)]
struct SockaddrHci {
    family: libc::sa_family_t,
    device: u16,
    channel: u16,
}

fn listen() -> io::Result<AsyncFd<OwnedFd>> {
    // SAFETY: plain socket call, the descriptor is owned right after the check.
    let fd = unsafe {
        libc::socket(
            libc::AF_BLUETOOTH,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            BTPROTO_HCI,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is a fresh descriptor nobody else holds.
    let sock = unsafe { OwnedFd::from_raw_fd(fd) };
    let to = SockaddrHci {
        family: libc::AF_BLUETOOTH as _,
        device: NO_DEVICE,
        channel: CHANNEL_CONTROL,
    };
    // SAFETY: to is a filled address of the size passed with it.
    if unsafe { libc::bind(fd, &to as *const _ as *const _, size_of_val(&to) as _) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the AsyncFd owns the descriptor, so it stays open and unchanged while registered.
    Ok(unsafe { AsyncFd::register(sock) }?)
}

fn lost(event: &[u8], index: u16) -> Option<String> {
    let word = |at: usize| Some(u16::from_le_bytes([*event.get(at)?, *event.get(at + 1)?]));
    if word(0)? != DEVICE_DISCONNECTED || word(2)? != index || *event.get(13)? != KEY_MISSING {
        return None;
    }
    let a = event.get(6..12)?;
    Some(format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        a[5], a[4], a[3], a[2], a[1], a[0]
    ))
}

async fn next(sock: &AsyncFd<OwnedFd>, index: u16) -> io::Result<Option<String>> {
    let mut buf = [0u8; 512];
    let n = sock
        .async_io(Interest::READABLE, |fd| {
            // SAFETY: buf is writable for the length passed with it.
            let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr() as *mut _, buf.len(), 0) };
            usize::try_from(n).map_err(|_| io::Error::last_os_error())
        })
        .await?;
    Ok(lost(&buf[..n], index))
}

pub async fn watch(conn: zbus::Connection, adapter: String) {
    let Some(index) = adapter.strip_prefix("hci").and_then(|i| i.parse().ok()) else {
        return;
    };
    let sock = match listen() {
        Ok(sock) => sock,
        Err(e) => {
            eprintln!("[bt] cannot tell when a phone drops its pairing: {e}");
            return;
        }
    };
    loop {
        match next(&sock, index).await {
            Ok(Some(mac)) => {
                println!("[bt] {mac} no longer knows its pairing, dropping the key");
                if let Err(e) = crate::shared_sock::remove_device(&conn, &adapter, &mac).await {
                    eprintln!("[bt] {mac}: {e}");
                }
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("[bt] cannot tell when a phone drops its pairing: {e}");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_key_on_our_adapter_counts() {
        let event = |code: u8, index: u8, reason: u8| {
            [
                &[code, 0, index, 0, 8, 0][..],
                &[0x55, 0x44, 0x33, 0x22, 0x11, 0x02],
                &[0, reason],
            ]
            .concat()
        };
        assert_eq!(
            lost(&event(0x0c, 0, 4), 0).as_deref(),
            Some("02:11:22:33:44:55")
        );
        assert_eq!(lost(&event(0x0c, 0, 1), 0), None);
        assert_eq!(lost(&event(0x0c, 1, 4), 0), None);
        assert_eq!(lost(&event(0x0b, 0, 4), 0), None);
        assert_eq!(lost(&event(0x0c, 0, 4)[..13], 0), None);
    }
}
