// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::Path;
use std::time::{Duration, Instant};

use nusb::descriptors::TransferType;
use nusb::transfer::{
    Buffer, Bulk, ControlIn, ControlOut, ControlType, Direction, In, Out, Recipient,
};
use nusb::{DeviceInfo, Endpoint, Interface, MaybeFuture};

use livi_link_provision::dongle::arm::imx6ul::shell::{DEFAULT_HOST, Shell};
use livi_link_provision::dongle::lfwb;
use livi_link_provision::dongle::mips::x1600;

pub const BOOTROM_VID: u16 = 0xa108;
pub const BOOTROM_PID: u16 = 0xeaef;
const GADGET_VID: u16 = 0x05ac;
const GADGET_PID: u16 = 0x12a8;

const VR_GET_CPU_INFO: u8 = 0x00;
const VR_SET_DATA_ADDRESS: u8 = 0x01;
const VR_SET_DATA_LENGTH: u8 = 0x02;
const VR_FLUSH_CACHES: u8 = 0x03;
const VR_PROGRAM_START1: u8 = 0x04;

const REQ_USBOOT: u8 = 0x88;

const TPL_ADDR: u32 = 0x8000_1800;
const STUB_ADDR: u32 = 0x8000_1400;
const KERNEL_ADDR: u32 = 0xa080_0000;
const PROPER_LOAD: u32 = 0xa380_0000;
const PROPER_ENTRY: u32 = 0x8380_0000;

const SPL_STATUS_ADDR: u32 = 0x8000_1000;
const NOR_MAGIC: [u8; 4] = [0x06, 0x05, 0x04, 0x03];
const UBOOT_SPL: usize = 0x800;
const UBOOT_SPL_SIZE: usize = 0xfffc;
const UBOOT_PROPER: usize = 0x1_0000;
const SPL_STATUS_WORDS: usize = 15;
const SPL_MAGIC: u32 = 0x4c49_5649;
const SPL_DONE: u32 = 5;
const PROPER_LOG_ADDR: u32 = 0xa001_0000;
const PROPER_LOG_SIZE: usize = 0x4000;
const PROPER_LOG_MAGIC: u32 = 0x4c4f_4721;

const TPL_MAX: usize = 20 * 1024;
const PROPER_MAX: usize = 0x40_0000;
const FIT_MAX: usize = 0x240_0000;
const FIT_MAGIC: [u8; 4] = [0xd0, 0x0d, 0xfe, 0xed];
const UIMAGE_MAGIC: [u8; 4] = [0x27, 0x05, 0x19, 0x56];

const CTRL_TIMEOUT: Duration = Duration::from_secs(5);
const BULK_TIMEOUT: Duration = Duration::from_secs(10);
const PACKET: usize = 512;
const CHUNK: usize = 64 * 1024;

const ICACHE_STUB: [u32; 11] = [
    0x3c08_8000,
    0x3509_1800,
    0x352a_5000,
    0xbd20_0000,
    0x2529_0020,
    0x152a_fffd,
    0x0000_0000,
    0x0000_000f,
    0x3519_1800,
    0x0320_0008,
    0x0000_0000,
];

