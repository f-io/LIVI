#!/usr/bin/env bash
# Order: ../../../firmware/build-userspace.sh <this dir>, build.sh, ../../../firmware/build-rootfs.sh <this dir>,
# ../../../firmware/pack-bundle.sh <this dir>.
set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/board.sh"
: "${KBUILD_BUILD_USER:=LIVI}"
: "${KBUILD_BUILD_HOST:=Link}"
export KBUILD_BUILD_USER KBUILD_BUILD_HOST

[[ -x $USERSPACE/rescue/busybox ]] || {
  log "no rescue/busybox at $USERSPACE, run build-userspace.sh first"
  exit 1
}
command -v "${CROSS_COMPILE}gcc" >/dev/null || {
  export PATH=$TC_BIN:$PATH
}
command -v mkimage >/dev/null || {
  log "no mkimage in PATH (u-boot-tools)"
  exit 2
}
fetch_kernel

log "apply the X1600 SoC patches onto $KVER"
apply_patches "$COMMON/patches/linux" "$KDIR"
apply_patches "$HERE/kernel-patches" "$KDIR"

log "install the board DTS"
DTS_DIR=$KDIR/arch/mips/boot/dts/ingenic
cp -f "$HERE/x1600-livi-link.dts" "$DTS_DIR/"
grep -q 'x1600-livi-link.dtb' "$DTS_DIR/Makefile" \
  || echo 'dtb-y += x1600-livi-link.dtb' >> "$DTS_DIR/Makefile"

AIC_BOARD_PATCHES=$HERE/aic8800-patches aic8800_install

INITRAMFS_LIST=$OUT/initramfs.list
initramfs_common "$USERSPACE/rescue/busybox" > "$INITRAMFS_LIST"
check_initramfs_scripts "$INITRAMFS_LIST"

log "make allnoconfig"
cd "$KDIR"
make ARCH=mips allnoconfig >/dev/null

log "layer the LIVI X1600 config onto allnoconfig"
./scripts/config \
  --enable MIPS_GENERIC_KERNEL \
  --enable BOARD_INGENIC \
  --enable MACH_INGENIC_SOC \
  --enable MACH_INGENIC \
  --enable MACH_X1600 \
  --enable CPU_MIPS32_R2 \
  --enable CPU_MIPSR2_IRQ_EI \
  --enable CPU_MIPSR2_IRQ_VI \
  --enable CEVT_R4K \
  --enable CSRC_R4K \
  --enable SYS_HAS_CPU_MIPS32_R2 \
  --enable SYS_SUPPORTS_32BIT_KERNEL \
  --enable SYS_SUPPORTS_LITTLE_ENDIAN \
  --enable CPU_LITTLE_ENDIAN \
  --enable DMA_NONCOHERENT \
  --enable IRQ_MIPS_CPU \
  --enable USE_OF \
  --enable BOOT_RAW \
  --enable MIPS_AUTO_PFN_OFFSET \
  --enable PREEMPT \
  --enable CC_OPTIMIZE_FOR_SIZE \
  --enable KERNEL_GZIP \
  --set-val ZBOOT_LOAD_ADDRESS 0x82F00000 \
  \
  --enable COMMON_CLK \
  --enable INGENIC_CGU_COMMON \
  --enable INGENIC_CGU_X1600 \
  --enable INGENIC_TCU_CLK \
  --enable INGENIC_TIMER \
  --enable INGENIC_OST \
  --enable INGENIC_SYSOST \
  --enable INGENIC_TCU_IRQ \
  --enable GENERIC_IRQ_CHIP \
  --enable PINCTRL \
  --enable PINCTRL_INGENIC \
  --enable GPIOLIB \
  --enable GPIO_SYSFS \
  --enable NEW_LEDS \
  --enable LEDS_CLASS \
  --enable LEDS_GPIO \
  --enable LEDS_PWM \
  --enable PWM \
  --enable PWM_X1600 \
  --enable DMADEVICES \
  --enable DMA_JZ4780 \
  \
  --enable MTD \
  --enable MTD_BLOCK \
  --enable MTD_CHAR \
  --enable MTD_OF_PARTS \
  --enable MTD_SPI_NOR \
  --disable MTD_SPI_NOR_USE_4K_SECTORS \
  --enable SPI \
  --enable SPI_MEM \
  --enable SPI_INGENIC \
  --enable SPI_INGENIC_SFC \
  --enable SPI_SPIDEV \
  --enable I2C \
  --enable I2C_CHARDEV \
  --enable I2C_JZ4780 \
  --enable MISC_FILESYSTEMS \
  --enable SQUASHFS \
  --enable SQUASHFS_XZ \
  \
  --enable MMC \
  --enable MMC_JZ4740 \
  --enable PWRSEQ_SIMPLE \
  --enable REGULATOR \
  --enable REGULATOR_FIXED_VOLTAGE \
  \
  --enable TTY \
  --enable SERIAL_8250 \
  --enable SERIAL_8250_CONSOLE \
  --enable SERIAL_8250_INGENIC \
  --enable SERIAL_EARLYCON \
  --enable UNIX98_PTYS \
  \
  --enable MODULES \
  --enable MODULE_UNLOAD \
  --enable EXPERT \
  --disable VT \
  --disable INPUT \
  --disable ETHERNET \
  \
  --enable NET \
  --enable INET \
  --enable PACKET \
  --enable UNIX \
  --enable BRIDGE \
  --disable BRIDGE_IGMP_SNOOPING \
  --enable NETDEVICES \
  --enable WIRELESS \
  --enable WLAN \
  --enable IPV6 \
  --disable IPV6_SIT \
  $(aic8800_config) \
  \
  --enable USB_SUPPORT \
  --enable GENERIC_PHY \
  --enable PHY_INGENIC_USB \
  --enable USB_DWC2 \
  --enable USB_DWC2_PERIPHERAL \
  --enable USB_GADGET \
  --enable USB_LIBCOMPOSITE \
  --enable USB_CONFIGFS \
  --enable USB_CONFIGFS_NCM \
  --enable USB_CONFIGFS_ACM \
  \
  --enable PRINTK \
  --enable PRINTK_TIME \
  --enable BUG \
  --enable FUTEX \
  --enable EPOLL \
  --enable EVENTFD \
  --enable SIGNALFD \
  --enable TIMERFD \
  --enable POSIX_TIMERS \
  --enable MULTIUSER \
  --enable COMPAT_32BIT_TIME \
  --enable WATCHDOG \
  --enable JZ4740_WDT \
  --enable FILE_LOCKING \
  --enable ADVISE_SYSCALLS \
  --enable SHMEM \
  --enable HIGH_RES_TIMERS \
  --enable NO_HZ_IDLE \
  --enable SYSVIPC \
  --enable INOTIFY_USER \
  --enable KALLSYMS \
  \
  --enable BLOCK \
  --enable BLK_DEV_WRITE_MOUNTED \
  --enable TMPFS \
  --enable DEVTMPFS \
  --enable CONFIGFS_FS \
  --enable PROC_FS \
  --enable PROC_SYSCTL \
  --enable SYSFS \
  --enable BLK_DEV_INITRD \
  --enable INITRAMFS_COMPRESSION_NONE \
  --set-str INITRAMFS_SOURCE "$INITRAMFS_LIST" \
  --enable BINFMT_ELF \
  --enable BINFMT_SCRIPT \
  --enable POWER_SUPPLY \
  --enable EXTCON \
  --enable DEBUG_KERNEL \
  --enable DEBUG_FS \
  --enable DEVMEM \
  --disable STRICT_DEVMEM \
  --enable MAGIC_SYSRQ \
  --set-val CONSOLE_LOGLEVEL_DEFAULT 8

