/* SPDX-License-Identifier: GPL-2.0-or-later */
/* SPDX-FileCopyrightText: 2025-2027 Lasse Heitgres */

#ifndef __CONFIG_LIVI_LINK_AX520_H__
#define __CONFIG_LIVI_LINK_AX520_H__

#define CFG_SYS_SDRAM_BASE	0x10000000

/* U-Boot proper runs after the SPL has brought up DRAM, so its early stack and
   global_data live in DRAM. The SPL keeps its own pre-DRAM stack in SRAM via
   CONFIG_SPL_STACK. */
#define CFG_SYS_INIT_RAM_ADDR	0x10f00000
#define CFG_SYS_INIT_RAM_SIZE	0x00100000

#endif
