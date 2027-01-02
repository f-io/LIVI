// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres

#include <init.h>
#include <hang.h>
#include <cpu_func.h>
#include <time.h>
#include <div64.h>
#include <asm/io.h>
#include <linux/bitops.h>
#include <linux/delay.h>
#include <linux/errno.h>
#include <linux/kernel.h>
#include <linux/types.h>
#include <mach/ax520.h>

#define POLL_LIMIT 1000000

static void say(const char *msg)
{
	while (*msg)
	{
		unsigned int n = POLL_LIMIT;

		while (!(readl(AX520_UART0 + 0x14) & BIT(5)) && --n)
			;
		if (!n)
			return;
		writel((u8)*msg++, AX520_UART0);
	}
}

static void say_hex(u32 value)
{
	static const char digits[] = "0123456789abcdef";
	char out[] = "0x00000000";
	int i;

	for (i = 9; i >= 2; i--)
	{
		out[i] = digits[value & 15];
		value >>= 4;
	}
	say(out);
}

static void uart_reclock(void)
{
	u32 div;

	writel(0x83, AX520_UART0 + 0x0c);
	div = (((readl(AX520_UART0 + 0x04) & 0xff) << 8) | (readl(AX520_UART0) & 0xff)) * 4;
	writel(div & 0xff, AX520_UART0);
	writel((div >> 8) & 0xff, AX520_UART0 + 0x04);
	writel(0x03, AX520_UART0 + 0x0c);
}

enum ax520_op_type
{
	OP_WRITE,
	OP_RMW,
	OP_DELAY,
	OP_POLL,
};

struct ax520_regop
{
	enum ax520_op_type op;
	u32 addr, val, mask, limit;
};

#define AX520_WRITE(a, v) {OP_WRITE, a, v, 0, 0}
#define AX520_RMW(a, m, v) {OP_RMW, a, v, m, 0}
#define AX520_DELAY(us) {OP_DELAY, 0, us, 0, 0}
#define AX520_POLL(a, m, v, n) {OP_POLL, a, v, m, n}

#include "ax520-regops.h"

struct ax520_ddr_diag
{
	u32 rate;
	unsigned int count;
	struct
	{
		u32 us, required, elapsed;
	} sample[4];
};

static int early_timer_start(struct ax520_ddr_diag *diag)
{
	u64 first;
	unsigned int n;

	setbits_le32(AX520_SYSCNT, 0x1); /* CNTCR.EN */
	asm volatile("mcr p15, 0, %0, c14, c0, 0" : : "r"(CONFIG_COUNTER_FREQUENCY));
	timer_init();
	diag->rate = get_tbclk();
	if (!diag->rate)
		diag->rate = CONFIG_COUNTER_FREQUENCY;
	first = get_ticks();
	for (n = POLL_LIMIT; n; n--)
		if (get_ticks() != first)
			return 0;
	say("ax520 SPL: ARM counter not advancing\r\n");
	return -ETIMEDOUT;
}

static int ddr_delay(struct ax520_ddr_diag *diag, u32 us)
{
	u64 start, elapsed, want;
	unsigned int n;

	if (!diag || diag->count >= ARRAY_SIZE(diag->sample))
		return -EINVAL;
	/* Round up and add a tick for the unknown phase of the first sample. */
	want = 1 + lldiv((u64)diag->rate * us + 999999, 1000000);
	if (!us || want > 0xffffffff)
		return -EINVAL;

	start = get_ticks();
	for (n = POLL_LIMIT; n; n--)
	{
		elapsed = get_ticks() - start;
		if (elapsed >= want)
		{
			diag->sample[diag->count].us = us;
			diag->sample[diag->count].required = want;
			diag->sample[diag->count].elapsed = min_t(u64, elapsed, 0xffffffff);
			diag->count++;
			return 0;
		}
	}
	return -ETIMEDOUT;
}