make ARCH=mips CROSS_COMPILE="$CROSS_COMPILE" olddefconfig

grep -q "^CONFIG_ZBOOT_LOAD_ADDRESS=0x82F00000$" .config || {
  log "ZBOOT_LOAD_ADDRESS did not stick at 0x82F00000 (vmlinuz must link clear of the FIT input at 0x00800000)"
  exit 3
}

for s in MACH_INGENIC CPU_MIPS32_R2 INGENIC_CGU_X1600 INGENIC_TCU_CLK INGENIC_TIMER INGENIC_OST \
  PINCTRL_INGENIC SPI_INGENIC_SFC JZ4740_WDT MTD_SPI_NOR \
  MMC_JZ4740 SERIAL_8250_INGENIC SQUASHFS CFG80211 AIC_WLAN_SUPPORT \
  PHY_INGENIC_USB USB_DWC2 USB_CONFIGFS_NCM BRIDGE BLK_DEV_INITRD \
  CC_OPTIMIZE_FOR_SIZE SYSVIPC KALLSYMS DEVMEM IPV6 KERNEL_GZIP; do
  grep -q "^CONFIG_$s=y" .config || {
    log "CONFIG_$s did not end up =y"
    exit 3
  }
done

log "make vmlinux dtbs modules vmlinuz.bin (-j$JOBS)"
make ARCH=mips CROSS_COMPILE="$CROSS_COMPILE" -j"$JOBS" vmlinux dtbs modules vmlinuz.bin

VMLINUZ_BIN=$KDIR/arch/mips/boot/vmlinuz.bin
DTB=$DTS_DIR/x1600-livi-link.dtb
[[ -f $VMLINUZ_BIN && -f $DTB ]] || {
  log "build did not produce vmlinuz + DTB"
  exit 4
}

