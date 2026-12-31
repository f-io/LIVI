// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::ops::Range;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::thread::sleep;
use std::time::Instant;

use crate::*;

const I2C_SLAVE: libc::c_ulong = 0x0703;
const UNLISTED_BUSES: Range<u32> = 0..32;
const PROBE_ROUNDS: u32 = 2;

const GPIO_CHIP: &str = "/dev/gpiochip0";
const GPIO_V2_LINE_FLAG_OUTPUT: u64 = 1 << 3;
const GPIO_V2_GET_LINE_IOCTL: u32 =
    (3 << 30) | ((size_of::<LineRequest>() as u32) << 16) | (0xB4 << 8) | 0x07;
const GPIO_V2_LINE_SET_VALUES_IOCTL: u32 =
    (3 << 30) | ((size_of::<LineValues>() as u32) << 16) | (0xB4 << 8) | 0x0F;

const POWER_OFF_SETTLE: Duration = Duration::from_millis(50);
const POWER_ON_SETTLE: Duration = Duration::from_millis(100);

#[repr(C)]
struct LineRequest {
    offsets: [u32; 64],
    consumer: [u8; 32],
    flags: u64,
    num_attrs: u32,
    config_padding: [u32; 5],
    attrs: [[u64; 3]; 10],
    num_lines: u32,
    event_buffer_size: u32,
    padding: [u32; 5],
    fd: i32,
}

#[repr(C)]
struct LineValues {
    bits: u64,
    mask: u64,
}

const _: () = assert!(size_of::<LineRequest>() == 592 && size_of::<LineValues>() == 16);

struct PowerLine(fs::File);

impl PowerLine {
    fn on(gpio: u32) -> Result<Self, MfiError> {
        let chip = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(GPIO_CHIP)
            .map_err(|e| MfiError::Io(format!("open {GPIO_CHIP}: {e}")))?;
        // SAFETY: an all-zero LineRequest is valid, it is plain integers.
        let mut req: LineRequest = unsafe { std::mem::zeroed() };
        req.offsets[0] = gpio;
        req.num_lines = 1;
        req.flags = GPIO_V2_LINE_FLAG_OUTPUT;
        req.consumer[..8].copy_from_slice(b"livi-mfi");
        // SAFETY: chip is open for the call and req is the LineRequest this ioctl expects.
        if unsafe { libc::ioctl(chip.as_raw_fd(), GPIO_V2_GET_LINE_IOCTL as _, &mut req) } < 0 {
            return Err(MfiError::Io(format!(
                "claim gpio {gpio}: {}",
                std::io::Error::last_os_error()
            )));
        }
        // SAFETY: on success the kernel returned a new line fd in req.fd that nothing else owns.
        let line = Self(unsafe { <fs::File as std::os::fd::FromRawFd>::from_raw_fd(req.fd) });
        sleep(POWER_OFF_SETTLE);
        line.set(true)
            .map_err(|e| MfiError::Io(format!("power gpio {gpio}: {e}")))?;
        sleep(POWER_ON_SETTLE);
        Ok(line)
    }

