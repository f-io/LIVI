// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;
#[cfg(feature = "bluez")]
use zbus::Connection;

#[cfg(feature = "bluez")]
use crate::bluez_device;
#[cfg(feature = "bluez")]
use crate::shared_sock::remove_device;
use crate::state::HelperState;

pub const PING_TIMEOUT: Duration = Duration::from_secs(1);
const FAST_INTERVAL: Duration = Duration::from_secs(1);
const FAST_ATTEMPTS: u32 = 15;
const SLOW_INTERVAL: Duration = Duration::from_secs(30);
const STALE: Duration = Duration::from_secs(10);
#[cfg(feature = "bluez")]
const KEY_MISSING: &str = "br-connection-key-missing";

pub enum Link {
    Up,
    Down,
    Unknown,
}

pub trait Paging {
    fn ready(&self) -> bool;

    fn page(&self, mac: &str, wake: Option<&str>) -> impl Future<Output = Option<bool>> + Send;

    fn alive(&self) -> bool {
        true
    }

    fn wanted(&self, _wake: Option<&str>) -> bool {
        true
    }

    fn served(&self, _mac: &str, _wake: Option<&str>) -> bool {
        false
    }

    fn link(&self, _mac: &str) -> impl Future<Output = Link> + Send {
        async { Link::Down }
    }

    fn pairing(&self, _mac: &str) -> impl Future<Output = bool> + Send {
        async { false }
    }

    fn poke(&self, _mac: &str, _wake: Option<&str>) -> impl Future<Output = ()> + Send {
        async {}
    }

    fn disconnect(&self, _mac: &str) -> impl Future<Output = ()> + Send {
        async {}
    }
}

pub async fn run(radio: impl Paging, state: Arc<HelperState>) {
    let mut turn: usize = 0;
    let mut attempts: HashMap<String, u32> = HashMap::new();
    let mut next_try: HashMap<String, Instant> = HashMap::new();
    let mut stale_since: HashMap<String, Instant> = HashMap::new();

    while radio.alive() {
        tokio::time::sleep(FAST_INTERVAL).await;
        let targets: Vec<_> = state
            .reconnect_targets()
            .into_iter()
            .filter(|(_, wake)| radio.wanted(wake.as_deref()))
            .collect();
        let listed = |mac: &String| targets.iter().any(|(m, _)| m == mac);
        attempts.retain(|mac, _| listed(mac));
        next_try.retain(|mac, _| listed(mac));
        stale_since.retain(|mac, _| listed(mac));
        if targets.is_empty() {
            continue;
        }
        let (mac, wake) = &targets[turn % targets.len()];
        turn = turn.wrapping_add(1);
        let wake = wake.as_deref();

        if state.link_active(mac) || radio.served(mac, wake) {
            attempts.remove(mac);
            next_try.remove(mac);
            stale_since.remove(mac);
            continue;
        }
        match radio.link(mac).await {
            Link::Unknown => continue,
            Link::Up => {
                attempts.remove(mac);
                next_try.remove(mac);
                if radio.pairing(mac).await {
                    stale_since.remove(mac);
                    continue;
                }
                let since = *stale_since.entry(mac.clone()).or_insert_with(Instant::now);
                if since.elapsed() >= STALE {
                    stale_since.remove(mac);
                    println!("[bt] {mac} connected but no session, disconnecting");
                    radio.disconnect(mac).await;
                } else {
                    radio.poke(mac, wake).await;
                }
                continue;
            }
            Link::Down => {
                stale_since.remove(mac);
            }
        }

        if next_try.get(mac).is_some_and(|t| Instant::now() < *t) || !radio.ready() {
            continue;
        }
        match radio.page(mac, wake).await {
            None => continue,
            Some(true) => {
                attempts.remove(mac);
                next_try.remove(mac);
                continue;
            }
            Some(false) => {}
        }
        let n = attempts.entry(mac.clone()).or_insert(0);
        *n += 1;
        if *n >= FAST_ATTEMPTS {
            next_try.insert(mac.clone(), Instant::now() + SLOW_INTERVAL);
        }
    }
}

#[cfg(feature = "bluez")]
pub struct Bluez {
    pub conn: Connection,
    pub adapter: String,
    pub ap_iface: Box<dyn Fn() -> String + Send + Sync>,
}

