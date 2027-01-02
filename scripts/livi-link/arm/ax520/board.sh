# AX520 + AIC8800D80: what the shared rootfs and bundle scripts (scripts/firmware) take from this board.
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
BOARD=ax520
source "$HERE/../common.sh"
source "$COMMON/aic8800.sh"

BUSYBOX=$USERSPACE/bin/busybox
HOSTAPD=$USERSPACE/usr/sbin/hostapd
LIVID=$OUT/livid
ROOTFS_IMG=$OUT/livi-link-ax520-rootfs.bin
ROOTFS_SIZE=$((0x240000))  # rootfs_a/rootfs_b slot in ax520.dts
# Own U-Boot stack like x1600 and V821B, A/B layout. MTD indices in ax520.dts:
# 0 = uboot (SPL@0 + proper@0x30000), 1 = boot_a, 2 = boot_b, 3 = rootfs_a,
# 4 = rootfs_b. Both slots are seeded with the same image at provisioning time.
BUNDLE=$OUT/livi-link-ax520.lfwb
BUNDLE_TARGET=ax520_aic8800d80
BUNDLE_IMAGES=(
  "0:$OUT/livi-link-ax520-uboot.bin"
  "1:$OUT/livi-link-ax520-kernel.fit"
  "2:$OUT/livi-link-ax520-kernel.fit"
  "3:$ROOTFS_IMG"
  "4:$ROOTFS_IMG"
)
# Absolute flash offsets for a full-SPI provisioning write, matching the partitions in ax520.dts.
BUNDLE_FLASH_SIZE=$((0x1000000))
BUNDLE_LAYOUT=(
  "0:0x0"
  "1:0x80000"
  "2:0x3c0000"
  "3:0x700000"
  "4:0x940000"
)

rootfs_payload() {
  local work=$1 o n

  log "flash tools from the initramfs (flash-mtd, sfc-sr), so a running system can be updated over USB-NCM"
  cp "$HERE/initramfs/flash-mtd" "$HERE/initramfs/sfc-sr" "$work/usr/sbin/"
  chmod 755 "$work/usr/sbin/flash-mtd" "$work/usr/sbin/sfc-sr"

  log "device-tree overlays (board_wifi switches sdio0 on after the WiFi enable)"
  mkdir -p "$work/dtbo"
  for o in "$HERE"/overlays/*.dtso; do
    n=$(basename "$o" .dtso)
    cp "$KDIR/arch/arm/boot/dts/axera/ax520-$n.dtbo" "$work/dtbo/"
  done

  aic8800_rootfs "$work"
}