fn stub_bytes() -> Vec<u8> {
    ICACHE_STUB.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn halves(value: u32) -> (u16, u16) {
    (((value >> 16) & 0xffff) as u16, (value & 0xffff) as u16)
}

pub fn read_tpl(path: &Path) -> Result<Vec<u8>, String> {
    let data = std::fs::read(path).map_err(|e| format!("read {path:?}: {e}"))?;
    if data.is_empty() || data.len() > TPL_MAX {
        return Err(format!("{path:?}: TPL is empty or over {TPL_MAX} bytes"));
    }
    Ok(data)
}

pub fn read_fit(path: &Path) -> Result<Vec<u8>, String> {
    let data = std::fs::read(path).map_err(|e| format!("read {path:?}: {e}"))?;
    if data.len() < 40 || data.len() > FIT_MAX {
        return Err(format!("{path:?}: not a plausible FIT size"));
    }
    if data[..4] != FIT_MAGIC {
        return Err(format!("{path:?}: missing FIT magic d00dfeed"));
    }
    let size = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
    if !(40..=data.len()).contains(&size) {
        return Err(format!("{path:?}: truncated FIT header"));
    }
    Ok(data)
}

pub fn read_proper(path: &Path) -> Result<Vec<u8>, String> {
    let data = std::fs::read(path).map_err(|e| format!("read {path:?}: {e}"))?;
    if !(64..=PROPER_MAX).contains(&data.len()) {
        return Err(format!("{path:?}: U-Boot proper has an implausible size"));
    }
    if data[..4] == FIT_MAGIC || data[..4] == UIMAGE_MAGIC {
        return Err(format!(
            "{path:?}: expected raw U-Boot proper, not a FIT/uImage"
        ));
    }
    Ok(data)
}

pub fn enter_usb_boot() -> Result<(), String> {
    let info = nusb::list_devices()
        .wait()
        .map_err(|e| format!("list usb: {e}"))?
        .find(|d| d.vendor_id() == GADGET_VID && d.product_id() == GADGET_PID)
        .ok_or("no dongle gadget on the bus; is it plugged in over USB and running?")?;
    let dev = info
        .open()
        .wait()
        .map_err(|e| format!("open gadget: {e}"))?;
    let r = dev
        .control_out(
            ControlOut {
                control_type: ControlType::Vendor,
                recipient: Recipient::Device,
                request: REQ_USBOOT,
                value: 0x0001,
                index: 0,
                data: &[],
            },
            CTRL_TIMEOUT,
        )
        .wait();
    match r {
        Ok(_) => Ok(()),
        Err(e) if e.to_string().contains("disconnected") => Ok(()),
        Err(e) => Err(format!("usboot request: {e}")),
    }
}

pub struct BootRom {
    dev: nusb::Device,
    _iface: Interface,
    ep_in: Endpoint<Bulk, In>,
    ep_out: Endpoint<Bulk, Out>,
}

impl BootRom {
    pub fn present() -> bool {
        nusb::list_devices()
            .wait()
            .map(|mut it| it.any(|d| d.vendor_id() == BOOTROM_VID && d.product_id() == BOOTROM_PID))
            .unwrap_or(false)
    }

    fn info() -> Result<DeviceInfo, String> {
        nusb::list_devices()
            .wait()
            .map_err(|e| format!("list usb: {e}"))?
            .find(|d| d.vendor_id() == BOOTROM_VID && d.product_id() == BOOTROM_PID)
            .ok_or_else(|| {
                format!("no X1600 BootROM device {BOOTROM_VID:04x}:{BOOTROM_PID:04x} on the bus")
            })
    }

    pub fn open() -> Result<Self, String> {
        let info = Self::info()?;
        let dev = info
            .open()
            .wait()
            .map_err(|e| format!("open bootrom: {e}"))?;
        let (in_addr, out_addr) = bulk_pair(&dev)?;
        let iface = dev
            .detach_and_claim_interface(0)
            .wait()
            .or_else(|_| dev.claim_interface(0).wait())
            .map_err(|e| format!("claim bootrom interface: {e}"))?;
        let ep_in = iface
            .endpoint::<Bulk, In>(in_addr)
            .map_err(|e| format!("bootrom bulk in: {e}"))?;
        let ep_out = iface
            .endpoint::<Bulk, Out>(out_addr)
            .map_err(|e| format!("bootrom bulk out: {e}"))?;
        Ok(Self {
            dev,
            _iface: iface,
            ep_in,
            ep_out,
        })
    }

    pub fn wait_present(timeout: Duration) -> Result<Self, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if Self::present()
                && let Ok(rom) = Self::open()
                && rom.cpu_info().is_ok()
            {
                return Ok(rom);
            }
            if Instant::now() >= deadline {
                return Err("X1600 BootROM did not appear on USB in time".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn vr_out(&self, request: u8, value: u16, index: u16) -> Result<(), String> {
        self.dev
            .control_out(
                ControlOut {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request,
                    value,
                    index,
                    data: &[],
                },
                CTRL_TIMEOUT,
            )
            .wait()
            .map(drop)
            .map_err(|e| format!("vendor request {request:#x}: {e}"))
    }

    fn set_u32(&self, request: u8, value: u32) -> Result<(), String> {
        let (hi, lo) = halves(value);
        self.vr_out(request, hi, lo)
    }

    pub fn cpu_info(&self) -> Result<String, String> {
        let data = self
            .dev
            .control_in(
                ControlIn {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request: VR_GET_CPU_INFO,
                    value: 0,
                    index: 0,
                    length: 8,
                },
                CTRL_TIMEOUT,
            )
            .wait()
            .map_err(|e| format!("cpu info: {e}"))?;
        Ok(String::from_utf8_lossy(&data)
            .trim_end_matches('\0')
            .to_string())
    }

    fn bulk_write(&mut self, data: &[u8]) -> Result<(), String> {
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

    fn bulk_read(&mut self, len: usize) -> Result<Vec<u8>, String> {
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

    pub fn download(&mut self, address: u32, blob: &[u8], verify: bool) -> Result<(), String> {
        self.set_u32(VR_SET_DATA_ADDRESS, address)?;
        self.set_u32(VR_SET_DATA_LENGTH, blob.len() as u32)?;
        self.bulk_write(blob)?;
        if verify {
            self.set_u32(VR_SET_DATA_ADDRESS, address)?;
            self.set_u32(VR_SET_DATA_LENGTH, blob.len() as u32)?;
            if self.bulk_read(blob.len())? != blob {
                return Err(format!("verify failed at {address:#010x}"));
            }
        }
        Ok(())
    }

    fn read_mem(&mut self, addr: u32, len: usize) -> Result<Vec<u8>, String> {
        self.set_u32(VR_SET_DATA_ADDRESS, addr)?;
        self.set_u32(VR_SET_DATA_LENGTH, len as u32)?;
        let raw = self.bulk_read(len)?;
        if raw.len() < len {
            return Err("short memory read".into());
        }
        Ok(raw)
    }

    pub fn spl_status(&mut self) -> Result<[u32; SPL_STATUS_WORDS], String> {
        let raw = self.read_mem(SPL_STATUS_ADDR, SPL_STATUS_WORDS * 4)?;
        let mut words = [0u32; SPL_STATUS_WORDS];
        for (w, c) in words.iter_mut().zip(raw.as_chunks::<4>().0) {
            *w = u32::from_le_bytes(*c);
        }
        Ok(words)
    }

    pub fn program_start1(&self, entry: u32) -> Result<(), String> {
        self.set_u32(VR_PROGRAM_START1, entry)
    }

    pub fn flush_caches(&self) -> Result<(), String> {
        self.vr_out(VR_FLUSH_CACHES, 0, 0)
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
    Err("BootROM has no bulk in/out endpoint pair".into())
}

fn status_line(s: &[u32; SPL_STATUS_WORDS]) -> String {
    format!(
        "stage {} apll {:08x} mpll {:08x} cpccr {:08x} ddrcdr {:08x} trim1 {:08x} calib {:x}/{:02x}/{:02x} \
         ddrc {:x} timeouts {:x} mem errors {} at {:08x} = {:08x}",
        s[1], s[2], s[3], s[4], s[5], s[6], s[7], s[8], s[9], s[10], s[11], s[12], s[13], s[14]
    )
}

fn ignoring_disconnect(r: Result<(), String>) -> Result<(), String> {
    match r {
        Ok(()) => Ok(()),
        Err(e) if e.contains("disconnected") || e.contains("Disconnected") => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn ram_boot_recovery(
    tpl: &[u8],
    kernel: &[u8],
    proper: &[u8],
    report: &dyn Fn(&str),
) -> Result<(), String> {
    report("waiting for the X1600 BootROM on USB");
    let mut rom = BootRom::wait_present(Duration::from_secs(10))?;
    report(&format!("BootROM up: {}", rom.cpu_info()?));

    report("TPL -> DRAM init");
    rom.download(SPL_STATUS_ADDR, &[0; SPL_STATUS_WORDS * 4], true)?;
    rom.download(TPL_ADDR, tpl, true)?;
    rom.download(STUB_ADDR, &stub_bytes(), true)?;
    ignoring_disconnect(rom.program_start1(STUB_ADDR))?;
    drop(rom);

    report("waiting for the BootROM to return after DRAM init");
    let mut rom = BootRom::wait_present(Duration::from_secs(10))?;
    let status = rom.spl_status()?;
    report(&format!("DRAM init: {}", status_line(&status)));
    if status[0] != SPL_MAGIC || status[1] != SPL_DONE || status[12] != 0 {
        return Err("DRAM init did not complete cleanly".into());
    }

    report("uploading recovery kernel FIT");
    rom.download(KERNEL_ADDR, kernel, true)?;

    report("uploading U-Boot proper and jumping");
    rom.download(PROPER_LOAD, proper, true)?;
    rom.flush_caches()?;
    ignoring_disconnect(rom.program_start1(PROPER_ENTRY))?;
    drop(rom);
    report("recovery handoff sent; it should come up at 10.10.10.1");
    if let Some(log) = proper_log(Duration::from_secs(20)) {
        report("U-Boot returned to the BootROM:");
        println!("{log}");
        return Err("U-Boot did not boot the kernel".into());
    }
    Ok(())
}

pub fn split_uboot(uboot: &[u8]) -> Result<(&[u8], &[u8]), String> {
    if uboot.len() <= UBOOT_PROPER || uboot[..4] != NOR_MAGIC {
        return Err("the uboot image has no BootROM NOR header".into());
    }
    let spl = u32::from_le_bytes(
        uboot[UBOOT_SPL_SIZE..UBOOT_SPL_SIZE + 4]
            .try_into()
            .unwrap(),
    ) as usize;
    if spl == 0 || spl > TPL_MAX || UBOOT_SPL + spl > UBOOT_SPL_SIZE {
        return Err(format!(
            "the uboot image names an implausible SPL size {spl}"
        ));
    }
    Ok((&uboot[UBOOT_SPL..UBOOT_SPL + spl], &uboot[UBOOT_PROPER..]))
}

pub fn provision(bundle: &[u8], report: &dyn Fn(&str)) -> Result<(), String> {
    let images = lfwb::unpack(bundle)?;
    let uboot = lfwb::image(&images, 0).ok_or("no uboot payload in bundle")?;
    let kernel = lfwb::image(&images, 1).ok_or("no kernel payload in bundle")?;
    let (tpl, proper) = split_uboot(uboot)?;

    let mut sh = Shell::new(DEFAULT_HOST);
    if !BootRom::present() {
        if sh.reachable() {
            report("LIVI Link is up, sending it to the BootROM");
            let _ = sh.sh(&format!("({}) &", x1600::USB_BOOT_RESET));
        } else {
            report("asking the running firmware for USB boot");
            enter_usb_boot()?;
        }
    }
    ram_boot_recovery(tpl, kernel, proper, report)?;

    report("waiting for the recovery shell at 10.10.10.1");
    let deadline = Instant::now() + Duration::from_secs(90);
    while !sh.reachable() {
        if Instant::now() >= deadline {
            return Err("the recovery did not come up at 10.10.10.1".into());
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    x1600::write_bundle(&mut sh, bundle)?;
    report("restarting from the NOR");
    sh.sh("(sleep 1; sync; reboot -f) >/dev/null 2>&1 &")?;
    Ok(())
}

pub fn write_partition(mtd: u8, data: &[u8], report: &dyn Fn(&str)) -> Result<(), String> {
    let mut sh = Shell::new(DEFAULT_HOST);
    if !sh.reachable() {
        return Err("no recovery shell at 10.10.10.1".into());
    }
    report(&format!("writing {} B to /dev/mtdblock{mtd}", data.len()));
    lfwb::write_mtd_verified(&mut sh, &format!("/dev/mtdblock{mtd}"), data)
}

fn proper_log(timeout: Duration) -> Option<String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_secs(1));
        if !BootRom::present() {
            return None;
        }
        let Ok(mut rom) = BootRom::open() else {
            continue;
        };
        if rom.cpu_info().is_err() {
            continue;
        }
        let raw = rom.read_mem(PROPER_LOG_ADDR, PROPER_LOG_SIZE).ok()?;
        let word = |i: usize| u32::from_le_bytes(raw[i..i + 4].try_into().unwrap());
        if word(0) != PROPER_LOG_MAGIC {
            return Some("(no log)".into());
        }
        let len = (word(4) as usize).min(PROPER_LOG_SIZE - 8);
        return Some(String::from_utf8_lossy(&raw[8..8 + len]).into_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_u32_splits_into_big_endian_halves() {
        assert_eq!(halves(0x8000_1400), (0x8000, 0x1400));
        assert_eq!(halves(0xa380_0000), (0xa380, 0x0000));
        assert_eq!(halves(0), (0, 0));
    }

    #[test]
    fn the_stub_is_eleven_little_endian_words() {
        let b = stub_bytes();
        assert_eq!(b.len(), 44);
        assert_eq!(&b[..4], &[0x00, 0x80, 0x08, 0x3c]);
        assert_eq!(u32::from_le_bytes(b[..4].try_into().unwrap()), 0x3c08_8000);
    }

    #[test]
    fn a_fit_needs_magic_and_a_sane_size() {
        let dir = std::env::temp_dir().join(format!("livi-x1600-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("k.fit");
        let mut fit = FIT_MAGIC.to_vec();
        fit.extend_from_slice(&64u32.to_be_bytes());
        fit.extend_from_slice(&[0u8; 64]);
        std::fs::write(&p, &fit).unwrap();
        assert!(read_fit(&p).is_ok());
        std::fs::write(&p, [0u8; 64]).unwrap();
        assert!(read_fit(&p).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn proper_rejects_a_fit_or_uimage() {
        let dir = std::env::temp_dir().join(format!("livi-x1600p-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("u.bin");
        let mut img = UIMAGE_MAGIC.to_vec();
        img.extend_from_slice(&[0u8; 200]);
        std::fs::write(&p, &img).unwrap();
        assert!(read_proper(&p).is_err());
        std::fs::write(&p, [0x11u8; 200]).unwrap();
        assert!(read_proper(&p).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
