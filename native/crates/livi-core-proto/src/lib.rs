// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub mod aa_events;
#[cfg(test)]
mod api_doc;
pub mod apply;
pub mod config;
pub mod features;
pub mod frame;
pub mod gnss;
pub mod helper;
pub mod helper_events;
pub mod helper_requests;
pub mod icon;
pub mod ids;
pub mod input;
pub mod message;
pub mod module;
pub mod patch;
pub mod picture;
pub mod runtime;
pub mod signals;
pub mod state;
pub mod theme;
pub mod units;
pub mod vss;

pub const PROTOCOL: u32 = 12;

pub const LIFELINE_ENV: &str = "LIVI_LIFELINE";
