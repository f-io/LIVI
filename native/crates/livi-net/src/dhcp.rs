// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io;
use std::net::{Ipv4Addr, UdpSocket};
use std::ops::RangeInclusive;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::Path;

const DHCP_MAGIC: [u8; 4] = [99, 130, 83, 99];
const HEADER: usize = 240;

const OPT_SUBNET: u8 = 1;
const OPT_ROUTER: u8 = 3;
const OPT_DNS: u8 = 6;
const OPT_REQUESTED: u8 = 50;
const OPT_LEASE: u8 = 51;
const OPT_MSGTYPE: u8 = 53;
const OPT_SERVER: u8 = 54;
const OPT_RENEWAL: u8 = 58;
const OPT_REBINDING: u8 = 59;
const OPT_END: u8 = 255;

const MSG_DISCOVER: u8 = 1;
const MSG_OFFER: u8 = 2;
const MSG_REQUEST: u8 = 3;
const MSG_ACK: u8 = 5;
const MSG_NAK: u8 = 6;

const LEASE_SECS: u32 = 7 * 24 * 3600;
const RENEWAL_SECS: u32 = 60;
const REBINDING_SECS: u32 = 5 * 60;
const DNS_MAX: usize = 4;

pub const POOL: RangeInclusive<u8> = 2..=251;

type Mac = [u8; 6];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Router {
    pub address: Ipv4Addr,
    pub dns: Vec<Ipv4Addr>,
}

