// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io;
use std::net::{Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, Type};

fn kernel_socket(port: u16) -> io::Result<std::net::UdpSocket> {
    let sock = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_only_v6(false)?;
    sock.bind(&crate::any_v6(port).into())?;
    Ok(sock.into())
}

fn mapped(to: &SocketAddr) -> SocketAddr {
    match to {
        SocketAddr::V4(a) => SocketAddr::from((a.ip().to_ipv6_mapped(), a.port())),
        SocketAddr::V6(_) => *to,
    }
}

fn bound_port(kernel: &io::Result<std::net::UdpSocket>, asked: u16) -> u16 {
    match kernel {
        Ok(k) => k.local_addr().map(|a| a.port()).unwrap_or(asked),
        Err(_) => asked,
    }
}

pub struct Datagram {
    kernel: Option<tokio::net::UdpSocket>,
    port: u16,
    #[cfg(any(target_os = "android", target_os = "linux"))]
    stack: Option<stack::Bound>,
}

impl Datagram {
    pub fn bind_any(port: u16) -> io::Result<Self> {
        let kernel = kernel_socket(port);
        let port = bound_port(&kernel, port);
        #[cfg(any(target_os = "android", target_os = "linux"))]
        let stack = stack::Bound::open(port, &[]);
        #[cfg(any(target_os = "android", target_os = "linux"))]
        let stack_ok = stack.is_some();
        #[cfg(not(any(target_os = "android", target_os = "linux")))]
        let stack_ok = false;
        let kernel = match kernel {
            Ok(k) => {
                k.set_nonblocking(true)?;
                Some(tokio::net::UdpSocket::from_std(k)?)
            }
            Err(e) if !stack_ok || port == 0 => return Err(e),
            Err(_) => None,
        };
        Ok(Self {
            kernel,
            port,
            #[cfg(any(target_os = "android", target_os = "linux"))]
            stack,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        match &self.kernel {
            Some(k) => k.local_addr(),
            None => Ok(crate::any_v6(self.port)),
        }
    }

    #[cfg(any(target_os = "android", target_os = "linux"))]
    async fn kernel_readable(&self) -> io::Result<()> {
        match &self.kernel {
            Some(k) => k.readable().await,
            None => std::future::pending().await,
        }
    }

    async fn kernel_recv(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        match &self.kernel {
            Some(k) => k.recv_from(buf).await,
            None => std::future::pending().await,
        }
    }

    pub async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        #[cfg(any(target_os = "android", target_os = "linux"))]
        if let Some(stack) = &self.stack {
            loop {
                let from_stack = tokio::select! {
                    r = self.kernel_readable() => { r?; None }
                    r = stack.readable() => Some(r?),
                };
                let got = match (&from_stack, &self.kernel) {
                    (Some(fd), _) => stack.try_recv(fd, buf).await,
                    (None, Some(k)) => k.try_recv_from(buf),
                    (None, None) => continue,
                };
                match got {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    r => return r,
                }
            }
        }
        self.kernel_recv(buf).await
    }

    pub async fn send_to(&self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        #[cfg(any(target_os = "android", target_os = "linux"))]
        if let Some(stack) = &self.stack
            && let Some(via) = crate::client::stack_route_async(to).await
        {
            return stack.send_to(buf, &via).await;
        }
        match &self.kernel {
            Some(k) => k.send_to(buf, mapped(&to)).await,
            None => Err(io::Error::from(io::ErrorKind::NotConnected)),
        }
    }
}

pub struct SyncDatagram {
    kernel: Option<std::net::UdpSocket>,
    port: u16,
    timeout: Mutex<Option<Duration>>,
    #[cfg(any(target_os = "android", target_os = "linux"))]
    stack: Option<stack::SyncBound>,
}

impl SyncDatagram {
    pub fn bind_any(port: u16) -> io::Result<Self> {
        let kernel = kernel_socket(port);
        let port = bound_port(&kernel, port);
        #[cfg(any(target_os = "android", target_os = "linux"))]
        let stack = stack::SyncBound::open(port, &[]);
        #[cfg(any(target_os = "android", target_os = "linux"))]
        let stack_ok = stack.is_some();
        #[cfg(not(any(target_os = "android", target_os = "linux")))]
        let stack_ok = false;
        let kernel = match kernel {
            Ok(k) => Some(k),
            Err(e) if !stack_ok || port == 0 => return Err(e),
            Err(_) => None,
        };
        Ok(Self {
            kernel,
            port,
            timeout: Mutex::new(None),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            stack,
        })
    }

