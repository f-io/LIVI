#!/usr/bin/env bash
# LIVI-Link AX520: build our own U-Boot (SPL + proper) and wrap the SPL into the
# AX520 muboot image the BootROM accepts. Mirrors the v821b/x1600 pattern.
#
# Output (in $OUT, default ./out-uboot):
#   u-boot-spl.bin              raw SPL (DDR + SPI load of proper)
#   u-boot.bin                  U-Boot proper (runs at 0x12000000)
#   livi-link-ax520-muboot.bin  muboot header + SPL (-> NOR 0x00000, in uboot part)
#   u-boot-proper.bin           == u-boot.bin (-> NOR 0x30000, in uboot part)
#
# A/B NOR layout: uboot part 0x00000 (SPL@0x00000 + proper@0x30000), boot_a FIT
# @0x80000, boot_b @0x3c0000, rootfs_a @0x700000, rootfs_b @0x940000. proper picks
# the slot at runtime via the env bootcmd.

set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
OUT=${OUT:-$HERE/out-uboot}
TOP=${TOP:-$OUT/src}
: "${CROSS_COMPILE:=arm-none-eabi-}"
JOBS=${JOBS:-$(nproc 2>/dev/null || echo 4)}
UBOOT_REV=5508406582f6f7120dce0c4b3059819a41788db2
UBOOT_SHA=9af5655e09851ece729f4bcdf36ab0c3617dbbbd2ea9f54afa3e1b01b1d589d9
log() { echo "[ax520-uboot] $*"; }

command -v "${CROSS_COMPILE}gcc" >/dev/null || { log "no ${CROSS_COMPILE}gcc in PATH"; exit 2; }
mkdir -p "$OUT" "$TOP"
UB=$TOP/u-boot-$UBOOT_REV

log "fetch mainline U-Boot ${UBOOT_REV:0:12}"
if [[ ! -f $TOP/u-boot-$UBOOT_REV.tar.gz ]] || \
   ! echo "$UBOOT_SHA  $TOP/u-boot-$UBOOT_REV.tar.gz" | sha256sum -c --status 2>/dev/null; then
  curl -fsSL "https://github.com/u-boot/u-boot/archive/$UBOOT_REV.tar.gz" -o "$TOP/u-boot-$UBOOT_REV.tar.gz"
  echo "$UBOOT_SHA  $TOP/u-boot-$UBOOT_REV.tar.gz" | sha256sum -c --status || { log "U-Boot checksum mismatch"; exit 3; }
fi
rm -rf "$UB"; tar -xzf "$TOP/u-boot-$UBOOT_REV.tar.gz" -C "$TOP"

log "overlay our board/mach files"
cp -r "$HERE/u-boot/." "$UB/"

log "hook mach-axera into arch/arm (idempotent)"
grep -q "config ARCH_AXERA" "$UB/arch/arm/Kconfig" || sed -i '/^\tdefault TARGET_HIKEY/a\
\
config ARCH_AXERA\
\tbool "Axera SoCs"\
\tselect DM\
\tselect OF_CONTROL' "$UB/arch/arm/Kconfig"
grep -q 'mach-axera/Kconfig' "$UB/arch/arm/Kconfig" || \
  sed -i '/source "arch\/arm\/mach-npcm\/Kconfig"/a source "arch/arm/mach-axera/Kconfig"' "$UB/arch/arm/Kconfig"
grep -q 'CONFIG_ARCH_AXERA)' "$UB/arch/arm/Makefile" || \
  sed -i '/^machine-\$(CONFIG_ARCH_APPLE)/a machine-$(CONFIG_ARCH_AXERA)\t\t+= axera' "$UB/arch/arm/Makefile"

grep -q "clear bits 2:1" "$UB/arch/arm/cpu/armv7/start.S" || \
  sed -i '/clear bits 2:0 (-CAM)/s/#0x00000007\t@ clear bits 2:0 (-CAM)/#0x00000006\t@ clear bits 2:1, keep MMU/' "$UB/arch/arm/cpu/armv7/start.S"

sed -i 's/& UART_LSR_TEMT))/\& UART_LSR_THRE))/g' "$UB/drivers/serial/ns16550.c"

grep -q "0x852018" "$UB/drivers/mtd/spi/spi-nor-ids.c" || \
  sed -i '/("p25q128h", 0x856018/{n;a\
\t{ INFO\
\t ("p25q128l", 0x852018, 0, 64 * 1024, 256,\
\t  SECT_4K | SPI_NOR_DUAL_READ | SPI_NOR_QUAD_READ) },
}' "$UB/drivers/mtd/spi/spi-nor-ids.c"

log "configure + build"
make -C "$UB" -s CROSS_COMPILE="$CROSS_COMPILE" livi_link_ax520_defconfig
make -C "$UB" CROSS_COMPILE="$CROSS_COMPILE" -j"$JOBS"
cp "$UB/spl/u-boot-spl.bin" "$OUT/u-boot-spl.bin"
cp "$UB/u-boot.bin" "$OUT/u-boot-proper.bin"

log "wrap SPL into the AX520 muboot image"
spl=$OUT/u-boot-spl.bin
proper=$OUT/u-boot-proper.bin
muboot=$OUT/livi-link-ax520-muboot.bin
proper_off=$((0x30000))
mtd0=$((0x30000))
spl_len=$(wc -c < "$spl")
proper_len=$(wc -c < "$proper")
[ $((0x80 + spl_len)) -le $((0x8000)) ] || { log "SPL exceeds 32 KiB SRAM (0x07000000..0x07008000)"; exit 4; }

crc32le() { gzip -c "$1" | tail -c 8 | head -c 4; }
poke32le() {
  printf "$(printf '\\x%02x\\x%02x\\x%02x\\x%02x' $(($3 & 255)) $((($3 >> 8) & 255)) $((($3 >> 16) & 255)) $((($3 >> 24) & 255)))" | dd of="$1" bs=1 seek="$2" conv=notrunc status=none
}

hdr=$(mktemp)
head -c 128 /dev/zero > "$hdr"
poke32le "$hdr" 0 $((0x55aa00ff))
poke32le "$hdr" 12 "$spl_len"
poke32le "$hdr" 20 $((0x07000000))
crc32le "$spl" | dd of="$hdr" bs=1 seek=24 conv=notrunc status=none
poke32le "$hdr" 64 2
poke32le "$hdr" 72 $((0x200))
poke32le "$hdr" 76 $((0x1000))
poke32le "$hdr" 104 "$proper_off"
poke32le "$hdr" 112 "$proper_len"
slice=$(mktemp)
dd if="$hdr" bs=1 skip=8 count=120 of="$slice" status=none
crc32le "$slice" | dd of="$hdr" bs=1 seek=4 conv=notrunc status=none
rm -f "$slice"

cat "$hdr" "$spl" > "$muboot"
rm -f "$hdr"
img_len=$(wc -c < "$muboot")
[ "$img_len" -le "$mtd0" ] || { log "muboot image larger than mtd0 (0x30000)"; exit 4; }
head -c $((mtd0 - img_len)) /dev/zero | tr '\000' '\377' >> "$muboot"
log "muboot: header 0x80 + SPL $spl_len B; proper $proper_len B @ $proper_off"

log "combine into the uboot partition image (muboot@0x0 padded to 0x30000 + proper@0x30000)"
cat "$OUT/livi-link-ax520-muboot.bin" "$OUT/u-boot-proper.bin" > "$OUT/livi-link-ax520-uboot.bin"

log "done -> $OUT/livi-link-ax520-muboot.bin  +  $OUT/u-boot-proper.bin  +  $OUT/livi-link-ax520-uboot.bin"
