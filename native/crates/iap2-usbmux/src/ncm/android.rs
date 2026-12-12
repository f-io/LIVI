// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use livi_netstack::host::{Host, Kind};

use super::NcmBridge;
use crate::Error;
use crate::android::open;

impl NcmBridge {
    pub fn start(serial: &str, host: &Host) -> Result<Self, Error> {
        let device = open(serial)?;
        Self::over(&device, serial, host, Kind::Phone)
    }
}
