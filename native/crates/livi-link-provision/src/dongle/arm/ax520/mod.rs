// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::Path;

use crate::dongle::shell::BindShell;
use crate::dongle::{Remote, lfwb, mtd_is};

pub const BOOT_MTD: u8 = 3;
pub const CUSTOMER_MTD: u8 = 5;
pub const ROOTFS_MTD: u8 = 6;
pub const BOOT_SIZE: u64 = 0x0030_0000;
pub const CUSTOMER_SIZE: u64 = 0x0044_0000;
pub const ROOTFS_SIZE: u64 = 0x0044_0000;
pub const MUBOOT_MTD: u8 = 0;
pub const MUBOOT_SIZE: u64 = 0x0003_0000;
pub const KERNEL_MTD: u8 = 4;
pub const KERNEL_SIZE: u64 = 0x0030_0000;

pub const TARGET: &str = "ax520_aic8800d80";

const AB_SLOTS: [(u8, &str, u64); 5] = [
    (1, "boot_a", 0x0034_0000),
    (2, "boot_b", 0x0034_0000),
    (3, "rootfs_a", 0x0024_0000),
    (4, "rootfs_b", 0x0024_0000),
    (0, "uboot", 0x0008_0000),
];

fn ab_layout_fits(proc_mtd: &str) -> bool {
    AB_SLOTS
        .iter()
        .all(|&(index, name, size)| mtd_is(proc_mtd, index, name, size))
}

pub(crate) const AX520_LFWB: &[u8] =
    include_bytes!("../../../../../../../assets/livi-link/ax520_aic8800d80/livi-link-ax520.lfwb");

pub struct HardwareInfo {
    pub cpuinfo_head: String,
    pub proc_mtd: String,
}

impl HardwareInfo {
    pub fn looks_like_ax520_aic8800d80(&self) -> bool {
        let cortex_a7 = self.cpuinfo_head.contains("0xc07");
        let stock = mtd_is(&self.proc_mtd, BOOT_MTD, "boot", BOOT_SIZE)
            && mtd_is(&self.proc_mtd, ROOTFS_MTD, "rootfs", ROOTFS_SIZE);
        cortex_a7 && (stock || ab_layout_fits(&self.proc_mtd))
    }

    pub fn has_customer(&self) -> bool {
        mtd_is(&self.proc_mtd, CUSTOMER_MTD, "customer", CUSTOMER_SIZE)
    }
}

pub fn verify_hardware<R: Remote>(sh: &mut R) -> Result<HardwareInfo, String> {
    let cpuinfo_head = sh.run("head -20 /proc/cpuinfo")?;
    let proc_mtd = sh.run("cat /proc/mtd")?;
    Ok(HardwareInfo {
        cpuinfo_head,
        proc_mtd,
    })
}

pub fn backup_stock(sh: &mut BindShell, out_dir: &Path) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("mkdir {out_dir:?}: {e}"))?;

    let has_customer = verify_hardware(sh)?.has_customer();

    println!("pulling boot ({} B)…", BOOT_SIZE);
    let boot = sh.stream_out(
        "dd if=/dev/mtdblock3 bs=64k 2>/dev/null; sleep 1",
        BOOT_SIZE,
    )?;
    let customer = if has_customer {
        println!("pulling customer ({} B)…", CUSTOMER_SIZE);
        Some(sh.stream_out(
            "dd if=/dev/mtdblock5 bs=64k 2>/dev/null; sleep 1",
            CUSTOMER_SIZE,
        )?)
    } else {
        None
    };
    println!("pulling rootfs ({} B)…", ROOTFS_SIZE);
    let rootfs = sh.stream_out(
        "dd if=/dev/mtdblock6 bs=64k 2>/dev/null; sleep 1",
        ROOTFS_SIZE,
    )?;

    let out_path = out_dir.join(format!("ax520_stock_{}.lfwb", lfwb::stamp()));
    let mut images: Vec<(u8, &[u8])> = vec![(BOOT_MTD, &boot)];
    if let Some(data) = &customer {
        images.push((CUSTOMER_MTD, data));
    }
    images.push((ROOTFS_MTD, &rootfs));
    let bundle = lfwb::pack(&images);
    std::fs::write(&out_path, &bundle).map_err(|e| format!("write {out_path:?}: {e}"))?;
    println!("wrote {} ({} B)", out_path.display(), bundle.len());
    Ok(out_path)
}

