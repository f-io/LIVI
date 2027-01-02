// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres

#include <cpu_func.h>
#include <asm/io.h>
#include <mach/ax520.h>

void reset_cpu(void)
{
	writel(AX520_WDT_KEY, AX520_WDT + AX520_WDT_LOCK);
	writel(1, AX520_WDT + AX520_WDT_LOAD);
	writel(1, AX520_WDT + AX520_WDT_ENABLE);
	for (;;)
		;
}

void enable_caches(void)
{
	icache_enable();
	dcache_enable();
}
