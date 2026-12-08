// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#[cfg(target_os = "linux")]
use std::process::Command;

#[cfg(not(target_os = "macos"))]
pub fn wlan_mac(iface: &str) -> Option<String> {
    std::fs::read_to_string(format!("/sys/class/net/{iface}/address"))
        .ok()
        .map(|s| s.trim().to_uppercase())
        .filter(|s| !s.is_empty())
}

#[cfg(target_os = "macos")]
pub fn wlan_mac(iface: &str) -> Option<String> {
    let want = std::ffi::CString::new(iface).ok()?;
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: ifap is a valid out-pointer for getifaddrs.
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 {
        return None;
    }
    let mut out = None;
    let mut cur = ifap;
    while !cur.is_null() {
        // SAFETY: cur is a non-null node of the getifaddrs list, which lives until freeifaddrs.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
            continue;
        }
        // SAFETY: ifa_name was checked non-null and is a NUL-terminated string of the live list.
        if unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) } != want.as_c_str() {
            continue;
        }
        // SAFETY: ifa_addr was checked non-null and points to a sockaddr of the live list.
        let sa = unsafe { &*ifa.ifa_addr };
        if i32::from(sa.sa_family) != libc::AF_LINK {
            continue;
        }
        // SAFETY: sa_family is AF_LINK, so ifa_addr points to a sockaddr_dl.
        let sdl = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_dl) };
        if sdl.sdl_alen != 6 {
            continue;
        }
        let base = sdl.sdl_nlen as usize;
        let mac: Vec<String> = (0..6)
            .map(|i| format!("{:02X}", sdl.sdl_data[base + i] as u8))
            .collect();
        out = Some(mac.join(":"));
        break;
    }
    // SAFETY: ifap came from a successful getifaddrs and is not used afterwards.
    unsafe { libc::freeifaddrs(ifap) };
    out
}

#[cfg(target_os = "linux")]
pub fn wlan_link_local(iface: &str) -> Option<String> {
    let out = Command::new(livi_base::sys::tool("ip"))
        .args(["-6", "-o", "addr", "show", "dev", iface, "scope", "link"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace()
        .find(|t| t.starts_with("fe80:"))
        .map(|t| t.split('/').next().unwrap_or(t).to_string())
}

#[cfg(not(target_os = "linux"))]
pub fn wlan_link_local(iface: &str) -> Option<String> {
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: ifap is a valid out-pointer for getifaddrs.
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 {
        return None;
    }
    let mut out = None;
    let mut cur = ifap;
    while !cur.is_null() {
        // SAFETY: cur is a non-null node of the getifaddrs list, which lives until freeifaddrs.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
            continue;
        }
        // SAFETY: ifa_name was checked non-null and is a NUL-terminated string of the live list.
        let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }.to_str();
        if name.map(device) != Ok(iface) {
            continue;
        }
        // SAFETY: ifa_addr was checked non-null and points to a sockaddr of the live list.
        let sa = unsafe { &*ifa.ifa_addr };
        if i32::from(sa.sa_family) != libc::AF_INET6 {
            continue;
        }
        // SAFETY: sa_family is AF_INET6, so ifa_addr points to a sockaddr_in6.
        let sin6 = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in6) };
        let mut a = sin6.sin6_addr.s6_addr;
        if a[0] == 0xfe && (a[1] & 0xc0) == 0x80 {
            a[2] = 0;
            a[3] = 0;
            out = Some(std::net::Ipv6Addr::from(a).to_string());
            break;
        }
    }
    // SAFETY: ifap came from a successful getifaddrs and is not used afterwards.
    unsafe { libc::freeifaddrs(ifap) };
    out
}

/// The MAC inside an EUI-64 IPv6 link-local address (`fe80::xxxx:xxff:fexx:xxxx`).
/// Android hides /sys/class/net/*/address from apps, but not the interface's IPv6 addresses.
/// A stable-privacy address (no `ff:fe` marker) yields nothing rather than a made-up MAC.
pub fn mac_from_link_local(addr: &str) -> Option<String> {
    let a = addr
        .split(['/', '%'])
        .next()?
        .parse::<std::net::Ipv6Addr>()
        .ok()?
        .octets();
    if a[..8] != [0xfe, 0x80, 0, 0, 0, 0, 0, 0] || a[11] != 0xff || a[12] != 0xfe {
        return None;
    }
    let mac = [a[8] ^ 0x02, a[9], a[10], a[13], a[14], a[15]];
    if mac[0] & 0x01 != 0 || mac == [0; 6] || mac == [0x02, 0, 0, 0, 0, 0] {
        return None;
    }
    Some(mac.map(|b| format!("{b:02X}")).join(":"))
}

