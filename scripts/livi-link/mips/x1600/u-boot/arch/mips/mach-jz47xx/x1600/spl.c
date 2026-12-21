// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <cpu_func.h>
#include <init.h>
#include <asm/addrspace.h>
#include <asm/cacheops.h>
#include <asm/mipsregs.h>
#include <asm/io.h>
#include <mach/x1600.h>


#define PLL_FLAGS	(1 << 7 | 1 << 6 | 1)
#define PLL(m)		((m) << 20 | 1 << 14 | 1 << 11 | 1 << 8 | PLL_FLAGS)
#define PLL_ON		(1 << 3)

#define CPCCR_CE	(7 << 20)
#define CPCCR_EXTAL	(0x55u << 24)
#define CPCCR_DIV	(0 | 1 << 4 | 4 << 8 | 4 << 12 | 9 << 16)
#define CPCCR_SEL	(2u << 30 | 1 << 28 | 2 << 26 | 2 << 24)

#define MEMTEST_BASE	0xa0100000
#define MEMTEST_WORDS	(256 * 1024)
#define DRAM_SIZE	(64 << 20)

#define FDT_MAGIC_LE	0xedfe0dd0

static void pll_init(void)
{
	void __iomem *cpm = X1600_CPM;

	writel(CPCCR_EXTAL | CPCCR_CE, cpm + CPM_CPCCR);
	if (x1600_wait(cpm + CPM_CPCSR, 0xf0000007, 0xf0000000, 10000))
		x1600_status[ST_TIMEOUTS] |= TIMEOUT_CPCCR;

	writel(PLL(42), cpm + CPM_CPAPCR);
	if (x1600_wait(cpm + CPM_CPAPCR, PLL_ON, PLL_ON, 10000))
		x1600_status[ST_TIMEOUTS] |= TIMEOUT_APLL;
	writel(PLL(50), cpm + CPM_CPMPCR);
	if (x1600_wait(cpm + CPM_CPMPCR, PLL_ON, PLL_ON, 10000))
		x1600_status[ST_TIMEOUTS] |= TIMEOUT_MPLL;

	writel(CPCCR_EXTAL | CPCCR_CE | CPCCR_DIV, cpm + CPM_CPCCR);
	if (x1600_wait(cpm + CPM_CPCSR, 7, 0, 10000))
		x1600_status[ST_TIMEOUTS] |= TIMEOUT_CPCCR;
	writel(CPCCR_SEL | CPCCR_DIV, cpm + CPM_CPCCR);
	if (x1600_wait(cpm + CPM_CPCSR, 0xf0000000, 0xf0000000, 10000))
		x1600_status[ST_TIMEOUTS] |= TIMEOUT_CPCCR;

	x1600_status[ST_CPAPCR] = readl(cpm + CPM_CPAPCR);
	x1600_status[ST_CPMPCR] = readl(cpm + CPM_CPMPCR);
	x1600_status[ST_CPCCR] = readl(cpm + CPM_CPCCR);
}

static void note_fail(u32 addr, u32 data)
{
	if (!x1600_status[ST_MEM_ERRORS]++) {
		x1600_status[ST_MEM_FAIL_ADDR] = addr;
		x1600_status[ST_MEM_FAIL_DATA] = data;
	}
}

static void memtest(void)
{
	volatile u32 *p = (volatile u32 *)MEMTEST_BASE;
	u32 i, step;

	for (i = 0; i < MEMTEST_WORDS; i++)
		p[i] = i * 0x9e3779b9;
	for (i = 0; i < MEMTEST_WORDS; i++)
		if (p[i] != i * 0x9e3779b9)
			note_fail((u32)&p[i], p[i]);

	for (step = 4; step <= DRAM_SIZE / 2; step <<= 1)
		p[step / 4] = step;
	p[0] = 0x5a5aa5a5;
	for (step = 4; step <= DRAM_SIZE / 2; step <<= 1)
		if (p[step / 4] != step)
			note_fail((u32)&p[step / 4], p[step / 4]);
	if (p[0] != 0x5a5aa5a5)
		note_fail((u32)p, p[0]);
}

