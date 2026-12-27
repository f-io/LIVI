// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;

pub use livi_aoap::Control;
use livi_aoap::End;
use livi_session_io::sock::bind_session_socket;

use crate::session::{self, Peer};

pub async fn run(
    control: Control,
    sessions: PathBuf,
    on_session: impl Fn(&str, &str, &str) + Send + Sync + 'static,
    subscribed: impl Future<Output = ()> + Send + 'static,
) {
    let shared = Arc::new((sessions, on_session));
    livi_aoap::run(
        control,
        move |io, phone, cancel| {
            let shared = shared.clone();
            async move {
                let (sessions, on_session) = &*shared;
                let (node, path) = bind_session_socket(sessions, "aa-session")?;
                println!("[aa-usb] {}: session socket {path}", phone.label);
                on_session(&path, &phone.label, &phone.serial);
                let peer = Peer {
                    label: phone.label,
                    ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                };
                let end = session::run(io, peer, node, path, cancel).await;
                Some(End {
                    parked: end.closed_by_node,
                    running: end.running,
                })
            }
        },
        subscribed,
    )
    .await;
}
