// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <init.h>
#include <time.h>
#include <asm/io.h>
#include <linux/delay.h>
#include <mach/x1600.h>

#define OST_TCCR	0x00
#define OST_TCR		0x08
#define OST_T2CNTL	0x20
#define OST_T2CNTB	0x24
#define OST_TESR	0x34
#define OST_TECR	0x38

#define OST_PRESCALE_4	(1 << 2)
#define OST_CNT2_CLEAR	(1 << 1)
#define OST_CNT2_EN	(1 << 1)

#define TCU_TSCR	0x3c
#define WDT_TDR		0x00
#define WDT_TCER	0x04
#define TCU_TSSR	0x2c
#define TSSR_WDT	(1 << 16)
#define WDT_TCSR	0x0c
#define WDT_TCNT	0x08
#define TSCR_WDT	(1 << 16)
#define TCSR_RESET	(1 << 10 | 3 << 3 | 1 << 1)
#define CPM_SLPC	0xcc
#define SLPC_USB_BOOT	0x42575302

u32 *x1600_status = (u32 *)X1600_SPL_STATUS;

void x1600_timer_start(void)
{
	void __iomem *ost = (void __iomem *)X1600_OST;

	clrbits_le32(X1600_CPM + CPM_CLKGR0, CLKGR0_OST);
	writel(OST_CNT2_EN, ost + OST_TECR);
	writel(OST_PRESCALE_4, ost + OST_TCCR);
	writel(OST_CNT2_CLEAR, ost + OST_TCR);
	writel(OST_CNT2_EN, ost + OST_TESR);
}

u64 x1600_ticks(void)
{
	void __iomem *ost = (void __iomem *)X1600_OST;
	u32 low = readl(ost + OST_T2CNTL);
	u32 high = readl(ost + OST_T2CNTB);

	return ((u64)high << 32) | low;
}

void x1600_udelay(u32 us)
{
	u64 end = x1600_ticks() + (u64)us * (X1600_OST_HZ / 1000000);

	while (x1600_ticks() < end)
		;
}

int x1600_wait(void __iomem *reg, u32 mask, u32 value, u32 us)
{
	u64 end = x1600_ticks() + (u64)us * (X1600_OST_HZ / 1000000);

	while ((readl(reg) & mask) != value)
		if (x1600_ticks() >= end)
			return -1;
	return 0;
}

void x1600_usb_boot_watchdog(u32 ticks)
{
	clrbits_le32(X1600_CPM + CPM_CLKGR0, CLKGR0_TCU);
	writel(SLPC_USB_BOOT, X1600_CPM + CPM_SLPC);
	writel(TSCR_WDT, X1600_TCU + TCU_TSCR);
	writel(0, X1600_TCU + WDT_TCER);
	writel(TCSR_RESET, X1600_TCU + WDT_TCSR);
	writel(0, X1600_TCU + WDT_TCNT);
	writel(ticks, X1600_TCU + WDT_TDR);
	writel(1, X1600_TCU + WDT_TCER);
}

void x1600_watchdog_stop(void)
{
	writel(TSSR_WDT, X1600_TCU + TCU_TSSR);
	clrbits_le32(X1600_TCU + WDT_TCER, 1);
}

void __noreturn x1600_usb_boot_reset(void)
{
	x1600_usb_boot_watchdog(0x10);
	for (;;)
		;
}

#ifndef CONFIG_XPL_BUILD
int timer_init(void)
{
	x1600_timer_start();
	return 0;
}

unsigned long long get_ticks(void)
{
	return x1600_ticks();
}

ulong get_tbclk(void)
{
	return X1600_OST_HZ;
}

ulong get_timer(ulong base)
{
	return (ulong)(x1600_ticks() / (X1600_OST_HZ / 1000)) - base;
}

void __udelay(unsigned long usec)
{
	x1600_udelay(usec);
}
#endif
