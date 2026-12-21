// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::time::Duration;

use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Bulk, Direction, In, Out};
use nusb::{DeviceInfo, Endpoint, Interface, MaybeFuture};

const BULK_TIMEOUT: Duration = Duration::from_secs(10);
const PACKET: usize = 512;
const CHUNK: usize = 64 * 1024;

pub struct BulkDevice {
    pub dev: nusb::Device,
    _iface: Interface,
    ep_in: Endpoint<Bulk, In>,
    ep_out: Endpoint<Bulk, Out>,
}

fn find(vid: u16, pid: u16) -> Result<Option<DeviceInfo>, String> {
    Ok(nusb::list_devices()
        .wait()
        .map_err(|e| format!("list usb: {e}"))?
        .find(|d| d.vendor_id() == vid && d.product_id() == pid))
}

pub fn present(vid: u16, pid: u16) -> bool {
    matches!(find(vid, pid), Ok(Some(_)))
}

impl BulkDevice {
    pub fn open(vid: u16, pid: u16) -> Result<Self, String> {
        let dev = find(vid, pid)?
            .ok_or_else(|| format!("no device {vid:04x}:{pid:04x} on the bus"))?
            .open()
            .wait()
            .map_err(|e| format!("open {vid:04x}:{pid:04x}: {e}"))?;
        let (in_addr, out_addr) = bulk_pair(&dev)?;
        let iface = dev
            .detach_and_claim_interface(0)
            .wait()
            .or_else(|_| dev.claim_interface(0).wait())
            .map_err(|e| format!("claim interface: {e}"))?;
        let ep_in = iface
            .endpoint::<Bulk, In>(in_addr)
            .map_err(|e| format!("bulk in: {e}"))?;
        let ep_out = iface
            .endpoint::<Bulk, Out>(out_addr)
            .map_err(|e| format!("bulk out: {e}"))?;
        Ok(Self {
            dev,
            _iface: iface,
            ep_in,
            ep_out,
        })
    }

    pub fn write(&mut self, data: &[u8]) -> Result<(), String> {
        for chunk in data.chunks(CHUNK) {
            self.ep_out.submit(Buffer::from(chunk.to_vec()));
            let done = self
                .ep_out
                .wait_next_complete(BULK_TIMEOUT)
                .ok_or("bulk write timed out")?;
            done.into_result().map_err(|e| format!("bulk write: {e}"))?;
        }
        Ok(())
    }

    pub fn read(&mut self, len: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let want = (len - out.len()).min(CHUNK);
            let buf = self.ep_in.allocate(want.div_ceil(PACKET) * PACKET);
            self.ep_in.submit(buf);
            let done = self
                .ep_in
                .wait_next_complete(BULK_TIMEOUT)
                .ok_or("bulk read timed out")?;
            let buf = done.into_result().map_err(|e| format!("bulk read: {e}"))?;
            if buf.is_empty() {
                break;
            }
            let take = buf.len().min(len - out.len());
            out.extend_from_slice(&buf[..take]);
        }
        Ok(out)
    }
}

pub fn ignoring_disconnect(r: Result<(), String>) -> Result<(), String> {
    match r {
        Err(e) if !e.to_lowercase().contains("disconnected") => Err(e),
        _ => Ok(()),
    }
}

fn bulk_pair(dev: &nusb::Device) -> Result<(u8, u8), String> {
    let cfg = dev
        .active_configuration()
        .map_err(|e| format!("active configuration: {e}"))?;
    for intf in cfg.interfaces() {
        let Some(alt) = intf.alt_settings().next() else {
            continue;
        };
        let (mut i, mut o) = (None, None);
        for ep in alt.endpoints() {
            if ep.transfer_type() != TransferType::Bulk {
                continue;
            }
            match ep.direction() {
                Direction::In => i = Some(ep.address()),
                Direction::Out => o = Some(ep.address()),
            }
        }
        if let (Some(i), Some(o)) = (i, o) {
            return Ok((i, o));
        }
    }
    Err("the boot ROM has no bulk in/out endpoint pair".into())
}
