// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::net::SocketAddr;

#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod client;
#[cfg(any(target_os = "android", target_os = "linux"))]
mod fdpass;
#[cfg(all(feature = "host", any(target_os = "android", target_os = "linux")))]
pub mod host;
pub mod tcp;
pub mod udp;
#[cfg(any(target_os = "android", target_os = "linux"))]
mod wire;

pub use tcp::{Listener, Stream, SyncListener, SyncStream};
pub use udp::{Datagram, SyncDatagram};

const LINK_SCOPE: u32 = 0x4c00_0000;
const LINK_SCOPE_MASK: u32 = 0xff00_0000;
const PHONE: u32 = 0x0001_0000;

pub fn link_scope(link: u16, phone: bool) -> u32 {
    LINK_SCOPE | if phone { PHONE } else { 0 } | u32::from(link)
}

pub fn link_of(scope: u32) -> Option<u16> {
    is_link_scope(scope).then_some((scope & 0xffff) as u16)
}

pub fn is_link_scope(scope: u32) -> bool {
    scope & LINK_SCOPE_MASK == LINK_SCOPE
}

pub fn on_link(addr: &SocketAddr) -> bool {
    match addr {
        SocketAddr::V6(a) => is_link_scope(a.scope_id()),
        SocketAddr::V4(_) => false,
    }
}

pub fn on_phone_link(addr: &SocketAddr) -> bool {
    match addr {
        SocketAddr::V6(a) => is_link_scope(a.scope_id()) && a.scope_id() & PHONE != 0,
        SocketAddr::V4(_) => false,
    }
}

pub fn any_v6(port: u16) -> SocketAddr {
    SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_scopes_stay_apart_from_interface_indexes() {
        assert!(is_link_scope(link_scope(0, true)));
        assert!(is_link_scope(link_scope(7, false)));
        assert!(!is_link_scope(3));
        assert!(!is_link_scope(0));
        assert_eq!(link_of(link_scope(7, true)), Some(7));
        assert_eq!(link_of(3), None);
        let phone: SocketAddr = format!("[fe80::1%{}]:5", link_scope(2, true))
            .parse()
            .unwrap();
        assert!(on_link(&phone));
        assert!(on_phone_link(&phone));
        let network: SocketAddr = format!("[::ffff:10.0.0.2%{}]:5", link_scope(1, false))
            .parse()
            .unwrap();
        assert!(on_link(&network));
        assert!(!on_phone_link(&network));
        assert!(!on_link(&"[fe80::1%3]:5".parse().unwrap()));
        assert!(!on_link(&"10.0.0.1:5".parse().unwrap()));
    }
}
