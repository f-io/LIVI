// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use livi_link_provision::dongle::arm::imx6ul::shell::{DEFAULT_HOST, Shell};
use livi_link_provision::dongle::riscv::v821b;
use livi_link_provision::dongle::{Remote, lfwb};

use crate::usb::{self, BulkDevice, ignoring_disconnect};

const FEL_VID: u16 = 0x1f3a;
const FEL_PID: u16 = 0xefe8;
const CHIP_V821: u32 = 0x0018_8200;

const USB_READ: u16 = 0x11;
const USB_WRITE: u16 = 0x12;
const FEL_VERSION: u32 = 0x001;
const FEL_WRITE: u32 = 0x101;
const FEL_EXEC: u32 = 0x102;
const FEL_READ: u32 = 0x103;
const FEL_CHUNK: usize = 64 * 1024;

const SRAM: u32 = 0x0200_0000;
const EGON_MAGIC: &[u8] = b"eGON.BT0";
const EGON_FEL: &[u8] = b".FEL";
const SPL_FIT_ADDR: usize = 0x4c;
const SPL_MAX: usize = 0xb000;
const PROGRESS: u32 = 0x4a00_020c;
const DRAM_READY: u32 = 0x5621_0002;
const FIT_ADDR: u32 = 0x8300_0000;
const FIT_MAGIC: [u8; 4] = [0xd0, 0x0d, 0xfe, 0xed];

fn usb_request(kind: u16, len: u32) -> [u8; 32] {
    let mut r = [0u8; 32];
    r[..4].copy_from_slice(b"AWUC");
    r[8..12].copy_from_slice(&len.to_le_bytes());
    r[12..16].copy_from_slice(&0x0c00_0000u32.to_le_bytes());
    r[16..18].copy_from_slice(&kind.to_le_bytes());
    r[18..22].copy_from_slice(&len.to_le_bytes());
    r
}

fn fel_request(kind: u32, addr: u32, len: u32) -> [u8; 16] {
    let mut r = [0u8; 16];
    r[..4].copy_from_slice(&kind.to_le_bytes());
    r[4..8].copy_from_slice(&addr.to_le_bytes());
    r[8..12].copy_from_slice(&len.to_le_bytes());
    r
}

fn spl_for_fel(spl: &[u8], fit: u32) -> Result<Vec<u8>, String> {
    if spl.len() > SPL_MAX || spl.get(4..12) != Some(EGON_MAGIC) {
        return Err("the SPL image has no eGON header or does not fit the SRAM".into());
    }
    let mut spl = spl.to_vec();
    spl[8..12].copy_from_slice(EGON_FEL);
    spl[SPL_FIT_ADDR..SPL_FIT_ADDR + 4].copy_from_slice(&fit.to_le_bytes());
    Ok(spl)
}

pub struct Fel {
    usb: BulkDevice,
}

impl Fel {
    pub fn present() -> bool {
        usb::present(FEL_VID, FEL_PID)
    }

    pub fn open() -> Result<Self, String> {
        let usb = BulkDevice::open(FEL_VID, FEL_PID).map_err(|e| format!("FEL: {e}"))?;
        let mut fel = Self { usb };
        let chip = fel.chip()?;
        if chip != CHIP_V821 {
            return Err(format!("the chip in FEL is {chip:#010x}, not a V821"));
        }
        Ok(fel)
    }

    fn wait(timeout: Duration) -> Result<Self, String> {
        let deadline = Instant::now() + timeout;
        loop {
            let last = match Self::open() {
                Ok(fel) => return Ok(fel),
                Err(e) => e,
            };
            if Instant::now() >= deadline {
                return Err(format!("the dongle did not come up in FEL ({last})"));
            }
            sleep(Duration::from_millis(300));
        }
    }

    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        self.usb.write(&usb_request(USB_WRITE, data.len() as u32))?;
        self.usb.write(data)?;
        self.done()
    }

    fn receive(&mut self, len: usize) -> Result<Vec<u8>, String> {
        self.usb.write(&usb_request(USB_READ, len as u32))?;
        let data = self.usb.read(len)?;
        self.done()?;
        if data.len() != len {
            return Err(format!("FEL sent {} of {len} bytes", data.len()));
        }
        Ok(data)
    }

    fn done(&mut self) -> Result<(), String> {
        if self.usb.read(13)?.starts_with(b"AWUS") {
            Ok(())
        } else {
            Err("FEL answered out of turn".into())
        }
    }

    fn chip(&mut self) -> Result<u32, String> {
        self.send(&fel_request(FEL_VERSION, 0, 0))?;
        let version = self.receive(32)?;
        self.receive(8)?;
        Ok(u32::from_le_bytes(version[8..12].try_into().unwrap()))
    }

    fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), String> {
        for (i, chunk) in data.chunks(FEL_CHUNK).enumerate() {
            let at = addr + (i * FEL_CHUNK) as u32;
            self.send(&fel_request(FEL_WRITE, at, chunk.len() as u32))?;
            self.send(chunk)?;
            self.receive(8)?;
        }
        Ok(())
    }

    fn write_u32(&mut self, addr: u32, value: u32) -> Result<(), String> {
        self.write(addr, &value.to_le_bytes())
    }

    fn read_u32(&mut self, addr: u32) -> Result<u32, String> {
        self.send(&fel_request(FEL_READ, addr, 4))?;
        let word = self.receive(4)?;
        self.receive(8)?;
        Ok(u32::from_le_bytes(word.try_into().unwrap()))
    }

    fn exec(&mut self, addr: u32) -> Result<(), String> {
        self.send(&fel_request(FEL_EXEC, addr, 0))?;
        self.receive(8).map(drop)
    }
}

