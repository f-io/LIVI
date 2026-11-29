// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io::{self, Result};
use std::net::Ipv4Addr;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::Mutex;

const DHCP_MAGIC: [u8; 4] = [99, 130, 83, 99];
const OPT_MSGTYPE: u8 = 53;
const OPT_SUBNET: u8 = 1;
const OPT_LEASE: u8 = 51;
const OPT_SERVER: u8 = 54;
const OPT_ROUTER: u8 = 3;
const OPT_DNS: u8 = 6;
const OPT_END: u8 = 255;
/// At most this many DNS servers go into a reply (option 6 carries 4 bytes each).
pub const MAX_DNS: usize = 3;
/// A net.conf longer than this is ignored whole.
pub const MAX_CONF: usize = 4096;

/// Optional settings a reply carries besides address, subnet, lease and server. Empty by default, so a server
/// without a net.conf answers exactly as before. A router lets a phone on the Link's Wi-Fi use a host's internet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    pub router: Option<Ipv4Addr>,
    pub dns: Vec<Ipv4Addr>,
}

impl Options {
    /// Parse `key=value` lines (`router=10.10.10.100`, `dns=1.1.1.1,8.8.8.8`). Comments (#) and blank lines are
    /// skipped. A router outside `server`'s /24, equal to the server, or not a plain unicast address is dropped, and
    /// so are DNS entries that are not unicast; at most MAX_DNS are kept. Unknown keys are ignored.
    pub fn parse(text: &str, server: Ipv4Addr) -> Options {
        let mut out = Options::default();
        if text.len() > MAX_CONF {
            return out;
        }
        let unicast = |a: &Ipv4Addr| {
            !(a.is_unspecified() || a.is_broadcast() || a.is_multicast() || a.is_loopback())
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "router" => {
                    let same_net = |a: &Ipv4Addr| a.octets()[..3] == server.octets()[..3];
                    out.router = value.trim().parse::<Ipv4Addr>().ok().filter(|a| {
                        unicast(a) && same_net(a) && *a != server && a.octets()[3] != 255
                    });
                }
                "dns" => {
                    out.dns = value
                        .split(',')
                        .filter_map(|v| v.trim().parse::<Ipv4Addr>().ok())
                        .filter(unicast)
                        .take(MAX_DNS)
                        .collect();
                }
                _ => {}
            }
        }
        out
    }
}

const MSG_DISCOVER: u8 = 1;
const MSG_OFFER: u8 = 2;
const MSG_REQUEST: u8 = 3;
const MSG_ACK: u8 = 5;

struct Leases {
    entries: Vec<([u8; 6], u8)>,
    next: u8,
    pool_start: u8,
    pool_end: u8,
}
impl Leases {
    fn new(pool_start: u8, pool_end: u8) -> Self {
        Self {
            entries: Vec::new(),
            next: pool_start,
            pool_start,
            pool_end,
        }
    }
    fn assign(&mut self, mac: [u8; 6]) -> u8 {
        if let Some(&(_, ip)) = self.entries.iter().find(|(m, _)| *m == mac) {
            return ip;
        }
        let ip = self.next;
        self.next = if self.next >= self.pool_end {
            self.pool_start
        } else {
            self.next + 1
        };
        self.entries.push((mac, ip));
        ip
    }
}

pub fn serve(iface: &str, server_ip: Ipv4Addr, pool_start: u8, pool_end: u8) -> Result<()> {
    serve_with(iface, server_ip, pool_start, pool_end, &Options::default)
}

