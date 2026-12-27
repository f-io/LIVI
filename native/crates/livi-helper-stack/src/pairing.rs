// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use livi_core_proto::aa_events::AaHelperEvent;
use tokio::time::Instant;

use crate::livi_sock::Broadcaster;

pub const ANSWER_WAIT: Duration = Duration::from_secs(10);
const PIN_WAIT: Duration = Duration::from_secs(50);
const DECLINE_HOLD: Duration = Duration::from_secs(30);

type Answer = Box<dyn FnOnce(bool) + Send>;

#[derive(Clone, Default)]
pub struct Pairing {
    events: Broadcaster,
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    next: u32,
    waiting: HashMap<u32, (String, Answer)>,
    declined: HashMap<String, Instant>,
    dialing: Option<String>,
    pin: Option<tokio::sync::oneshot::Sender<String>>,
}

impl Inner {
    fn holds_off(&mut self, mac: &str) -> bool {
        self.declined.retain(|_, at| at.elapsed() < DECLINE_HOLD);
        self.declined.contains_key(&mac.to_uppercase())
    }
}

impl Pairing {
    pub fn new(events: Broadcaster) -> Self {
        Self {
            events,
            inner: Arc::default(),
        }
    }

    pub fn events(&self) -> Broadcaster {
        self.events.clone()
    }

    pub fn ask(
        &self,
        mac: &str,
        name: &str,
        passkey: Option<u32>,
        then: impl FnOnce(bool) + Send + 'static,
    ) -> u32 {
        let id = {
            let mut inner = self.inner.lock().unwrap();
            inner.next = inner.next.wrapping_add(1);
            let id = inner.next;
            if inner.holds_off(mac) {
                drop(inner);
                println!("[pairing] {mac} asks again too soon, declined");
                then(false);
                return id;
            }
            inner
                .waiting
                .insert(id, (mac.to_uppercase(), Box::new(then)));
            id
        };
        println!("[pairing] {mac} asks to pair, waiting for the user");
        self.events.push_json(
            AaHelperEvent::Pairing {
                id,
                mac: mac.to_string(),
                name: name.to_string(),
                passkey,
            }
            .to_line(),
        );
        id
    }

    pub async fn asked(&self, mac: &str, name: &str, passkey: Option<u32>) -> bool {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let id = self.ask(mac, name, passkey, move |accept| {
            let _ = tx.send(accept);
        });
        match tokio::time::timeout(ANSWER_WAIT, rx).await {
            Ok(Ok(accept)) => accept,
            _ => {
                self.answer(id, false);
                false
            }
        }
    }

    pub fn answer(&self, id: u32, accept: bool) -> bool {
        let Some((_, then)) = self.inner.lock().unwrap().waiting.remove(&id) else {
            return false;
        };
        println!(
            "[pairing] {} by the user",
            if accept { "accepted" } else { "declined" }
        );
        then(accept);
        self.events
            .push_json(AaHelperEvent::PairingDone { id }.to_line());
        true
    }

