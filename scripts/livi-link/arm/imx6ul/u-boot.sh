#!/usr/bin/env bash
# LIVI Link i.MX6ULL second-stage U-Boot. The signed vendor U-Boot loads it from QSPI 0x40000 to
# 0x87800000 and jumps in, so this is a non-SPL U-Boot that runs with DDR already up. It boots the
# kernel from QSPI 0xc0000 and falls back to USB fastboot, so there is always a way back in.
set -euo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
: "${TOP:=${XDG_CACHE_HOME:-$HOME/.cache}/livi/imx6ul-uboot}"
: "${OUT:=$TOP/out}"
: "${CROSS_COMPILE:=arm-linux-gnu-}"
JOBS=${JOBS:-$(nproc)}

UBOOT_REV=5508406582f6f7120dce0c4b3059819a41788db2
UBOOT_SHA=9af5655e09851ece729f4bcdf36ab0c3617dbbbd2ea9f54afa3e1b01b1d589d9
UBOOT_DIR=$TOP/u-boot-$UBOOT_REV

log() { echo -e "\033[1;36m[imx6ul-uboot]\033[0m $*"; }

mkdir -p "$TOP" "$OUT"
if [ ! -d "$UBOOT_DIR" ]; then
  log "fetch U-Boot v2026.10 (${UBOOT_REV:0:12})"
  curl -fsSL "https://github.com/u-boot/u-boot/archive/$UBOOT_REV.tar.gz" -o "$TOP/u-boot.tar.gz"
  echo "$UBOOT_SHA  $TOP/u-boot.tar.gz" | sha256sum -c -
  tar -xzf "$TOP/u-boot.tar.gz" -C "$TOP"
  rm -f "$TOP/u-boot.tar.gz"
fi

log "overlay the LIVI defconfig and device tree"
cp -r "$HERE/u-boot/." "$UBOOT_DIR/"

log "apply the LIVI U-Boot patch (Macronix QSPI read, OpenSSL host-tool stubs)"
( cd "$UBOOT_DIR" && patch -p1 -N -r- -s < "$HERE/u-boot.patch" ) \
  || ( cd "$UBOOT_DIR" && patch -p1 -R --dry-run -s < "$HERE/u-boot.patch" >/dev/null )

log "build u-boot.bin (-j$JOBS)"
make -C "$UBOOT_DIR" ARCH=arm CROSS_COMPILE="$CROSS_COMPILE" livi_link_imx6ull_defconfig >/dev/null
make -C "$UBOOT_DIR" ARCH=arm CROSS_COMPILE="$CROSS_COMPILE" -j"$JOBS" u-boot.bin

cp "$UBOOT_DIR/u-boot.bin" "$OUT/livi-link-imx6ull-uboot.bin"
log "done: $OUT/livi-link-imx6ull-uboot.bin ($(stat -c%s "$OUT/livi-link-imx6ull-uboot.bin") B)"
