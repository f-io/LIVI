// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres

#include <init.h>
#include <spl.h>
#include <mach/ax520.h>

void board_init_f(ulong dummy)
{
	ax520_ddr_init();
	ax520_boot_proper();
}

u32 spl_boot_device(void)
{
	return BOOT_DEVICE_SPI;
}
