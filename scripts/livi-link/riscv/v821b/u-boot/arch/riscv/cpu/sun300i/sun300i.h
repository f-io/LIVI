/* SPDX-License-Identifier: GPL-2.0-or-later */
/* SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres */

#ifndef __SUN300I_H
#define __SUN300I_H

#include <linux/compiler.h>
#include <linux/types.h>

#define SUN300I_E907_HZ		614400000
#define SUN300I_SRAM		0x02000000
#define SUN300I_EGON_FEL	0x4c45462e
#define SUN300I_FEL_FIT		(SUN300I_SRAM + 0x4c)
#define SUN300I_FIT_OFFS	0x60000

void __noreturn return_to_fel(void);
void sun300i_clock_init(void);
void sun300i_rescue_arm(void);
void sun300i_rescue_disarm(void);
u64 sun300i_ticks(void);
void sun300i_spif_init(void);
int sun300i_spif_read(u32 from, void *to, u32 len);

#endif
