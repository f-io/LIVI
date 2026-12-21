// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use crate::dongle::{Remote, lfwb, mtd_is};

pub const TARGET: &str = "x1600_aic8800d80";

pub(crate) const X1600_LFWB: &[u8] =
    include_bytes!("../../../../../../assets/livi-link/x1600_aic8800d80/livi-link-x1600.lfwb");

const SLOTS: [(u8, &str, u64); 3] = [
    (1, "kernel", 0x0040_0000),
    (2, "rootfs", 0x00a0_0000),
    (0, "uboot", 0x0008_0000),
];

pub const USB_BOOT_RESET: &str = "devmem 0x100000cc 32 0x42575302; devmem 0x1000203c 32 0x10000; \
    devmem 0x10002004 32 0; devmem 0x1000200c 32 0x41a; devmem 0x10002000 32 0x20; \
    devmem 0x10002004 32 1";

pub fn layout_fits(proc_mtd: &str) -> bool {
    SLOTS
        .iter()
        .all(|&(index, name, size)| mtd_is(proc_mtd, index, name, size))
}

pub fn write_bundle<R: Remote>(sh: &mut R, bytes: &[u8]) -> Result<(), String> {
    if !layout_fits(&sh.run("cat /proc/mtd")?) {
        return Err("the partitions of this dongle are not the X1600 LIVI Link ones".into());
    }
    let images = lfwb::unpack(bytes)?;
    let mut parts = Vec::with_capacity(SLOTS.len());
    for (index, name, size) in SLOTS {
        let data = lfwb::image(&images, index).ok_or(format!("no {name} payload in bundle"))?;
        if data.len() as u64 > size {
            return Err(format!(
                "{name} image is {} B, its slot holds {size} B",
                data.len()
            ));
        }
        parts.push((index, name, data));
    }
    for (index, name, data) in parts {
        println!("flashing {name} ({} B) → /dev/mtdblock{index}…", data.len());
        lfwb::write_mtd_verified(sh, &format!("/dev/mtdblock{index}"), data)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const X1600_MTD: &str = "dev:    size   erasesize  name
mtd0: 00080000 00010000 \"uboot\"
mtd1: 00400000 00010000 \"kernel\"
mtd2: 00a00000 00010000 \"rootfs\"
mtd3: 00010000 00010000 \"bootstate\"
mtd4: 00170000 00010000 \"customer\"
";

    #[test]
    fn the_x1600_table_fits_its_own_layout_only() {
        assert!(layout_fits(X1600_MTD));
        assert!(!layout_fits(&X1600_MTD.replace("00080000", "00020000")));
    }
}
