// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use socket2::{Domain, Protocol, SockRef, Socket, TcpKeepalive, Type};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream, tcp};

#[cfg(any(target_os = "android", target_os = "linux"))]
use tokio::net::{UnixStream, unix};

const BACKLOG: i32 = 16;

pub struct Listener {
    kernel: TcpListener,
    #[cfg(any(target_os = "android", target_os = "linux"))]
    stack: stack::Accept,
}

impl Listener {
    pub fn bind_any() -> io::Result<Self> {
        Self::bind(0)
    }

    pub fn bind(port: u16) -> io::Result<Self> {
        let sock = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
        sock.set_only_v6(false)?;
        sock.set_nonblocking(true)?;
        if port != 0 {
            sock.set_reuse_address(true)?;
        }
        sock.bind(&crate::any_v6(port).into())?;
        sock.listen(BACKLOG)?;
        let kernel = TcpListener::from_std(sock.into())?;
        #[cfg(any(target_os = "android", target_os = "linux"))]
        let stack = stack::Accept::new(kernel.local_addr()?.port());
        Ok(Self {
            kernel,
            #[cfg(any(target_os = "android", target_os = "linux"))]
            stack,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.kernel.local_addr()
    }

    pub fn port(&self) -> u16 {
        self.local_addr().map(|a| a.port()).unwrap_or(0)
    }

    pub async fn accept(&self) -> io::Result<(Stream, SocketAddr)> {
        #[cfg(any(target_os = "android", target_os = "linux"))]
        {
            tokio::select! {
                kernel = self.kernel.accept() => kernel.map(|(s, peer)| (Stream::Tcp(s), peer)),
                link = self.stack.accept() => link,
            }
        }
        #[cfg(not(any(target_os = "android", target_os = "linux")))]
        {
            self.kernel
                .accept()
                .await
                .map(|(s, peer)| (Stream::Tcp(s), peer))
        }
    }
}

pub enum Stream {
    Tcp(TcpStream),
    #[cfg(any(target_os = "android", target_os = "linux"))]
    Link {
        io: UnixStream,
        peer: SocketAddr,
        local: SocketAddr,
    },
}

impl From<TcpStream> for Stream {
    fn from(s: TcpStream) -> Self {
        Stream::Tcp(s)
    }
}

impl Stream {
    pub async fn connect(to: SocketAddr, within: Duration) -> io::Result<Self> {
        #[cfg(any(target_os = "android", target_os = "linux"))]
        if let Some(via) = crate::client::stack_route_async(to).await {
            let (fd, local) =
                tokio::task::spawn_blocking(move || crate::client::connect_tcp(via, within))
                    .await??;
            return stack::stream(fd, to, local);
        }
        let s = tokio::time::timeout(within, TcpStream::connect(to))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        Ok(Stream::Tcp(s))
    }

    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        match self {
            Stream::Tcp(s) => s.peer_addr(),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            Stream::Link { peer, .. } => Ok(*peer),
        }
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        match self {
            Stream::Tcp(s) => s.local_addr(),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            Stream::Link { local, .. } => Ok(*local),
        }
    }

    pub fn set_nodelay(&self, on: bool) -> io::Result<()> {
        match self {
            Stream::Tcp(s) => s.set_nodelay(on),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            Stream::Link { .. } => Ok(()),
        }
    }

    pub fn set_tcp_keepalive(&self, keepalive: &TcpKeepalive) -> io::Result<()> {
        match self {
            Stream::Tcp(s) => SockRef::from(s).set_tcp_keepalive(keepalive),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            Stream::Link { .. } => Ok(()),
        }
    }

    pub fn into_split(self) -> (ReadHalf, WriteHalf) {
        match self {
            Stream::Tcp(s) => {
                let (r, w) = s.into_split();
                (ReadHalf::Tcp(r), WriteHalf::Tcp(w))
            }
            #[cfg(any(target_os = "android", target_os = "linux"))]
            Stream::Link { io, .. } => {
                let (r, w) = io.into_split();
                (ReadHalf::Link(r), WriteHalf::Link(w))
            }
        }
    }
}

pub enum ReadHalf {
    Tcp(tcp::OwnedReadHalf),
    #[cfg(any(target_os = "android", target_os = "linux"))]
    Link(unix::OwnedReadHalf),
}

pub enum WriteHalf {
    Tcp(tcp::OwnedWriteHalf),
    #[cfg(any(target_os = "android", target_os = "linux"))]
    Link(unix::OwnedWriteHalf),
}

macro_rules! read_through {
    ($t:ty, $($v:ident),+) => {
        impl AsyncRead for $t {
            fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
                match self.get_mut() {
                    $(Self::$v(s) => Pin::new(s).poll_read(cx, buf),)+
                }
            }
        }
    };
}

