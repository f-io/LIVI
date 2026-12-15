// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::io::{self, IoSlice};
use std::net::{Ipv6Addr, SocketAddr, SocketAddrV6};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::sync::Arc;
use std::time::{Duration, Instant as Clock};

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::socket::{dhcpv4, tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{
    EthernetAddress, HardwareAddress, IpAddress, IpCidr, IpEndpoint, IpListenEndpoint,
};

use super::device::Device;
use super::{Command, Lease4, NewLink, OnLease, Shared};
use crate::{client, fdpass, wire};

const TCP_RX: usize = 256 * 1024;
const TCP_TX: usize = 128 * 1024;
const UDP_PACKETS: usize = 128;
const UDP_BYTES: usize = 256 * 1024;
const SPARE_LISTENERS: usize = 2;
const IDLE: Duration = Duration::from_secs(1);
const ASK_WITHIN: Duration = Duration::from_secs(2);
const DGRAM_MAX: usize = 65536;
const PAIR_BUFFER: usize = 512 * 1024;
const EPHEMERAL: u16 = 49152;
const HOP_LIMIT: u8 = 255;

struct Link {
    id: u16,
    scope: u32,
    iface: Interface,
    device: Device,
    sockets: SocketSet<'static>,
    listening: HashMap<u16, Vec<SocketHandle>>,
    dying: Vec<SocketHandle>,
    udp: HashMap<u16, SocketHandle>,
    dhcp: Option<(SocketHandle, OnLease)>,
    next_port: u16,
}

struct Conn {
    link: u16,
    handle: SocketHandle,
    fd: OwnedFd,
    readable: bool,
    eof_in: bool,
    closed_out: bool,
    blocked_out: bool,
}

struct Connecting {
    link: u16,
    handle: SocketHandle,
    reply: OwnedFd,
    until: Clock,
}

enum Watch {
    Wake,
    Asking(usize),
    TcpBind(u16),
    UdpBind(u16, usize),
    Conn(usize),
}

struct Engine {
    shared: Arc<Shared>,
    start: Clock,
    links: Vec<Link>,
    tcp_binds: HashMap<u16, OwnedFd>,
    udp_binds: HashMap<u16, Vec<OwnedFd>>,
    groups: Vec<Ipv6Addr>,
    asking: Vec<(OwnedFd, Clock)>,
    conns: Vec<Conn>,
    connecting: Vec<Connecting>,
    scratch: Vec<u8>,
    watch: Vec<Watch>,
    pfds: Vec<libc::pollfd>,
}

pub fn run(shared: Arc<Shared>) {
    let mut engine = Engine {
        shared,
        start: Clock::now(),
        links: Vec::new(),
        tcp_binds: HashMap::new(),
        udp_binds: HashMap::new(),
        groups: Vec::new(),
        asking: Vec::new(),
        conns: Vec::new(),
        connecting: Vec::new(),
        scratch: vec![0u8; DGRAM_MAX],
        watch: Vec::new(),
        pfds: Vec::new(),
    };
    loop {
        engine.turn();
    }
}

fn seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    nanos ^ u64::from(std::process::id()).rotate_left(32)
}

fn new_tcp() -> tcp::Socket<'static> {
    let mut sock = tcp::Socket::new(
        tcp::SocketBuffer::new(vec![0u8; TCP_RX]),
        tcp::SocketBuffer::new(vec![0u8; TCP_TX]),
    );
    sock.set_nagle_enabled(false);
    sock
}

fn new_udp() -> udp::Socket<'static> {
    let buffer = || {
        udp::PacketBuffer::new(
            vec![udp::PacketMetadata::EMPTY; UDP_PACKETS],
            vec![0u8; UDP_BYTES],
        )
    };
    let mut sock = udp::Socket::new(buffer(), buffer());
    sock.set_hop_limit(Some(HOP_LIMIT));
    sock
}

