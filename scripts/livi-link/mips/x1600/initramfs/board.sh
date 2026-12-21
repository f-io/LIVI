# X1600: what the shared initramfs init (firmware/initramfs/init) does on this board.
BOARD_NAME="LIVI Link X1600"
RESCUE_USB_DELAY=0

devmem 0x100000cc 32 0

board_rescue() { :; }

board_help() {
	cat <<'EOT'

no rootfs taken over. The console is on UART2 (ttyS2), the shell is 10.10.10.1 (telnet :23, :2323)
over USB-NCM. Tools:
  net-up [ncm|acm]  USB gadget, one function at a time, net-down first to switch
  nc -l -p 9000 > /tmp/f   receive a file over the network
  flashcp / flash_eraseall  write and erase an MTD partition (cat /proc/mtd)
  devmem ADDR       read a register
  dmesg, /proc/mtd, /sys/kernel/debug
EOT
}
