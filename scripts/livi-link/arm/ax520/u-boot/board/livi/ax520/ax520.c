// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres

#include <init.h>
#include <asm/global_data.h>
#include <mach/ax520.h>

DECLARE_GLOBAL_DATA_PTR;

int dram_init(void)
{
	gd->ram_size = AX520_DRAM_SIZE;
	return 0;
}

int board_init(void)
{
	return 0;
}

int checkboard(void)
{
	puts("Board: LIVI Link AX520\n");
	return 0;
}