#[cfg(feature = "bluez")]
impl Bluez {
    async fn path(&self, mac: &str) -> String {
        bluez_device::path(&self.conn, &self.adapter, mac).await
    }
}

#[cfg(feature = "bluez")]
impl Paging for Bluez {
    fn ready(&self) -> bool {
        crate::net::wlan_link_local(&(self.ap_iface)()).is_some()
    }

    async fn link(&self, mac: &str) -> Link {
        match bluez_device::flag(&self.conn, &self.path(mac).await, "Connected").await {
            Some(true) => Link::Up,
            Some(false) => Link::Down,
            None => Link::Unknown,
        }
    }

    async fn pairing(&self, mac: &str) -> bool {
        let path = self.path(mac).await;
        bluez_device::flag(&self.conn, &path, "Paired").await == Some(false)
    }

    async fn poke(&self, mac: &str, wake: Option<&str>) {
        if wake.is_some() {
            let path = self.path(mac).await;
            let _ = tokio::time::timeout(PING_TIMEOUT, page(&self.conn, &path, wake)).await;
        }
    }

    async fn page(&self, mac: &str, wake: Option<&str>) -> Option<bool> {
        println!("[bt] paging {mac}");
        let path = self.path(mac).await;
        match tokio::time::timeout(PING_TIMEOUT, page(&self.conn, &path, wake)).await {
            Ok(Ok(())) => {
                println!("[bt] {mac} connected");
                Some(true)
            }
            Ok(Err(e)) => {
                println!("[bt] {mac} page failed: {e}");
                if e.to_string().contains(KEY_MISSING) {
                    println!("[bt] {mac} no longer knows its pairing, dropping the key");
                    if let Err(e) = remove_device(&self.conn, &self.adapter, mac).await {
                        eprintln!("[bt] {mac}: {e}");
                    }
                }
                Some(false)
            }
            Err(_) => Some(false),
        }
    }

    async fn disconnect(&self, mac: &str) {
        let _ = disconnect(&self.conn, &self.path(mac).await).await;
    }
}

#[cfg(feature = "bluez")]
pub(crate) async fn page(
    conn: &Connection,
    path: &str,
    uuid: Option<&str>,
) -> Result<(), zbus::Error> {
    match uuid {
        Some(uuid) => {
            conn.call_method(
                Some("org.bluez"),
                path,
                Some("org.bluez.Device1"),
                "ConnectProfile",
                &(uuid,),
            )
            .await?;
        }
        None => {
            conn.call_method(
                Some("org.bluez"),
                path,
                Some("org.bluez.Device1"),
                "Connect",
                &(),
            )
            .await?;
        }
    }
    Ok(())
}

#[cfg(feature = "bluez")]
async fn disconnect(conn: &Connection, path: &str) -> Result<(), zbus::Error> {
    conn.call_method(
        Some("org.bluez"),
        path,
        Some("org.bluez.Device1"),
        "Disconnect",
        &(),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use super::*;

    #[derive(Clone, Default)]
    struct Radio {
        pairing: Arc<AtomicBool>,
        cuts: Arc<AtomicU32>,
    }

    impl Paging for Radio {
        fn ready(&self) -> bool {
            true
        }

        async fn page(&self, _: &str, _: Option<&str>) -> Option<bool> {
            None
        }

        async fn link(&self, _: &str) -> Link {
            Link::Up
        }

        async fn pairing(&self, _: &str) -> bool {
            self.pairing.load(Ordering::SeqCst)
        }

        async fn disconnect(&self, _: &str) {
            self.cuts.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_without_a_session_is_cut_but_never_while_it_pairs() {
        let state = Arc::new(HelperState::default());
        state.set_reconnect_targets(vec![("aa:bb:cc:dd:ee:ff".into(), None)]);
        let radio = Radio::default();
        radio.pairing.store(true, Ordering::SeqCst);
        let running = tokio::spawn(run(radio.clone(), state));
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(radio.cuts.load(Ordering::SeqCst), 0);
        radio.pairing.store(false, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(9)).await;
        assert_eq!(radio.cuts.load(Ordering::SeqCst), 0);
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(radio.cuts.load(Ordering::SeqCst), 1);
        running.abort();
    }
}
