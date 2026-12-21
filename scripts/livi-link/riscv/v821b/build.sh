#!/usr/bin/env bash
# Order: ../../../firmware/build-userspace.sh <this dir>, build.sh, ../../../firmware/build-rootfs.sh <this dir>,
# ../../../firmware/pack-bundle.sh <this dir>.
set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/board.sh"
: ${KBUILD_BUILD_USER:=LIVI}
: ${KBUILD_BUILD_HOST:=Link}
export KBUILD_BUILD_USER KBUILD_BUILD_HOST

FIT_IMG=$OUT/livi-link-v821b.itb
SPL_IMG=$OUT/livi-link-v821b-mtd0.bin

[[ -x $USERSPACE/rescue/busybox ]] || { log "no rescue/busybox at $USERSPACE, run build-userspace.sh first"; exit 1; }
fetch_kernel

log "apply kernel patches (Andes MMU erratum and cache, V821 platform and driver hooks, MMC, USB PHY and musb, spidev for the LED, uncached DMA alias, console without input)"
apply_patches "$COMMON/patches/linux" "$KDIR"
apply_patches "$HERE/kernel-patches" "$KDIR"

log "install the V821 sources (clocks, pins, flash controller, SoC dtsi) and the board DTS"
cp -r "$HERE/kernel/." "$KDIR/"
DTS_DIR=$KDIR/arch/riscv/boot/dts/allwinner
cp -f "$HERE/sun300i-v821b-livi-link.dts" "$DTS_DIR/"
grep -q 'sun300i-v821b-livi-link.dtb' "$DTS_DIR/Makefile" \
  || echo 'dtb-$(CONFIG_ARCH_SUNXI) += sun300i-v821b-livi-link.dtb' >> "$DTS_DIR/Makefile"

aic8800_install

INITRAMFS_LIST=$OUT/initramfs.list
initramfs_common "$USERSPACE/rescue/busybox" > "$INITRAMFS_LIST"
check_initramfs_scripts "$INITRAMFS_LIST"

log "make allnoconfig"
cd "$KDIR"
make ARCH=riscv allnoconfig >/dev/null

