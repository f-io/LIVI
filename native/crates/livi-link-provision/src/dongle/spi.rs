// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

//! Full-SPI writer: put each bundle image at the absolute flash offset from its LFWL layout.
use super::arm::imx6ul::shell::md5_hex;
use super::shell::BindShell;
use super::{lfwb, parse_mtd};

const EB: u64 = 0x1_0000;

#[derive(Debug, PartialEq, Eq)]
struct Win {
    index: u8,
    start: u64,
    size: u64,
}

fn windows(proc_mtd: &str) -> Vec<Win> {
    let mut start = 0;
    parse_mtd(proc_mtd)
        .into_iter()
        .map(|p| {
            let win = Win {
                index: p.index,
                start,
                size: p.size,
            };
            start += p.size;
            win
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
struct Piece {
    index: u8,
    seek: u64,
    from: usize,
    to: usize,
}

fn plan(wins: &[Win], off: u64, len: u64) -> Result<Vec<Piece>, String> {
    if len == 0 {
        return Ok(Vec::new());
    }
    let end = off + len;
    let mut pieces = Vec::new();
    let mut covered = off;
    for w in wins {
        let w_end = w.start + w.size;
        if w.start >= end || w_end <= off {
            continue;
        }
        let from = off.max(w.start);
        let to = end.min(w_end);
        if from != covered {
            return Err(format!(
                "the partition table leaves {covered:#x} uncovered, cannot place the image there"
            ));
        }
        let seek = from - w.start;
        if seek % EB != 0 {
            return Err(format!(
                "{from:#x} is not erase-block aligned in mtd{}",
                w.index
            ));
        }
        pieces.push(Piece {
            index: w.index,
            seek,
            from: (from - off) as usize,
            to: (to - off) as usize,
        });
        covered = to;
    }
    if covered != end {
        return Err(format!("{end:#x} runs past the end of the flash"));
    }
    Ok(pieces)
}

pub fn write_full(sh: &mut BindShell, bytes: &[u8]) -> Result<(), String> {
    let layout = lfwb::layout(bytes)
        .ok_or("the bundle carries no flash layout (LFWL), needed for a full-SPI write")?;
    let images = lfwb::unpack(bytes)?;
    let proc_mtd = sh.run("cat /proc/mtd")?;
    let wins = windows(&proc_mtd);
    let total: u64 = wins.iter().map(|w| w.size).sum();
    if total != u64::from(layout.flash_size) {
        return Err(format!(
            "this flash is {total:#x} B, the bundle's layout is for {:#x} B",
            layout.flash_size
        ));
    }
    // Highest offset first, so the boot loader at 0 is written last and a cut-short write leaves the
    // running system bootable.
    let mut placed = Vec::with_capacity(images.len());
    for (typ, data) in &images {
        let off = u64::from(
            layout
                .offset(*typ)
                .ok_or_else(|| format!("image type {typ} has no offset in the layout"))?,
        );
        placed.push((off, *typ, *data));
    }
    placed.sort_by_key(|p| std::cmp::Reverse(p.0));

    for (off, typ, data) in placed {
        println!("writing image type {typ} ({} B) at {off:#x}…", data.len());
        for p in plan(&wins, off, data.len() as u64)? {
            write_piece(sh, &p, &data[p.from..p.to])?;
        }
    }
    Ok(())
}

fn write_piece(sh: &mut BindShell, p: &Piece, slice: &[u8]) -> Result<(), String> {
    let seek = p.seek / EB;
    sh.stream_in(
        &format!(
            "head -c {} 2>/dev/null | dd of=/dev/mtdblock{} bs=64k seek={seek} conv=fsync 2>/dev/null; sync",
            slice.len(),
            p.index
        ),
        slice,
    )?;
    let out = sh.run(&format!(
        "dd if=/dev/mtd{} bs=64k skip={seek} 2>/dev/null | head -c {} | md5sum",
        p.index,
        slice.len()
    ))?;
    let got = out.split_whitespace().next().unwrap_or("");
    let want = md5_hex(slice);
    if got != want {
        return Err(format!(
            "mtd{} at {:#x} reads back md5 {got}, wrote {want}: the flash did not take the write",
            p.index, p.seek
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const AB_MTD: &str = "dev:    size   erasesize  name
mtd0: 00080000 00010000 \"uboot\"
mtd1: 00340000 00010000 \"boot_a\"
mtd2: 00340000 00010000 \"boot_b\"
mtd3: 00240000 00010000 \"rootfs_a\"
mtd4: 00240000 00010000 \"rootfs_b\"
mtd5: 00010000 00010000 \"env\"
";

    #[test]
    fn windows_tile_the_chip_from_zero() {
        let w = windows(AB_MTD);
        assert_eq!(w[0].start, 0x0);
        assert_eq!(w[1].start, 0x8_0000);
        assert_eq!(w[2].start, 0x3c_0000);
        assert_eq!(w[3].start, 0x70_0000);
        assert_eq!(w[4].start, 0x94_0000);
    }

    #[test]
    fn a_region_inside_one_partition_is_one_piece() {
        let w = windows(AB_MTD);
        // rootfs_a at 0x700000, smaller than the 0x240000 slot
        let pieces = plan(&w, 0x70_0000, 0x10_0000).unwrap();
        assert_eq!(
            pieces,
            vec![Piece {
                index: 3,
                seek: 0,
                from: 0,
                to: 0x10_0000
            }]
        );
    }

    #[test]
    fn a_region_spanning_partitions_is_split_across_their_windows() {
        // A vendor table whose partitions are smaller than our uboot region, so the 0x80000 uboot
        // spans mtd0 + mtd1 + part of mtd2.
        let vendor = "dev:    size   erasesize  name
mtd0: 00030000 00010000 \"muboot\"
mtd1: 00010000 00010000 \"env\"
mtd2: 00300000 00010000 \"boot\"
";
        let w = windows(vendor);
        let pieces = plan(&w, 0x0, 0x8_0000).unwrap();
        assert_eq!(
            pieces,
            vec![
                Piece {
                    index: 0,
                    seek: 0,
                    from: 0,
                    to: 0x3_0000
                },
                Piece {
                    index: 1,
                    seek: 0,
                    from: 0x3_0000,
                    to: 0x4_0000
                },
                Piece {
                    index: 2,
                    seek: 0,
                    from: 0x4_0000,
                    to: 0x8_0000
                },
            ]
        );
    }

    #[test]
    fn a_seek_into_a_partition_is_kept() {
        let w = windows(AB_MTD);
        // boot_b at 0x3c0000 sits at the start of mtd2, so seek 0; a region at 0x3d0000 seeks 0x10000
        let pieces = plan(&w, 0x3d_0000, 0x1_0000).unwrap();
        assert_eq!(
            pieces,
            vec![Piece {
                index: 2,
                seek: 0x1_0000,
                from: 0,
                to: 0x1_0000
            }]
        );
    }

    #[test]
    fn a_region_past_the_end_is_refused() {
        let w = windows(AB_MTD);
        assert!(plan(&w, 0x94_0000, 0x30_0000).is_err());
    }

    #[test]
    fn an_empty_region_writes_nothing() {
        let w = windows(AB_MTD);
        assert!(plan(&w, 0x0, 0).unwrap().is_empty());
    }
}