pub fn iface_facing(peer: &str) -> Option<String> {
    facing(peer).map(|(name, _)| name)
}

pub fn ipv4_of(iface: &str) -> Option<std::net::Ipv4Addr> {
    first_ipv4(|name, _| name == iface).map(|(_, addr)| addr)
}

fn facing(peer: &str) -> Option<(String, std::net::Ipv4Addr)> {
    use std::net::ToSocketAddrs;
    let host = peer.rsplit_once(':').map(|(h, _)| h).unwrap_or(peer);
    let ip: std::net::Ipv4Addr = match host.parse() {
        Ok(ip) => ip,
        Err(_) => (host, 0u16).to_socket_addrs().ok()?.find_map(|a| match a {
            std::net::SocketAddr::V4(v4) => Some(*v4.ip()),
            std::net::SocketAddr::V6(_) => None,
        })?,
    };
    let subnet = u32::from(ip) & 0xffff_ff00;
    first_ipv4(|_, own| u32::from(own) & 0xffff_ff00 == subnet)
}

fn first_ipv4(
    wanted: impl Fn(&str, std::net::Ipv4Addr) -> bool,
) -> Option<(String, std::net::Ipv4Addr)> {
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: ifap is a valid out-pointer for getifaddrs.
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 {
        return None;
    }
    let mut out = None;
    let mut cur = ifap;
    while !cur.is_null() {
        // SAFETY: cur is a non-null node of the getifaddrs list, which lives until freeifaddrs.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
            continue;
        }
        // SAFETY: ifa_addr was checked non-null and points to a sockaddr of the live list.
        let sa = unsafe { &*ifa.ifa_addr };
        if i32::from(sa.sa_family) != libc::AF_INET {
            continue;
        }
        // SAFETY: sa_family is AF_INET, so ifa_addr points to a sockaddr_in.
        let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
        let own = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
        // SAFETY: ifa_name was checked non-null and is a NUL-terminated string of the live list.
        if let Ok(name) = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }
            .to_str()
            .map(device)
            && wanted(name, own)
        {
            out = Some((name.to_string(), own));
            break;
        }
    }
    // SAFETY: ifap came from a successful getifaddrs and is not used afterwards.
    unsafe { libc::freeifaddrs(ifap) };
    out
}

/// getifaddrs names an address by its label ("tun0:1"), and bionic hands an
/// interface's IPv6 entries the label of its IPv4 one. ':' is never part of a device name.
fn device(label: &str) -> &str {
    label.split(':').next().unwrap_or(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loopback_interface_has_its_address() {
        let lo = if cfg!(target_os = "macos") {
            "lo0"
        } else {
            "lo"
        };
        assert_eq!(ipv4_of(lo), Some(std::net::Ipv4Addr::LOCALHOST));
        assert_eq!(ipv4_of("no-such-iface"), None);
    }

    #[test]
    fn an_eui64_link_local_gives_back_its_mac() {
        // Redmi Note 10S p2p0: dumpsys wifip2p reports deviceAddress b2:6e:cb:4d:3c:1d
        assert_eq!(
            mac_from_link_local("fe80::b06e:cbff:fe4d:3c1d"),
            Some("B2:6E:CB:4D:3C:1D".into())
        );
        assert_eq!(
            mac_from_link_local("fe80::b06e:cbff:fe4d:3c1d/64"),
            Some("B2:6E:CB:4D:3C:1D".into())
        );
        assert_eq!(
            mac_from_link_local("fe80::b06e:cbff:fe4d:3c1d%p2p0"),
            Some("B2:6E:CB:4D:3C:1D".into())
        );
    }

    #[test]
    fn other_addresses_give_no_mac() {
        assert_eq!(mac_from_link_local("fe80::1c2d:3e4f:5a6b:7c8d"), None); // stable privacy
        assert_eq!(mac_from_link_local("fd34:b42f:30d5::80"), None); // not link-local
        assert_eq!(mac_from_link_local("fe80::ff:fe00:0"), None); // masked 02:00:00:00:00:00
        assert_eq!(mac_from_link_local("fe80::301:2ff:fe03:405"), None); // multicast MAC
        assert_eq!(mac_from_link_local("not an address"), None);
    }
}
