// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#[cfg(target_os = "android")]
extern crate nusb_android as nusb;

use std::fmt;
use std::thread::sleep;
use std::time::Duration;

use nusb::transfer::{Buffer, Bulk, In, Out, TransferError};
use nusb::{DeviceInfo, Endpoint, Interface, MaybeFuture};

const VENDOR_ID: u16 = 0x16c0;
const PRODUCT_ID: u16 = 0x05dc;
const PRODUCT: &str = "DAB USB Dongle";
const EP_OUT: u8 = 0x02;
const EP_IN: u8 = 0x82;
const PACKET: usize = 64;
const TIMEOUT: Duration = Duration::from_secs(1);
const PLL_SETTLE: Duration = Duration::from_millis(500);

const PAGE_COMM: u8 = 0x04;
const PAGE_FM: u8 = 0x06;
const PAGE_HOST: u8 = 0x07;
const PAGE_DD: u8 = 0x09;
const PAGE_FIC: u8 = 0x0a;
const PAGE_MSC1: u8 = 0x0c;
const PAGE_RF: u8 = 0x0f;

const MSC_CHUNK: usize = 2048;
const FIC_BYTES: usize = 384;
pub const FIB_BYTES: usize = 32;

#[rustfmt::skip]
const ADC_CLK_TYPE: [usize; 41] = [
    1, 3, 1, 3, 1, 3, 1, 1, 0, 1, 1, 1, 0, 1, 1, 0, 1, 0, 1, 3, 1, 1, 1, 0, 1, 3, 1, 1, 1, 0, 1, 0,
    0, 1, 0, 1, 1, 0, 1, 0, 1,
];

