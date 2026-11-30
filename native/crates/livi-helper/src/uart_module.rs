// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#[cfg(feature = "ab5301")]
mod ab5301;
#[cfg(feature = "ab5301")]
use ab5301 as driver;
#[cfg(not(feature = "ab5301"))]
compile_error!("uart-module needs a driver feature, e.g. ab5301");

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use livi_base::hex::mac;
use livi_base::run::BT_MAC;
use livi_helper_stack::reconnect::{Link, Paging};
use tokio::runtime::Handle;
use tokio::sync::mpsc::UnboundedSender;

use crate::bt_dongle::{Arrival, Profiles};

const RETRY: Duration = Duration::from_secs(5);
/// An iPhone answers iAP2 within a second or two.
const IAP2_ANSWER: Duration = Duration::from_secs(8);
const PAGE_WAIT: Duration = Duration::from_secs(8);
const CHUNK: usize = 240;

pub(crate) trait Chip: Send + Sync {
    fn send(&self, bytes: &[u8]) -> bool;
    fn open_iap2(&self, peer: &str) -> bool;
    fn drop_phone(&self) -> bool;
    fn page(&self) -> bool;
}

type Port = Arc<dyn Chip>;

static PORT: Mutex<Option<Port>> = Mutex::new(None);
/// The bool: its iAP2 channel was asked for again since.
static HELD: Mutex<Option<(String, bool)>> = Mutex::new(None);

fn port() -> Option<Port> {
    PORT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DEBUG").is_ok_and(|v| v == "1"))
}

pub(crate) struct Session {
    chip: Port,
    rt: Handle,
    profiles: Profiles,
    peer: String,
    local: [u8; 6],
    channel: Option<UnixStream>,
    unanswered: Option<Instant>,
}

impl Session {
    pub(crate) fn new(chip: Port, rt: &Handle, profiles: Profiles) -> Self {
        *PORT.lock().unwrap_or_else(|e| e.into_inner()) = Some(chip.clone());
        Self {
            chip,
            rt: rt.clone(),
            profiles,
            peer: String::new(),
            local: [0; 6],
            channel: None,
            unanswered: None,
        }
    }

    pub(crate) fn phone(&mut self, addr: [u8; 6]) {
        self.peer = mac(&addr);
        *HELD.lock().unwrap_or_else(|e| e.into_inner()) = Some((self.peer.clone(), false));
        self.profiles.hfp.chip_link(&self.peer, true);
    }

    pub(crate) fn gone(&mut self) {
        self.unanswered = None;
        if let Some((peer, _)) = HELD.lock().unwrap_or_else(|e| e.into_inner()).take() {
            self.profiles.hfp.chip_link(&peer, false);
        }
    }

    pub(crate) fn offers_iap2(&self) {
        if !self.peer.is_empty() {
            self.chip.open_iap2(&self.peer);
        }
    }

    pub(crate) fn own(&mut self, addr: [u8; 6]) {
        self.local = addr;
        if let Err(e) = std::fs::write(BT_MAC, format!("{}\n", mac(&addr))) {
            eprintln!("[uart-module] {BT_MAC}: {e}");
        }
    }

    pub(crate) fn guess_carplay(&mut self) {
        self.carplay();
        self.unanswered = Some(Instant::now() + IAP2_ANSWER);
    }

    pub(crate) fn carplay(&mut self) {
        self.open(self.profiles.carplay.clone());
    }

    pub(crate) fn android_auto(&mut self) {
        self.open(self.profiles.android_auto.clone());
    }

    pub(crate) fn tick(&mut self) {
        if self.unanswered.is_some_and(|until| Instant::now() >= until) {
            println!(
                "[uart-module] {} left iAP2 unanswered, its channel goes to android auto",
                self.peer
            );
            self.android_auto();
        }
    }

