// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <env.h>
#include <init.h>
#include <asm/global_data.h>
#include <asm/io.h>
#include <mach/x1600.h>

DECLARE_GLOBAL_DATA_PTR;

int board_early_init_f(void)
{
	clrbits_le32(X1600_CPM + CPM_CLKGR0, CLKGR0_UART2);
	x1600_mark(0x20);
	return 0;
}

int board_late_init(void)
{
	x1600_mark(0x30);
	if (!x1600_nor_boot())
		env_set("bootargs", "console=ttyS2,115200n8 earlycon livi.recovery");
	return 0;
}

void arch_preboot_os(void)
{
	x1600_mark(0x40);
	x1600_watchdog_stop();
}

int dram_init(void)
{
	gd->ram_size = 64 << 20;
	return 0;
}

int checkboard(void)
{
	puts("Board: LIVI Link X1600\n");
	return 0;
}
