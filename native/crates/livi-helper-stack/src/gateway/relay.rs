// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io;
use std::mem::MaybeUninit;
use std::net::{Ipv6Addr, SocketAddrV6};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};

const ROUTER_SOLICIT: u8 = 133;
const ROUTER_ADVERT: u8 = 134;
const NEIGHBOUR_SOLICIT: u8 = 135;
const ICMPV6: u8 = 58;
const IP_HEADER: usize = 40;

const ALL_NODES: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1);
const ALL_ROUTERS: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 2);

const EVERY: Duration = Duration::from_secs(120);
const SOONEST: Duration = Duration::from_secs(1);
const WAKE: Duration = Duration::from_millis(500);
const CHECK: Duration = Duration::from_secs(2);
const ROUTER_SECS: u16 = 600;
const VALID_SECS: u32 = 7200;
const PREFERRED_SECS: u32 = 1800;
const PHONES_MAX: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefix([u8; 8]);

impl Prefix {
    fn of(ip: Ipv6Addr) -> Self {
        let mut net = [0; 8];
        net.copy_from_slice(&ip.octets()[..8]);
        Self(net)
    }

    fn holds(self, ip: Ipv6Addr) -> bool {
        Self::of(ip) == self
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Network {
    prefix: Prefix,
    own: Vec<Ipv6Addr>,
    valid: u32,
    preferred: u32,
}

fn network_in(addresses: &serde_json::Value) -> Option<Network> {
    let all: Vec<(Ipv6Addr, u32, u32)> = addresses[0]["addr_info"]
        .as_array()?
        .iter()
        .filter(|a| a["prefixlen"] == 64 && a["deprecated"] != true && a["tentative"] != true)
        .filter_map(|a| {
            let secs = |key: &str| {
                a[key]
                    .as_u64()
                    .map_or(u32::MAX, |s| u32::try_from(s).unwrap_or(u32::MAX))
            };
            Some((
                a["local"].as_str()?.parse().ok()?,
                secs("valid_life_time"),
                secs("preferred_life_time"),
            ))
        })
        .filter(|(ip, _, _): &(Ipv6Addr, u32, u32)| ip.segments()[0] & 0xe000 == 0x2000)
        .collect();
    let (first, valid, preferred) = all.iter().max_by_key(|(_, _, p)| *p)?;
    let prefix = Prefix::of(*first);
    Some(Network {
        prefix,
        own: all
            .iter()
            .map(|(ip, _, _)| *ip)
            .filter(|ip| prefix.holds(*ip))
            .collect(),
        valid: *valid,
        preferred: *preferred,
    })
}

fn network(uplink: &str) -> Option<Network> {
    let out = Command::new(livi_base::sys::tool("ip"))
        .args(["-j", "-6", "addr", "show", "dev", uplink, "scope", "global"])
        .output()
        .ok()?;
    network_in(&serde_json::from_slice(&out.stdout).ok()?)
}

pub fn prefix(uplink: &str) -> Option<Prefix> {
    has_way_out(uplink)
        .then(|| network(uplink))?
        .map(|n| n.prefix)
}

fn has_way_out(uplink: &str) -> bool {
    ways_out().iter().any(|iface| iface == uplink)
}

pub fn ways_out() -> Vec<String> {
    let table = std::fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default();
    defaults(&table).map(String::from).collect()
}

pub fn detour(uplink: &str) -> Option<Ipv6Addr> {
    let table = std::fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default();
    router_beside(&table, uplink)
}

fn router_beside(table: &str, uplink: &str) -> Option<Ipv6Addr> {
    let mut routes: Vec<(u32, &str, Ipv6Addr)> = table
        .lines()
        .filter(|line| defaults(line).any(|iface| iface != "lo"))
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            let router = u128::from_str_radix(f[4], 16).ok()?;
            Some((u32::from_str_radix(f[5], 16).ok()?, f[9], router.into()))
        })
        .collect();
    routes.sort_by_key(|(metric, ..)| *metric);
    let at = routes.iter().position(|(_, iface, _)| *iface == uplink)?;
    (at > 0).then(|| routes[at].2)
}

fn defaults(table: &str) -> impl Iterator<Item = &str> {
    table.lines().filter_map(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        (f.len() == 10 && f[1] == "00" && f[0].bytes().all(|b| b == b'0')).then(|| f[9])
    })
}