/// As `serve`, with `options` asked for before every reply (so a changed net.conf takes effect without a restart).
pub fn serve_with(
    iface: &str,
    server_ip: Ipv4Addr,
    pool_start: u8,
    pool_end: u8,
    options: &dyn Fn() -> Options,
) -> Result<()> {
    // SAFETY: every pointer passed points to a live local or buffer of the size passed with it.
    unsafe {
        let sock = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        if sock < 0 {
            return Err(io::Error::last_os_error());
        }
        let _owned = OwnedFd::from_raw_fd(sock);
        let one: libc::c_int = 1;
        libc::setsockopt(
            sock,
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            &one as *const _ as *const _,
            size_of::<libc::c_int>() as u32,
        );
        libc::setsockopt(
            sock,
            libc::SOL_SOCKET,
            libc::SO_BROADCAST,
            &one as *const _ as *const _,
            size_of::<libc::c_int>() as u32,
        );
        let iface_bytes = iface.as_bytes();
        if libc::setsockopt(
            sock,
            libc::SOL_SOCKET,
            libc::SO_BINDTODEVICE,
            iface_bytes.as_ptr() as *const _,
            iface_bytes.len() as u32,
        ) < 0
        {
            return Err(io::Error::last_os_error());
        }

        let addr = libc::sockaddr_in {
            sin_family: libc::AF_INET as u16,
            sin_port: 67u16.to_be(),
            sin_addr: libc::in_addr { s_addr: 0 },
            sin_zero: [0; 8],
        };
        if libc::bind(
            sock,
            &addr as *const _ as *const _,
            size_of_val(&addr) as u32,
        ) < 0
        {
            return Err(io::Error::last_os_error());
        }
        eprintln!("[dhcp] bound to :67 on {iface}");

        let leases = Mutex::new(Leases::new(pool_start, pool_end));
        let mut buf = [0u8; 1500];
        loop {
            let mut from: libc::sockaddr_in = std::mem::zeroed();
            let mut fromlen = size_of::<libc::sockaddr_in>() as u32;
            let n = libc::recvfrom(
                sock,
                buf.as_mut_ptr() as *mut _,
                buf.len(),
                0,
                &mut from as *mut _ as *mut _,
                &mut fromlen,
            );
            if n < 240 {
                continue;
            }
            let n = n as usize;
            let pkt = &buf[..n];
            if pkt.len() < 240 || pkt[236..240] != DHCP_MAGIC {
                continue;
            }
            let op = pkt[0];
            if op != 1 {
                continue;
            }
            let xid = &pkt[4..8];
            let flags = &pkt[10..12];
            let chaddr: [u8; 6] = pkt[28..34].try_into().unwrap();

            let mut msgtype = 0u8;
            let mut i = 240;
            while i < pkt.len() {
                let code = pkt[i];
                if code == 0 {
                    i += 1;
                    continue;
                }
                if code == OPT_END {
                    break;
                }
                if i + 2 > pkt.len() {
                    break;
                }
                let len = pkt[i + 1] as usize;
                if i + 2 + len > pkt.len() {
                    break;
                }
                let val = &pkt[i + 2..i + 2 + len];
                if code == OPT_MSGTYPE && !val.is_empty() {
                    msgtype = val[0];
                }
                i += 2 + len;
            }
            if !(msgtype == MSG_DISCOVER || msgtype == MSG_REQUEST) {
                continue;
            }

            let last_octet = {
                let mut l = leases.lock().unwrap();
                l.assign(chaddr)
            };
            let so = server_ip.octets();
            let yiaddr = Ipv4Addr::new(so[0], so[1], so[2], last_octet);
            let reply_type = if msgtype == MSG_DISCOVER {
                MSG_OFFER
            } else {
                MSG_ACK
            };

            let out = build_reply(
                xid,
                flags,
                chaddr,
                yiaddr,
                server_ip,
                reply_type,
                &options(),
            );
            let label = if reply_type == MSG_OFFER {
                "OFFER"
            } else {
                "ACK"
            };
            eprintln!("[dhcp] {label} -> {yiaddr} mac={:02x?}", chaddr);

            let dst = libc::sockaddr_in {
                sin_family: libc::AF_INET as u16,
                sin_port: 68u16.to_be(),
                sin_addr: libc::in_addr {
                    s_addr: u32::from_be_bytes([so[0], so[1], so[2], 255]).to_be(),
                },
                sin_zero: [0; 8],
            };
            if libc::sendto(
                sock,
                out.as_ptr() as *const _,
                out.len(),
                0,
                &dst as *const _ as *const _,
                size_of_val(&dst) as u32,
            ) < 0
            {
                eprintln!(
                    "[dhcp] {label} not sent: {}",
                    std::io::Error::last_os_error()
                );
            }
        }
    }
}