    #[cfg(any(target_os = "android", target_os = "linux"))]
    pub fn link_only(port: u16, groups: &[Ipv6Addr]) -> io::Result<Self> {
        let stack = stack::SyncBound::open(port, groups)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))?;
        Ok(Self {
            kernel: None,
            port,
            timeout: Mutex::new(None),
            stack: Some(stack),
        })
    }

    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    pub fn link_only(_port: u16, _groups: &[Ipv6Addr]) -> io::Result<Self> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        match &self.kernel {
            Some(k) => k.local_addr(),
            None => Ok(crate::any_v6(self.port)),
        }
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        if let Some(k) = &self.kernel {
            k.set_read_timeout(t)?;
        }
        *self.timeout.lock().unwrap_or_else(|e| e.into_inner()) = t;
        Ok(())
    }

    pub fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        #[cfg(any(target_os = "android", target_os = "linux"))]
        if let Some(stack) = &self.stack {
            let timeout = *self.timeout.lock().unwrap_or_else(|e| e.into_inner());
            return stack.recv_either(self.kernel.as_ref(), buf, timeout);
        }
        match &self.kernel {
            Some(k) => k.recv_from(buf),
            None => Err(io::Error::from(io::ErrorKind::NotConnected)),
        }
    }

    pub fn send_to(&self, buf: &[u8], to: &SocketAddr) -> io::Result<usize> {
        #[cfg(any(target_os = "android", target_os = "linux"))]
        if let Some(stack) = &self.stack
            && let Some(via) = crate::client::stack_route(to)
        {
            return stack.send_to(buf, &via);
        }
        match &self.kernel {
            Some(k) => k.send_to(buf, mapped(to)),
            None => Err(io::Error::from(io::ErrorKind::NotConnected)),
        }
    }
}

#[cfg(any(target_os = "android", target_os = "linux"))]
mod stack {
    use std::io;
    use std::net::{Ipv6Addr, SocketAddr};
    use std::os::fd::{AsFd, OwnedFd};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use tokio::io::unix::AsyncFd;

    use crate::{client, fdpass};

    const RETRY: Duration = Duration::from_secs(1);

    fn register(fd: OwnedFd) -> Option<Arc<AsyncFd<OwnedFd>>> {
        // SAFETY: the AsyncFd owns fd, so it stays open and unchanged while registered.
        unsafe { AsyncFd::register(fd) }.ok().map(Arc::new)
    }

    fn open_fd(port: u16, groups: &[Ipv6Addr]) -> Option<OwnedFd> {
        let fd = client::bind_udp(port, groups).ok()?;
        fdpass::set_nonblocking(fd.as_fd()).ok()?;
        Some(fd)
    }

    pub struct Bound {
        port: u16,
        groups: Vec<Ipv6Addr>,
        fd: Mutex<Option<Arc<AsyncFd<OwnedFd>>>>,
    }

    impl Bound {
        pub fn open(port: u16, groups: &[Ipv6Addr]) -> Option<Self> {
            if !client::active() {
                return None;
            }
            let fd = open_fd(port, groups).and_then(register);
            Some(Self {
                port,
                groups: groups.to_vec(),
                fd: Mutex::new(fd),
            })
        }

        fn current(&self) -> Option<Arc<AsyncFd<OwnedFd>>> {
            self.fd.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }

        async fn reopen(&self) {
            let (port, groups) = (self.port, self.groups.clone());
            let fd = tokio::task::spawn_blocking(move || open_fd(port, &groups))
                .await
                .ok()
                .flatten()
                .and_then(register);
            if fd.is_none() {
                tokio::time::sleep(RETRY).await;
            }
            *self.fd.lock().unwrap_or_else(|e| e.into_inner()) = fd;
        }

        fn lost(&self, which: &Arc<AsyncFd<OwnedFd>>) {
            let mut fd = self.fd.lock().unwrap_or_else(|e| e.into_inner());
            if fd.as_ref().is_some_and(|f| Arc::ptr_eq(f, which)) {
                *fd = None;
            }
        }

        pub async fn readable(&self) -> io::Result<Arc<AsyncFd<OwnedFd>>> {
            loop {
                let Some(fd) = self.current() else {
                    self.reopen().await;
                    continue;
                };
                drop(fd.readable().await?);
                return Ok(fd);
            }
        }