macro_rules! write_through {
    ($t:ty, $($v:ident),+) => {
        impl AsyncWrite for $t {
            fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
                match self.get_mut() {
                    $(Self::$v(s) => Pin::new(s).poll_write(cx, buf),)+
                }
            }

            fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                match self.get_mut() {
                    $(Self::$v(s) => Pin::new(s).poll_flush(cx),)+
                }
            }

            fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                match self.get_mut() {
                    $(Self::$v(s) => Pin::new(s).poll_shutdown(cx),)+
                }
            }

            fn poll_write_vectored(
                self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                bufs: &[io::IoSlice<'_>],
            ) -> Poll<io::Result<usize>> {
                match self.get_mut() {
                    $(Self::$v(s) => Pin::new(s).poll_write_vectored(cx, bufs),)+
                }
            }

            fn is_write_vectored(&self) -> bool {
                true
            }
        }
    };
}

#[cfg(any(target_os = "android", target_os = "linux"))]
read_through!(ReadHalf, Tcp, Link);
#[cfg(any(target_os = "android", target_os = "linux"))]
write_through!(WriteHalf, Tcp, Link);
#[cfg(not(any(target_os = "android", target_os = "linux")))]
read_through!(ReadHalf, Tcp);
#[cfg(not(any(target_os = "android", target_os = "linux")))]
write_through!(WriteHalf, Tcp);

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Tcp(s) => Pin::new(s).poll_read(cx, buf),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            Stream::Link { io, .. } => Pin::new(io).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Stream::Tcp(s) => Pin::new(s).poll_write(cx, buf),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            Stream::Link { io, .. } => Pin::new(io).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Tcp(s) => Pin::new(s).poll_flush(cx),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            Stream::Link { io, .. } => Pin::new(io).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Tcp(s) => Pin::new(s).poll_shutdown(cx),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            Stream::Link { io, .. } => Pin::new(io).poll_shutdown(cx),
        }
    }
}

#[derive(Debug)]
pub enum SyncStream {
    Tcp(std::net::TcpStream),
    #[cfg(any(target_os = "android", target_os = "linux"))]
    Link(std::os::unix::net::UnixStream),
}

impl SyncStream {
    pub fn connect(to: SocketAddr, within: Duration) -> io::Result<Self> {
        #[cfg(any(target_os = "android", target_os = "linux"))]
        if let Some(via) = crate::client::stack_route(&to) {
            let (fd, _) = crate::client::connect_tcp(via, within)?;
            return Ok(SyncStream::Link(std::os::unix::net::UnixStream::from(fd)));
        }
        std::net::TcpStream::connect_timeout(&to, within).map(SyncStream::Tcp)
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        match self {
            SyncStream::Tcp(s) => s.set_read_timeout(t),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(s) => s.set_read_timeout(t),
        }
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        match self {
            SyncStream::Tcp(s) => s.set_write_timeout(t),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(s) => s.set_write_timeout(t),
        }
    }

    pub fn set_nodelay(&self, on: bool) -> io::Result<()> {
        match self {
            SyncStream::Tcp(s) => s.set_nodelay(on),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(_) => Ok(()),
        }
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        match self {
            SyncStream::Tcp(s) => s.try_clone().map(SyncStream::Tcp),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(s) => s.try_clone().map(SyncStream::Link),
        }
    }