    fn set(&self, on: bool) -> std::io::Result<()> {
        let mut values = LineValues {
            bits: u64::from(on),
            mask: 1,
        };
        // SAFETY: the line fd is open for the call and values is the LineValues this ioctl expects.
        if unsafe {
            libc::ioctl(
                self.0.as_raw_fd(),
                GPIO_V2_LINE_SET_VALUES_IOCTL as _,
                &mut values,
            )
        } < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for PowerLine {
    fn drop(&mut self) {
        let _ = self.set(false);
    }
}

pub struct I2cCoprocessor {
    file: fs::File,
    bus: u32,
    addr: u16,
    protocol_major: Option<u8>,
    _power: Option<PowerLine>,
}

impl I2cCoprocessor {
    /// Probing writes only register addresses, so other chips on the buses get no data.
    pub fn open(power_gpio: i32) -> Result<Self, MfiError> {
        let power = match u32::try_from(power_gpio) {
            Ok(gpio) => Some(PowerLine::on(gpio)?),
            Err(_) => None,
        };
        let mut chip = Self::scan()?;
        chip._power = power;
        chip.protocol_major = chip.read_reg(REG_PROTOCOL_MAJOR, 1).ok().map(|v| v[0]);
        Ok(chip)
    }

    pub fn address(&self) -> u16 {
        self.addr
    }

    pub fn bus(&self) -> u32 {
        self.bus
    }

    fn scan() -> Result<Self, MfiError> {
        let mut missed = Vec::new();
        for bus in buses(Path::new("/dev")) {
            let miss = match open_bus(bus) {
                Ok(file) => match Self::search(file, bus) {
                    Ok(chip) => return Ok(chip),
                    Err(miss) => miss,
                },
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) if e.kind() == ErrorKind::PermissionDenied => Miss::Denied,
                Err(e) => {
                    println!("[mfi] {} does not open: {e}", node(bus));
                    Miss::Empty
                }
            };
            missed.push((bus, miss));
        }
        #[cfg(target_os = "android")]
        {
            let denied: Vec<u32> = missed
                .iter()
                .filter(|(_, miss)| *miss == Miss::Denied)
                .map(|(bus, _)| *bus)
                .collect();
            if !denied.is_empty() {
                for (bus, file) in crate::android::open_through_root(&denied) {
                    match Self::search(file, bus) {
                        Ok(chip) => return Ok(chip),
                        Err(miss) => {
                            missed.retain(|(b, _)| *b != bus);
                            missed.push((bus, miss));
                        }
                    }
                }
            }
        }
        Err(MfiError::NoChip { missed })
    }

    fn search(mut file: fs::File, bus: u32) -> Result<Self, Miss> {
        let mut skip: Vec<u16> = DEV_ADDR_CANDIDATES
            .into_iter()
            .filter(|a| set_slave(&file, *a).is_err_and(|e| e.kind() == ErrorKind::ResourceBusy))
            .collect();
        let miss = if skip.is_empty() {
            Miss::Empty
        } else {
            Miss::Busy
        };
        while let Some(addr) = Self::probe(&file, &skip) {
            let mut chip = Self {
                file,
                bus,
                addr,
                protocol_major: None,
                _power: None,
            };
            if set_slave(&chip.file, addr).is_ok() && chip.holds_certificate() {
                return Ok(chip);
            }
            println!("[mfi] i2c-{bus} addr=0x{addr:02X} answers but holds no certificate");
            file = chip.file;
            skip.push(addr);
        }
        Err(miss)
    }

    /// A sleeping chip NACKs the first access and wakes from it, so each bus gets a few rounds.
    fn probe(mut file: &fs::File, skip: &[u16]) -> Option<u16> {
        if DEV_ADDR_CANDIDATES.iter().all(|a| skip.contains(a)) {
            return None;
        }
        let deadline = Instant::now() + PROBE_TIMEOUT;
        let mut rounds = 0;
        while rounds < PROBE_ROUNDS || Instant::now() < deadline {
            rounds += 1;
            for cand in DEV_ADDR_CANDIDATES {
                if skip.contains(&cand) {
                    continue;
                }
                let mut buf = [0u8; 1];
                if set_slave(file, cand).is_ok() && file.read_exact(&mut buf).is_ok() {
                    return Some(cand);
                }
            }
            sleep(BUSY_RETRY);
        }
        None
    }

    fn holds_certificate(&mut self) -> bool {
        let Ok(size) = self.read_len(REG_CERT_LENGTH) else {
            return false;
        };
        self.read_reg(REG_CERT_DATA, 4)
            .is_ok_and(|head| der_fits(&head, size))
    }

    fn retry(
        &mut self,
        what: &str,
        mut op: impl FnMut(&mut fs::File) -> bool,
    ) -> Result<(), MfiError> {
        let deadline = Instant::now() + IO_TIMEOUT;
        loop {
            if op(&mut self.file) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(MfiError::Timeout(what.to_string()));
            }
            sleep(BUSY_RETRY);
        }
    }