log "wrap vmlinuz + DTB into the kernel FIT"
cp "$VMLINUZ_BIN" "$OUT/vmlinuz.bin"
cp "$DTB" "$OUT/x1600-livi-link.dtb"
cat > "$OUT/kernel.its" <<EOF
/dts-v1/;
/ {
	description = "LIVI Link X1600";
	#address-cells = <1>;
	images {
		kernel {
			data = /incbin/("vmlinuz.bin");
			type = "kernel";
			arch = "mips";
			os = "linux";
			compression = "none";
			load = <0x82f00000>;
			entry = <0x82f00000>;
			hash { algo = "crc32"; };
		};
		fdt {
			data = /incbin/("x1600-livi-link.dtb");
			type = "flat_dt";
			arch = "mips";
			compression = "none";
			load = <0x81f00000>;
			hash { algo = "crc32"; };
		};
	};
	configurations {
		default = "conf";
		conf { kernel = "kernel"; fdt = "fdt"; };
	};
};
EOF
PATH="$KDIR/scripts/dtc:$PATH" mkimage -f "$OUT/kernel.its" "$KERNEL_IMG" >/dev/null

KSZ=$(stat -c%s "$KERNEL_IMG")
log "kernel FIT: $KSZ B, slot $KERNEL_SIZE B, free $((KERNEL_SIZE - KSZ)) B"
[[ $KSZ -le $KERNEL_SIZE ]] || {
  log "OVERFLOW by $((KSZ - KERNEL_SIZE)) B"
  exit 5
}

UBOOT_REV=5508406582f6f7120dce0c4b3059819a41788db2
UBOOT_SHA=9af5655e09851ece729f4bcdf36ab0c3617dbbbd2ea9f54afa3e1b01b1d589d9
UBOOT_DIR=$TOP/u-boot-$UBOOT_REV
log "U-Boot v2026.10 (${UBOOT_REV:0:12}) with the X1600 SPL and proper"
rm -rf "$UBOOT_DIR"
if ! echo "$UBOOT_SHA  $TOP/u-boot-$UBOOT_REV.tar.gz" | sha256sum -c --status 2>/dev/null; then
  download "https://github.com/u-boot/u-boot/archive/$UBOOT_REV.tar.gz" -o "$TOP/u-boot-$UBOOT_REV.tar.gz"
  echo "$UBOOT_SHA  $TOP/u-boot-$UBOOT_REV.tar.gz" | sha256sum -c --status || {
    log "U-Boot tarball checksum mismatch"
    exit 6
  }
fi
tar -xzf "$TOP/u-boot-$UBOOT_REV.tar.gz" -C "$TOP"
cp -r "$HERE/u-boot/." "$UBOOT_DIR/"
patch -d "$UBOOT_DIR" -p1 -s < "$HERE/u-boot.patch"
make -C "$UBOOT_DIR" -s CROSS_COMPILE="$CROSS_COMPILE" livi_link_x1600_defconfig
SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-0}" make -C "$UBOOT_DIR" -s CROSS_COMPILE="$CROSS_COMPILE" -j"$JOBS"
cp "$UBOOT_DIR/spl/u-boot-spl.bin" "$OUT/u-boot-spl.bin"
cp "$UBOOT_DIR/u-boot.bin" "$OUT/u-boot.bin"

crc7() {
  local crc=0 b i fb
  for b in $(od -An -v -tu1); do
    for ((i = 7; i >= 0; i--)); do
      fb=$(( ((crc >> 6) & 1) ^ ((b >> i) & 1) ))
      crc=$(( (crc << 1) & 0x7f ))
      (( fb )) && crc=$(( crc ^ 0x09 ))
    done
  done
  echo "$crc"
}

log "uboot partition: BootROM NOR header, SPL at 0x800, its size at 0xfffc, proper at 0x10000"
SPL_SZ=$(stat -c%s "$OUT/u-boot-spl.bin")
PROPER_SZ=$(stat -c%s "$OUT/u-boot.bin")
[[ $SPL_SZ -le $((0x10000 - 0x800 - 4)) && $PROPER_SZ -le $((0x80000 - 0x10000)) ]] || {
  log "SPL $SPL_SZ B or proper $PROPER_SZ B does not fit the uboot partition"
  exit 5
}
SPL_CRC=$(crc7 < "$OUT/u-boot-spl.bin")
SPL_LEN=$((0x800 + SPL_SZ))
{
  printf '\x06\x05\x04\x03\x02\x55\xaa\x55\xaa'
  printf "$(printf '\\x%02x' "$SPL_CRC" 255 255 $((SPL_LEN & 255)) $((SPL_LEN >> 8)) 0 0 1 0 0 0)"
  head -c $((0x800 - 20)) /dev/zero
  cat "$OUT/u-boot-spl.bin"
  head -c $((0x10000 - 0x800 - SPL_SZ - 4)) /dev/zero | tr '\0' '\377'
  printf "$(printf '\\x%02x' $((SPL_SZ & 255)) $((SPL_SZ >> 8 & 255)) $((SPL_SZ >> 16 & 255)) 0)"
  cat "$OUT/u-boot.bin"
} > "$UBOOT_IMG"

aic8800_collect
build_livid
log "done: $KERNEL_IMG"
