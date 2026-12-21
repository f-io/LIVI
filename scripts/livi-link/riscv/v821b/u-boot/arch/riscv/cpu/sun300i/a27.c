// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <asm/io.h>
#include <linux/delay.h>
#include <linux/string.h>
#include <linux/bitops.h>
#include "sun300i.h"

#define CPUX_POWER		((void __iomem *)0x4a011064)
#define CCU_A27_CLK		((void __iomem *)0x4a010588)
#define CCU_PLMT_CLK		((void __iomem *)0x42001010)
#define CCU_CPUX_AXI		((void __iomem *)0x4200107c)
#define CCU_CPUX_RESET		((void __iomem *)0x42001094)
#define CCU_CPUX_WDT_RESET	((void __iomem *)0x42001098)
#define CCU_BUS_GATE0		((void __iomem *)0x42001080)
#define CCU_BUS_RESET0		((void __iomem *)0x42001090)
#define CPUCFG_WFI_MODE		((void __iomem *)0x49100004)
#define CPUCFG_START		((void __iomem *)0x49100204)

#define A27_CLK_PLL_CPU		(BIT(31) | (4 << 24))
#define AXI_DIV2		(1 << 8)
#define AXI_DIV_MASK		(3 << 8)
#define CFG_MSGBOX_CLK		(BIT(7) | BIT(6))
#define CFG_MSGBOX_RESET	(BIT(28) | BIT(27))
#define CPUX_RESET		BIT(26)
#define UART0_BUS		BIT(15)

static void a27_start(ulong entry)
{
	asm volatile(".word 0x0030000b\n.word 0x0180000b" ::: "memory");

	setbits_le32(CPUX_POWER, BIT(8));
	writel(A27_CLK_PLL_CPU, CCU_A27_CLK);
	writel(BIT(31), CCU_PLMT_CLK);
	clrsetbits_le32(CCU_CPUX_AXI, AXI_DIV_MASK, AXI_DIV2 | CFG_MSGBOX_CLK);
	udelay(10);

	setbits_le32(CCU_CPUX_WDT_RESET, BIT(2));
	setbits_le32(CCU_CPUX_RESET, CFG_MSGBOX_RESET);
	writel(entry, CPUCFG_START);
	writel(0, CPUCFG_WFI_MODE);
	while (!readl(CPUCFG_START))
		;
	setbits_le32(CCU_CPUX_RESET, CPUX_RESET);
}

#define A27_TRAMP		((void *)0x83f00000)

extern char sun300i_a27_tramp[], sun300i_a27_args[], sun300i_a27_tramp_end[];

void __noreturn spl_opensbi_jump(ulong entry, ulong hartid, ulong fdt, ulong info)
{
	u32 *args = A27_TRAMP + (sun300i_a27_args - sun300i_a27_tramp);

	memcpy(A27_TRAMP, sun300i_a27_tramp, sun300i_a27_tramp_end - sun300i_a27_tramp);
	args[0] = fdt;
	args[1] = entry;
	memcpy(&args[2], (void *)info, 24);
	setbits_le32(CCU_BUS_GATE0, UART0_BUS);
	setbits_le32(CCU_BUS_RESET0, UART0_BUS);
	sun300i_rescue_disarm();
	a27_start((ulong)A27_TRAMP);
	for (;;)
		;
}
