// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

//! The Allwinner G2D, the 2D engine behind `/dev/g2d`.

use std::fs::File;
use std::os::fd::AsRawFd;

const CMD_BITBLT_H: libc::c_ulong = 0x55;
const FORMAT_NV12: u32 = 0x28;
pub const NONE: u32 = 0;
const ROT_90: u32 = 0x100;
const ROT_180: u32 = 0x200;
const ROT_270: u32 = 0x300;
const FLIP_H: u32 = 0x1000;

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Image {
    bbuff: i32,
    color: u32,
    format: u32,
    laddr: [u32; 3],
    haddr: [u32; 3],
    width: u32,
    height: u32,
    align: [u32; 3],
    clip_rect: Rect,
    resize: [u32; 2],
    coor: [i32; 2],
    gamut: u32,
    bpremul: i32,
    alpha: u8,
    pad: [u8; 3],
    mode: u32,
    fd: i32,
    use_phy_addr: i32,
    color_range: u32,
}

#[repr(C)]
struct Blt {
    flag: u32,
    src: Image,
    dst: Image,
}

pub fn nv12(fd: i32, width: u32, height: u32, clip: Rect) -> Image {
    Image {
        bbuff: 1,
        format: FORMAT_NV12,
        width,
        height,
        clip_rect: clip,
        alpha: 0xff,
        fd,
        ..Image::default()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Turn {
    quarters: u8,
    mirror: bool,
}

impl Turn {
    pub fn of(rotation: u32) -> Self {
        Self {
            quarters: (rotation / 90 % 4) as u8,
            mirror: false,
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        let (quarters, mirror) = match name {
            "identity" => (0, false),
            "90r" => (1, false),
            "180" => (2, false),
            "90l" => (3, false),
            "horiz" => (0, true),
            "vert" => (2, true),
            "ur-ll" => (1, true),
            "ul-lr" => (3, true),
            _ => return None,
        };
        Some(Self { quarters, mirror })
    }

    pub fn then(self, after: Self) -> Self {
        let first = if after.mirror {
            (4 - self.quarters) % 4
        } else {
            self.quarters
        };
        Self {
            quarters: (after.quarters + first) % 4,
            mirror: self.mirror ^ after.mirror,
        }
    }

    pub fn swaps(self) -> bool {
        self.quarters % 2 == 1
    }

    pub fn flag(self) -> u32 {
        let quarters = if self.mirror {
            (4 - self.quarters) % 4
        } else {
            self.quarters
        };
        let turn = match quarters {
            1 => ROT_90,
            2 => ROT_180,
            3 => ROT_270,
            _ => NONE,
        };
        if self.mirror { turn | FLIP_H } else { turn }
    }
}

#[cfg(test)]
mod tests {
    use super::Turn;

    #[test]
    fn a_mirror_then_a_turn_is_one_blit() {
        let panel = Turn::of(270);
        assert_eq!(Turn::named("identity").unwrap().then(panel), panel);
        assert_eq!(
            Turn::named("180").unwrap().then(panel),
            Turn::named("90r").unwrap()
        );
        assert_eq!(
            Turn::named("horiz").unwrap().then(panel),
            Turn::named("ul-lr").unwrap()
        );
        assert_eq!(
            Turn::named("horiz")
                .unwrap()
                .then(Turn::named("horiz").unwrap()),
            Turn::default()
        );
        assert_eq!(
            Turn::named("90r").unwrap().then(Turn::of(90)).flag(),
            super::ROT_180
        );
        assert_eq!(
            Turn::named("horiz").unwrap().then(panel).flag(),
            super::ROT_90 | super::FLIP_H
        );
    }
}

pub struct G2d(File);

impl G2d {
    pub fn open() -> Option<Self> {
        File::options()
            .read(true)
            .write(true)
            .open("/dev/g2d")
            .ok()
            .map(Self)
    }

    pub fn blit(&self, flag: u32, src: Image, dst: Image) -> bool {
        let mut blt = Blt { flag, src, dst };
        // SAFETY: blt is a g2d_blt_h the driver reads for the length of the call.
        unsafe { libc::ioctl(self.0.as_raw_fd(), CMD_BITBLT_H as _, &mut blt) >= 0 }
    }
}