static void otg_release(void)
{
	setbits_le32(X1600_CPM + CPM_CLKGR0, CLKGR0_OTG);
	clrbits_le32(X1600_CPM + CPM_SRBC, SRBC_OTG_SR);
	clrbits_le32(X1600_CPM + CPM_CLKGR0, CLKGR0_OTG);
}

static void discard_lines(ulong start, u32 len)
{
	ulong addr;

	for (addr = start; addr < start + len; addr += X1600_LINE_SIZE) {
		mips_cache(HIT_INVALIDATE_D, (void *)addr);
		mips_cache(HIT_INVALIDATE_SD, (void *)addr);
	}
	__asm__ __volatile__("sync" ::: "memory");
}

static void flush_l1_all(void)
{
	ulong addr;
	u32 cfg7;

	for (addr = CKSEG0; addr < CKSEG0 + X1600_L1_SIZE; addr += X1600_LINE_SIZE)
		mips_cache(INDEX_WRITEBACK_INV_D, (void *)addr);
	__asm__ __volatile__("sync" ::: "memory");
	for (addr = CKSEG0; addr < CKSEG0 + X1600_L1_SIZE; addr += X1600_LINE_SIZE)
		mips_cache(INDEX_INVALIDATE_I, (void *)addr);
	readl((void __iomem *)CKSEG1);
	cfg7 = read_c0_config7();
	write_c0_config7(cfg7 | CONFIG7_BTB_INV);
	__asm__ __volatile__("ehb" ::: "memory");
}

static void boot_nor(void)
{
	u32 *fit = (u32 *)X1600_FIT_LOAD;
	u32 size;

	x1600_status[ST_STAGE] = 6;
	x1600_mark(0x01);
	x1600_usb_boot_watchdog(20480);
	x1600_sfc_init();
	x1600_sfc_quad();
	x1600_mark(0x02);
	if (x1600_sfc_read_verified(X1600_NOR_PROPER, (u32 *)X1600_PROPER_LOAD, X1600_NOR_PROPER_SIZE) ||
	    x1600_sfc_read_verified(X1600_NOR_KERNEL, fit, 64)) {
		x1600_status[ST_TIMEOUTS] |= NOR_READ_FAILED;
		x1600_mark(0x0e);
		return;
	}

	x1600_status[ST_STAGE] = 7;
	x1600_mark(0x03);
	size = (swab32(fit[1]) + 3) & ~3;
	if (fit[0] != FDT_MAGIC_LE || size > X1600_NOR_KERNEL_SIZE) {
		x1600_status[ST_TIMEOUTS] |= NOR_NO_FIT;
		x1600_mark(0x0f);
		return;
	}
	x1600_mark(0x04);
	if (x1600_sfc_read_verified(X1600_NOR_KERNEL, fit, size)) {
		x1600_status[ST_TIMEOUTS] |= NOR_READ_FAILED;
		x1600_mark(0x0e);
		return;
	}

	x1600_status[ST_STAGE] = ST_STAGE_NOR_PROPER;
	x1600_set_boot_mode(X1600_NOR_MAGIC);
	x1600_mark(0x10);
	x1600_usb_boot_watchdog(5120);
	discard_lines(X1600_PROPER_ENTRY, X1600_NOR_PROPER_SIZE);
	discard_lines(CKSEG0ADDR(X1600_FIT_LOAD), size);
	flush_l1_all();
	((void (*)(void))X1600_PROPER_ENTRY)();
}

void board_init_f(ulong dummy)
{
	int i;
	bool nor = readl((void __iomem *)X1600_SPL_STATUS) == X1600_NOR_MAGIC;

	for (i = 0; i < ST_WORDS; i++)
		x1600_status[i] = 0;
	x1600_status[ST_MAGIC] = X1600_SPL_MAGIC;
	write_c0_status(read_c0_status() & ~ST0_IE);

	x1600_watchdog_stop();
	x1600_timer_start();
	x1600_status[ST_STAGE] = 1;
	pll_init();
	x1600_status[ST_STAGE] = 2;
	x1600_sdram_init();
	x1600_status[ST_STAGE] = 3;
	memtest();
	x1600_status[ST_STAGE] = 4;
	otg_release();
	x1600_set_boot_mode(0);
	x1600_status[ST_STAGE] = 5;
	if (nor) {
		boot_nor();
		x1600_usb_boot_reset();
	}
}