#[rustfmt::skip]
const ADC_CLK_SYN: [[u8; 7]; 4] = [
    [0x08, 0x01, 0x13, 0x25, 0x06, 0x7d, 0xb4],
    [0x06, 0x01, 0x0f, 0x27, 0x07, 0x60, 0xb8],
    [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
    [0x0c, 0x01, 0x1f, 0x27, 0x06, 0xe1, 0xb8],
];

const ADC_CLK_KEEP: [u8; 7] = [0x40, 0x50, 0, 0, 0, 0, 0];

#[rustfmt::skip]
const ADC_CLK_DEMOD: [(u8, [u8; 4], [u8; 4]); 4] = [
    (0x01, [0x4b, 0x37, 0x89, 0x41], [0x8f, 0xc2, 0xf5, 0x00]),
    (0x01, [0x00, 0x00, 0x00, 0x40], [0x00, 0x00, 0xf0, 0x00]),
    (0x01, [0xb5, 0x14, 0x41, 0x3a], [0x0d, 0x74, 0xda, 0x00]),
    (0x31, [0x69, 0x03, 0x9d, 0x36], [0xcc, 0xcc, 0xcc, 0x00]),
];

#[rustfmt::skip]
const PLL_NF: [u32; 41] = [
    0x38f3d55, 0x3982800, 0x3a112aa, 0x3a9fd55, 0x3b3bd55, 0x3bca800, 0x3c592aa, 0x3ce7d55,
    0x3d82800, 0x3e112aa, 0x3e9fd55, 0x3f2e800, 0x3fca800, 0x40592aa, 0x40e7d55, 0x4176800,
    0x42112aa, 0x429fd55, 0x432e800, 0x43bd2aa, 0x44592aa, 0x4466800, 0x44e7d55, 0x4576800,
    0x46052aa, 0x469fd55, 0x46ad2aa, 0x472e800, 0x47bd2aa, 0x484bd55, 0x48e7d55, 0x48f52aa,
    0x4976800, 0x4a052aa, 0x4a93d55, 0x4b22800, 0x4bb12aa, 0x4c3fd55, 0x4cc2800, 0x4d512aa,
    0x4ddfd55,
];

pub const CHANNELS: usize = PLL_NF.len();

#[rustfmt::skip]
const INIT_RF_POWER: &[(u8, u8)] = &[(0x54, 0x1c), (0x52, 0x07), (0x30, 0xf4), (0x2f, 0x71)];

#[rustfmt::skip]
const INIT_FM: &[(u8, u8)] = &[(0x07, 0x08), (0x05, 0x17), (0x06, 0x10), (0x0a, 0x00)];

#[rustfmt::skip]
const INIT_COMM: &[(u8, u8)] = &[
    (0x10, 0x91), (0xe1, 0x00), (0x35, 0x7b), (0x3b, 0x3c), (0x36, 0x68), (0x3a, 0x44),
    (0x3c, 0x20), (0x3d, 0x0b), (0x3d, 0x09), (0xa6, 0x30), (0xaa, 0x01), (0xaf, 0x07),
];

#[rustfmt::skip]
const INIT_HOST: &[(u8, u8)] = &[
    (0x10, 0x00), (0x13, 0x16), (0x14, 0x00), (0x19, 0x0a), (0xf0, 0x00), (0xf1, 0x00),
    (0xf2, 0x00), (0xf3, 0x00), (0xf4, 0x00), (0xf5, 0x00), (0xf6, 0x00), (0xf7, 0x00),
    (0xf8, 0x00), (0xfb, 0xff),
];

#[rustfmt::skip]
const INIT_OFDM: &[(u8, u8)] = &[
    (0x12, 0x04), (0x13, 0x72), (0x14, 0x63), (0x15, 0x64), (0x16, 0x6c), (0x38, 0x01),
    (0x1a, 0xb4), (0x20, 0x5b), (0x25, 0x09), (0x44, 0x09), (0x46, 0xa0), (0x47, 0x0f),
    (0x48, 0xb8), (0x49, 0x0b), (0x54, 0x58), (0x55, 0x06), (0x56, 0x10), (0x59, 0x51),
    (0x5a, 0x1c), (0x6d, 0x00), (0x8b, 0x34), (0x6a, 0x1c), (0x6b, 0x2d), (0x85, 0x32),
    (0x8d, 0x0c), (0x8e, 0x01), (0x33, 0x02), (0x53, 0x06), (0x6f, 0x03), (0xba, 0x08),
];

#[rustfmt::skip]
const INIT_OFDM_2: &[(u8, u8)] = &[
    (0x3c, 0x4b), (0x3d, 0x37), (0x3e, 0x89), (0x3f, 0x41), (0x40, 0x8f), (0x41, 0xc2),
    (0x42, 0xf5), (0x43, 0x00), (0x94, 0x08), (0x98, 0x05), (0x99, 0x03), (0x9b, 0xcf),
    (0x9c, 0x10), (0x9d, 0x1c), (0x9f, 0x32), (0xa0, 0x90), (0xa2, 0xa0), (0xa3, 0x08),
    (0xa4, 0x01), (0xa8, 0xf6), (0xa9, 0x89), (0xaa, 0x0c), (0xab, 0x32), (0xac, 0x14),
    (0xad, 0x09), (0xae, 0xff), (0xeb, 0x6b), (0x93, 0x10), (0x94, 0x29), (0xa2, 0x50),
    (0xa4, 0x02), (0xaf, 0x01),
];

#[rustfmt::skip]
const INIT_FEC: &[(u8, u8)] = &[
    (0x80, 0x80), (0x81, 0xff), (0x87, 0x07), (0x45, 0xa1), (0xdd, 0xd0), (0x39, 0x07),
    (0xe6, 0x10), (0xa5, 0xa0), (0x46, 0x00), (0x09, 0x00), (0x0b, 0x00),
];

#[rustfmt::skip]
const INIT_HOST_IF: &[(u8, u8)] = &[
    (0x28, 0x01), (0x2a, 0x13), (0x29, 0x08), (0x77, 0x14), (0x04, 0x28), (0x0c, 0xf5),
];

#[rustfmt::skip]
const INIT_RF: &[(u8, u8)] = &[
    (0x27, 0x96), (0x2b, 0x88), (0x2d, 0xec), (0x2e, 0xb0), (0x31, 0x04), (0x34, 0xf8),
    (0x35, 0x14), (0x3a, 0x62), (0x3b, 0x74), (0x3c, 0xa8), (0x43, 0x36), (0x44, 0x70),
    (0x46, 0x07), (0x49, 0x1f), (0x4a, 0x50), (0x4b, 0x80), (0x53, 0x20), (0x55, 0xd6),
    (0x5a, 0x83), (0x60, 0x13), (0x6b, 0x85), (0x6e, 0x88), (0x6f, 0x78), (0x72, 0xf0),
    (0x73, 0xca), (0x77, 0x80), (0x78, 0x47), (0x84, 0x80), (0x85, 0x90), (0x86, 0x80),
    (0x87, 0x98), (0x8a, 0xf6), (0x8b, 0x80), (0x8c, 0x75), (0x8f, 0xf9), (0x90, 0x91),
    (0x93, 0x2d), (0x94, 0x23), (0x99, 0x77), (0x9a, 0x2d), (0x9b, 0x1e), (0x9c, 0x47),
    (0x9d, 0x3a), (0x9e, 0x03), (0x9f, 0x1e), (0xa0, 0x22), (0xa1, 0x33), (0xa2, 0x51),
    (0xa3, 0x36), (0xa4, 0x0c), (0xae, 0x37), (0xb5, 0x9b), (0xbd, 0x45), (0xbe, 0x68),
    (0xbf, 0x5c), (0xc0, 0x33), (0xc1, 0xca), (0xc2, 0x43), (0xc3, 0x90), (0xc4, 0xec),
    (0xc5, 0x17), (0xc6, 0xda), (0xc7, 0x41), (0xc8, 0x49), (0xc9, 0xbc), (0xca, 0x3a),
    (0xcb, 0x20), (0xcc, 0x43), (0xcd, 0xa6), (0xce, 0x4c), (0xcf, 0x1f), (0xd0, 0x8d),
    (0xd1, 0x3d), (0xd2, 0xdf), (0xd3, 0xa4), (0xd4, 0x30), (0xd5, 0x00), (0xd6, 0x41),
    (0xd7, 0x81), (0xd8, 0xd0), (0xd9, 0x00), (0xda, 0x00), (0xdb, 0x41), (0xdc, 0x6d),
    (0xdd, 0xac), (0xde, 0x39), (0xdf, 0x4e), (0xe0, 0x43), (0xe1, 0xa0), (0xe2, 0x4c),
    (0xe3, 0x1d), (0xe4, 0x99), (0xe5, 0x3b), (0xe6, 0x00), (0xe7, 0x0d), (0xa5, 0x00),
    (0xe9, 0x41), (0xae, 0x77), (0xe9, 0x51), (0x37, 0x3b), (0x39, 0x2c),
];

#[rustfmt::skip]
const INIT_RF_TRIMMED: &[(u8, u8)] = &[
    (0x2c, 0x48), (0x47, 0xe0), (0x35, 0x04), (0x2a, 0x05), (0x2d, 0x8c), (0x61, 0x25),
];

#[rustfmt::skip]
const INIT_RF_UNTRIMMED: &[(u8, u8)] = &[
    (0x2c, 0xc8), (0x47, 0xb0), (0x35, 0x04), (0x2a, 0x07), (0x2d, 0xec), (0x61, 0x2a),
];

const INIT_MSC: &[(u8, u8)] = &[(0x56, 0x08), (0x57, 0x00), (0x46, 0x14), (0x46, 0x16)];

#[derive(Debug)]
pub enum Error {
    Usb(nusb::Error),
    Transfer(TransferError),
    Timeout,
    ShortReply,
    PowerUp,
    AdcClock,
    Channel(usize),
    At(&'static str, Box<Error>),
}

impl Error {
    fn at(step: &'static str) -> impl FnOnce(Error) -> Error {
        move |e| Self::At(step, Box::new(e))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usb(e) => write!(f, "usb: {e}"),
            Self::Transfer(e) => write!(f, "transfer: {e}"),
            Self::Timeout => f.write_str("transfer timed out"),
            Self::ShortReply => f.write_str("short register reply"),
            Self::PowerUp => f.write_str("chip did not power up"),
            Self::AdcClock => f.write_str("ADC clock did not lock"),
            Self::Channel(i) => write!(f, "no channel {i}"),
            Self::At(step, e) => write!(f, "{step}: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<nusb::Error> for Error {
    fn from(e: nusb::Error) -> Self {
        Self::Usb(e)
    }
}

impl From<TransferError> for Error {
    fn from(e: TransferError) -> Self {
        Self::Transfer(e)
    }
}

pub fn devices() -> Result<Vec<DeviceInfo>, Error> {
    Ok(nusb::list_devices()
        .wait()?
        .filter(|d| (d.vendor_id(), d.product_id()) == (VENDOR_ID, PRODUCT_ID))
        .filter(|d| d.product_string() == Some(PRODUCT))
        .collect())
}

pub enum Msc {
    Data(Vec<u8>),
    Empty,
    Overrun,
}

pub struct Raon {
    _iface: Interface,
    out: Endpoint<Bulk, Out>,
    inp: Endpoint<Bulk, In>,
}

impl Raon {
    pub fn open(info: &DeviceInfo) -> Result<Self, Error> {
        let dev = info
            .open()
            .wait()
            .map_err(Error::from)
            .map_err(Error::at("open"))?;
        let iface = dev
            .detach_and_claim_interface(0)
            .wait()
            .map_err(Error::from)
            .map_err(Error::at("claim"))?;
        let out = iface.endpoint::<Bulk, Out>(EP_OUT)?;
        let inp = iface.endpoint::<Bulk, In>(EP_IN)?;
        let mut chip = Self {
            _iface: iface,
            out,
            inp,
        };
        chip.init().map_err(Error::at("init"))?;
        Ok(chip)
    }

    fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        self.out.submit(Buffer::from(data.to_vec()));
        finish(&mut self.out).map(drop)
    }

    fn read(&mut self, len: usize) -> Result<Vec<u8>, Error> {
        let buf = self.inp.allocate(len.div_ceil(PACKET) * PACKET);
        self.inp.submit(buf);
        finish(&mut self.inp).map(|b| b.to_vec())
    }

    fn ask(&mut self, out: &[u8], len: usize) -> Result<Vec<u8>, Error> {
        self.write(out)?;
        self.read(len)
    }

    fn set(&mut self, reg: u8, val: u8) -> Result<(), Error> {
        self.write(&[0x21, 0x00, 0x00, 0x02, reg, val])
    }

    fn get(&mut self, reg: u8) -> Result<u8, Error> {
        let reply = self.ask(&[0x22, 0x00, 0x01, 0x00, reg], 5)?;
        reply.get(4).copied().ok_or(Error::ShortReply)
    }

    fn page(&mut self, page: u8) -> Result<(), Error> {
        self.set(0x03, page)
    }

    fn set_all(&mut self, pairs: &[(u8, u8)]) -> Result<(), Error> {
        pairs.iter().try_for_each(|&(reg, val)| self.set(reg, val))
    }

    fn power_up(&mut self) -> Result<(), Error> {
        for _ in 0..100 {
            self.page(PAGE_HOST)?;
            self.set(0x7d, 0x06)?;
            if self.get(0x7d)? == 0x06 {
                return Ok(());
            }
        }
        Err(Error::PowerUp)
    }

    fn set_adc_clock(&mut self, clk: usize) -> Result<(), Error> {
        self.page(PAGE_RF)?;
        for (i, val) in ADC_CLK_SYN[clk].iter().enumerate() {
            self.set(0xe8 + i as u8, ADC_CLK_KEEP[i] | val)?;
        }
        for _ in 0..10 {
            if self.get(0x15)? & 0x01 != 0 {
                return Ok(());
            }
        }
        Err(Error::AdcClock)
    }

    fn init(&mut self) -> Result<(), Error> {
        self.power_up()?;
        self.page(PAGE_RF)?;
        self.set_all(INIT_RF_POWER)?;
        let _ = self.set_adc_clock(0);
        self.page(PAGE_FM)?;
        self.set_all(INIT_FM)?;
        self.page(PAGE_COMM)?;
        self.set_all(INIT_COMM)?;
        self.page(PAGE_HOST)?;
        self.set_all(INIT_HOST)?;
        self.page(PAGE_FM)?;
        self.set_all(INIT_OFDM)?;
        self.page(PAGE_COMM)?;
        self.set(0x6a, 0x01)?;
        self.page(PAGE_FM)?;
        self.set_all(INIT_OFDM_2)?;
        self.page(PAGE_DD)?;
        self.set_all(INIT_FEC)?;
        self.page(PAGE_HOST)?;
        self.set_all(INIT_HOST_IF)?;
        self.page(PAGE_RF)?;
        self.set_all(INIT_RF)?;
        let trimmed = (self.get(0x10)?, self.get(0x11)?) != (0xff, 0xff);
        self.set_all(if trimmed {
            INIT_RF_TRIMMED
        } else {
            INIT_RF_UNTRIMMED
        })?;
        self.set(0x6b, 0xc5)?;
        self.ask(&[0x10, 0x00, 0x00, 0x01], 4)?;
        self.ask(&[0x00, 0x00, 0x00, 0x00], 4)?;
        self.ask(&[0x01, 0x00, 0x00, 0x00], 4)?;
        self.page(PAGE_DD)?;
        self.set_all(INIT_MSC)
    }

    pub fn tune(&mut self, channel: usize) -> Result<(), Error> {
        let nf = *PLL_NF.get(channel).ok_or(Error::Channel(channel))?;
        let clk = ADC_CLK_TYPE[channel];
        self.set_adc_clock(clk)?;
        let (comm, fm_a, fm_b) = ADC_CLK_DEMOD[clk];
        self.page(PAGE_COMM)?;
        self.set(0x6a, comm)?;
        self.page(PAGE_FM)?;
        for (i, &val) in fm_a.iter().enumerate() {
            self.set(0x3c + i as u8, val)?;
        }
        self.set(0x54, 0x58)?;
        for (i, &val) in fm_b.iter().enumerate() {
            self.set(0x40 + i as u8, val)?;
        }
        self.page(PAGE_RF)?;
        self.set_all(&[
            (0x23, (nf >> 22) as u8),
            (0x24, (nf >> 14) as u8),
            (0x25, (nf >> 5) as u8),
            (0x26, ((nf & 0x3f) << 2 | 1) as u8),
        ])?;
        sleep(PLL_SETTLE);
        self.set(0x20, 0x00)?;
        self.soft_reset()?;
        self.soft_reset()
    }

    fn soft_reset(&mut self) -> Result<(), Error> {
        self.page(PAGE_FM)?;
        self.set(0x10, 0x48)?;
        self.set(0x10, 0xc9)
    }

    pub fn locked(&mut self) -> Result<bool, Error> {
        self.page(PAGE_DD)?;
        let ofdm = self.get(0x37)? & 0x01 != 0;
        let fec = self.get(0xfb)? & 0x03 == 0x03;
        Ok(ofdm && fec)
    }

    pub fn read_fic(&mut self) -> Result<Vec<[u8; FIB_BYTES]>, Error> {
        self.page(PAGE_DD)?;
        if self.get(0x33)? & 0x01 == 0 {
            return Ok(Vec::new());
        }
        self.page(PAGE_FIC)?;
        let data = self.ask(&[0x22, 0x00, 0x80, 0x01, 0x10], 4 + FIC_BYTES)?;
        self.page(PAGE_DD)?;
        self.set(0x35, 0x01)?;
        Ok(data
            .get(4..)
            .unwrap_or_default()
            .as_chunks::<FIB_BYTES>()
            .0
            .to_vec())
    }

    pub fn open_subchannel(&mut self, id: u8) -> Result<(), Error> {
        self.page(PAGE_DD)?;
        self.set_all(&[(0x48, 0x00), (0x48, 0x05), (0x35, 0x70)])?;
        self.page(PAGE_HOST)?;
        self.set(0x62, 0x00)?;
        self.page(PAGE_DD)?;
        self.set(0x3a, 0x80 | id)
    }

    pub fn close_subchannel(&mut self, id: u8) -> Result<(), Error> {
        self.page(PAGE_DD)?;
        self.set(0x35, 0x70)?;
        self.page(PAGE_HOST)?;
        self.set(0x62, 0x00)?;
        self.page(PAGE_DD)?;
        self.set(0x3a, id)
    }

    pub fn read_msc(&mut self) -> Result<Msc, Error> {
        self.page(PAGE_DD)?;
        let status = self.get(0x33)?;
        if status & 0x60 != 0 {
            self.set_all(&[(0x48, 0x00), (0x48, 0x05), (0x35, 0x04)])?;
            return Ok(Msc::Overrun);
        }
        if status & 0x10 == 0 {
            return Ok(Msc::Empty);
        }
        self.page(PAGE_MSC1)?;
        let mut data = self.ask(&[0x22, 0x00, 0x00, 0x08, 0x10], 4 + MSC_CHUNK)?;
        self.page(PAGE_DD)?;
        self.set(0x35, 0x04)?;
        data.drain(..data.len().min(4));
        Ok(Msc::Data(data))
    }
}

fn finish<D: nusb::transfer::EndpointDirection>(
    ep: &mut Endpoint<Bulk, D>,
) -> Result<Buffer, Error> {
    match ep.wait_next_complete(TIMEOUT) {
        Some(done) => Ok(done.into_result()?),
        None => {
            ep.cancel_all();
            while ep.pending() > 0 && ep.wait_next_complete(TIMEOUT).is_some() {}
            Err(Error::Timeout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_channel_has_a_clock_and_a_divider() {
        assert_eq!(ADC_CLK_TYPE.len(), CHANNELS);
        assert!(
            ADC_CLK_TYPE
                .iter()
                .all(|&c| c != 2 && c < ADC_CLK_SYN.len())
        );
    }
}
