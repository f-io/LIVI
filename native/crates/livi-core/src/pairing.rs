// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::sync::Arc;
use std::time::Duration;

use livi_core_proto::aa_events::AaHelperEvent;
use livi_core_proto::state::{DeviceView, Interaction, State};
use livi_session_io::line::Feed;

use crate::devices::Shared;
use crate::hub::Hub;
use crate::system::bluetooth::pairs;

const ANSWER_SEND: Duration = Duration::from_secs(2);

pub async fn run(shared: Shared, hub: Arc<Hub>) {
    let mut feed = shared.subscribe();
    while let Some(item) = feed.recv().await {
        let Feed::Event(event) = item else { continue };
        match serde_json::from_value::<AaHelperEvent>(event) {
            Ok(AaHelperEvent::Pairing {
                id,
                mac,
                name,
                passkey,
            }) => {
                let ours = pairs(&hub.watch().borrow().system.bluetooth, &mac);
                if !ours && !hub.config().pairing_enabled {
                    println!("[pairing] {mac} asks to pair, pairing is off, declined");
                    tokio::spawn(answer(shared.clone(), id, false));
                    continue;
                }
                hub.update(|s| {
                    let name = shown_name(&s.devices, &mac, name);
                    s.interaction = Some(Interaction::Pairing {
                        id,
                        name,
                        mac,
                        passkey,
                    });
                });
            }
            Ok(AaHelperEvent::PairingDone { id }) => hub.update(|s| close(s, id)),
            Ok(AaHelperEvent::PairingPin { mac }) => {
                hub.update(|s| s.system.bluetooth.pin = Some(mac));
            }
            Ok(AaHelperEvent::PairingCode { mac, code }) => hub.update(|s| {
                if pairs(&s.system.bluetooth, &mac) {
                    s.system.bluetooth.code = Some(code);
                }
            }),
            _ => {}
        }
    }
}

pub async fn answer(shared: Shared, id: u32, accept: bool) {
    let line = format!("pairing-answer {id} {}", if accept { "yes" } else { "no" });
    if let Err(e) = shared.request(line, ANSWER_SEND).await {
        eprintln!("[pairing] answer to {id} not sent: {e}");
    }
}

pub fn close(state: &mut State, id: u32) {
    if matches!(state.interaction, Some(Interaction::Pairing { id: open, .. }) if open == id) {
        state.interaction = None;
    }
}

fn shown_name(devices: &[DeviceView], mac: &str, told: String) -> String {
    if !told.is_empty() {
        return told;
    }
    devices
        .iter()
        .find(|d| d.id.eq_ignore_ascii_case(mac))
        .and_then(|d| d.name.clone())
        .unwrap_or_else(|| mac.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asking(id: u32) -> Option<Interaction> {
        Some(Interaction::Pairing {
            id,
            name: "Phone".into(),
            mac: "AA:BB".into(),
            passkey: Some(1),
        })
    }

    #[test]
    fn only_the_answered_request_closes() {
        let mut state = State {
            interaction: asking(2),
            ..State::default()
        };
        close(&mut state, 1);
        assert_eq!(state.interaction, asking(2));
        close(&mut state, 2);
        assert_eq!(state.interaction, None);
    }

    #[test]
    fn a_phone_without_a_name_is_shown_by_its_known_name_or_address() {
        let known = DeviceView {
            id: "aa:bb:cc:dd:ee:ff".into(),
            name: Some("iPhone".into()),
            ..DeviceView::default()
        };
        assert_eq!(
            shown_name(
                std::slice::from_ref(&known),
                "AA:BB:CC:DD:EE:FF",
                String::new()
            ),
            "iPhone"
        );
        assert_eq!(shown_name(&[known], "11:22", String::new()), "11:22");
        assert_eq!(shown_name(&[], "11:22", "Pixel".into()), "Pixel");
    }
}