# The console is SBI since OpenSBI owns uart0. clk_ignore_unused keeps its clock running, and
# noinput stops a UART that hears its own TX from feeding every line back.
log "layer the LIVI V821B config onto allnoconfig"
./scripts/config \
  --enable NONPORTABLE \
  --enable ARCH_RV32I \
  --disable ARCH_RV64I \
  --enable MMU \
  --enable ARCH_SUNXI \
  --disable ERRATA_THEAD_CMO \
  --enable ARCH_SUNXI_V821 \
  --disable SUN20I_D1_CCU \
  --disable SUN20I_D1_R_CCU \
  --disable PINCTRL_SUN20I_D1 \
  --disable SUN6I_RTC_CCU \
  --disable SUN8I_DE2_CCU \
  --disable SUNXI_SRAM \
  --enable ERRATA_ANDES \
  --enable ANDES_CACHE \
  --enable FPU \
  --enable RISCV_ISA_C \
  --disable RISCV_ISA_ZICBOM \
  --disable RISCV_ISA_ZICBOZ \
  --disable RISCV_ISA_V \
  --disable RISCV_ISA_ZAWRS \
  --disable RISCV_ISA_ZBA \
  --disable RISCV_ISA_ZBB \
  --disable RISCV_ISA_ZBC \
  --disable RISCV_ISA_ZBKB \
  --disable SMP \
  --enable PREEMPT \
  --enable CC_OPTIMIZE_FOR_SIZE \
  --enable RISCV_SBI \
  --enable RISCV_SBI_V01 \
  --enable HVC_RISCV_SBI \
  --enable SERIAL_EARLYCON_RISCV_SBI \
  --enable CMDLINE_EXTEND \
  --set-str CMDLINE "earlycon=sbi console=hvc0 hvc_riscv_sbi.noinput=1 clk_ignore_unused rdinit=/init" \
  --enable MODULES \
  --enable MODULE_UNLOAD \
  --enable EXPERT \
  --disable IO_URING \
  --disable VT \
  --disable INPUT \
  --disable ETHERNET \
  --disable NET_NS \
  --disable ETHTOOL_NETLINK \
  --disable NET_RX_BUSY_POLL \
  --disable NET_PTP_CLASSIFY \
  --enable IPV6 \
  --disable IPV6_SIT \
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
  --enable BINFMT_ELF \
  --enable BINFMT_SCRIPT \
  --enable PROC_FS \
  --enable PROC_SYSCTL \
  --enable SYSFS \
  --enable TMPFS \
  --enable DEVTMPFS \
  --enable CONFIGFS_FS \
  --enable BLK_DEV_INITRD \
  --enable INITRAMFS_COMPRESSION_NONE \
  --set-str INITRAMFS_SOURCE "$INITRAMFS_LIST" \
  \
  --enable TTY \
  --enable UNIX98_PTYS \
  --enable SERIAL_EARLYCON \
  \
  --enable COMMON_CLK \
  --enable SUN300I_V821_CCU \
  --enable SUN300I_V821_AON_CCU \
  --enable RESET_CONTROLLER \
  --enable PINCTRL \
  --enable PINCTRL_SUN300I_V821B \
  --enable GPIOLIB \
  --enable GPIO_SYSFS \
  --enable REGULATOR \
  --enable REGULATOR_FIXED_VOLTAGE \
  \
  --enable MTD \
  --enable MTD_BLOCK \
  --enable MTD_CHAR \
  --enable MTD_OF_PARTS \
  --enable MTD_SPI_NOR \
  --disable MTD_SPI_NOR_USE_4K_SECTORS \
  --enable SPI \
  --enable SPI_MEM \
  --enable SPI_SUN300I_SPIF \
  --enable SPI_SUN6I \
  --enable SPI_SPIDEV \
  --enable I2C \
  --enable I2C_CHARDEV \
  --enable I2C_MV64XXX \
  --enable MISC_FILESYSTEMS \
  --enable SQUASHFS \
  --enable SQUASHFS_XZ \
  \
  --enable MMC \
  --enable MMC_SUNXI \
  --enable PWRSEQ_SIMPLE \
  \
  --enable POWER_SUPPLY \
  --enable EXTCON \
  --enable USB_SUPPORT \
  --enable USB_PHY \
  --enable NOP_USB_XCEIV \
  --enable GENERIC_PHY \
  --enable PHY_SUN4I_USB \
  --enable USB_MUSB_HDRC \
  --enable USB_MUSB_GADGET \
  --enable USB_MUSB_SUNXI \
  --enable USB_GADGET \
  --enable USB_LIBCOMPOSITE \
  --enable USB_CONFIGFS \
  --enable USB_CONFIGFS_NCM \
  --enable USB_CONFIGFS_ACM \
  \
  --enable NET \
  --enable INET \
  --enable PACKET \
  --enable UNIX \
  --enable BRIDGE \
  --disable BRIDGE_IGMP_SNOOPING \
  --enable NETDEVICES \
  $(aic8800_config) \
  \
  --enable DEBUG_KERNEL \
  --enable DEBUG_FS \
  --enable DEVMEM \
  --disable STRICT_DEVMEM \
  --enable MAGIC_SYSRQ \
  --set-val CONSOLE_LOGLEVEL_DEFAULT 8

make ARCH=riscv CROSS_COMPILE="$CROSS_COMPILE" olddefconfig

# A symbol with an unmet dependency is dropped silently, so the ones this board needs are checked.
for s in ARCH_RV32I ARCH_SUNXI_V821 ERRATA_ANDES ANDES_CACHE RISCV_DMA_NONCOHERENT RISCV_TIMER HVC_RISCV_SBI \
         SUN300I_V821_CCU SUN300I_V821_AON_CCU PINCTRL_SUN300I_V821B \
         SPI_SUN300I_SPIF MTD_SPI_NOR MTD_OF_PARTS SQUASHFS MMC_SUNXI PHY_SUN4I_USB \
         USB_MUSB_SUNXI USB_CONFIGFS_NCM SPI_SUN6I SPI_SPIDEV I2C_MV64XXX BLK_DEV_INITRD \
         CFG80211 BT AIC_WLAN_SUPPORT; do
  grep -q "^CONFIG_$s=y" .config || { log "CONFIG_$s did not end up =y"; exit 3; }
done

log "make Image dtbs modules (-j$JOBS)"
make ARCH=riscv CROSS_COMPILE="$CROSS_COMPILE" -j"$JOBS" Image dtbs modules

IMG=$KDIR/arch/riscv/boot/Image
DTB=$DTS_DIR/sun300i-v821b-livi-link.dtb
[[ -f $IMG && -f $DTB ]] || { log "build did not produce Image + DTB"; exit 4; }
log "Image: $(stat -c%s "$IMG") B   DTB: $(stat -c%s "$DTB") B"

aic8800_collect

