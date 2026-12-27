// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::{drop_name_bound_profiles, kernel_ncm, ncm_iface};

use std::net::Ipv6Addr;
use std::num::NonZeroU8;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use livi_netstack::host::{Host, Kind, LinkPort, Mac};
use nusb::descriptors::TransferType;
use nusb::descriptors::language_id::US_ENGLISH;
use nusb::transfer::{
    Buffer, Bulk, ControlIn, ControlOut, ControlType, In, Interrupt, Out, Recipient, TransferError,
};
use nusb::{Device, Endpoint, Interface, MaybeFuture};

use crate::Error;
use crate::ntb::{NtbOut, build_ntbs, parse_ntb};

const NCM_CONTROL_CLASS: u8 = 0x02;
const NCM_CONTROL_SUBCLASS: u8 = 0x0d;
const NCM_DATA_CLASS: u8 = 0x0a;
const CS_INTERFACE: u8 = 0x24;
const ETHERNET_FUNCTIONAL: u8 = 0x0f;
const USB_READ_BUF: usize = 32768;
const READS_IN_FLIGHT: usize = 4;
const POLL: Duration = Duration::from_millis(500);
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);

const GET_NTB_PARAMETERS: u8 = 0x80;
const NTB_PARAMETERS_LEN: u16 = 28;
const SET_NTB_FORMAT: u8 = 0x84;
const SET_NTB_INPUT_SIZE: u8 = 0x86;
const SET_CRC_MODE: u8 = 0x8a;
const SET_ETHERNET_PACKET_FILTER: u8 = 0x43;
const PACKET_FILTER: u16 = 0x000e;
const NTB_INPUT_SIZE: u32 = 16384;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(1);

pub struct NcmBridge {
    pub address: Ipv6Addr,
    pub scope: u32,
    run: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    _port: Arc<LinkPort>,
    _control: Interface,
}

impl NcmBridge {
    pub fn over(device: &Device, serial: &str, host: &Host, kind: Kind) -> Result<Self, Error> {
        let func = find_ncm_function(device).ok_or(Error::NoNcmFunction)?;
        let usb = open_usb(device, &func)?;
        let mac = host_mac(device, &func).unwrap_or_else(|| made_up_mac(serial));
        let port = Arc::new(host.add_link(mac, kind));
        println!(
            "[ncm] up: if{}/{} ep=0x{:02x}/0x{:02x} mac={} ip={}%{}",
            func.control,
            func.data,
            func.ep_in,
            func.ep_out,
            format_mac(&mac),
            port.address(),
            port.scope()
        );
        Ok(Self::up(usb, port))
    }

    fn up(usb: Usb, port: Arc<LinkPort>) -> Self {
        let run = Arc::new(AtomicBool::new(true));
        let out = Sender {
            ep: usb.ep_out,
            seq: 0,
            ntb_out: usb.ntb_out,
        };
        let mut threads = vec![
            spawn_from_phone(usb.ep_in, port.clone(), run.clone()),
            spawn_to_phone(port.clone(), out, run.clone()),
        ];
        if let Some(ep) = usb.ep_notify {
            threads.push(spawn_notifications(ep, run.clone()));
        }
        Self {
            address: port.address(),
            scope: port.scope(),
            run,
            threads,
            _port: port,
            _control: usb.control,
        }
    }
}