    fn open(&mut self, to: Option<UnboundedSender<Arrival>>) {
        self.close();
        self.unanswered = None;
        let Some(to) = to else { return };
        let Ok((ours, theirs)) = UnixStream::pair() else {
            return;
        };
        let (Ok(reader), Ok(())) = (ours.try_clone(), theirs.set_nonblocking(true)) else {
            return;
        };
        let stream = {
            let _inside = self.rt.enter();
            match tokio::net::UnixStream::from_std(theirs) {
                Ok(s) => s,
                Err(_) => return,
            }
        };
        let chip = self.chip.clone();
        std::thread::spawn(move || to_phone(reader, &*chip));
        self.channel = Some(ours);
        println!(
            "[uart-module] {} opened a channel to {}",
            self.peer,
            mac(&self.local)
        );
        let _ = to.send(Arrival {
            peer: self.peer.clone(),
            local: self.local,
            stream,
        });
    }

    fn close(&mut self) {
        if let Some(channel) = self.channel.take() {
            let _ = channel.shutdown(Shutdown::Both);
        }
    }

    /// Data without an announced channel are a phone starting iAP2.
    pub(crate) fn data(&mut self, bytes: &[u8]) {
        self.unanswered = None;
        if self.channel.is_none() {
            self.carplay();
        }
        if self
            .channel
            .as_mut()
            .is_some_and(|c| c.write_all(bytes).is_err())
        {
            self.close();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
        *PORT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Some((peer, _)) = HELD.lock().unwrap_or_else(|e| e.into_inner()).take() {
            self.profiles.hfp.chip_link(&peer, false);
        }
    }
}

fn to_phone(mut from: UnixStream, chip: &dyn Chip) {
    let mut buf = [0u8; CHUNK];
    while let Ok(n @ 1..) = from.read(&mut buf) {
        if !chip.send(&buf[..n]) {
            return;
        }
    }
}

pub fn up() -> bool {
    port().is_some()
}

/// The module holds one phone, so whichever it is goes.
pub fn disconnect(mac: &str) -> Result<(), String> {
    match port() {
        Some(chip) if chip.drop_phone() => {
            println!("[uart-module] dropping {mac}");
            Ok(())
        }
        _ => Err("the module's bluetooth is not up".into()),
    }
}

pub async fn run(socket: PathBuf, name: String, wifi: String, profiles: Profiles) {
    let rt = Handle::current();
    loop {
        let (socket, name, wifi, rt, profiles) = (
            socket.clone(),
            name.clone(),
            wifi.clone(),
            rt.clone(),
            profiles.clone(),
        );
        match tokio::task::spawn_blocking(move || {
            driver::serve(&socket, &name, &wifi, &rt, profiles)
        })
        .await
        {
            Ok(Err(e)) => eprintln!("[uart-module] {e}"),
            Ok(Ok(())) => {}
            Err(_) => return,
        }
        tokio::time::sleep(RETRY).await;
    }
}

fn held(mac: &str) -> Option<bool> {
    HELD.lock()
        .unwrap()
        .as_ref()
        .map(|(peer, _)| peer.eq_ignore_ascii_case(mac))
}

pub struct Pager {
    wifi: String,
}

impl Pager {
    pub fn new(wifi: String) -> Self {
        Self { wifi }
    }
}

impl Paging for Pager {
    /// Not while a flash holds the host: core has stopped the module from paging until the reboot.
    fn ready(&self) -> bool {
        up() && crate::dongle::ap_on(&self.wifi)
            && !std::path::Path::new(livi_base::lfwb::HOLD).exists()
    }

    async fn link(&self, mac: &str) -> Link {
        match held(mac) {
            Some(true) => Link::Up,
            Some(false) => Link::Unknown,
            None => Link::Down,
        }
    }

    async fn poke(&self, mac: &str, _wake: Option<&str>) {
        let chip = port();
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(chip), Some((peer, asked @ false))) = (chip, held.as_mut())
            && peer.eq_ignore_ascii_case(mac)
        {
            *asked = true;
            chip.open_iap2(peer);
        }
    }

    async fn page(&self, mac: &str, _wake: Option<&str>) -> Option<bool> {
        if !port()?.page() {
            return None;
        }
        if debug() {
            println!("[uart-module] paging {mac}");
        }
        let until = tokio::time::Instant::now() + PAGE_WAIT;
        while tokio::time::Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if held(mac).is_some() {
                break;
            }
        }
        Some(held(mac) == Some(true))
    }

    async fn disconnect(&self, mac: &str) {
        if let Err(e) = disconnect(mac) {
            eprintln!("[uart-module] {e}");
        }
    }
}