fn ram_boot(spl: &[u8], fit: &[u8], report: &dyn Fn(&str)) -> Result<(), String> {
    let init = spl_for_fel(spl, 0)?;
    let boot = spl_for_fel(spl, FIT_ADDR)?;
    if !fit.starts_with(&FIT_MAGIC) {
        return Err("the boot image is no FIT".into());
    }

    report("waiting for the V821 in FEL on USB");
    let mut fel = Fel::wait(Duration::from_secs(20))?;
    fel.write_u32(v821b::FEL_FLAG, v821b::FEL_FLAG_OFF)?;
    fel.write_u32(PROGRESS, 0)?;

    report("SPL -> DRAM init");
    fel.write(SRAM, &init)?;
    fel.exec(SRAM)?;
    let progress = fel.read_u32(PROGRESS)?;
    if progress != DRAM_READY {
        return Err(format!("DRAM init stopped at {progress:#010x}"));
    }

    report(&format!("uploading the boot image ({} B)", fit.len()));
    fel.write(FIT_ADDR, fit)?;
    fel.write(SRAM, &boot)?;
    ignoring_disconnect(fel.exec(SRAM))
}

pub fn recovery(bundle: &[u8], report: &dyn Fn(&str)) -> Result<Shell, String> {
    let images = lfwb::unpack(bundle)?;
    let part = |typ| lfwb::image(&images, typ).ok_or(format!("no mtd{typ} payload in bundle"));
    let fit = [part(1)?, part(2)?].concat();

    let sh = Shell::new(DEFAULT_HOST);
    if !Fel::present() {
        report("sending the running LIVI Link to FEL");
        sh.livi_shell_on()?;
        let out = sh.sh(&format!(
            "{} && {{ (sleep 1; sync; reboot -f) >/dev/null 2>&1 & echo restarting; }}",
            v821b::ENTER_FEL
        ))?;
        if !out.lines().any(|l| l.trim() == "restarting") {
            return Err(format!("the dongle does not switch to FEL: {}", out.trim()));
        }
    }
    ram_boot(part(0)?, &fit, report)?;

    report("waiting for the recovery at 10.10.10.1");
    let deadline = Instant::now() + Duration::from_secs(90);
    while !sh.reachable() {
        if Instant::now() >= deadline {
            return Err("the recovery did not come up at 10.10.10.1".into());
        }
        sleep(Duration::from_secs(1));
    }
    if !sh.sh("cat /proc/cmdline")?.contains("livi.recovery") {
        return Err("what answers at 10.10.10.1 is not the recovery, nothing written".into());
    }
    Ok(sh)
}

pub fn provision(
    bundle: &[u8],
    backup_dir: &Path,
    report: &dyn Fn(&str),
) -> Result<Option<PathBuf>, String> {
    let mut sh = recovery(bundle, report)?;
    let saved = if v821b::runs_livi_link(&sh)? {
        None
    } else {
        report("backing up the whole flash of the vendor firmware");
        Some(v821b::backup_flash(&sh, backup_dir, report)?)
    };
    if !v821b::layout_fits(&Remote::run(&mut sh, "cat /proc/mtd")?) {
        return Err("the partitions of this dongle are not the V821B ones".into());
    }
    v821b::write_bundle(&mut sh, bundle)?;
    report("restarting from the flash");
    sh.sh("(sleep 1; sync; reboot -f) >/dev/null 2>&1 &")?;
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_requests_have_the_layout_of_the_boot_rom() {
        let usb = usb_request(USB_WRITE, 0x1234);
        assert_eq!(&usb[..8], b"AWUC\0\0\0\0");
        assert_eq!(
            usb[8..22],
            [0x34, 0x12, 0, 0, 0, 0, 0, 0x0c, 0x12, 0, 0x34, 0x12, 0, 0]
        );
        let fel = fel_request(FEL_WRITE, SRAM, 16);
        assert_eq!(fel, [1, 1, 0, 0, 0, 0, 0, 2, 16, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn the_spl_gets_the_fel_mark_and_the_address_of_the_fit() {
        let mut spl = vec![0u8; 0x100];
        spl[4..12].copy_from_slice(EGON_MAGIC);
        let out = spl_for_fel(&spl, FIT_ADDR).unwrap();
        assert_eq!(&out[4..12], b"eGON.FEL");
        assert_eq!(out[SPL_FIT_ADDR..SPL_FIT_ADDR + 4], [0, 0, 0, 0x83]);
        assert!(spl_for_fel(&[0; 0x100], 0).is_err());
        assert!(spl_for_fel(&vec![0; SPL_MAX + 1], 0).is_err());
    }
}
