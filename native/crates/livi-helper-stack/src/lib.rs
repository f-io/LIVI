// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

pub mod aa_sock;
pub mod bluetoothd;
pub mod bonjour;
pub mod bringup;
pub mod clock;
#[cfg(target_vendor = "apple")]
pub mod dnssd;
pub mod driver;
mod error;
pub mod events;
pub mod file_transfer;
pub mod framing;
#[cfg(target_os = "linux")]
pub mod gateway;
pub mod hfp;
pub mod ident;
pub mod livi_sock;
pub mod net;
pub mod pairing;
#[cfg(target_os = "linux")]
pub mod pan;
pub mod privileged;
pub mod reconnect;
pub mod sco;
pub mod shared_sock;
pub mod state;
pub mod vehicle;
pub mod wifi_ap;
#[cfg(all(target_os = "linux", feature = "nm"))]
pub mod wifi_client;

#[cfg(all(target_os = "linux", feature = "bluez"))]
pub mod avrcp_keys;
#[cfg(feature = "bluez")]
mod bluez_device;
#[cfg(all(target_os = "linux", feature = "bluez"))]
pub mod bt;
#[cfg(all(target_os = "linux", feature = "bluez"))]
pub mod lost_bond;
pub mod mfi_async;

use std::future::Future;

pub use error::{AuthError, BtError};

pub trait ControlChannel {
    fn send(&mut self, frame: Vec<u8>) -> impl Future<Output = Result<(), ChannelError>> + Send;
    fn recv(&mut self) -> impl Future<Output = Option<Vec<u8>>> + Send;
}

pub trait AsyncAuth {
    fn read_certificate(&mut self) -> impl Future<Output = Result<Vec<u8>, AuthError>> + Send;
    fn sign(
        &mut self,
        challenge: Vec<u8>,
    ) -> impl Future<Output = Result<Vec<u8>, AuthError>> + Send;
    fn protocol_major(&mut self) -> impl Future<Output = Result<u8, AuthError>> + Send;
}

#[derive(Debug)]
pub enum ChannelError {
    Closed,
}

impl core::fmt::Display for ChannelError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "control channel closed")
    }
}

impl std::error::Error for ChannelError {}
