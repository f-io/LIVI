// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

mod error;
pub use error::Error;

#[cfg(not(target_os = "ios"))]
mod carkit;
#[cfg(not(target_os = "ios"))]
mod lockdown;
#[cfg(not(target_os = "ios"))]
mod pair_record;
#[cfg(not(target_os = "ios"))]
pub use carkit::open_carkit;
#[cfg(not(target_os = "ios"))]
pub use lockdown::Socket;

#[cfg(all(unix, not(target_os = "ios")))]
pub mod usbmuxd;

#[cfg(target_os = "macos")]
pub mod mac_network;

#[cfg(target_os = "ios")]
pub mod remote;