fn to_std(ep: IpEndpoint, scope: u32) -> SocketAddr {
    let ip = match ep.addr {
        IpAddress::Ipv4(a) => a.to_ipv6_mapped(),
        IpAddress::Ipv6(a) => a,
    };
    SocketAddr::V6(SocketAddrV6::new(ip, ep.port, 0, scope))
}

fn to_endpoint(addr: &SocketAddr) -> IpEndpoint {
    match addr {
        SocketAddr::V6(a) => match a.ip().to_ipv4_mapped() {
            Some(v4) => IpEndpoint::new(IpAddress::Ipv4(v4), a.port()),
            None => IpEndpoint::new(IpAddress::Ipv6(*a.ip()), a.port()),
        },
        SocketAddr::V4(a) => IpEndpoint::new(IpAddress::Ipv4(*a.ip()), a.port()),
    }
}

fn errno(e: &io::Error) -> i32 {
    e.raw_os_error().unwrap_or(libc::EIO)
}

fn reply(to: BorrowedFd<'_>, code: i32, local: Option<&SocketAddr>, pass: Option<BorrowedFd<'_>>) {
    let head = wire::status(code);
    let addr = wire::put(local);
    let parts: &[IoSlice<'_>] = if local.is_some() {
        &[IoSlice::new(&head), IoSlice::new(&addr)]
    } else {
        &[IoSlice::new(&head)]
    };
    if let Err(e) = fdpass::send(to, parts, pass) {
        eprintln!("[netstack] reply: {e}");
    }
}