    pub fn decline(&self, id: u32) -> bool {
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some((mac, _)) = inner.waiting.get(&id) {
                let mac = mac.clone();
                inner.declined.insert(mac, Instant::now());
            }
        }
        self.answer(id, false)
    }

    pub fn dial(&self, mac: Option<&str>) {
        let mut inner = self.inner.lock().unwrap();
        inner.dialing = mac.map(str::to_uppercase);
        if let Some(mac) = inner.dialing.clone() {
            inner.declined.remove(&mac);
        }
        inner.pin = None;
    }

    pub fn dials(&self, mac: &str) -> bool {
        let inner = self.inner.lock().unwrap();
        inner
            .dialing
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(mac))
    }

    pub async fn pin(&self, mac: &str) -> Option<String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.inner.lock().unwrap().pin = Some(tx);
        println!("[pairing] {mac} wants a PIN, waiting for the user");
        self.events
            .push_json(AaHelperEvent::PairingPin { mac: mac.into() }.to_line());
        tokio::time::timeout(PIN_WAIT, rx).await.ok()?.ok()
    }

    pub fn show(&self, mac: &str, code: String) {
        if self.dials(mac) {
            let mac = mac.to_string();
            self.events
                .push_json(AaHelperEvent::PairingCode { mac, code }.to_line());
        }
    }

    pub fn enter(&self, pin: &str) -> bool {
        let waiting = self.inner.lock().unwrap().pin.take();
        waiting.is_some_and(|tx| tx.send(pin.to_string()).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_answer_reaches_the_asker_once() {
        let events = Broadcaster::default();
        let mut feed = events.subscribe();
        let pairing = Pairing::new(events);
        let asking = {
            let pairing = pairing.clone();
            tokio::spawn(async move { pairing.asked("aa:bb", "Phone", Some(123456)).await })
        };
        let asked: AaHelperEvent = serde_json::from_str(&feed.recv().await.unwrap()).unwrap();
        let AaHelperEvent::Pairing { id, passkey, .. } = asked else {
            panic!("{asked:?}");
        };
        assert_eq!(passkey, Some(123456));
        assert!(pairing.answer(id, true));
        assert!(!pairing.answer(id, false));
        assert!(asking.await.unwrap());
        let done: AaHelperEvent = serde_json::from_str(&feed.recv().await.unwrap()).unwrap();
        assert_eq!(done, AaHelperEvent::PairingDone { id });
    }

    #[tokio::test]
    async fn a_pin_reaches_the_device_being_paired() {
        let events = Broadcaster::default();
        let mut feed = events.subscribe();
        let pairing = Pairing::new(events);
        pairing.dial(Some("aa:bb"));
        assert!(pairing.dials("AA:BB") && !pairing.dials("AA:CC"));
        assert!(!pairing.enter("1234"));
        let asking = {
            let pairing = pairing.clone();
            tokio::spawn(async move { pairing.pin("AA:BB").await })
        };
        let asked: AaHelperEvent = serde_json::from_str(&feed.recv().await.unwrap()).unwrap();
        assert_eq!(
            asked,
            AaHelperEvent::PairingPin {
                mac: "AA:BB".into()
            }
        );
        assert!(pairing.enter("1234"));
        assert_eq!(asking.await.unwrap().as_deref(), Some("1234"));
        pairing.dial(None);
        assert!(!pairing.dials("AA:BB"));
    }

    #[tokio::test]
    async fn a_code_shows_only_for_the_device_being_paired() {
        let events = Broadcaster::default();
        let mut feed = events.subscribe();
        let pairing = Pairing::new(events);
        pairing.show("AA:BB", "000001".into());
        pairing.dial(Some("AA:BB"));
        pairing.show("AA:BB", "004521".into());
        let shown: AaHelperEvent = serde_json::from_str(&feed.recv().await.unwrap()).unwrap();
        assert_eq!(
            shown,
            AaHelperEvent::PairingCode {
                mac: "AA:BB".into(),
                code: "004521".into()
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_declined_phone_is_not_asked_about_for_a_while() {
        let pairing = Pairing::default();
        let waits = |mac: &str| {
            pairing.ask(mac, "", None, |_| {});
            pairing.inner.lock().unwrap().waiting.len()
        };
        let id = pairing.ask("aa:bb", "", None, |_| {});
        assert!(pairing.decline(id));
        let (tx, rx) = tokio::sync::oneshot::channel();
        pairing.ask("AA:BB", "", None, move |accept| {
            let _ = tx.send(accept);
        });
        assert_eq!(rx.await, Ok(false));
        assert_eq!(waits("AA:BB"), 0);
        assert_eq!(waits("AA:CC"), 1);
        tokio::time::advance(DECLINE_HOLD).await;
        assert_eq!(waits("AA:BB"), 2);
    }

    #[tokio::test]
    async fn pairing_from_livi_ends_the_hold() {
        let pairing = Pairing::default();
        let id = pairing.ask("AA:BB", "", None, |_| {});
        assert!(pairing.decline(id));
        pairing.dial(Some("aa:bb"));
        pairing.ask("AA:BB", "", None, |_| {});
        assert_eq!(pairing.inner.lock().unwrap().waiting.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn no_answer_declines() {
        let pairing = Pairing::default();
        assert!(!pairing.asked("aa:bb", "", None).await);
        assert!(pairing.inner.lock().unwrap().waiting.is_empty());
    }
}