pub fn flash_lfwb(sh: &mut BindShell, lfwb_path: &Path) -> Result<(), String> {
    let bytes = std::fs::read(lfwb_path).map_err(|e| format!("read {lfwb_path:?}: {e}"))?;
    flash_lfwb_bytes(sh, &bytes)
}

pub fn stream_in_selftest(sh: &mut BindShell, size: usize) -> Result<(), String> {
    lfwb::stream_in_selftest(sh, size)
}

pub fn flash_embedded(sh: &mut BindShell) -> Result<(), String> {
    if AX520_LFWB.is_empty() {
        return Err(
            "no LIVI Link firmware baked in — this is a local dev build without CI assets".into(),
        );
    }
    flash_lfwb_bytes(sh, AX520_LFWB)
}

fn flash_lfwb_bytes(sh: &mut BindShell, bytes: &[u8]) -> Result<(), String> {
    if lfwb::layout(bytes).is_some() {
        crate::dongle::spi::write_full(sh, bytes)?;
        println!("setting the flash QE bit");
        sh.run("sfc-sr qe")?;
    } else {
        write_bundle(sh, bytes)?;
    }
    println!("sync + reboot");
    sh.run("sync")?;
    let _ = sh.run("reboot -f &");
    Ok(())
}

pub fn write_bundle<R: Remote>(sh: &mut R, bytes: &[u8]) -> Result<(), String> {
    if lfwb::target(bytes) != Some(TARGET) {
        return Err(format!(
            "this bundle is for {:?}, not the AX520 LIVI Link ({TARGET})",
            lfwb::target(bytes)
        ));
    }
    let images = lfwb::unpack(bytes)?;
    let parts = crate::dongle::parse_mtd(&sh.run("cat /proc/mtd")?);

    let mut order: Vec<&(u8, &[u8])> = images.iter().collect();
    order.sort_by_key(|(typ, _)| (*typ == 0, *typ));

    for (typ, data) in order {
        let part = parts
            .iter()
            .find(|p| p.index == *typ)
            .ok_or_else(|| format!("the bundle targets mtd{typ}, which this dongle has not"))?;
        if data.len() as u64 > part.size {
            return Err(format!(
                "the mtd{typ} ({}) image is {} B, its slot holds {} B",
                part.name,
                data.len(),
                part.size
            ));
        }
        println!("flashing mtd{typ} ({}) <- {} B…", part.name, data.len());
        lfwb::write_mtd_verified(sh, &format!("/dev/mtdblock{typ}"), data)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STOCK_MTD: &str = "dev:    size   erasesize  name
mtd0: 00030000 00010000 \"muboot\"
mtd1: 00010000 00010000 \"env\"
mtd2: 00010000 00010000 \"env-redund\"
mtd3: 00300000 00010000 \"boot\"
mtd4: 00300000 00010000 \"recovery\"
mtd5: 00440000 00010000 \"customer\"
mtd6: 00440000 00010000 \"rootfs\"
mtd7: 00010000 00010000 \"private\"
mtd8: 000b0000 00010000 \"logo\"
mtd9: 00070000 00010000 \"UDISK\"
";
    const CPUINFO: &str = "processor\t: 0\nmodel name\t: ARMv7 Processor rev 5 (v7l)\nCPU implementer\t: 0x41\nCPU architecture: 7\nCPU part\t: 0xc07\n";

    fn info(cpuinfo: &str, mtd: &str) -> HardwareInfo {
        HardwareInfo {
            cpuinfo_head: cpuinfo.into(),
            proc_mtd: mtd.into(),
        }
    }

    #[test]
    fn the_real_stock_table_passes() {
        assert!(info(CPUINFO, STOCK_MTD).looks_like_ax520_aic8800d80());
    }

    #[test]
    fn a_shifted_partition_table_is_refused() {
        let v821b = STOCK_MTD.replace(
            "mtd3: 00300000 00010000 \"boot\"",
            "mtd3: 00480000 00010000 \"rootfs\"",
        );
        assert!(!info(CPUINFO, &v821b).looks_like_ax520_aic8800d80());
    }

    #[test]
    fn a_right_name_with_the_wrong_size_is_refused() {
        let small = STOCK_MTD.replace("mtd6: 00440000", "mtd6: 00400000");
        assert!(!info(CPUINFO, &small).looks_like_ax520_aic8800d80());
    }

    #[test]
    fn the_board_is_told_apart_without_the_customer_partition() {
        let no_customer = STOCK_MTD.replace("\"customer\"", "\"other\"");
        assert!(info(CPUINFO, &no_customer).looks_like_ax520_aic8800d80());
        assert!(!info(CPUINFO, &no_customer).has_customer());
    }

    #[test]
    fn the_real_stock_table_has_the_customer_partition() {
        assert!(info(CPUINFO, STOCK_MTD).has_customer());
    }

    #[test]
    fn a_customer_partition_of_the_wrong_size_is_not_taken_for_one() {
        let small = STOCK_MTD.replace("mtd5: 00440000", "mtd5: 00200000");
        assert!(!info(CPUINFO, &small).has_customer());
    }

    #[test]
    fn a_bundle_may_carry_any_of_the_images() {
        let boot = vec![1u8; 16];
        let customer = vec![2u8; 16];
        let rootfs = vec![3u8; 16];
        let link = lfwb::pack(&[(BOOT_MTD, &boot), (ROOTFS_MTD, &rootfs)]);
        assert!(lfwb::image(&lfwb::unpack(&link).unwrap(), CUSTOMER_MTD).is_none());
        let stock = lfwb::pack(&[
            (BOOT_MTD, &boot),
            (CUSTOMER_MTD, &customer),
            (ROOTFS_MTD, &rootfs),
        ]);
        let stock = lfwb::unpack(&stock).unwrap();
        assert_eq!(lfwb::image(&stock, CUSTOMER_MTD), Some(&customer[..]));
        assert_eq!(lfwb::image(&stock, BOOT_MTD), Some(&boot[..]));
        assert_eq!(lfwb::image(&stock, ROOTFS_MTD), Some(&rootfs[..]));
    }

    #[test]
    fn another_cpu_is_refused() {
        assert!(!info("isa\t: rv32imafdc\n", STOCK_MTD).looks_like_ax520_aic8800d80());
    }

    const AB_MTD: &str = "dev:    size   erasesize  name
mtd0: 00080000 00010000 \"uboot\"
mtd1: 00340000 00010000 \"boot_a\"
mtd2: 00340000 00010000 \"boot_b\"
mtd3: 00240000 00010000 \"rootfs_a\"
mtd4: 00240000 00010000 \"rootfs_b\"
mtd5: 00010000 00010000 \"env\"
mtd6: 00010000 00010000 \"env-redund\"
mtd7: 00300000 00010000 \"customer\"
mtd8: 00010000 00010000 \"private\"
mtd9: 000b0000 00010000 \"logo\"
mtd10: 000a0000 00010000 \"UDISK\"
";

    #[test]
    fn the_ab_layout_is_recognised() {
        assert!(ab_layout_fits(AB_MTD));
        assert!(info(CPUINFO, AB_MTD).looks_like_ax520_aic8800d80());
    }

    #[test]
    fn the_ab_layout_is_told_apart_from_stock() {
        assert!(!ab_layout_fits(STOCK_MTD));
        assert!(!mtd_is(AB_MTD, BOOT_MTD, "boot", BOOT_SIZE));
    }
}