fn read_some(fd: BorrowedFd<'_>, buf: &mut [u8]) -> io::Result<usize> {
    // SAFETY: fd is open and buf is writable for buf.len() bytes.
    let n = unsafe {
        libc::recv(
            fd.as_raw_fd(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            libc::MSG_DONTWAIT,
        )
    };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

fn write_some(fd: BorrowedFd<'_>, buf: &[u8]) -> io::Result<usize> {
    let flags = libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL;
    // SAFETY: fd is open and buf is readable for buf.len() bytes.
    let n = unsafe { libc::send(fd.as_raw_fd(), buf.as_ptr().cast(), buf.len(), flags) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

fn ensure_listeners(link: &mut Link, port: u16) {
    let sockets = &mut link.sockets;
    let held = link.listening.entry(port).or_default();
    let mut ready = held
        .iter()
        .filter(|&&h| sockets.get::<tcp::Socket>(h).state() == tcp::State::Listen)
        .count();
    while ready < SPARE_LISTENERS {
        let mut sock = new_tcp();
        if sock.listen(IpListenEndpoint { addr: None, port }).is_err() {
            return;
        }
        held.push(sockets.add(sock));
        ready += 1;
    }
}

fn drop_listeners(link: &mut Link, port: u16) {
    for handle in link.listening.remove(&port).unwrap_or_default() {
        link.sockets.get_mut::<tcp::Socket>(handle).abort();
        link.dying.push(handle);
    }
}

fn ensure_udp(link: &mut Link, port: u16) {
    if link.udp.contains_key(&port) {
        return;
    }
    let mut sock = new_udp();
    if sock.bind(IpListenEndpoint { addr: None, port }).is_ok() {
        link.udp.insert(port, link.sockets.add(sock));
    }
}

fn join(link: &mut Link, groups: &[Ipv6Addr]) {
    for group in groups {
        let address = group
            .to_ipv4_mapped()
            .map_or(IpAddress::Ipv6(*group), IpAddress::Ipv4);
        if let Err(e) = link.iface.join_multicast_group(address) {
            eprintln!("[netstack] join {group}: {e}");
        }
    }
}

impl Engine {
    fn now(&self) -> Instant {
        Instant::from_micros(self.start.elapsed().as_micros() as i64)
    }

    fn link_mut(&mut self, id: u16) -> Option<&mut Link> {
        self.links.iter_mut().find(|l| l.id == id)
    }

    fn turn(&mut self) {
        let (mut watch, mut pfds) = (
            std::mem::take(&mut self.watch),
            std::mem::take(&mut self.pfds),
        );
        self.watch_list(&mut watch, &mut pfds);
        let timeout = self.timeout();
        let ms = timeout.as_micros().div_ceil(1000).min(i32::MAX as u128) as libc::c_int;
        // SAFETY: pfds is a live array of pollfd for fds this engine keeps open.
        let n = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, ms) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                eprintln!("[netstack] poll: {e}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let mut dead_tcp = Vec::new();
        let mut dead_udp = Vec::new();
        let mut asked = Vec::new();
        let mut udp_ready = Vec::new();
        for (w, p) in watch.iter().zip(&pfds) {
            if p.revents == 0 {
                continue;
            }
            match *w {
                Watch::Wake => self.shared.drain_wake(),
                Watch::Asking(i) => asked.push(i),
                Watch::TcpBind(port) => dead_tcp.push(port),
                Watch::UdpBind(port, i) => udp_ready.push((port, i)),
                Watch::Conn(i) => {
                    let conn = &mut self.conns[i];
                    if p.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                        conn.readable = true;
                    }
                    if p.revents & (libc::POLLOUT | libc::POLLHUP | libc::POLLERR) != 0 {
                        conn.blocked_out = false;
                    }
                }
            }
        }
        self.watch = watch;
        self.pfds = pfds;
        for command in self.shared.take_commands() {
            self.command(command);
        }
        self.answer(asked);
        for port in dead_tcp {
            self.tcp_bind_gone(port);
        }
        for (port, i) in udp_ready {
            if !self.udp_to_links(port, i) {
                dead_udp.push((port, i));
            }
        }
        dead_udp.sort();
        for (port, i) in dead_udp.into_iter().rev() {
            self.udp_bind_gone(port, i);
        }
        self.conns_in();
        self.poll_links();
        self.accept();
        self.udp_from_links();
        self.conns_out();
        self.connects();
        self.leases();
        self.poll_links();
    }

    fn watch_list(&mut self, watch: &mut Vec<Watch>, pfds: &mut Vec<libc::pollfd>) {
        watch.clear();
        pfds.clear();
        let mut add = |w: Watch, fd: BorrowedFd<'_>, events: i16| {
            watch.push(w);
            pfds.push(libc::pollfd {
                fd: fd.as_raw_fd(),
                events,
                revents: 0,
            });
        };
        add(Watch::Wake, self.shared.wake.as_fd(), libc::POLLIN);
        for (i, (fd, _)) in self.asking.iter().enumerate() {
            add(Watch::Asking(i), fd.as_fd(), libc::POLLIN);
        }
        for (port, fd) in &self.tcp_binds {
            add(Watch::TcpBind(*port), fd.as_fd(), libc::POLLIN);
        }
        for (port, binds) in &self.udp_binds {
            for (i, bind) in binds.iter().enumerate() {
                add(Watch::UdpBind(*port, i), bind.as_fd(), libc::POLLIN);
            }
        }
        for (i, conn) in self.conns.iter().enumerate() {
            let Some(link) = self.links.iter_mut().find(|l| l.id == conn.link) else {
                continue;
            };
            let sock = link.sockets.get_mut::<tcp::Socket>(conn.handle);
            let mut events = 0;
            if !conn.eof_in && sock.can_send() {
                events |= libc::POLLIN;
            }
            if conn.blocked_out {
                events |= libc::POLLOUT;
            }
            if events != 0 {
                add(Watch::Conn(i), conn.fd.as_fd(), events);
            }
        }
    }

    fn timeout(&mut self) -> Duration {
        let now = self.now();
        let clock = Clock::now();
        let mut wait = IDLE;
        for link in &mut self.links {
            if let Some(d) = link.iface.poll_delay(now, &link.sockets) {
                wait = wait.min(Duration::from_micros(d.total_micros()));
            }
        }
        for c in &self.connecting {
            wait = wait.min(c.until.saturating_duration_since(clock));
        }
        for (_, at) in &self.asking {
            wait = wait.min((*at + ASK_WITHIN).saturating_duration_since(clock));
        }
        wait
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Client(fd) => {
                let _ = fdpass::set_nonblocking(fd.as_fd());
                self.asking.push((fd, Clock::now()));
            }
            Command::AddLink(new) => self.add_link(*new),
            Command::DropLink(id) => self.drop_link(id),
        }
    }

    fn add_link(&mut self, new: NewLink) {
        let NewLink {
            id,
            scope,
            mac,
            address,
            queue,
            on_lease,
        } = new;
        let mut device = Device { queue };
        let mut config = Config::new(HardwareAddress::Ethernet(EthernetAddress(mac)));
        config.random_seed = seed();
        let mut iface = Interface::new(config, &mut device, self.now());
        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::new(IpAddress::Ipv6(address), 64));
        });
        let mut sockets = SocketSet::new(Vec::new());
        let dhcp = on_lease.map(|f| (sockets.add(dhcpv4::Socket::new()), f));
        let mut link = Link {
            id,
            scope,
            iface,
            device,
            sockets,
            listening: HashMap::new(),
            dying: Vec::new(),
            udp: HashMap::new(),
            dhcp,
            next_port: EPHEMERAL,
        };
        for port in self.tcp_binds.keys() {
            ensure_listeners(&mut link, *port);
        }
        for port in self.udp_binds.keys() {
            ensure_udp(&mut link, *port);
        }
        join(&mut link, &self.groups);
        println!("[netstack] link {id} up as {address}%{}", link.scope);
        self.links.push(link);
    }

    fn drop_link(&mut self, id: u16) {
        self.links.retain(|l| l.id != id);
        self.conns.retain(|c| c.link != id);
        self.connecting.retain(|c| {
            if c.link == id {
                reply(c.reply.as_fd(), libc::ENETDOWN, None, None);
                false
            } else {
                true
            }
        });
        println!("[netstack] link {id} down");
    }

    fn answer(&mut self, ready: Vec<usize>) {
        let now = Clock::now();
        let mut keep = Vec::with_capacity(self.asking.len());
        let mut asked = Vec::new();
        for (i, (fd, at)) in std::mem::take(&mut self.asking).into_iter().enumerate() {
            if ready.contains(&i) {
                asked.push(fd);
            } else if now.duration_since(at) < ASK_WITHIN {
                keep.push((fd, at));
            }
        }
        self.asking = keep;
        for fd in asked {
            let mut buf = [0u8; wire::REQUEST_MAX];
            match read_some(fd.as_fd(), &mut buf) {
                Ok(0) => {}
                Ok(n) => match wire::Request::decode(&buf[..n]) {
                    Some(request) => self.request(fd, request),
                    None => reply(fd.as_fd(), libc::EINVAL, None, None),
                },
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.asking.push((fd, now)),
                Err(_) => {}
            }
        }
    }

    fn request(&mut self, fd: OwnedFd, request: wire::Request) {
        match request {
            wire::Request::ListenTcp(0) | wire::Request::BindUdp { port: 0, .. } => {
                reply(fd.as_fd(), libc::EINVAL, None, None);
            }
            wire::Request::ListenTcp(port) => {
                reply(fd.as_fd(), 0, None, None);
                for link in &mut self.links {
                    ensure_listeners(link, port);
                }
                self.tcp_binds.insert(port, fd);
            }
            wire::Request::BindUdp { port, groups } => {
                let (ours, theirs) = match fdpass::pair(libc::SOCK_SEQPACKET) {
                    Ok(pair) => pair,
                    Err(e) => return reply(fd.as_fd(), errno(&e), None, None),
                };
                let _ = fdpass::set_nonblocking(ours.as_fd());
                fdpass::set_buffers(ours.as_fd(), PAIR_BUFFER);
                reply(fd.as_fd(), 0, None, Some(theirs.as_fd()));
                let fresh: Vec<Ipv6Addr> = groups
                    .into_iter()
                    .filter(|g| !self.groups.contains(g))
                    .collect();
                for link in &mut self.links {
                    ensure_udp(link, port);
                    join(link, &fresh);
                }
                self.groups.extend(fresh);
                self.udp_binds.entry(port).or_default().push(ours);
            }
            wire::Request::Connect { to, within } => self.connect(fd, to, within),
            wire::Request::Route(to) => match self.route(&to) {
                Some(link) => reply(
                    fd.as_fd(),
                    0,
                    Some(&to_std(to_endpoint(&to), link.scope)),
                    None,
                ),
                None => reply(fd.as_fd(), libc::ENETUNREACH, None, None),
            },
        }
    }

    fn route(&mut self, to: &SocketAddr) -> Option<&mut Link> {
        match to {
            SocketAddr::V6(a) if crate::is_link_scope(a.scope_id()) => {
                let id = crate::link_of(a.scope_id())?;
                self.link_mut(id)
            }
            SocketAddr::V6(a) => {
                let v4 = a.ip().to_ipv4_mapped()?;
                self.link_v4(&v4)
            }
            SocketAddr::V4(a) => self.link_v4(a.ip()),
        }
    }

    fn link_v4(&mut self, ip: &std::net::Ipv4Addr) -> Option<&mut Link> {
        self.links.iter_mut().find(|l| {
            l.iface.ip_addrs().iter().any(|c| match c {
                IpCidr::Ipv4(net) => net.contains_addr(ip),
                _ => false,
            })
        })
    }

    fn connect(&mut self, fd: OwnedFd, to: SocketAddr, within: Duration) {
        let Some(link) = self.route(&to) else {
            return reply(fd.as_fd(), libc::ENETUNREACH, None, None);
        };
        let port = link.next_port;
        link.next_port = if port == u16::MAX {
            EPHEMERAL
        } else {
            port + 1
        };
        let mut sock = new_tcp();
        if sock
            .connect(link.iface.context(), to_endpoint(&to), port)
            .is_err()
        {
            return reply(fd.as_fd(), libc::EINVAL, None, None);
        }
        let handle = link.sockets.add(sock);
        let id = link.id;
        self.connecting.push(Connecting {
            link: id,
            handle,
            reply: fd,
            until: Clock::now() + within,
        });
    }

    fn tcp_bind_gone(&mut self, port: u16) {
        let Some(fd) = self.tcp_binds.get(&port) else {
            return;
        };
        let mut probe = [0u8; 64];
        match read_some(fd.as_fd(), &mut probe) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Ok(n) if n > 0 => return,
            _ => {}
        }
        self.tcp_binds.remove(&port);
        for link in &mut self.links {
            drop_listeners(link, port);
        }
    }

    fn udp_bind_gone(&mut self, port: u16, i: usize) {
        let Some(binds) = self.udp_binds.get_mut(&port) else {
            return;
        };
        if i >= binds.len() {
            return;
        }
        binds.remove(i);
        if !binds.is_empty() {
            return;
        }
        self.udp_binds.remove(&port);
        for link in &mut self.links {
            if let Some(handle) = link.udp.remove(&port) {
                link.sockets.remove(handle);
            }
        }
    }

    fn udp_to_links(&mut self, port: u16, i: usize) -> bool {
        loop {
            let Some(fd) = self.udp_binds.get(&port).and_then(|b| b.get(i)) else {
                return true;
            };
            let (n, to) = match client::recv_from(fd.as_fd(), &mut self.scratch) {
                Ok(got) => got,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return true,
                Err(_) => return false,
            };
            let payload = self.scratch[..n].to_vec();
            let Some(link) = self.route(&to) else {
                continue;
            };
            let Some(&handle) = link.udp.get(&port) else {
                continue;
            };
            let sock = link.sockets.get_mut::<udp::Socket>(handle);
            let _ = sock.send_slice(&payload, to_endpoint(&to));
        }
    }

    fn udp_from_links(&mut self) {
        for link in &mut self.links {
            for (port, &handle) in &link.udp {
                let sock = link.sockets.get_mut::<udp::Socket>(handle);
                while let Ok((data, meta)) = sock.recv() {
                    let head = wire::put(Some(&to_std(meta.endpoint, link.scope)));
                    for bind in self.udp_binds.get(port).into_iter().flatten() {
                        let _ = fdpass::send(
                            bind.as_fd(),
                            &[IoSlice::new(&head), IoSlice::new(data)],
                            None,
                        );
                    }
                }
            }
        }
    }

    fn poll_links(&mut self) {
        let now = self.now();
        for link in &mut self.links {
            link.iface.poll(now, &mut link.device, &mut link.sockets);
            for handle in link.dying.drain(..) {
                link.sockets.remove(handle);
            }
        }
    }

    fn accept(&mut self) {
        let mut born = Vec::new();
        for link in &mut self.links {
            for (port, held) in &mut link.listening {
                held.retain(|&h| match link.sockets.get::<tcp::Socket>(h).state() {
                    tcp::State::Listen | tcp::State::SynReceived => true,
                    tcp::State::Closed => {
                        link.dying.push(h);
                        false
                    }
                    _ => {
                        born.push((link.id, link.scope, *port, h));
                        false
                    }
                });
            }
            let ports: Vec<u16> = link.listening.keys().copied().collect();
            for port in ports {
                ensure_listeners(link, port);
            }
        }
        for (id, scope, port, handle) in born {
            self.hand_over(id, scope, port, handle);
        }
    }

    fn hand_over(&mut self, id: u16, scope: u32, port: u16, handle: SocketHandle) {
        let Some(link) = self.links.iter_mut().find(|l| l.id == id) else {
            return;
        };
        let sock = link.sockets.get_mut::<tcp::Socket>(handle);
        let (Some(remote), Some(local)) = (sock.remote_endpoint(), sock.local_endpoint()) else {
            sock.abort();
            link.dying.push(handle);
            return;
        };
        let peer = to_std(remote, scope);
        let local = to_std(local, scope);
        let passed = self.tcp_binds.get(&port).and_then(|chan| {
            let (ours, theirs) = fdpass::pair(libc::SOCK_STREAM).ok()?;
            let head = wire::pair(&peer, &local);
            fdpass::send(chan.as_fd(), &[IoSlice::new(&head)], Some(theirs.as_fd())).ok()?;
            Some(ours)
        });
        let Some(fd) = passed else {
            link.sockets.get_mut::<tcp::Socket>(handle).abort();
            link.dying.push(handle);
            return;
        };
        let _ = fdpass::set_nonblocking(fd.as_fd());
        fdpass::set_buffers(fd.as_fd(), PAIR_BUFFER);
        self.conns.push(Conn {
            link: id,
            handle,
            fd,
            readable: true,
            eof_in: false,
            closed_out: false,
            blocked_out: false,
        });
    }

    fn conns_in(&mut self) {
        for conn in &mut self.conns {
            if !conn.readable || conn.eof_in {
                continue;
            }
            conn.readable = false;
            let Some(link) = self.links.iter_mut().find(|l| l.id == conn.link) else {
                continue;
            };
            let sock = link.sockets.get_mut::<tcp::Socket>(conn.handle);
            while sock.can_send() {
                let fd = conn.fd.as_fd();
                let got = sock.send(|space| match read_some(fd, space) {
                    Ok(n) => (n, Ok(n)),
                    Err(e) => (0, Err(e)),
                });
                match got {
                    Ok(Ok(0)) => {
                        conn.eof_in = true;
                        sock.close();
                        break;
                    }
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Ok(Err(_)) | Err(_) => {
                        conn.eof_in = true;
                        sock.abort();
                        break;
                    }
                }
            }
        }
    }

    fn conns_out(&mut self) {
        let links = &mut self.links;
        self.conns.retain_mut(|conn| {
            let Some(link) = links.iter_mut().find(|l| l.id == conn.link) else {
                return false;
            };
            let sock = link.sockets.get_mut::<tcp::Socket>(conn.handle);
            while !conn.blocked_out && sock.can_recv() {
                let fd = conn.fd.as_fd();
                let put = sock.recv(|data| match write_some(fd, data) {
                    Ok(n) => (n, Ok(n)),
                    Err(e) => (0, Err(e)),
                });
                match put {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) if e.kind() == io::ErrorKind::WouldBlock => conn.blocked_out = true,
                    Ok(Err(_)) | Err(_) => {
                        sock.abort();
                        break;
                    }
                }
            }
            if !sock.may_recv() && !sock.can_recv() && !conn.closed_out {
                fdpass::shutdown_write(conn.fd.as_fd());
                conn.closed_out = true;
            }
            if sock.state() == tcp::State::Closed {
                if !conn.closed_out {
                    fdpass::shutdown_write(conn.fd.as_fd());
                }
                link.dying.push(conn.handle);
                return false;
            }
            true
        });
    }

    fn connects(&mut self) {
        let now = Clock::now();
        let mut done = Vec::new();
        for (i, c) in self.connecting.iter().enumerate() {
            let Some(link) = self.links.iter_mut().find(|l| l.id == c.link) else {
                done.push((i, Err(libc::ENETDOWN)));
                continue;
            };
            let sock = link.sockets.get_mut::<tcp::Socket>(c.handle);
            match sock.state() {
                tcp::State::Established => done.push((i, Ok(()))),
                tcp::State::Closed => done.push((i, Err(libc::ECONNREFUSED))),
                _ if now >= c.until => done.push((i, Err(libc::ETIMEDOUT))),
                _ => {}
            }
        }
        for (i, outcome) in done.into_iter().rev() {
            let c = self.connecting.remove(i);
            let Some(link) = self.links.iter_mut().find(|l| l.id == c.link) else {
                reply(c.reply.as_fd(), libc::ENETDOWN, None, None);
                continue;
            };
            let scope = link.scope;
            if let Err(code) = outcome {
                link.sockets.get_mut::<tcp::Socket>(c.handle).abort();
                link.dying.push(c.handle);
                reply(c.reply.as_fd(), code, None, None);
                continue;
            }
            let sock = link.sockets.get_mut::<tcp::Socket>(c.handle);
            let local = sock.local_endpoint().map(|ep| to_std(ep, scope));
            let pair = fdpass::pair(libc::SOCK_STREAM);
            let (Some(local), Ok((ours, theirs))) = (local, pair) else {
                sock.abort();
                link.dying.push(c.handle);
                reply(c.reply.as_fd(), libc::EIO, None, None);
                continue;
            };
            reply(c.reply.as_fd(), 0, Some(&local), Some(theirs.as_fd()));
            let _ = fdpass::set_nonblocking(ours.as_fd());
            fdpass::set_buffers(ours.as_fd(), PAIR_BUFFER);
            self.conns.push(Conn {
                link: c.link,
                handle: c.handle,
                fd: ours,
                readable: true,
                eof_in: false,
                closed_out: false,
                blocked_out: false,
            });
        }
    }

    fn leases(&mut self) {
        for link in &mut self.links {
            let Some((handle, on_lease)) = &mut link.dhcp else {
                continue;
            };
            let event = match link.sockets.get_mut::<dhcpv4::Socket>(*handle).poll() {
                Some(dhcpv4::Event::Configured(config)) => Some(Some(Lease4 {
                    address: config.address.address(),
                    prefix: config.address.prefix_len(),
                    server: config.server.address,
                    router: config.router,
                })),
                Some(dhcpv4::Event::Deconfigured) => Some(None),
                None => None,
            };
            let Some(lease) = event else {
                continue;
            };
            link.iface.update_ip_addrs(|addrs| {
                addrs.retain(|c| !matches!(c, IpCidr::Ipv4(_)));
                if let Some(l) = &lease {
                    let net = smoltcp::wire::Ipv4Cidr::new(l.address, l.prefix);
                    let _ = addrs.push(IpCidr::Ipv4(net));
                }
            });
            link.iface.routes_mut().remove_default_ipv4_route();
            if let Some(router) = lease.and_then(|l| l.router) {
                let _ = link.iface.routes_mut().add_default_ipv4_route(router);
            }
            on_lease(lease);
        }
    }
}
