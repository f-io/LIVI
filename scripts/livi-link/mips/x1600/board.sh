# X1600 + AIC8800D80: what the shared rootfs and bundle scripts (scripts/firmware) take from this board.
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
BOARD=x1600
source "$HERE/../common.sh"
source "$COMMON/aic8800.sh"

BUSYBOX=$USERSPACE/bin/busybox
HOSTAPD=$USERSPACE/usr/sbin/hostapd
LIVID=$OUT/livid

# The initramfs gets a small static busybox with only what the ways in, the switch to the rootfs and
# the provisioner use. The kernel budget has no room for the full one.
RESCUE_APPLETS="
  LFS BUSYBOX ASH SH_IS_ASH ASH_JOB_CONTROL ASH_ECHO ASH_PRINTF ASH_TEST ASH_CMDCMD ASH_OPTIMIZE_FOR_SIZE
  FEATURE_SH_MATH FEATURE_EDITING FEATURE_TAB_COMPLETION FEATURE_INSTALLER FEATURE_DEVPTS
  CTTYHACK SETSID STTY SWITCH_ROOT
  CAT CHMOD CP CUT DATE DD FEATURE_DD_IBS_OBS DF DIRNAME BASENAME DU ECHO ENV FALSE TRUE HEAD FEATURE_FANCY_HEAD TAIL LN LS MKDIR MV
  OD PRINTF RM SEQ SLEEP SYNC TEST TEST1 TEST2 TOUCH TR UNAME UPTIME WC MD5SUM SHA256SUM
  GREP SED AWK HEXDUMP XXD VI
  PS KILL KILLALL PKILL PGREP PIDOF FREE
  MOUNT UMOUNT DMESG FLASHCP FLASH_ERASEALL DEVMEM HALT REBOOT POWEROFF RX
  IFCONFIG FEATURE_IFCONFIG_STATUS BRCTL FEATURE_BRCTL_FANCY FEATURE_BRCTL_SHOW NC NC_SERVER TELNETD
  FEATURE_TELNETD_STANDALONE UDHCPD PING
"

# 16 MiB SPI-NOR (XTX XT25F128B): 512k uboot (SPL + proper), a kernel FIT slot, a squashfs rootfs, bootstate, the rest customer.
UBOOT_IMG=$OUT/livi-link-x1600-uboot.bin
KERNEL_IMG=$OUT/livi-link-x1600-kernel.fit
KERNEL_SIZE=$((0x00400000))
ROOTFS_IMG=$OUT/livi-link-x1600-rootfs.squashfs
ROOTFS_SIZE=$((0x00a00000))
BUNDLE=$OUT/livi-link-x1600.lfwb
BUNDLE_TARGET=x1600_aic8800d80
# MTD indices on this board: 1 = kernel, 2 = rootfs. Finalised with the flash layout.
BUNDLE_IMAGES=("1:$KERNEL_IMG" "2:$ROOTFS_IMG" "0:$UBOOT_IMG")

rootfs_payload() {
  local work=$1
  aic8800_rootfs "$work"
}