    fn read_reg(&mut self, reg: u8, n: usize) -> Result<Vec<u8>, MfiError> {
        self.retry(&format!("register select 0x{reg:02X}"), |f| {
            f.write_all(&[reg]).is_ok()
        })?;
        let mut buf = vec![0u8; n];
        self.retry(&format!("read at 0x{reg:02X}"), |f| {
            f.read_exact(&mut buf).is_ok()
        })?;
        Ok(buf)
    }

    fn write_reg(&mut self, reg: u8, data: &[u8]) -> Result<(), MfiError> {
        let mut frame = Vec::with_capacity(data.len() + 1);
        frame.push(reg);
        frame.extend_from_slice(data);
        self.retry(&format!("write at 0x{reg:02X}"), |f| {
            f.write_all(&frame).is_ok()
        })
    }

    fn read_len(&mut self, reg: u8) -> Result<usize, MfiError> {
        let v = self.read_reg(reg, 2)?;
        Ok(u16::from_be_bytes([v[0], v[1]]) as usize)
    }
}

fn set_slave(file: &fs::File, addr: u16) -> std::io::Result<()> {
    // SAFETY: file is open for the call and I2C_SLAVE takes the address by value.
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), I2C_SLAVE as _, addr as libc::c_ulong) };
    if rc < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(crate) fn node(bus: u32) -> String {
    format!("/dev/i2c-{bus}")
}

pub(crate) fn open_bus(bus: u32) -> std::io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(node(bus))
}

fn buses(dev: &Path) -> Vec<u32> {
    let Ok(entries) = fs::read_dir(dev) else {
        return UNLISTED_BUSES.collect();
    };
    let mut buses: Vec<u32> = entries
        .filter_map(|e| {
            e.ok()?
                .file_name()
                .to_str()?
                .strip_prefix("i2c-")?
                .parse()
                .ok()
        })
        .collect();
    buses.sort_unstable();
    buses
}

impl AuthCoprocessor for I2cCoprocessor {
    fn protocol_major(&mut self) -> Result<u8, MfiError> {
        match self.protocol_major {
            Some(v) => Ok(v),
            None => {
                let v = self.read_reg(REG_PROTOCOL_MAJOR, 1)?[0];
                self.protocol_major = Some(v);
                Ok(v)
            }
        }
    }

    fn read_certificate(&mut self) -> Result<Vec<u8>, MfiError> {
        let size = self.read_len(REG_CERT_LENGTH)?;
        self.read_reg(REG_CERT_DATA, size)
    }

    fn generate_challenge_response(&mut self, challenge: &[u8]) -> Result<Vec<u8>, MfiError> {
        let n = challenge.len();
        if !(CHALLENGE_MIN..=CHALLENGE_MAX).contains(&n) {
            return Err(MfiError::ChallengeSize(n));
        }
        self.write_reg(REG_CHALLENGE_LENGTH, &(n as u16).to_be_bytes())?;
        self.write_reg(REG_CHALLENGE_DATA, challenge)?;
        self.write_reg(REG_AUTH_CONTROL_STATUS, &[AUTH_START])?;

        sleep(Duration::from_millis(10));
        let deadline = Instant::now() + AUTH_TIMEOUT;
        loop {
            if let Ok(status) = self.read_reg(REG_AUTH_CONTROL_STATUS, 1)
                && status[0] == AUTH_DONE
            {
                break;
            }
            if Instant::now() >= deadline {
                let error_code = self.read_reg(REG_ERROR_CODE, 1).ok().map(|v| v[0]);
                return Err(MfiError::AuthFailed { error_code });
            }
            sleep(AUTH_POLL);
        }

        let size = self.read_len(REG_SIGNATURE_LENGTH)?;
        self.read_reg(REG_SIGNATURE_DATA, size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buses_come_from_the_listing_in_order() {
        let dir = std::env::temp_dir().join(format!("livi-mfi-dev-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for name in ["i2c-11", "i2c-4", "i2c-x", "null"] {
            fs::write(dir.join(name), b"").unwrap();
        }
        assert_eq!(buses(&dir), [4, 11]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unlisted_dev_is_tried_by_name() {
        let dir = std::env::temp_dir().join(format!("livi-mfi-gone-{}", std::process::id()));
        assert_eq!(buses(&dir), UNLISTED_BUSES.collect::<Vec<_>>());
    }
}