fn routed(table: &str, phone: Ipv6Addr, ap: &str) -> bool {
    let phone = format!("{:032x}", u128::from(phone));
    table.lines().any(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        f.len() == 10 && f[0] == phone && f[1] == "80" && f[9] == ap
    })
}

fn advert(network: &Network, dns: &[Ipv6Addr], leaving: bool) -> Vec<u8> {
    let live = |secs: u32| if leaving { 0 } else { secs };
    let router = if leaving { 0 } else { ROUTER_SECS };
    let mut b = vec![ROUTER_ADVERT, 0, 0, 0, 64, 0];
    b.extend_from_slice(&router.to_be_bytes());
    b.extend_from_slice(&[0; 8]);

    b.extend_from_slice(&[3, 4, 64, 0x40]);
    b.extend_from_slice(&live(network.valid.min(VALID_SECS)).to_be_bytes());
    b.extend_from_slice(&live(network.preferred.min(PREFERRED_SECS)).to_be_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&network.prefix.0);
    b.extend_from_slice(&[0; 8]);

    if !dns.is_empty() {
        b.extend_from_slice(&[25, (1 + 2 * dns.len()) as u8, 0, 0]);
        b.extend_from_slice(&u32::from(router).to_be_bytes());
        for server in dns {
            b.extend_from_slice(&server.octets());
        }
    }
    b
}

fn phone_in(packet: &[u8], network: &Network) -> Option<Ipv6Addr> {
    let address = |at: usize| {
        let bytes: [u8; 16] = packet.get(at..at + 16)?.try_into().ok()?;
        Some(Ipv6Addr::from(bytes))
    };
    let source = address(8)?;
    let phone = if source.is_unspecified() {
        let checks = packet[6] == ICMPV6 && *packet.get(IP_HEADER)? == NEIGHBOUR_SOLICIT;
        checks.then(|| address(IP_HEADER + 8))??
    } else {
        source
    };
    (network.prefix.holds(phone) && !network.own.contains(&phone)).then_some(phone)
}

fn strangers(prefix: Prefix, known: &[Ipv6Addr]) -> Vec<libc::sock_filter> {
    const WORD: u32 = 0x20;
    const BYTE: u32 = 0x30;
    const SAME: u32 = 0x15;
    const GIVE: u32 = 0x06;
    fn op(code: u32, jt: usize, jf: usize, k: u32) -> libc::sock_filter {
        libc::sock_filter {
            code: code as u16,
            jt: jt as u8,
            jf: jf as u8,
            k,
        }
    }
    let word = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    let count = known.len();
    let mut program = vec![
        op(WORD, 0, 0, 8),
        op(SAME, 0, 4 + count, word(&prefix.0)),
        op(WORD, 0, 0, 12),
        op(SAME, 0, 2 + count, word(&prefix.0[4..])),
        op(WORD, 0, 0, 20),
    ];
    for (at, phone) in known.iter().enumerate() {
        program.push(op(SAME, count - at + 5, 0, word(&phone.octets()[12..])));
    }
    program.extend([
        op(GIVE, 0, 0, 256),
        op(BYTE, 0, 0, 6),
        op(SAME, 0, 3, u32::from(ICMPV6)),
        op(BYTE, 0, 0, IP_HEADER as u32),
        op(SAME, 0, 1, u32::from(NEIGHBOUR_SOLICIT)),
        op(GIVE, 0, 0, 256),
        op(GIVE, 0, 0, 0),
    ]);
    program
}

fn filter(fd: RawFd, mut program: Vec<libc::sock_filter>) -> io::Result<()> {
    let whole = libc::sock_fprog {
        len: program.len() as u16,
        filter: program.as_mut_ptr(),
    };
    set(fd, libc::SOL_SOCKET, libc::SO_ATTACH_FILTER, &whole)
}

fn solicited_node(ip: Ipv6Addr) -> Ipv6Addr {
    let o = ip.octets();
    Ipv6Addr::new(
        0xff02,
        0,
        0,
        0,
        0,
        1,
        0xff00 | u16::from(o[13]),
        u16::from_be_bytes([o[14], o[15]]),
    )
}