impl Router {
    pub fn line(&self) -> String {
        std::iter::once(&self.address)
            .chain(&self.dns)
            .map(Ipv4Addr::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn of_line(line: &str) -> Option<Self> {
        let mut all = line.split_whitespace().map(str::parse);
        let address = all.next()?.ok()?;
        let dns = all.collect::<Result<Vec<_>, _>>().ok()?;
        (!dns.is_empty()).then_some(Self { address, dns })
    }
}

struct Leases {
    entries: Vec<(Mac, u8)>,
    pool: RangeInclusive<u8>,
}

impl Leases {
    fn new(pool: RangeInclusive<u8>, stored: &str) -> Self {
        let mut leases = Self {
            entries: Vec::new(),
            pool,
        };
        for line in stored.lines() {
            let Some((mac, host)) = line.split_once(' ') else {
                continue;
            };
            let (Some(mac), Ok(host)) = (livi_base::hex::parse_mac(mac), host.trim().parse())
            else {
                continue;
            };
            if leases.pool.contains(&host) && leases.free(host) && leases.held_by(mac).is_none() {
                leases.entries.push((mac, host));
            }
        }
        leases
    }

    fn stored(&self) -> String {
        self.entries
            .iter()
            .map(|(m, host)| {
                format!(
                    "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} {host}\n",
                    m[0], m[1], m[2], m[3], m[4], m[5]
                )
            })
            .collect()
    }

    fn held_by(&self, mac: Mac) -> Option<u8> {
        self.entries
            .iter()
            .find(|(m, _)| *m == mac)
            .map(|(_, h)| *h)
    }

    fn free(&self, host: u8) -> bool {
        self.entries.iter().all(|(_, h)| *h != host)
    }

    fn assign(&mut self, mac: Mac, wanted: Option<u8>) -> (u8, bool) {
        if let Some(at) = self.entries.iter().position(|(m, _)| *m == mac) {
            let held = self.entries.remove(at);
            self.entries.push(held);
            return (held.1, false);
        }
        let host = wanted
            .filter(|h| self.pool.contains(h) && self.free(*h))
            .or_else(|| self.pool.clone().find(|h| self.free(*h)))
            .unwrap_or_else(|| self.entries.remove(0).1);
        self.entries.push((mac, host));
        (host, true)
    }
}

struct Ask {
    xid: [u8; 4],
    flags: [u8; 2],
    ciaddr: Ipv4Addr,
    mac: Mac,
    kind: u8,
    requested: Option<Ipv4Addr>,
    server: Option<Ipv4Addr>,
}

fn four(val: &[u8]) -> Option<Ipv4Addr> {
    <[u8; 4]>::try_from(val).ok().map(Ipv4Addr::from)
}

fn parse(pkt: &[u8]) -> Option<Ask> {
    if pkt.len() < HEADER || pkt[0] != 1 || pkt[236..HEADER] != DHCP_MAGIC {
        return None;
    }
    let mut ask = Ask {
        xid: pkt[4..8].try_into().ok()?,
        flags: pkt[10..12].try_into().ok()?,
        ciaddr: four(&pkt[12..16])?,
        mac: pkt[28..34].try_into().ok()?,
        kind: 0,
        requested: None,
        server: None,
    };
    let mut rest = &pkt[HEADER..];
    while let Some((&code, tail)) = rest.split_first() {
        if code == OPT_END {
            break;
        }
        if code == 0 {
            rest = tail;
            continue;
        }
        let Some((&len, tail)) = tail.split_first() else {
            break;
        };
        let Some((val, tail)) = tail.split_at_checked(usize::from(len)) else {
            break;
        };
        match code {
            OPT_MSGTYPE => ask.kind = val.first().copied().unwrap_or(0),
            OPT_REQUESTED => ask.requested = four(val),
            OPT_SERVER => ask.server = four(val),
            _ => {}
        }
        rest = tail;
    }
    Some(ask)
}

struct Reply {
    packet: Vec<u8>,
    to: Ipv4Addr,
    kind: u8,
    given: Ipv4Addr,
    new: bool,
}

fn answer(
    ask: &Ask,
    leases: &mut Leases,
    server: Ipv4Addr,
    router: Option<&Router>,
) -> Option<Reply> {
    let [a, b, c, _] = server.octets();
    let at = |host: u8| Ipv4Addr::new(a, b, c, host);
    let ours = |ip: Ipv4Addr| ip.octets()[..3] == [a, b, c];
    let wanted = ask
        .requested
        .or(Some(ask.ciaddr).filter(|ip| !ip.is_unspecified()));
    let host = wanted.filter(|ip| ours(*ip)).map(|ip| ip.octets()[3]);
    let (given, new, kind) = match ask.kind {
        MSG_DISCOVER => {
            let (given, new) = leases.assign(ask.mac, host);
            (at(given), new, MSG_OFFER)
        }
        MSG_REQUEST if ask.server.is_none_or(|s| s == server) => {
            let holds = host.is_some_and(|h| match leases.held_by(ask.mac) {
                Some(held) => held == h,
                None => leases.pool.contains(&h) && leases.free(h),
            });
            if holds {
                let (given, new) = leases.assign(ask.mac, host);
                (at(given), new, MSG_ACK)
            } else {
                (Ipv4Addr::UNSPECIFIED, false, MSG_NAK)
            }
        }
        _ => return None,
    };
    let renews = kind == MSG_ACK && !ask.ciaddr.is_unspecified();
    Some(Reply {
        packet: build_reply(ask, given, server, kind, router),
        to: if renews { ask.ciaddr } else { at(255) },
        kind,
        given,
        new,
    })
}

fn build_reply(
    ask: &Ask,
    yiaddr: Ipv4Addr,
    server: Ipv4Addr,
    kind: u8,
    router: Option<&Router>,
) -> Vec<u8> {
    let mut b = vec![0u8; HEADER];
    b[0] = 2;
    b[1] = 1;
    b[2] = 6;
    b[4..8].copy_from_slice(&ask.xid);
    b[10..12].copy_from_slice(&ask.flags);
    b[16..20].copy_from_slice(&yiaddr.octets());
    b[28..34].copy_from_slice(&ask.mac);
    b[236..HEADER].copy_from_slice(&DHCP_MAGIC);

    let mut option = |code: u8, val: &[u8]| {
        b.extend_from_slice(&[code, val.len() as u8]);
        b.extend_from_slice(val);
    };
    option(OPT_MSGTYPE, &[kind]);
    option(OPT_SERVER, &server.octets());
    if kind != MSG_NAK {
        option(OPT_LEASE, &LEASE_SECS.to_be_bytes());
        option(OPT_SUBNET, &[255, 255, 255, 0]);
        option(OPT_RENEWAL, &RENEWAL_SECS.to_be_bytes());
        option(OPT_REBINDING, &REBINDING_SECS.to_be_bytes());
        if let Some(router) = router.filter(|r| r.address != yiaddr) {
            option(OPT_ROUTER, &router.address.octets());
            let dns: Vec<u8> = router
                .dns
                .iter()
                .take(DNS_MAX)
                .flat_map(Ipv4Addr::octets)
                .collect();
            option(OPT_DNS, &dns);
        }
    }
    b.push(OPT_END);
    if b.len() < 300 {
        b.resize(300, 0);
    }
    b
}

fn listen(iface: &str) -> io::Result<UdpSocket> {
    // SAFETY: every pointer passed points to a live local or buffer of the size passed with it.
    unsafe {
        let sock = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        if sock < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = OwnedFd::from_raw_fd(sock);
        let one: libc::c_int = 1;
        for opt in [libc::SO_REUSEADDR, libc::SO_BROADCAST] {
            libc::setsockopt(
                sock,
                libc::SOL_SOCKET,
                opt,
                &one as *const _ as *const _,
                size_of::<libc::c_int>() as u32,
            );
        }
        if libc::setsockopt(
            sock,
            libc::SOL_SOCKET,
            libc::SO_BINDTODEVICE,
            iface.as_ptr() as *const _,
            iface.len() as u32,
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
        Ok(owned.into())
    }
}

pub struct Server<'a> {
    pub iface: &'a str,
    pub address: Ipv4Addr,
    pub pool: RangeInclusive<u8>,
    pub store: &'a Path,
    pub router: &'a dyn Fn() -> Option<Router>,
    pub on_new: &'a dyn Fn(),
}

impl Server<'_> {
    pub fn serve(&self) -> io::Result<()> {
        let sock = listen(self.iface)?;
        eprintln!("[dhcp] bound to :67 on {}", self.iface);
        let stored = std::fs::read_to_string(self.store).unwrap_or_default();
        let mut leases = Leases::new(self.pool.clone(), &stored);
        let mut buf = [0u8; 1500];
        loop {
            let n = match sock.recv(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let Some(ask) = parse(&buf[..n]) else {
                continue;
            };
            let router = (self.router)();
            let Some(reply) = answer(&ask, &mut leases, self.address, router.as_ref()) else {
                continue;
            };
            let label = match reply.kind {
                MSG_OFFER => "OFFER",
                MSG_ACK => "ACK",
                _ => "NAK",
            };
            if reply.to != ask.ciaddr {
                eprintln!("[dhcp] {label} -> {} mac={:02x?}", reply.given, ask.mac);
            }
            if let Err(e) = sock.send_to(&reply.packet, (reply.to, 68)) {
                eprintln!("[dhcp] {label} not sent: {e}");
            }
            if reply.new {
                self.keep(&leases);
            }
        }
    }

    fn keep(&self, leases: &Leases) {
        match livi_base::fs::write_atomic(self.store, leases.stored(), livi_base::fs::SHARED) {
            Ok(()) => (self.on_new)(),
            Err(e) => eprintln!("[dhcp] {}: {e}", self.store.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: Ipv4Addr = Ipv4Addr::new(10, 10, 0, 1);

    fn router() -> Router {
        Router {
            address: SERVER,
            dns: vec![[9, 9, 9, 9].into(), [1, 1, 1, 1].into()],
        }
    }

    fn mac(n: u8) -> Mac {
        [2, 0, 0, 0, 0, n]
    }

    fn ask(kind: u8, n: u8, requested: Option<Ipv4Addr>) -> Ask {
        Ask {
            xid: [1, 2, 3, 4],
            flags: [0x80, 0],
            ciaddr: Ipv4Addr::UNSPECIFIED,
            mac: mac(n),
            kind,
            requested,
            server: None,
        }
    }

    fn option(packet: &[u8], wanted: u8) -> Option<Vec<u8>> {
        let mut at = HEADER;
        while packet[at] != OPT_END {
            let len = usize::from(packet[at + 1]);
            if packet[at] == wanted {
                return Some(packet[at + 2..at + 2 + len].to_vec());
            }
            at += 2 + len;
        }
        None
    }

    #[test]
    fn a_phone_keeps_its_address_over_a_restart() {
        let mut leases = Leases::new(POOL, "");
        let first = leases.assign(mac(1), None);
        let second = leases.assign(mac(2), None);
        assert_eq!((first, second), ((2, true), (3, true)));
        let mut again = Leases::new(POOL, &leases.stored());
        assert_eq!(again.assign(mac(2), None), (3, false));
        assert_eq!(again.assign(mac(3), None), (4, true));
    }

    #[test]
    fn a_full_pool_gives_up_the_address_unused_longest() {
        let mut leases = Leases::new(10..=12, "");
        for n in 1..=3 {
            leases.assign(mac(n), None);
        }
        leases.assign(mac(1), None);
        assert_eq!(leases.assign(mac(4), None), (11, true));
        assert_eq!(leases.held_by(mac(2)), None);
        assert_eq!(leases.held_by(mac(1)), Some(10));
    }

    #[test]
    fn a_stored_address_outside_the_pool_or_given_twice_is_dropped() {
        let text = "02:00:00:00:00:01 10\n02:00:00:00:00:02 10\n02:00:00:00:00:03 99\nrubbish\n";
        let leases = Leases::new(10..=12, text);
        assert_eq!(leases.entries, [(mac(1), 10)]);
    }

    #[test]
    fn a_request_is_granted_only_for_an_address_the_phone_can_have() {
        let mut leases = Leases::new(POOL, "");
        leases.assign(mac(1), None);
        let mut asks = |n, ip: [u8; 4]| {
            let ask = ask(MSG_REQUEST, n, Some(ip.into()));
            let reply = answer(&ask, &mut leases, SERVER, None).unwrap();
            (reply.kind, reply.given.octets())
        };
        assert_eq!(asks(1, [10, 10, 0, 2]), (MSG_ACK, [10, 10, 0, 2]));
        assert_eq!(asks(2, [10, 10, 0, 2]), (MSG_NAK, [0; 4]));
        assert_eq!(asks(2, [192, 168, 1, 7]), (MSG_NAK, [0; 4]));
        assert_eq!(asks(2, [10, 10, 0, 40]), (MSG_ACK, [10, 10, 0, 40]));
    }

    #[test]
    fn a_request_to_another_server_stays_unanswered() {
        let mut other = ask(MSG_REQUEST, 1, Some(Ipv4Addr::new(10, 10, 0, 2)));
        other.server = Some(Ipv4Addr::new(10, 10, 0, 9));
        assert!(answer(&other, &mut Leases::new(POOL, ""), SERVER, None).is_none());
    }

    #[test]
    fn a_renewal_is_answered_to_the_phone_itself() {
        let mut leases = Leases::new(POOL, "02:00:00:00:00:01 20\n");
        let mut renewal = ask(MSG_REQUEST, 1, None);
        renewal.ciaddr = Ipv4Addr::new(10, 10, 0, 20);
        let reply = answer(&renewal, &mut leases, SERVER, None).unwrap();
        assert_eq!((reply.kind, reply.to), (MSG_ACK, renewal.ciaddr));
        assert!(!reply.new);
    }

    #[test]
    fn the_router_is_named_only_while_there_is_one() {
        let says = |router: Option<&Router>| {
            let reply = answer(
                &ask(MSG_DISCOVER, 1, None),
                &mut Leases::new(POOL, ""),
                SERVER,
                router,
            )
            .unwrap();
            [OPT_ROUTER, OPT_DNS].map(|o| option(&reply.packet, o))
        };
        assert_eq!(says(None), [None, None]);
        assert_eq!(
            says(Some(&router())),
            [Some(vec![10, 10, 0, 1]), Some(vec![9, 9, 9, 9, 1, 1, 1, 1])]
        );
    }

    #[test]
    fn a_phone_asks_again_soon_with_and_without_a_router() {
        for router in [None, Some(&router())] {
            let mut leases = Leases::new(POOL, "");
            let reply = answer(&ask(MSG_DISCOVER, 1, None), &mut leases, SERVER, router).unwrap();
            assert_eq!(
                [OPT_RENEWAL, OPT_REBINDING].map(|o| option(&reply.packet, o)),
                [RENEWAL_SECS, REBINDING_SECS].map(|s| Some(s.to_be_bytes().to_vec()))
            );
        }
    }

    #[test]
    fn the_router_crosses_to_the_link_and_back() {
        assert_eq!(router().line(), "10.10.0.1 9.9.9.9 1.1.1.1");
        assert_eq!(Router::of_line(&router().line()), Some(router()));
        for broken in ["10.10.0.1", "10.10.0.1 nine", "off", ""] {
            assert_eq!(Router::of_line(broken), None);
        }
    }

    #[test]
    fn the_router_is_not_named_to_itself() {
        let host = Router {
            address: Ipv4Addr::new(10, 10, 0, 2),
            dns: vec![[9, 9, 9, 9].into()],
        };
        let mut leases = Leases::new(POOL, "");
        let mut named = |n| {
            let reply = answer(
                &ask(MSG_DISCOVER, n, None),
                &mut leases,
                SERVER,
                Some(&host),
            );
            option(&reply.unwrap().packet, OPT_ROUTER)
        };
        assert_eq!(named(1), None);
        assert_eq!(named(2), Some(vec![10, 10, 0, 2]));
    }

    #[test]
    fn a_packet_is_read_up_to_its_end() {
        let mut pkt = vec![0u8; HEADER];
        pkt[0] = 1;
        pkt[28..34].copy_from_slice(&mac(7));
        pkt[236..HEADER].copy_from_slice(&DHCP_MAGIC);
        pkt.extend_from_slice(&[
            OPT_MSGTYPE,
            1,
            MSG_REQUEST,
            0,
            OPT_REQUESTED,
            4,
            10,
            10,
            0,
            5,
        ]);
        let whole = parse(&pkt).unwrap();
        assert_eq!((whole.kind, whole.mac), (MSG_REQUEST, mac(7)));
        assert_eq!(whole.requested, Some(Ipv4Addr::new(10, 10, 0, 5)));
        assert_eq!(parse(&pkt[..pkt.len() - 1]).unwrap().requested, None);
        assert!(parse(&pkt[..100]).is_none());
    }
}
