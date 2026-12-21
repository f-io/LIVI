/* SPDX-License-Identifier: GPL-2.0-or-later */
/* SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres */

#ifndef __MACH_X1600_H__
#define __MACH_X1600_H__

#define X1600_CPM		((void __iomem *)0xb0000000)
#define X1600_TCU		((void __iomem *)0xb0002000)
#define X1600_OST		((void __iomem *)0xb2000000)
#define X1600_DDR_PHY		((void __iomem *)0xb3011000)
#define X1600_DDR_APB		((void __iomem *)0xb3012000)
#define X1600_DDRC		((void __iomem *)0xb34f0000)
#define X1600_EFUSE		((void __iomem *)0xb3540000)

#define CPM_CPCCR		0x00
#define CPM_CPAPCR		0x10
#define CPM_CPMPCR		0x14
#define CPM_CLKGR0		0x20
#define CPM_CLKGR1		0x28
#define CPM_DDRCDR		0x2c
#define CPM_SRBC		0xc4
#define CPM_DRCG		0xd0
#define CPM_CPCSR		0xd4

#define CLKGR0_DDR		(1u << 31)
#define CLKGR0_OST		(1 << 20)
#define CLKGR0_TCU		(1 << 18)
#define CLKGR0_UART2		(1 << 16)
#define CLKGR0_OTG		(1 << 3)
#define CLKGR0_SFC		(1 << 2)
#define CLKGR0_EFUSE		(1 << 1)
#define CLKGR1_INTC		(1 << 26)
#define SRBC_OTG_SR		(1 << 12)

#define X1600_EXTAL_HZ		24000000
#define X1600_OST_HZ		(X1600_EXTAL_HZ / 4)

#define X1600_SPL_STATUS	0x80001000
#define X1600_NOR_MAGIC		0x03040506

#define X1600_NOR_PROPER	0x10000
#define X1600_NOR_PROPER_SIZE	0x70000
#define X1600_NOR_KERNEL	0x80000
#define X1600_NOR_KERNEL_SIZE	0x400000
#define X1600_PROPER_LOAD	0xa3800000
#define X1600_PROPER_ENTRY	0x83800000
#define X1600_FIT_LOAD		0xa0800000
#define X1600_L1_SIZE		(16 << 10)
#define X1600_LINE_SIZE		32
#define CONFIG7_BTB_INV		(1 << 1)

#define X1600_SPL_MAGIC		0x4c495649
#define ST_STAGE_NOR_PROPER	8
#define X1600_LOG		0xa0010000
#define X1600_MARK		0xa0020000
#define X1600_BOOT_MODE		0xa0020004
#define X1600_LOG_SIZE		0x4000
#define X1600_LOG_MAGIC		0x4c4f4721

enum x1600_spl_status {
	ST_MAGIC,
	ST_STAGE,
	ST_CPAPCR,
	ST_CPMPCR,
	ST_CPCCR,
	ST_DDRCDR,
	ST_TRIM1,
	ST_CALIB_DONE,
	ST_CALIB_AL,
	ST_CALIB_AH,
	ST_DDRC_STATUS,
	ST_TIMEOUTS,
	ST_MEM_ERRORS,
	ST_MEM_FAIL_ADDR,
	ST_MEM_FAIL_DATA,
	ST_WORDS,
};

#define TIMEOUT_CPCCR		(1 << 0)
#define TIMEOUT_APLL		(1 << 1)
#define TIMEOUT_MPLL		(1 << 2)
#define TIMEOUT_DDRCDR		(1 << 3)
#define TIMEOUT_PHY_PLL		(1 << 4)
#define TIMEOUT_APB_PLL		(1 << 5)
#define TIMEOUT_DFI_INIT	(1 << 6)
#define TIMEOUT_CALIB		(1 << 7)
#define TIMEOUT_EFUSE		(1 << 8)
#define TIMEOUT_SFC		(1 << 9)
#define NOR_READ_FAILED		(1 << 10)
#define NOR_NO_FIT		(1 << 11)

#ifndef __ASSEMBLY__
#include <linux/types.h>

extern u32 *x1600_status;

void x1600_timer_start(void);
u64 x1600_ticks(void);
void x1600_udelay(u32 us);
int x1600_wait(void __iomem *reg, u32 mask, u32 value, u32 us);
void __noreturn x1600_usb_boot_reset(void);
void x1600_usb_boot_watchdog(u32 ticks);
void x1600_watchdog_stop(void);
#define x1600_mark(v)	(*(volatile u32 *)X1600_MARK = (v))
#define x1600_set_boot_mode(v)	(*(volatile u32 *)X1600_BOOT_MODE = (v))
#define x1600_nor_boot()	(*(volatile u32 *)X1600_BOOT_MODE == X1600_NOR_MAGIC)
void x1600_sdram_init(void);
void x1600_sfc_init(void);
int x1600_sfc_read(u32 offset, u32 *dst, u32 len);
void x1600_sfc_quad(void);
int x1600_sfc_read_verified(u32 offset, u32 *dst, u32 len);
#endif

#endif
