// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use livi_core_proto::aa_events::AaHelperEvent;

use crate::livi_sock::Broadcaster;

pub const ANSWER_WAIT: Duration = Duration::from_secs(10);

type Answer = Box<dyn FnOnce(bool) + Send>;

#[derive(Clone, Default)]
pub struct Pairing {
    events: Broadcaster,
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    next: u32,
    waiting: HashMap<u32, Answer>,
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
            inner.waiting.insert(id, Box::new(then));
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
        let Some(then) = self.inner.lock().unwrap().waiting.remove(&id) else {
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

    #[tokio::test(start_paused = true)]
    async fn no_answer_declines() {
        let pairing = Pairing::default();
        assert!(!pairing.asked("aa:bb", "", None).await);
        assert!(pairing.inner.lock().unwrap().waiting.is_empty());
    }
}
