// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::{Arc, Mutex};

pub use livi_netstack::Stream;
use livi_session_io::sock::bind_session_socket;
use tokio::sync::Notify;

use crate::session::{self, Peer};

type Running = HashMap<String, Arc<Notify>>;

#[derive(Clone, Default)]
pub struct Control(Arc<Mutex<Running>>);

impl Control {
    pub fn restart(&self, serial: &str) -> usize {
        let running = self.0.lock().unwrap();
        let mut n = 0;
        for (s, cancel) in &*running {
            if serial.is_empty() || s == serial {
                cancel.notify_one();
                n += 1;
            }
        }
        n
    }
}

pub async fn session(
    stream: Stream,
    serial: &str,
    control: &Control,
    sessions: &Path,
    on_session: impl Fn(&str, &str, &str),
) -> bool {
    let Some((node, path)) = bind_session_socket(sessions, "aa-session") else {
        return false;
    };
    let label = format!("link:{serial}");
    println!("[aa-link] {label}: accessory up, session socket {path}");
    on_session(&path, &label, serial);
    let cancel = Arc::new(Notify::new());
    control
        .0
        .lock()
        .unwrap()
        .insert(serial.to_owned(), cancel.clone());
    let peer = Peer {
        label,
        ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
    };
    let end = session::run(stream, peer, node, path, cancel).await;
    control.0.lock().unwrap().remove(serial);
    end.closed_by_node
}
