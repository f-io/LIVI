// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <asm/io.h>
#include <linux/bitops.h>
#include <linux/delay.h>
#include "sun300i.h"

#define AON_CCU(x)		((void __iomem *)(0x4a010000 + (x)))
#define PLL_CPU			AON_CCU(0x000)
#define PLL_PERI		AON_CCU(0x020)
#define AHB_CLK			AON_CCU(0x500)
#define APB_CLK			AON_CCU(0x504)
#define APB_SPC_CLK		AON_CCU(0x580)
#define E907_CLK		AON_CCU(0x584)

#define PLL_ENABLE		BIT(31)
#define PLL_LDO			BIT(30)
#define PLL_LOCK_ENABLE		BIT(29)
#define PLL_LOCKED		BIT(28)
#define PLL_OUTPUT		BIT(27)
#define PLL_LOCK_TIME		(3 << 24)
#define PLL_FACTORS		GENMASK(15, 0)
#define PLL_RUNNING		(PLL_ENABLE | PLL_LOCKED | PLL_OUTPUT)

#define PLL_CPU_960M		0x2f04
#define PLL_PERI_3072M		0xbf04

#define MUX(x)			((x) << 24)
#define DIV(x)			((x) - 1)

static void pll_start(void __iomem *pll, u32 factors)
{
	u32 val = PLL_LDO | PLL_LOCK_TIME | factors;

	if ((readl(pll) & (PLL_RUNNING | PLL_FACTORS)) == (PLL_RUNNING | factors))
		return;
	writel(val, pll);
	udelay(5);
	val |= PLL_ENABLE | PLL_LOCK_ENABLE;
	writel(val, pll);
	while (!(readl(pll) & PLL_LOCKED))
		;
	udelay(20);
	writel(val | PLL_OUTPUT, pll);
}

void sun300i_clock_init(void)
{
	writel(0, E907_CLK);
	pll_start(PLL_CPU, PLL_CPU_960M);
	pll_start(PLL_PERI, PLL_PERI_3072M);
	writel(MUX(1) | DIV(4), AHB_CLK);
	writel(MUX(1) | DIV(4), APB_CLK);
	writel(MUX(3), APB_SPC_CLK);
	writel(MUX(6), E907_CLK);
	udelay(10);
}