static int run_ops(const struct ax520_regop *ops, size_t count, struct ax520_ddr_diag *diag)
{
	size_t i;

	for (i = 0; i < count; i++)
	{
		const struct ax520_regop *p = &ops[i];
		u32 n, last = 0;
		int ret;

		switch (p->op)
		{
		case OP_WRITE:
			writel(p->val, p->addr);
			break;
		case OP_RMW:
			clrsetbits_le32(p->addr, p->mask, p->val);
			break;
		case OP_DELAY:
			ret = ddr_delay(diag, p->val);
			if (ret)
			{
				say("ax520 SPL: DDR delay failed step=");
				say_hex(i);
				say("\r\n");
				return ret;
			}
			break;
		case OP_POLL:
			for (n = p->limit; n; n--)
			{
				last = readl(p->addr);
				if ((last & p->mask) == p->val)
					break;
			}
			if (!n)
			{
				say("ax520 SPL: DDR poll timeout step=");
				say_hex(i);
				say(" addr=");
				say_hex(p->addr);
				say(" last=");
				say_hex(last);
				say("\r\n");
				return -ETIMEDOUT;
			}
			break;
		}
	}
	return 0;
}

static void wdt_off(void)
{
	writel(0x5ada7200, AX520_WDT + 0x00);
	writel(0x0, AX520_WDT + 0x10);
	writel(0x1, AX520_WDT + 0x00);
}

static void early_init(void)
{
	setbits_le32(0x0900003c, 0x380000);
	clrbits_le32(0x09000034, 0xe00);
	setbits_le32(0x0900003c, 0x20000);
	writel(0x18, 0x09000038);
	writel(0x33, 0x09000080);
	writel(0x10271440, 0x0900008c);
	setbits_le32(0x09000014, 0x200);
	setbits_le32(0x0900001c, 0x2);
	setbits_le32(0x09000018, 0x80000000);
	setbits_le32(0x09000034, 0x40);
	setbits_le32(0x09003040, 0x1f80);
	setbits_le32(0x09003060, 0x1f80);
	writel(readl(0x09000154) + 0xfff8000, 0x09000154);
	clrbits_le32(0x09001014, 0xf00);
}

void ax520_ddr_init(void)
{
	struct ax520_ddr_diag diag = {0};
	u32 save;

	wdt_off();
	early_init();
	say("ax520 SPL: DDR2/64 MiB bring-up\r\n");
	if (run_ops(ax520_clk_ops, ARRAY_SIZE(ax520_clk_ops), NULL))
		hang();
	writel(0x80000008, 0x090020a4);
	setbits_le32(0x09000064, 0x1);
	writel(0x10271440, 0x0900008c);
	uart_reclock();
	say("ax520 SPL: clock sequence done\r\n");
	if (early_timer_start(&diag))
		hang();
	if (run_ops(ax520_ddr_ops, ARRAY_SIZE(ax520_ddr_ops), &diag))
	{
		say("ax520 SPL: DDR init failed\r\n");
		hang();
	}

	/* Minimal DRAM sanity check at the base. */
	save = readl(AX520_DRAM_BASE);
	writel(0x55aa55aa, AX520_DRAM_BASE);
	if (readl(AX520_DRAM_BASE) != 0x55aa55aa)
	{
		say("ax520 SPL: DRAM readback failed\r\n");
		hang();
	}
	writel(save, AX520_DRAM_BASE);
	say("ax520 SPL: DDR up\r\n");

	writel(readl(0x09000160), 0x09000100);
}

#define SFC_CTRLR0	0x00
#define SFC_CTRLR1	0x04
#define SFC_SSIENR	0x08
#define SFC_SER		0x10
#define SFC_BAUDR	0x14
#define SFC_RXFLR	0x24
#define SFC_DR		0x60

#define PROPER_NOR_OFF	0x30000
#define PROPER_LOAD	0x12000000
#define PROPER_SIZE	0x50000
#define PROPER_FIRST	0xea0000b8