    pub fn shutdown(&self, how: std::net::Shutdown) -> io::Result<()> {
        match self {
            SyncStream::Tcp(s) => s.shutdown(how),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(s) => s.shutdown(how),
        }
    }

    pub fn tcp(&self) -> Option<&std::net::TcpStream> {
        match self {
            SyncStream::Tcp(s) => Some(s),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(_) => None,
        }
    }
}

impl Read for SyncStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            SyncStream::Tcp(s) => s.read(buf),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(s) => s.read(buf),
        }
    }
}

impl Write for SyncStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            SyncStream::Tcp(s) => s.write(buf),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            SyncStream::Tcp(s) => s.flush(),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(s) => s.flush(),
        }
    }
}

impl Read for &SyncStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            SyncStream::Tcp(s) => (&*s).read(buf),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(s) => (&*s).read(buf),
        }
    }
}

impl Write for &SyncStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            SyncStream::Tcp(s) => (&*s).write(buf),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(s) => (&*s).write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl std::os::fd::AsRawFd for SyncStream {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        match self {
            SyncStream::Tcp(s) => s.as_raw_fd(),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(s) => s.as_raw_fd(),
        }
    }
}

impl SyncStream {
    pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
        match self {
            SyncStream::Tcp(s) => s.set_nonblocking(on),
            #[cfg(any(target_os = "android", target_os = "linux"))]
            SyncStream::Link(s) => s.set_nonblocking(on),
        }
    }
}

pub struct SyncListener {
    kernel: std::net::TcpListener,
    #[cfg(any(target_os = "android", target_os = "linux"))]
    stack: std::sync::Mutex<Option<std::os::unix::net::UnixStream>>,
}

#[cfg(any(target_os = "android", target_os = "linux"))]
fn sync_channel(port: u16) -> io::Result<std::os::unix::net::UnixStream> {
    let chan = crate::client::listen_tcp(port)?;
    chan.set_nonblocking(true)?;
    Ok(chan)
}

impl SyncListener {
    pub fn bind_any() -> io::Result<Self> {
        let sock = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
        sock.set_only_v6(false)?;
        sock.set_reuse_address(true)?;
        sock.bind(&crate::any_v6(0).into())?;
        sock.listen(BACKLOG)?;
        let kernel: std::net::TcpListener = sock.into();
        kernel.set_nonblocking(true)?;
        #[cfg(any(target_os = "android", target_os = "linux"))]
        let stack = match crate::client::active() {
            true => sync_channel(kernel.local_addr()?.port()).ok(),
            false => None,
        };
        Ok(Self {
            kernel,
            #[cfg(any(target_os = "android", target_os = "linux"))]
            stack: std::sync::Mutex::new(stack),
        })
    }

    #[cfg(any(target_os = "android", target_os = "linux"))]
    pub fn reopen(&self) -> io::Result<std::os::fd::RawFd> {
        use std::os::fd::AsRawFd;
        let chan = sync_channel(self.port()?)?;
        let fd = chan.as_raw_fd();
        *self.stack.lock().unwrap_or_else(|e| e.into_inner()) = Some(chan);
        Ok(fd)
    }

    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    pub fn reopen(&self) -> io::Result<std::os::fd::RawFd> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub fn port(&self) -> io::Result<u16> {
        self.kernel.local_addr().map(|a| a.port())
    }

