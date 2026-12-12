// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

mod device;
mod engine;

use std::collections::VecDeque;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::client::Connector;

pub type Mac = [u8; 6];

const QUEUE_MAX: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lease4 {
    pub address: Ipv4Addr,
    pub prefix: u8,
    pub server: Ipv4Addr,
    pub router: Option<Ipv4Addr>,
}

pub type OnLease = Box<dyn FnMut(Option<Lease4>) + Send>;

pub enum Kind {
    Phone,
    Network(OnLease),
}

fn link_local(mac: Mac) -> Ipv6Addr {
    Ipv6Addr::from([
        0xfe,
        0x80,
        0,
        0,
        0,
        0,
        0,
        0,
        mac[0] ^ 0x02,
        mac[1],
        mac[2],
        0xff,
        0xfe,
        mac[3],
        mac[4],
        mac[5],
    ])
}

pub(crate) struct Queue {
    inbound: Mutex<VecDeque<Vec<u8>>>,
    outbound: Mutex<VecDeque<Vec<u8>>>,
    ready: Condvar,
    closed: AtomicBool,
}

impl Queue {
    fn new() -> Self {
        Self {
            inbound: Mutex::new(VecDeque::new()),
            outbound: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            closed: AtomicBool::new(false),
        }
    }

    fn take_in(&self) -> Option<Vec<u8>> {
        self.inbound
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
    }

    fn has_room_out(&self) -> bool {
        self.outbound
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
            < QUEUE_MAX
    }

    fn put_out(&self, frame: Vec<u8>) {
        let mut out = self.outbound.lock().unwrap_or_else(|e| e.into_inner());
        if out.len() < QUEUE_MAX {
            let idle = out.is_empty();
            out.push_back(frame);
            drop(out);
            if idle {
                self.ready.notify_one();
            }
        }
    }
}

pub(crate) enum Command {
    Client(OwnedFd),
    AddLink(Box<NewLink>),
    DropLink(u16),
}

pub(crate) struct NewLink {
    id: u16,
    scope: u32,
    mac: Mac,
    address: Ipv6Addr,
    queue: Arc<Queue>,
    on_lease: Option<OnLease>,
}

pub(crate) struct Shared {
    wake: OwnedFd,
    commands: Mutex<Vec<Command>>,
}

impl Shared {
    fn send(&self, command: Command) {
        self.commands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(command);
        self.wake();
    }

    fn wake(&self) {
        let one: u64 = 1;
        // SAFETY: wake is an open eventfd and `one` is the u64 it expects.
        unsafe { libc::write(self.wake.as_raw_fd(), (&raw const one).cast(), 8) };
    }

    fn drain_wake(&self) {
        let mut count: u64 = 0;
        // SAFETY: wake is an open non-blocking eventfd and `count` is a writable u64.
        unsafe { libc::read(self.wake.as_raw_fd(), (&raw mut count).cast(), 8) };
    }

    fn take_commands(&self) -> Vec<Command> {
        std::mem::take(&mut *self.commands.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

pub struct Host {
    shared: Arc<Shared>,
    next_link: AtomicU16,
}

impl Host {
    pub fn start() -> io::Result<Arc<Self>> {
        // SAFETY: eventfd takes no pointers.
        let raw = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: eventfd returned a fresh fd that nothing else owns.
        let wake = unsafe { OwnedFd::from_raw_fd(raw) };
        let shared = Arc::new(Shared {
            wake,
            commands: Mutex::new(Vec::new()),
        });
        let engine = shared.clone();
        std::thread::Builder::new()
            .name("netstack".into())
            .spawn(move || engine::run(engine))?;
        Ok(Arc::new(Self {
            shared,
            next_link: AtomicU16::new(0),
        }))
    }

    pub fn connector(self: &Arc<Self>) -> Connector {
        let shared = self.shared.clone();
        Arc::new(move || {
            let (ours, theirs) = crate::fdpass::pair(libc::SOCK_STREAM)?;
            shared.send(Command::Client(theirs));
            Ok(UnixStream::from(ours))
        })
    }

    pub fn serve(self: &Arc<Self>, path: &Path) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
        let shared = self.shared.clone();
        std::thread::Builder::new()
            .name("netstack-serve".into())
            .spawn(move || {
                for conn in listener.incoming() {
                    match conn {
                        Ok(conn) => shared.send(Command::Client(OwnedFd::from(conn))),
                        Err(e) => eprintln!("[netstack] accept: {e}"),
                    }
                }
            })?;
        Ok(())
    }

    pub fn add_link(&self, mac: Mac, kind: Kind) -> LinkPort {
        let id = self.next_link.fetch_add(1, Ordering::Relaxed);
        let (phone, on_lease) = match kind {
            Kind::Phone => (true, None),
            Kind::Network(on_lease) => (false, Some(on_lease)),
        };
        let scope = crate::link_scope(id, phone);
        let address = link_local(mac);
        let queue = Arc::new(Queue::new());
        self.shared.send(Command::AddLink(Box::new(NewLink {
            id,
            scope,
            mac,
            address,
            queue: queue.clone(),
            on_lease,
        })));
        LinkPort {
            id,
            scope,
            address,
            queue,
            shared: self.shared.clone(),
        }
    }
}

pub struct LinkPort {
    id: u16,
    scope: u32,
    address: Ipv6Addr,
    queue: Arc<Queue>,
    shared: Arc<Shared>,
}

impl LinkPort {
    pub fn scope(&self) -> u32 {
        self.scope
    }

    pub fn address(&self) -> Ipv6Addr {
        self.address
    }

    pub fn deliver_all(&self, frames: impl IntoIterator<Item = Vec<u8>>) {
        let mut inbound = self.queue.inbound.lock().unwrap_or_else(|e| e.into_inner());
        let idle = inbound.is_empty();
        let room = QUEUE_MAX.saturating_sub(inbound.len());
        inbound.extend(frames.into_iter().take(room));
        let woke = idle && !inbound.is_empty();
        drop(inbound);
        if woke {
            self.shared.wake();
        }
    }

    pub fn next_all(&self, wait: Duration) -> VecDeque<Vec<u8>> {
        let out = self
            .queue
            .outbound
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (mut out, _) = self
            .queue
            .ready
            .wait_timeout_while(out, wait, |o| {
                o.is_empty() && !self.queue.closed.load(Ordering::Relaxed)
            })
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *out)
    }
}

impl Drop for LinkPort {
    fn drop(&mut self) {
        self.queue.closed.store(true, Ordering::Relaxed);
        self.queue.ready.notify_all();
        self.shared.send(Command::DropLink(self.id));
    }
}

#[cfg(test)]
mod tests;
