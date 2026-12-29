// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#[cfg(target_os = "linux")]
pub mod backlight;
pub mod bluetooth;
pub mod child;
pub mod gvfs_guard;
pub mod host;
pub mod host_setup;
pub mod hwaddr;
#[cfg(any(target_os = "linux", feature = "uart-module"))]
pub mod keys;
pub mod kiosk_unit;
pub mod power;
pub mod privileged;
pub mod serial;
pub mod udev_rule;
pub mod wifi_ap;
pub mod wifi_client;
pub mod wifi_options;