SBI_REV=0c76bec3a21a3f0b49a59755367f7c159d740984
SBI_SHA=e8ba2b51c2ac606a1f3d47687eb3d244126ac2d41c1e30c1636f3a7605054226
SBI_DIR=$TOP/opensbi-$SBI_REV
log "OpenSBI (${SBI_REV:0:12}, the first with mstatush only on harts that have it)"
fetch "https://github.com/riscv-software-src/opensbi/archive/$SBI_REV.tar.gz" "$TOP/opensbi-$SBI_REV.tar.gz" "$SBI_SHA"
rm -rf "$SBI_DIR"
tar -xzf "$TOP/opensbi-$SBI_REV.tar.gz" -C "$TOP"
make -C "$SBI_DIR" -s CROSS_COMPILE="$CROSS_COMPILE" -j"$JOBS" PLATFORM=generic PLATFORM_RISCV_XLEN=32 \
  PLATFORM_RISCV_ISA=rv32imac_zicsr_zifencei PLATFORM_RISCV_ABI=ilp32 FW_TEXT_START=0x83f80000
SBI_BIN=$SBI_DIR/build/platform/generic/firmware/fw_dynamic.bin

UBOOT_REV=5508406582f6f7120dce0c4b3059819a41788db2
UBOOT_SHA=9af5655e09851ece729f4bcdf36ab0c3617dbbbd2ea9f54afa3e1b01b1d589d9
UBOOT_DIR=$TOP/u-boot-$UBOOT_REV
log "U-Boot v2026.10 (${UBOOT_REV:0:12}) with the V821B SPL"
fetch "https://github.com/u-boot/u-boot/archive/$UBOOT_REV.tar.gz" "$TOP/u-boot-$UBOOT_REV.tar.gz" "$UBOOT_SHA"
rm -rf "$UBOOT_DIR"
tar -xzf "$TOP/u-boot-$UBOOT_REV.tar.gz" -C "$TOP"
cp -r "$HERE/u-boot/." "$UBOOT_DIR/"
patch -d "$UBOOT_DIR" -p1 -s < "$HERE/u-boot.patch"
make -C "$UBOOT_DIR" -s CROSS_COMPILE="$CROSS_COMPILE" livi_link_v821b_defconfig
SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-0}" make -C "$UBOOT_DIR" -s CROSS_COMPILE="$CROSS_COMPILE" -j"$JOBS" PLATFORM_LIBGCC= spl/u-boot-spl.bin
MKIMAGE=$UBOOT_DIR/tools/mkimage
"$MKIMAGE" -T sunxi_egon -A riscv -d "$UBOOT_DIR/spl/u-boot-spl.bin" "$SPL_IMG" >/dev/null
log "SPL: $(stat -c%s "$SPL_IMG") B"

log "FIT for mtd1 and mtd2: OpenSBI, kernel and DTB"
FIT_DIR=$OUT/fit
rm -rf "$FIT_DIR" && mkdir -p "$FIT_DIR"
cp "$SBI_BIN" "$IMG" "$FIT_DIR/"
cp "$DTB" "$FIT_DIR/board.dtb"
cat > "$FIT_DIR/livi-link-v821b.its" <<ITS
/dts-v1/;
/ {
	description = "LIVI Link V821B";
	#address-cells = <1>;
	images {
		opensbi {
			description = "OpenSBI";
			data = /incbin/("fw_dynamic.bin");
			type = "firmware";
			arch = "riscv";
			os = "opensbi";
			compression = "none";
			load = <0x83f80000>;
			entry = <0x83f80000>;
		};
		kernel {
			description = "Linux";
			data = /incbin/("Image");
			type = "kernel";
			arch = "riscv";
			os = "linux";
			compression = "none";
			load = <0x80000000>;
			entry = <0x80000000>;
		};
		fdt {
			description = "LIVI Link V821B";
			data = /incbin/("board.dtb");
			type = "flat_dt";
			arch = "riscv";
			compression = "none";
		};
	};
	configurations {
		default = "conf";
		conf {
			description = "LIVI Link V821B";
			firmware = "opensbi";
			loadables = "kernel";
			fdt = "fdt";
		};
	};
};
ITS
( cd "$FIT_DIR" && PATH="$KDIR/scripts/dtc:$PATH" "$MKIMAGE" -E -f livi-link-v821b.its "$FIT_IMG" >/dev/null )
FIT_SZ=$(stat -c%s "$FIT_IMG")
log "FIT: $FIT_SZ B, mtd1 and mtd2 $((2 * BOOT_SIZE)) B, free $((2 * BOOT_SIZE - FIT_SZ)) B"
[[ $FIT_SZ -le $((2 * BOOT_SIZE)) ]] || { log "FIT overflows mtd1 and mtd2 by $((FIT_SZ - 2 * BOOT_SIZE)) B"; exit 5; }
head -c "$BOOT_SIZE" "$FIT_IMG" > "$OUT/livi-link-v821b-mtd1.bin"
tail -c "+$((BOOT_SIZE + 1))" "$FIT_IMG" > "$OUT/livi-link-v821b-mtd2.bin"

build_livid
