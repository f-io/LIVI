// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#[cfg(target_os = "linux")]
mod flash;
#[cfg(target_os = "linux")]
mod http;
#[cfg(target_os = "linux")]
mod led;
#[cfg(target_os = "linux")]
mod server;
#[cfg(target_os = "linux")]
mod status;
#[cfg(target_os = "linux")]
mod update;

#[cfg(target_os = "linux")]
use server::{BUILD, VERSION, caps, route};
#[cfg(target_os = "linux")]
pub use server::{Flash, HandOver, MtdSlot, Stage, WebCaps, run};

const INDEX_HTML: &str = include_str!("../web/index.html");

pub fn page_for(product: &str, host: &str) -> String {
    INDEX_HTML
        .replace("LIVI Link", product)
        .replace("livi-link.local", host)
}