fn build_reply(
    xid: &[u8],
    flags: &[u8],
    chaddr: [u8; 6],
    yiaddr: Ipv4Addr,
    server_ip: Ipv4Addr,
    msgtype: u8,
    options: &Options,
) -> Vec<u8> {
    let mut b = vec![0u8; 240];
    b[0] = 2;
    b[1] = 1;
    b[2] = 6;
    b[3] = 0;
    b[4..8].copy_from_slice(xid);
    b[10..12].copy_from_slice(flags);
    b[16..20].copy_from_slice(&yiaddr.octets());
    b[20..24].copy_from_slice(&server_ip.octets());
    b[28..34].copy_from_slice(&chaddr);
    b[236..240].copy_from_slice(&DHCP_MAGIC);

    b.extend_from_slice(&[OPT_MSGTYPE, 1, msgtype]);
    b.extend_from_slice(&[OPT_SERVER, 4]);
    b.extend_from_slice(&server_ip.octets());
    b.extend_from_slice(&[OPT_LEASE, 4, 0, 0x01, 0x51, 0x80]);
    b.extend_from_slice(&[OPT_SUBNET, 4, 255, 255, 255, 0]);
    if let Some(router) = options.router {
        b.extend_from_slice(&[OPT_ROUTER, 4]);
        b.extend_from_slice(&router.octets());
    }
    let dns = &options.dns[..options.dns.len().min(MAX_DNS)];
    if !dns.is_empty() {
        b.extend_from_slice(&[OPT_DNS, (4 * dns.len()) as u8]);
        for d in dns {
            b.extend_from_slice(&d.octets());
        }
    }
    b.push(OPT_END);
    while b.len() < 300 {
        b.push(0);
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: Ipv4Addr = Ipv4Addr::new(10, 10, 10, 1);

    fn opts(pkt: &[u8]) -> Vec<(u8, Vec<u8>)> {
        let mut out = Vec::new();
        let mut i = 240;
        while i < pkt.len() && pkt[i] != OPT_END {
            if pkt[i] == 0 {
                i += 1;
                continue;
            }
            let len = pkt[i + 1] as usize;
            out.push((pkt[i], pkt[i + 2..i + 2 + len].to_vec()));
            i += 2 + len;
        }
        out
    }

    #[test]
    fn without_options_the_reply_is_unchanged() {
        let r = build_reply(
            &[1, 2, 3, 4],
            &[0, 0],
            [1; 6],
            Ipv4Addr::new(10, 10, 10, 100),
            SERVER,
            MSG_OFFER,
            &Options::default(),
        );
        let codes: Vec<u8> = opts(&r).into_iter().map(|(c, _)| c).collect();
        assert_eq!(codes, vec![OPT_MSGTYPE, OPT_SERVER, OPT_LEASE, OPT_SUBNET]);
        assert_eq!(r.len(), 300);
    }

    #[test]
    fn router_and_dns_are_carried() {
        let o = Options::parse("router=10.10.10.100\ndns=1.1.1.1, 8.8.8.8\n", SERVER);
        let r = build_reply(
            &[0; 4],
            &[0, 0],
            [2; 6],
            Ipv4Addr::new(10, 10, 10, 101),
            SERVER,
            MSG_ACK,
            &o,
        );
        let all = opts(&r);
        assert!(all.contains(&(OPT_ROUTER, vec![10, 10, 10, 100])));
        assert!(all.contains(&(OPT_DNS, vec![1, 1, 1, 1, 8, 8, 8, 8])));
    }

    #[test]
    fn bad_values_are_dropped() {
        for bad in [
            "router=10.10.10.1",
            "router=192.168.1.1",
            "router=10.10.10.255",
            "router=0.0.0.0",
            "router=224.0.0.1",
            "router=10.10.10.300",
            "router=",
            "router=10.10.10.100;rm -rf /",
        ] {
            assert_eq!(Options::parse(bad, SERVER).router, None, "{bad}");
        }
        let o = Options::parse("dns=255.255.255.255,127.0.0.1,0.0.0.0,abc,9.9.9.9", SERVER);
        assert_eq!(o.dns, vec![Ipv4Addr::new(9, 9, 9, 9)]);
        let many = Options::parse("dns=1.1.1.1,1.0.0.1,8.8.8.8,8.8.4.4,9.9.9.9", SERVER);
        assert_eq!(many.dns.len(), MAX_DNS);
        assert_eq!(
            Options::parse(&"#".repeat(MAX_CONF + 1), SERVER),
            Options::default()
        );
    }

    #[test]
    fn garbage_never_panics() {
        let mut seed = 0x2545_f491u32;
        for _ in 0..20_000 {
            let len = (seed % 300) as usize;
            let text: String = (0..len)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    b"router=dns.,0123456789\n# \xff"[(seed % 26) as usize] as char
                })
                .collect();
            let o = Options::parse(&text, SERVER);
            assert!(o.dns.len() <= MAX_DNS);
            let r = build_reply(
                &[0; 4],
                &[0, 0],
                [3; 6],
                Ipv4Addr::new(10, 10, 10, 102),
                SERVER,
                MSG_OFFER,
                &o,
            );
            assert!(
                r.len() <= 576,
                "reply must fit the minimum DHCP message size"
            );
        }
    }
}