impl Drop for NcmBridge {
    fn drop(&mut self) {
        self.run.store(false, Ordering::SeqCst);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn made_up_mac(serial: &str) -> Mac {
    let mut mac = [0x02, 0, 0, 0, 0, 0];
    for (i, b) in serial.bytes().enumerate() {
        mac[1 + i % 5] ^= b;
    }
    mac
}

struct NcmFunction {
    control: u8,
    data: u8,
    ep_in: u8,
    ep_out: u8,
    ep_notify: Option<u8>,
    mac_string: Option<NonZeroU8>,
}

fn find_ncm_function(device: &Device) -> Option<NcmFunction> {
    let config = device.active_configuration().ok()?;
    let mut control = None;
    let mut ep_notify = None;
    let mut mac_string = None;
    for desc in config.interface_alt_settings() {
        if desc.class() == NCM_CONTROL_CLASS && desc.subclass() == NCM_CONTROL_SUBCLASS {
            control = Some(desc.interface_number());
            ep_notify = desc
                .endpoints()
                .find(|ep| {
                    ep.transfer_type() == TransferType::Interrupt && ep.address() & 0x80 != 0
                })
                .map(|ep| ep.address());
            mac_string = desc
                .descriptors()
                .find(|d| {
                    d.descriptor_type() == CS_INTERFACE && d.get(2) == Some(&ETHERNET_FUNCTIONAL)
                })
                .and_then(|d| d.get(3).copied())
                .and_then(NonZeroU8::new);
        }
        if let Some(control) = control.filter(|_| desc.class() == NCM_DATA_CLASS) {
            let (mut ep_in, mut ep_out) = (0u8, 0u8);
            for ep in desc.endpoints() {
                if ep.transfer_type() != TransferType::Bulk {
                    continue;
                }
                if ep.address() & 0x80 != 0 {
                    ep_in = ep.address();
                } else {
                    ep_out = ep.address();
                }
            }
            if ep_in != 0 && ep_out != 0 {
                return Some(NcmFunction {
                    control,
                    data: desc.interface_number(),
                    ep_in,
                    ep_out,
                    ep_notify,
                    mac_string,
                });
            }
        }
    }
    None
}

fn host_mac(device: &Device, func: &NcmFunction) -> Option<Mac> {
    let text = device
        .get_string_descriptor(func.mac_string?, US_ENGLISH, CONTROL_TIMEOUT)
        .wait()
        .ok()?;
    parse_mac(text.trim_end_matches('\0'))
}

fn parse_mac(text: &str) -> Option<Mac> {
    livi_base::hex::decode(text)?.try_into().ok()
}

fn format_mac(mac: &Mac) -> String {
    mac.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

struct Usb {
    control: Interface,
    ntb_out: NtbOut,
    ep_in: Endpoint<Bulk, In>,
    ep_out: Endpoint<Bulk, Out>,
    ep_notify: Option<Endpoint<Interrupt, In>>,
}

fn claim(device: &Device, number: u8) -> Result<Interface, Error> {
    device
        .detach_and_claim_interface(number)
        .wait()
        .or_else(|_| device.claim_interface(number).wait())
        .map_err(Error::usb(format!("claim NCM interface {number}")))
}

fn open_usb(device: &Device, func: &NcmFunction) -> Result<Usb, Error> {
    let control = claim(device, func.control)?;
    let data = claim(device, func.data)?;
    let ntb_out = ncm_setup(&control, func.control);
    data.set_alt_setting(1)
        .wait()
        .map_err(Error::usb("NCM alt setting"))?;
    if let Err(e) = class_out(
        &control,
        func.control,
        SET_ETHERNET_PACKET_FILTER,
        PACKET_FILTER,
        &[],
    ) {
        eprintln!("[ncm] packet filter: {e}");
    }
    let ep_in = data
        .endpoint::<Bulk, In>(func.ep_in)
        .map_err(Error::usb("NCM in endpoint"))?;
    let ep_out = data
        .endpoint::<Bulk, Out>(func.ep_out)
        .map_err(Error::usb("NCM out endpoint"))?;
    let ep_notify = func
        .ep_notify
        .and_then(|a| control.endpoint::<Interrupt, In>(a).ok());
    Ok(Usb {
        control,
        ntb_out,
        ep_in,
        ep_out,
        ep_notify,
    })
}

fn class_out(
    control: &Interface,
    iface: u8,
    request: u8,
    value: u16,
    data: &[u8],
) -> Result<(), String> {
    control
        .control_out(
            ControlOut {
                control_type: ControlType::Class,
                recipient: Recipient::Interface,
                request,
                value,
                index: iface as u16,
                data,
            },
            CONTROL_TIMEOUT,
        )
        .wait()
        .map_err(|e| format!("request 0x{request:02x}: {e}"))
}

fn ncm_setup(control: &Interface, iface: u8) -> NtbOut {
    let params = control
        .control_in(
            ControlIn {
                control_type: ControlType::Class,
                recipient: Recipient::Interface,
                request: GET_NTB_PARAMETERS,
                value: 0,
                index: iface as u16,
                length: NTB_PARAMETERS_LEN,
            },
            CONTROL_TIMEOUT,
        )
        .wait();
    let ntb_out = match params {
        Ok(p) => NtbOut::from_parameters(&p).unwrap_or_default(),
        Err(e) => {
            eprintln!("[ncm] NTB parameters: {e}");
            NtbOut::default()
        }
    };
    let steps: [(u8, &[u8]); 3] = [
        (SET_CRC_MODE, &[]),
        (SET_NTB_FORMAT, &[]),
        (SET_NTB_INPUT_SIZE, &NTB_INPUT_SIZE.to_le_bytes()),
    ];
    for (request, data) in steps {
        if let Err(e) = class_out(control, iface, request, 0, data) {
            eprintln!("[ncm] {e}");
        }
    }
    println!(
        "[ncm] out blocks up to {} bytes, {} datagrams, offset {} mod {}",
        ntb_out.max_size, ntb_out.max_datagrams, ntb_out.remainder, ntb_out.divisor
    );
    ntb_out
}

struct Sender {
    ep: Endpoint<Bulk, Out>,
    seq: u16,
    ntb_out: NtbOut,
}

impl Sender {
    fn send(&mut self, frames: &[Vec<u8>]) -> Result<(), TransferError> {
        let blocks = build_ntbs(frames, &self.ntb_out, self.seq);
        self.seq = self.seq.wrapping_add(blocks.len() as u16);
        for ntb in blocks {
            let mut out = Buffer::new(ntb.len());
            out.extend_from_slice(&ntb);
            self.ep.transfer_blocking(out, WRITE_TIMEOUT).status?;
        }
        Ok(())
    }
}

fn spawn_notifications(mut ep: Endpoint<Interrupt, In>, run: Arc<AtomicBool>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while run.load(Ordering::SeqCst) {
            let len = ep.max_packet_size().max(1);
            match ep.transfer_blocking(Buffer::new(len), POLL).status {
                Ok(()) | Err(TransferError::Cancelled) => {}
                Err(_) => return,
            }
        }
    })
}

fn spawn_from_phone(
    mut ep_in: Endpoint<Bulk, In>,
    port: Arc<LinkPort>,
    run: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while ep_in.pending() < READS_IN_FLIGHT {
            let buf = ep_in.allocate(USB_READ_BUF);
            ep_in.submit(buf);
        }
        while run.load(Ordering::SeqCst) {
            let Some(mut completion) = ep_in.wait_next_complete(POLL) else {
                continue;
            };
            if let Err(e) = completion.status {
                if run.load(Ordering::SeqCst) {
                    eprintln!("[ncm] usb read ended: {e}");
                }
                break;
            }
            port.deliver_all(parse_ntb(&completion.buffer));
            completion.buffer.clear();
            ep_in.submit(completion.buffer);
        }
        ep_in.cancel_all();
    })
}

fn spawn_to_phone(port: Arc<LinkPort>, mut out: Sender, run: Arc<AtomicBool>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while run.load(Ordering::SeqCst) {
            let frames = Vec::from(port.next_all(POLL));
            if frames.is_empty() {
                continue;
            }
            match out.send(&frames) {
                Ok(()) | Err(TransferError::Cancelled) => {}
                Err(e) => {
                    if run.load(Ordering::SeqCst) {
                        eprintln!("[ncm] usb write ended: {e}");
                    }
                    return;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mac_string_reads_as_six_bytes() {
        assert_eq!(
            parse_mac("0E6AC4630DD2"),
            Some([0x0e, 0x6a, 0xc4, 0x63, 0x0d, 0xd2])
        );
        assert_eq!(parse_mac("0E6AC4630DD"), None);
        assert_eq!(parse_mac("0E6AC4630DZ2"), None);
        assert_eq!(
            format_mac(&[0x0e, 0x6a, 0xc4, 0x63, 0x0d, 0xd2]),
            "0e:6a:c4:63:0d:d2"
        );
    }
}
