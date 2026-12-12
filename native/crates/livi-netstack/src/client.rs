// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::io::{self, IoSlice, IoSliceMut, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::fdpass;
use crate::wire::{self, ADDR, PAIR, Request};

pub const ENV: &str = "LIVI_NETSTACK";
const ANSWER_WITHIN: Duration = Duration::from_secs(2);
const ROUTE_KEPT: Duration = Duration::from_secs(2);

pub type Connector = Arc<dyn Fn() -> io::Result<UnixStream> + Send + Sync>;

static CONNECTOR: RwLock<Option<Connector>> = RwLock::new(None);
static PATH: RwLock<Option<PathBuf>> = RwLock::new(None);
type Routes = HashMap<Ipv4Addr, (Option<SocketAddr>, Instant)>;

static ROUTES: LazyLock<Mutex<Routes>> = LazyLock::new(Mutex::default);

pub fn set(connector: Connector) {
    *CONNECTOR.write().unwrap_or_else(|e| e.into_inner()) = Some(connector);
}

pub fn at(path: PathBuf) {
    *PATH.write().unwrap_or_else(|e| e.into_inner()) = Some(path.clone());
    set(Arc::new(move || UnixStream::connect(&path)));
}

pub fn path() -> Option<PathBuf> {
    PATH.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn from_env() {
    if let Some(path) = std::env::var_os(ENV) {
        at(PathBuf::from(path));
    }
}

pub fn active() -> bool {
    CONNECTOR
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
}

fn connector() -> io::Result<Connector> {
    CONNECTOR
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))
}

struct Answer {
    sock: UnixStream,
    fd: Option<OwnedFd>,
    local: Option<SocketAddr>,
}

fn ask(request: &Request, within: Duration) -> io::Result<Answer> {
    ask_with(&connector()?, request, within)
}

fn ask_with(connector: &Connector, request: &Request, within: Duration) -> io::Result<Answer> {
    let mut sock = connector()?;
    sock.write_all(&request.encode())?;
    sock.set_read_timeout(Some(within))?;
    let mut answer = [0u8; 4 + ADDR];
    let (n, fd) = fdpass::recv(sock.as_fd(), &mut [IoSliceMut::new(&mut answer)])?;
    if n < 4 {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
    }
    match wire::code(&answer) {
        Some(0) => Ok(Answer {
            sock,
            fd,
            local: answer.get(4..n).and_then(wire::get),
        }),
        Some(code) => Err(io::Error::from_raw_os_error(code)),
        None => Err(io::Error::from(io::ErrorKind::InvalidData)),
    }
}

pub fn listen_tcp(port: u16) -> io::Result<UnixStream> {
    let answer = ask(&Request::ListenTcp(port), ANSWER_WITHIN)?;
    answer.sock.set_read_timeout(None)?;
    Ok(answer.sock)
}

pub fn bind_udp(port: u16, groups: &[Ipv6Addr]) -> io::Result<OwnedFd> {
    bind_udp_with(&connector()?, port, groups)
}

pub fn bind_udp_with(connector: &Connector, port: u16, groups: &[Ipv6Addr]) -> io::Result<OwnedFd> {
    let request = Request::BindUdp {
        port,
        groups: groups.to_vec(),
    };
    ask_with(connector, &request, ANSWER_WITHIN)?
        .fd
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
}

pub fn connect_tcp(to: SocketAddr, within: Duration) -> io::Result<(OwnedFd, SocketAddr)> {
    connect_tcp_with(&connector()?, to, within)
}

pub fn connect_tcp_with(
    connector: &Connector,
    to: SocketAddr,
    within: Duration,
) -> io::Result<(OwnedFd, SocketAddr)> {
    let answer = ask_with(
        connector,
        &Request::Connect { to, within },
        within + ANSWER_WITHIN,
    )?;
    match (answer.fd, answer.local) {
        (Some(fd), Some(local)) => Ok((fd, local)),
        _ => Err(io::Error::from(io::ErrorKind::InvalidData)),
    }
}

fn ipv4_of(to: &SocketAddr) -> Option<Ipv4Addr> {
    match to {
        SocketAddr::V4(a) => Some(*a.ip()),
        SocketAddr::V6(a) => a.ip().to_ipv4_mapped(),
    }
}

fn with_port(route: Option<SocketAddr>, port: u16) -> Option<SocketAddr> {
    route.map(|mut r| {
        r.set_port(port);
        r
    })
}

pub fn known_route(to: &SocketAddr) -> Option<Option<SocketAddr>> {
    if !active() {
        return Some(None);
    }
    if crate::on_link(to) {
        return Some(Some(*to));
    }
    let Some(v4) = ipv4_of(to) else {
        return Some(None);
    };
    let known = ROUTES.lock().unwrap_or_else(|e| e.into_inner());
    match known.get(&v4) {
        Some((route, at)) if at.elapsed() < ROUTE_KEPT => Some(with_port(*route, to.port())),
        _ => None,
    }
}

pub fn stack_route(to: &SocketAddr) -> Option<SocketAddr> {
    if let Some(known) = known_route(to) {
        return known;
    }
    let v4 = ipv4_of(to)?;
    let route = ask(&Request::Route(SocketAddr::from((v4, 0))), ANSWER_WITHIN)
        .ok()
        .and_then(|a| a.local);
    ROUTES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(v4, (route, Instant::now()));
    with_port(route, to.port())
}

pub async fn stack_route_async(to: SocketAddr) -> Option<SocketAddr> {
    match known_route(&to) {
        Some(known) => known,
        None => tokio::task::spawn_blocking(move || stack_route(&to))
            .await
            .ok()
            .flatten(),
    }
}

pub struct Accepted {
    pub fd: OwnedFd,
    pub peer: SocketAddr,
    pub local: SocketAddr,
}

pub fn accepted(channel: BorrowedFd<'_>) -> io::Result<Accepted> {
    let mut head = [0u8; PAIR];
    let (n, fd) = fdpass::recv(channel, &mut [IoSliceMut::new(&mut head)])?;
    if n == 0 {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
    }
    match (fd, wire::split(&head[..n])) {
        (Some(fd), Some((peer, local))) => Ok(Accepted { fd, peer, local }),
        _ => Err(io::Error::from(io::ErrorKind::InvalidData)),
    }
}

pub fn send_to(fd: BorrowedFd<'_>, payload: &[u8], to: &SocketAddr) -> io::Result<usize> {
    let head = wire::put(Some(to));
    let n = fdpass::send(fd, &[IoSlice::new(&head), IoSlice::new(payload)], None)?;
    Ok(n.saturating_sub(ADDR))
}

pub fn recv_from(fd: BorrowedFd<'_>, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
    let mut head = [0u8; ADDR];
    let (n, _) = fdpass::recv(fd, &mut [IoSliceMut::new(&mut head), IoSliceMut::new(buf)])?;
    if n == 0 {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
    }
    let peer = wire::get(&head).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
    Ok((n.saturating_sub(ADDR), peer))
}
