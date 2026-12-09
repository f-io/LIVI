// SPDX-FileCopyrightText: 2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub mod proto {
    #![allow(clippy::all)]
    tonic::include_proto!("kuksa.val.v2");
}

mod client;
mod provider;
mod signals;

pub use client::{Fault, Setup, Wish, session};
pub use signals::Signals;
