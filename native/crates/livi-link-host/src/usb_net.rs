// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use iap2_usbmux::NcmBridge;
use livi_netstack::host::{Host, Kind, Lease4};
use nusb::MaybeFuture;

#[derive(Debug, thiserror::Error)]
pub enum AttachError {
    #[error("list devices: {0}")]
    List(nusb::Error),
    #[error("no LIVI Link on the bus")]
    NoLink,
    #[error("open the LIVI Link: {0}")]
    Open(nusb::Error),
    #[error("{0}")]
    Bridge(String),
}

pub struct UsbNet {
    pub bridge: NcmBridge,
}

impl Drop for UsbNet {
    fn drop(&mut self) {
        crate::link::bridged(None);
    }
}

pub fn attach(host: &Host) -> Result<UsbNet, AttachError> {
    let info = nusb::list_devices()
        .wait()
        .map_err(AttachError::List)?
        .find(crate::is_livi_link)
        .ok_or(AttachError::NoLink)?;
    let serial = info.serial_number().unwrap_or("").to_owned();
    let device = info.open().wait().map_err(AttachError::Open)?;
    let bridge = NcmBridge::over(&device, &serial, host, Kind::Network(Box::new(leased)))
        .map_err(|e| AttachError::Bridge(e.to_string()))?;
    crate::link::bridged(Some(bridge.address));
    println!("[link] the LIVI Link {serial} is on USB, asking for an address");
    Ok(UsbNet { bridge })
}

fn leased(lease: Option<Lease4>) {
    match lease {
        Some(lease) => {
            println!(
                "[link] {}/{} from {} on the LIVI Link",
                lease.address, lease.prefix, lease.server
            );
            crate::link::served_by(Some(lease.server));
        }
        None => crate::link::served_by(None),
    }
}