static int spi_read_chunk(u32 cr0, u32 off, u8 *dst, u32 n)
{
	u32 got = 0, limit = 40000000;

	writel(0, AX520_SFC + SFC_SSIENR);
	writel(cr0, AX520_SFC + SFC_CTRLR0);
	writel(n - 1, AX520_SFC + SFC_CTRLR1);
	writel(0x22, AX520_SFC + SFC_BAUDR);
	writel(0, AX520_SFC + SFC_SER);
	writel(1, AX520_SFC + SFC_SSIENR);
	writel(0x03, AX520_SFC + SFC_DR);
	writel((off >> 16) & 0xff, AX520_SFC + SFC_DR);
	writel((off >> 8) & 0xff, AX520_SFC + SFC_DR);
	writel(off & 0xff, AX520_SFC + SFC_DR);
	writel(1, AX520_SFC + SFC_SER);
	while (got < n && --limit)
		if (readl(AX520_SFC + SFC_RXFLR))
			dst[got++] = readl(AX520_SFC + SFC_DR);
	writel(0, AX520_SFC + SFC_SER);
	return got == n ? 0 : -1;
}

static int spi_read(u32 cr0, u32 off, u8 *dst, u32 len)
{
	while (len)
	{
		u32 n = len > 0x8000 ? 0x8000 : len;

		if (spi_read_chunk(cr0, off, dst, n))
			return -1;
		off += n;
		dst += n;
		len -= n;
	}
	return 0;
}

static void mmu_on(void)
{
	volatile u32 *pt = (volatile u32 *)0x10004000;
	u32 i, sctlr, actlr;

	asm volatile("mrc p15, 0, %0, c1, c0, 1" : "=r"(actlr));
	actlr |= (1 << 6); /* Cortex-A7 SMP: enable coherency before caches/MMU */
	asm volatile("mcr p15, 0, %0, c1, c0, 1\n"
		     "isb\n"
		     :
		     : "r"(actlr)
		     : "memory");

	for (i = 0; i < 4096; i++)
	{
		u32 normal = (i == 0x070) || (i >= 0x100 && i < 0x140);

		pt[i] = (i << 20) | (normal ? 0xc1e : 0xc12);
	}
	asm volatile(
		"mcr p15, 0, %0, c2, c0, 2\n"
		"mcr p15, 0, %1, c2, c0, 0\n"
		"mcr p15, 0, %2, c3, c0, 0\n"
		"mcr p15, 0, %3, c8, c7, 0\n"
		"dsb\n"
		"isb\n"
		:
		: "r"(0), "r"(0x10004000u | 0x59), "r"(0xffffffffu), "r"(0)
		: "memory");
	asm volatile("mrc p15, 0, %0, c1, c0, 0" : "=r"(sctlr));
	sctlr |= 0x00001001; /* MMU + I-cache */
	asm volatile("mcr p15, 0, %0, c1, c0, 0\n"
		     "isb\n"
		     :
		     : "r"(sctlr)
		     : "memory");
}

void ax520_boot_proper(void)
{
	u8 *dst = (u8 *)PROPER_LOAD;
	u32 cr0 = 0x70300;

	setbits_le32(0x09000028, 0x08080000);
	clrbits_le32(0x09004000, 0x08002000);
	setbits_le32(0x09004000, 0x2000);
	setbits_le32(0x09004000, 0x08000000);
	clrsetbits_le32(0x09002054, 0, 0x780);
	setbits_le32(0x01180020, 0x20000);
	setbits_le32(0x01180004, 0x200000);

	spi_read_chunk(cr0, PROPER_NOR_OFF, dst, 4);
	if (*(u32 *)dst != PROPER_FIRST)
	{
		say("ax520 SPL: SPI read mismatch\r\n");
		hang();
	}
	say("ax520 SPL: loading proper\r\n");
	if (spi_read(cr0, PROPER_NOR_OFF, dst, PROPER_SIZE))
	{
		say("ax520 SPL: SPI read failed\r\n");
		hang();
	}
	mmu_on();
	invalidate_icache_all();
	say("ax520 SPL: jump proper\r\n");
	((void (*)(void))PROPER_LOAD)();
}