fn index_of(iface: &str) -> io::Result<u32> {
    let name = std::ffi::CString::new(iface)?;
    // SAFETY: name is NUL-terminated and outlives the call.
    match unsafe { libc::if_nametoindex(name.as_ptr()) } {
        0 => Err(io::Error::last_os_error()),
        index => Ok(index),
    }
}

fn set<T>(fd: RawFd, level: i32, name: i32, value: &T) -> io::Result<()> {
    // SAFETY: value is live for the call and its size is passed with it.
    let done = unsafe {
        libc::setsockopt(
            fd,
            level as _,
            name as _,
            value as *const T as *const _,
            size_of::<T>() as _,
        )
    };
    if done < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn router_socket(ap: &str, index: u32) -> io::Result<Socket> {
    const ICMP6_FILTER: i32 = 1;
    let sock = Socket::new_raw(Domain::IPV6, Type::RAW, Some(Protocol::ICMPV6))?;
    let mut filter = [u32::MAX; 8];
    filter[usize::from(ROUTER_SOLICIT / 32)] &= !(1 << (ROUTER_SOLICIT % 32));
    set(
        sock.as_raw_fd(),
        libc::IPPROTO_ICMPV6,
        ICMP6_FILTER,
        &filter,
    )?;
    sock.bind_device(Some(ap.as_bytes()))?;
    sock.set_multicast_hops_v6(255)?;
    sock.set_unicast_hops_v6(255)?;
    sock.set_multicast_if_v6(index)?;
    sock.set_multicast_loop_v6(false)?;
    sock.join_multicast_v6(&ALL_ROUTERS, index)?;
    sock.set_nonblocking(true)?;
    Ok(sock)
}

fn listener(index: u32, prefix: Prefix) -> io::Result<OwnedFd> {
    // SAFETY: plain socket call, the descriptor is owned right after the check.
    let fd = unsafe {
        libc::socket(
            libc::AF_PACKET,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is a fresh descriptor nobody else holds.
    let sock = unsafe { OwnedFd::from_raw_fd(fd) };
    filter(fd, strangers(prefix, &[]))?;
    // SAFETY: all-zero is a valid packet_mreq and sockaddr_ll.
    let (mut all, mut to): (libc::packet_mreq, libc::sockaddr_ll) =
        unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    all.mr_ifindex = index as _;
    all.mr_type = libc::PACKET_MR_ALLMULTI as _;
    set(fd, libc::SOL_PACKET, libc::PACKET_ADD_MEMBERSHIP, &all)?;
    to.sll_family = libc::AF_PACKET as _;
    to.sll_protocol = (libc::ETH_P_IPV6 as u16).to_be();
    to.sll_ifindex = index as _;
    // SAFETY: to is a filled sockaddr_ll of the size passed with it.
    if unsafe { libc::bind(fd, &to as *const _ as *const _, size_of_val(&to) as _) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(sock)
}

pub(super) fn ip(args: &[&str]) -> bool {
    Command::new(livi_base::sys::tool("ip"))
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

struct Phones {
    ap: String,
    uplink: String,
    uplink_index: u32,
    groups: Socket,
    known: Vec<Ipv6Addr>,
}

impl Phones {
    fn meet(&mut self, phone: Ipv6Addr) -> bool {
        if self.known.contains(&phone) {
            return false;
        }
        if self.known.len() >= PHONES_MAX {
            let oldest = self.known.remove(0);
            self.leave(oldest);
        }
        let routed = self.route(phone)
            && ip(&[
                "-6",
                "neigh",
                "replace",
                "proxy",
                &phone.to_string(),
                "dev",
                &self.uplink,
            ]);
        if !routed {
            eprintln!("[gateway] no IPv6 route to a phone");
            self.leave(phone);
            return false;
        }
        if let Err(e) = self
            .groups
            .join_multicast_v6(&solicited_node(phone), self.uplink_index)
            && e.raw_os_error() != Some(libc::EADDRINUSE)
        {
            eprintln!("[gateway] {}: {e}", self.uplink);
        }
        self.known.push(phone);
        true
    }

    fn route(&self, phone: Ipv6Addr) -> bool {
        ip(&[
            "-6",
            "route",
            "replace",
            &format!("{phone}/128"),
            "dev",
            &self.ap,
        ])
    }

    fn restore_routes(&self) {
        if self.known.is_empty() {
            return;
        }
        let Ok(table) = std::fs::read_to_string("/proc/net/ipv6_route") else {
            return;
        };
        for phone in &self.known {
            if !routed(&table, *phone, &self.ap) {
                self.route(*phone);
            }
        }
    }

    fn leave(&self, phone: Ipv6Addr) {
        let (text, host) = (phone.to_string(), format!("{phone}/128"));
        ip(&["-6", "neigh", "del", "proxy", &text, "dev", &self.uplink]);
        ip(&["-6", "route", "del", &host, "dev", &self.ap]);
        let group = solicited_node(phone);
        if self.known.iter().all(|p| solicited_node(*p) != group) {
            let _ = self.groups.leave_multicast_v6(&group, self.uplink_index);
        }
    }
}

impl Drop for Phones {
    fn drop(&mut self) {
        for phone in std::mem::take(&mut self.known) {
            self.leave(phone);
        }
    }
}

fn forward(uplink: &str) -> io::Result<()> {
    for entry in std::fs::read_dir("/proc/sys/net/ipv6/conf")?.flatten() {
        let path = entry.path().join("accept_ra");
        if std::fs::read_to_string(&path).is_ok_and(|v| v.trim() == "1") {
            super::WIFI.switch(&path.to_string_lossy(), "2")?;
        }
    }
    super::WIFI.switch("/proc/sys/net/ipv6/conf/all/forwarding", "1")?;
    super::WIFI.switch(
        &format!("/proc/sys/net/ipv6/neigh/{uplink}/proxy_delay"),
        "0",
    )?;
    super::WIFI.switch(&format!("/proc/sys/net/ipv6/conf/{uplink}/proxy_ndp"), "1")
}

pub struct Relay {
    prefix: Prefix,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Relay {
    pub fn start(ap: &str, uplink: &str, dns: &[Ipv6Addr]) -> Option<Self> {
        if !has_way_out(uplink) {
            return None;
        }
        let network = network(uplink)?;
        let prefix = network.prefix;
        let stop = Arc::new(AtomicBool::new(false));
        let worker = Worker::new(ap, uplink, dns, network, stop.clone())
            .inspect_err(|e| eprintln!("[gateway] no IPv6 for the phones: {e}"))
            .ok()?;
        let thread = std::thread::Builder::new()
            .name("gateway-v6".into())
            .spawn(move || worker.run())
            .ok()?;
        Some(Self {
            prefix,
            stop,
            thread: Some(thread),
        })
    }

    pub fn prefix(&self) -> Prefix {
        self.prefix
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Worker {
    router: Socket,
    arrivals: OwnedFd,
    phones: Phones,
    network: Network,
    dns: Vec<Ipv6Addr>,
    index: u32,
    stop: Arc<AtomicBool>,
}

impl Worker {
    fn new(
        ap: &str,
        uplink: &str,
        dns: &[Ipv6Addr],
        network: Network,
        stop: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let index = index_of(ap)?;
        forward(uplink)?;
        Ok(Self {
            router: router_socket(ap, index)?,
            arrivals: listener(index, network.prefix)?,
            phones: Phones {
                ap: ap.into(),
                uplink: uplink.into(),
                uplink_index: index_of(uplink)?,
                groups: Socket::new(Domain::IPV6, Type::DGRAM, None)?,
                known: Vec::new(),
            },
            network,
            dns: dns.iter().copied().take(3).collect(),
            index,
            stop,
        })
    }

    fn advertise(&self, leaving: bool) {
        let packet = advert(&self.network, &self.dns, leaving);
        let to = SocketAddrV6::new(ALL_NODES, 0, 0, self.index);
        if let Err(e) = self.router.send_to(&packet, &to.into()) {
            eprintln!("[gateway] router advertisement not sent: {e}");
        }
    }

    fn wait(&self) -> [bool; 2] {
        let mut fds = [self.router.as_raw_fd(), self.arrivals.as_raw_fd()].map(|fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
        // SAFETY: fds is a live array of the length passed with it.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, WAKE.as_millis() as _) };
        fds.map(|f| f.revents != 0)
    }

    fn arrivals(&mut self) {
        let mut buf = [0u8; 256];
        loop {
            // SAFETY: buf is writable for the length passed with it.
            let n = unsafe {
                libc::recv(
                    self.arrivals.as_raw_fd(),
                    buf.as_mut_ptr() as *mut _,
                    buf.len(),
                    0,
                )
            };
            let Ok(n) = usize::try_from(n) else { return };
            if let Some(phone) = phone_in(&buf[..n], &self.network)
                && self.phones.meet(phone)
                && let Err(e) = filter(
                    self.arrivals.as_raw_fd(),
                    strangers(self.network.prefix, &self.phones.known),
                )
            {
                eprintln!("[gateway] {}: {e}", self.phones.ap);
            }
        }
    }

    fn run(mut self) {
        let mut asked = true;
        let mut said: Option<Instant> = None;
        let mut checked = Instant::now();
        while !self.stop.load(Ordering::SeqCst) {
            let since = said.map_or(EVERY, |at| at.elapsed());
            if since >= EVERY || (asked && since >= SOONEST) {
                match network(&self.phones.uplink) {
                    Some(now) if now.prefix == self.network.prefix => self.network = now,
                    _ => {}
                }
                self.advertise(false);
                asked = false;
                said = Some(Instant::now());
            }
            if checked.elapsed() >= CHECK {
                self.phones.restore_routes();
                checked = Instant::now();
            }
            let [router, arrivals] = self.wait();
            if router {
                let mut buf = [MaybeUninit::<u8>::uninit(); 256];
                while self.router.recv(&mut buf).is_ok() {
                    asked = true;
                }
            }
            if arrivals {
                self.arrivals();
            }
        }
        for _ in 0..3 {
            self.advertise(true);
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: &str = "2001:db8:1:2::10";

    fn addr(text: &str) -> Ipv6Addr {
        text.parse().unwrap()
    }

    fn home() -> Network {
        network_in(&serde_json::json!([{ "addr_info": [
            { "local": "fd00::10", "prefixlen": 64 },
            { "local": OWN, "prefixlen": 64, "valid_life_time": 86400, "preferred_life_time": 900 },
            { "local": "2001:db8:1:2::11", "prefixlen": 128 },
            { "local": "2001:db8:9:9::10", "prefixlen": 64, "deprecated": true },
        ] }]))
        .unwrap()
    }

    fn solicit(source: &str, target: &str) -> Vec<u8> {
        let mut p = vec![0u8; 64];
        p[6] = ICMPV6;
        p[8..24].copy_from_slice(&addr(source).octets());
        p[40] = NEIGHBOUR_SOLICIT;
        p[48..64].copy_from_slice(&addr(target).octets());
        p
    }

    #[test]
    fn the_network_is_the_public_one_phones_can_take_addresses_from() {
        assert_eq!(
            home(),
            Network {
                prefix: Prefix::of(addr(OWN)),
                own: vec![addr(OWN)],
                valid: 86400,
                preferred: 900,
            }
        );
        let local =
            serde_json::json!([{ "addr_info": [{ "local": "fd00::10", "prefixlen": 64 }] }]);
        assert_eq!(network_in(&local), None);
        assert_eq!(network_in(&serde_json::json!([])), None);
    }

    #[test]
    fn a_phone_is_known_by_the_address_it_checks_or_speaks_from() {
        let phone = "2001:db8:1:2:aaaa::7";
        let seen = |s: &str, t: &str| phone_in(&solicit(s, t), &home());
        assert_eq!(seen("::", phone), Some(addr(phone)));
        assert_eq!(seen(phone, "fe80::1"), Some(addr(phone)));
        assert_eq!(seen("fe80::7", phone), None);
        assert_eq!(seen("::", "2001:db8:9:9::7"), None);
        assert_eq!(seen("::", OWN), None);
        assert_eq!(phone_in(&solicit("::", phone)[..50], &home()), None);
    }

    fn lets_through(program: &[libc::sock_filter], packet: &[u8]) -> bool {
        let (mut at, mut acc) = (0, 0u32);
        loop {
            let op = &program[at];
            let k = op.k as usize;
            at += 1;
            match op.code {
                0x20 => acc = u32::from_be_bytes(packet[k..k + 4].try_into().unwrap()),
                0x30 => acc = u32::from(packet[k]),
                0x15 => at += usize::from(if acc == op.k { op.jt } else { op.jf }),
                _ => return k != 0,
            }
        }
    }

    #[test]
    fn only_a_phone_not_known_yet_passes_the_filter() {
        let phones = ["2001:db8:1:2:aaaa::7", "2001:db8:1:2:aaaa::8"];
        let data = |source: &str| {
            let mut p = solicit(source, "::");
            (p[6], p[40]) = (6, 0);
            p
        };
        for known in 0..=phones.len() {
            let list: Vec<Ipv6Addr> = phones[..known].iter().map(|p| addr(p)).collect();
            let program = strangers(home().prefix, &list);
            for (at, phone) in phones.iter().enumerate() {
                assert_eq!(lets_through(&program, &data(phone)), at >= known);
            }
            assert!(lets_through(&program, &solicit("::", phones[0])));
            assert!(!lets_through(&program, &data("fe80::7")));
            assert!(!lets_through(&program, &data("2001:db8:9:9::7")));
        }
    }

    #[test]
    fn the_advert_names_router_prefix_and_dns_and_takes_them_back() {
        let dns = [addr("2001:db8::53")];
        let here = advert(&home(), &dns, false);
        assert_eq!(here.len(), 16 + 32 + 24);
        assert_eq!(
            (here[0], &here[6..8]),
            (ROUTER_ADVERT, &600u16.to_be_bytes()[..])
        );
        assert_eq!(here[16..20], [3, 4, 64, 0x40]);
        assert_eq!(here[20..24], 7200u32.to_be_bytes());
        assert_eq!(here[24..28], 900u32.to_be_bytes());
        assert_eq!(here[32..48], addr("2001:db8:1:2::").octets());
        assert_eq!(here[48..50], [25, 3]);
        assert_eq!(here[56..], dns[0].octets());

        let gone = advert(&home(), &dns, true);
        assert_eq!(gone[6..8], [0, 0]);
        assert_eq!(gone[20..28], [0; 8]);
        assert_eq!(gone[52..56], [0; 4]);
        assert_eq!(advert(&home(), &[], false).len(), 48);
    }

    #[test]
    fn the_uplink_is_asked_for_a_phone_at_its_solicited_group() {
        assert_eq!(
            solicited_node(addr("2001:db8::12:3456")),
            addr("ff02::1:ff12:3456")
        );
    }

    #[test]
    fn ipv6_takes_a_detour_only_beside_the_hosts_own_way() {
        let line = |metric: &str, iface: &str| {
            let zero = "0".repeat(32);
            format!(
                "{zero} 00 {zero} 00 fe800000000000000000000000000001 {metric} 00000001 00000000 00000003 {iface}\n"
            )
        };
        let table = line("00000259", "wlan1") + &line("00000065", "eth0") + &line("ffffffff", "lo");
        assert_eq!(router_beside(&table, "wlan1"), Some(addr("fe80::1")));
        assert_eq!(router_beside(&table, "eth0"), None);
        assert_eq!(router_beside(&table, "wlan2"), None);
    }

    #[test]
    fn a_phone_is_routed_only_by_its_own_route_over_the_access_point() {
        let zero = "0".repeat(32);
        let line = |net: &str, dev: &str| {
            format!("{net} 80 {zero} 00 {zero} 00000400 00000001 00000000 00000001 {dev}\n")
        };
        let phone = addr("2001:db8::12:3456");
        let own = "20010db8000000000000000000123456";
        assert!(routed(&line(own, "wlan0"), phone, "wlan0"));
        assert!(!routed(&line(own, "wlan1"), phone, "wlan0"));
        assert!(!routed(&line(&zero, "wlan0"), phone, "wlan0"));
    }

    #[test]
    fn the_ways_out_are_the_default_routes() {
        let zero = "0".repeat(32);
        let via = format!("fe80{}1", "0".repeat(27));
        let line = |next: &str, dev: &str| {
            format!("{zero} 00 {zero} 00 {next} 00000258 00000001 00000000 00450003 {dev}\n")
        };
        let table = format!(
            "{}{}20010db8{} 40 {zero} 00 {zero} 00000100 00000001 00000000 00000001 wlan1\n",
            line(&via, "eth0"),
            line(&zero, "wwan0"),
            "0".repeat(24),
        );
        assert!(defaults(&table).eq(["eth0", "wwan0"]));
    }
}
