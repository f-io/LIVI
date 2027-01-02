/* SPDX-License-Identifier: GPL-2.0-or-later */
/* SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres */

#ifndef __MACH_AX520_H__
#define __MACH_AX520_H__

/* MMIO bases, reverse-engineered from the vendor muboot SPL (see ~/Dev/Claude/ax520-flash/). */
#define AX520_DDRC		0x01100000	/* DesignWare uMCTL2 */
#define AX520_DDR_PHY		0x01110000
#define AX520_WDT		0x011a0000
#define AX520_SYSCON		0x09000000
#define AX520_CGU		0x09002000
#define AX520_RESET		0x09004000
#define AX520_SYSCNT		0x0b600000	/* ARM system counter */
#define AX520_UART0		0x090a0000	/* snps,dw-apb-uart */
#define AX520_SFC		0x00300000	/* snps,dw-apb-ssi, SPI-NOR */

/* Watchdog, as the vendor SPL uses it (key gates writes). */
#define AX520_WDT_LOCK		0x00
#define AX520_WDT_LOAD		0x08
#define AX520_WDT_ENABLE	0x10
#define AX520_WDT_KEY		0x5ada7200

/* DRAM: base 0x10000000, 64 MiB (env mem=0x3bffff8). U-Boot proper runs in DRAM. */
#define AX520_DRAM_BASE		0x10000000
#define AX520_DRAM_SIZE		(64 << 20)

#ifndef __ASSEMBLY__
void ax520_ddr_init(void);
void ax520_boot_proper(void);
#endif

#endif
