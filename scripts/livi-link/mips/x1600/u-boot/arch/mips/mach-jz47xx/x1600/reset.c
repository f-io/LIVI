// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <membuf.h>
#include <asm/global_data.h>
#include <asm/io.h>
#include <mach/x1600.h>

DECLARE_GLOBAL_DATA_PTR;

void __noreturn x1600_rom_return(void);

void _machine_restart(void)
{
	u32 *hdr = (u32 *)X1600_LOG;
	char *log = (char *)(hdr + 2);
	int len = 0;

#if CONFIG_IS_ENABLED(CONSOLE_RECORD)
	len = membuf_get((struct membuf *)&gd->console_out, log, X1600_LOG_SIZE - 8);
#endif
	hdr[1] = len;
	hdr[0] = X1600_LOG_MAGIC;
	if (x1600_nor_boot())
		x1600_usb_boot_reset();
	x1600_rom_return();
}