    pub fn fds(&self) -> Vec<std::os::fd::RawFd> {
        use std::os::fd::AsRawFd;
        #[cfg_attr(
            not(any(target_os = "android", target_os = "linux")),
            allow(unused_mut)
        )]
        let mut fds = vec![self.kernel.as_raw_fd()];
        #[cfg(any(target_os = "android", target_os = "linux"))]
        fds.extend(
            self.stack
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|s| s.as_raw_fd()),
        );
        fds
    }

    pub fn accept(&self, ready: std::os::fd::RawFd) -> io::Result<SyncStream> {
        use std::os::fd::AsRawFd;
        #[cfg(any(target_os = "android", target_os = "linux"))]
        if let Some(chan) = self
            .stack
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|c| c.as_raw_fd() == ready)
        {
            use std::os::fd::AsFd;
            let a = crate::client::accepted(chan.as_fd())?;
            return Ok(SyncStream::Link(std::os::unix::net::UnixStream::from(a.fd)));
        }
        debug_assert_eq!(ready, self.kernel.as_raw_fd());
        self.kernel.accept().map(|(s, _)| SyncStream::Tcp(s))
    }
}

#[cfg(any(target_os = "android", target_os = "linux"))]
mod stack {
    use std::io;
    use std::net::SocketAddr;
    use std::os::fd::{AsFd, OwnedFd};
    use std::time::Duration;

    use tokio::io::unix::AsyncFd;
    use tokio::sync::Mutex;

    use super::Stream;
    use crate::client;

    const RETRY: Duration = Duration::from_secs(1);

    pub fn stream(fd: OwnedFd, peer: SocketAddr, local: SocketAddr) -> io::Result<Stream> {
        let std = std::os::unix::net::UnixStream::from(fd);
        std.set_nonblocking(true)?;
        Ok(Stream::Link {
            io: tokio::net::UnixStream::from_std(std)?,
            peer,
            local,
        })
    }

    pub struct Accept {
        port: u16,
        channel: Mutex<Option<AsyncFd<std::os::unix::net::UnixStream>>>,
    }

    fn open(port: u16) -> Option<AsyncFd<std::os::unix::net::UnixStream>> {
        let chan = client::listen_tcp(port).ok()?;
        chan.set_nonblocking(true).ok()?;
        // SAFETY: the AsyncFd owns the channel, so its fd stays open and unchanged while registered.
        unsafe { AsyncFd::register(chan) }.ok()
    }

    impl Accept {
        pub fn new(port: u16) -> Self {
            let channel = if client::active() { open(port) } else { None };
            Self {
                port,
                channel: Mutex::new(channel),
            }
        }

        pub async fn accept(&self) -> io::Result<(Stream, SocketAddr)> {
            if !client::active() {
                return std::future::pending().await;
            }
            let mut channel = self.channel.lock().await;
            loop {
                let Some(chan) = channel.as_ref() else {
                    let port = self.port;
                    *channel = tokio::task::spawn_blocking(move || open(port))
                        .await
                        .ok()
                        .flatten();
                    if channel.is_none() {
                        tokio::time::sleep(RETRY).await;
                    }
                    continue;
                };
                let mut ready = chan.readable().await?;
                match ready.try_io(|c| client::accepted(c.get_ref().as_fd())) {
                    Ok(Ok(a)) => {
                        let std = std::os::unix::net::UnixStream::from(a.fd);
                        std.set_nonblocking(true)?;
                        let io = tokio::net::UnixStream::from_std(std)?;
                        return Ok((
                            Stream::Link {
                                io,
                                peer: a.peer,
                                local: a.local,
                            },
                            a.peer,
                        ));
                    }
                    Ok(Err(_)) => *channel = None,
                    Err(_) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn the_kernel_side_takes_both_families() {
        let listener = Listener::bind_any().unwrap();
        let port = listener.port();
        assert!(port > 0);
        let client = tokio::spawn(async move {
            let mut s = Stream::connect(([127, 0, 0, 1], port).into(), Duration::from_secs(2))
                .await
                .unwrap();
            s.write_all(b"hi").await.unwrap();
        });
        let (stream, peer) = listener.accept().await.unwrap();
        assert!(matches!(stream, Stream::Tcp(_)));
        assert_eq!(stream.peer_addr().unwrap(), peer);
        let (mut rd, _wr) = stream.into_split();
        let mut buf = [0u8; 2];
        rd.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hi");
        client.await.unwrap();
    }
}