        pub async fn try_recv(
            &self,
            fd: &Arc<AsyncFd<OwnedFd>>,
            buf: &mut [u8],
        ) -> io::Result<(usize, SocketAddr)> {
            let mut ready = fd.readable().await?;
            match ready.try_io(|f| client::recv_from(f.get_ref().as_fd(), buf)) {
                Ok(Ok(got)) => Ok(got),
                Ok(Err(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    self.lost(fd);
                    Err(io::Error::from(io::ErrorKind::WouldBlock))
                }
                Ok(Err(e)) => Err(e),
                Err(_) => Err(io::Error::from(io::ErrorKind::WouldBlock)),
            }
        }

        pub async fn send_to(&self, buf: &[u8], to: &SocketAddr) -> io::Result<usize> {
            let fd = self
                .current()
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))?;
            loop {
                let mut ready = fd.writable().await?;
                match ready.try_io(|f| client::send_to(f.get_ref().as_fd(), buf, to)) {
                    Ok(r) => return r,
                    Err(_) => continue,
                }
            }
        }
    }

    pub struct SyncBound {
        port: u16,
        groups: Vec<Ipv6Addr>,
        fd: Mutex<(Option<Arc<OwnedFd>>, Instant)>,
    }

    impl SyncBound {
        pub fn open(port: u16, groups: &[Ipv6Addr]) -> Option<Self> {
            if !client::active() {
                return None;
            }
            let fd = open_fd(port, groups).map(Arc::new);
            Some(Self {
                port,
                groups: groups.to_vec(),
                fd: Mutex::new((fd, Instant::now())),
            })
        }

        fn current(&self) -> Option<Arc<OwnedFd>> {
            let mut slot = self.fd.lock().unwrap_or_else(|e| e.into_inner());
            if slot.0.is_none() && slot.1.elapsed() >= RETRY {
                slot.1 = Instant::now();
                slot.0 = open_fd(self.port, &self.groups).map(Arc::new);
            }
            slot.0.clone()
        }

        fn lost(&self, which: &Arc<OwnedFd>) {
            let mut slot = self.fd.lock().unwrap_or_else(|e| e.into_inner());
            if slot.0.as_ref().is_some_and(|f| Arc::ptr_eq(f, which)) {
                slot.0 = None;
            }
        }

        pub fn recv_either(
            &self,
            kernel: Option<&std::net::UdpSocket>,
            buf: &mut [u8],
            timeout: Option<Duration>,
        ) -> io::Result<(usize, SocketAddr)> {
            let until = timeout.map(|t| Instant::now() + t);
            loop {
                let left = until.map(|u| u.saturating_duration_since(Instant::now()));
                if left.is_some_and(|l| l.is_zero()) {
                    return Err(io::Error::from(io::ErrorKind::WouldBlock));
                }
                let stack = self.current();
                let wait = match &stack {
                    None => Some(left.map_or(RETRY, |l| l.min(RETRY))),
                    Some(_) => left,
                };
                let mut fds = Vec::with_capacity(2);
                if let Some(k) = kernel {
                    fds.push(k.as_fd());
                }
                if let Some(s) = &stack {
                    fds.push(s.as_fd());
                }
                if fds.is_empty() {
                    std::thread::sleep(wait.unwrap_or(RETRY));
                    continue;
                }
                let ready = fdpass::wait(&fds, wait)?;
                if kernel.is_some() && ready[0] {
                    match kernel.map(|k| k.recv_from(buf)) {
                        Some(Err(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Some(r) => return r,
                        None => {}
                    }
                }
                if let (Some(s), Some(true)) = (&stack, ready.last()) {
                    match client::recv_from(s.as_fd(), buf) {
                        Ok(got) => return Ok(got),
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(_) => self.lost(s),
                    }
                }
            }
        }

        pub fn send_to(&self, buf: &[u8], to: &SocketAddr) -> io::Result<usize> {
            let fd = self
                .current()
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))?;
            client::send_to(fd.as_fd(), buf, to)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_kernel_side_answers_without_a_stack() {
        let a = Datagram::bind_any(0).unwrap();
        let b = Datagram::bind_any(0).unwrap();
        assert!(a.port() > 0);
        let to: SocketAddr = ([127, 0, 0, 1], b.port()).into();
        a.send_to(b"ping", to).await.unwrap();
        let mut buf = [0u8; 8];
        let (n, _) = b.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"ping");
    }

    #[test]
    fn the_sync_side_times_out_like_std() {
        let a = SyncDatagram::bind_any(0).unwrap();
        a.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let mut buf = [0u8; 8];
        let e = a.recv_from(&mut buf).unwrap_err();
        assert!(matches!(
            e.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ));
    }
}
