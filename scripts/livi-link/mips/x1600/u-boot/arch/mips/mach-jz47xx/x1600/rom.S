/* SPDX-License-Identifier: GPL-2.0-or-later */
/* SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres */

#include <asm/asm.h>
#include <asm/regdef.h>
#include <asm/mipsregs.h>

	.set noreorder

LEAF(x1600_rom_save)
	la	t0, x1600_rom_ctx
	sw	ra, 0(t0)
	sw	sp, 4(t0)
	sw	gp, 8(t0)
	sw	s0, 12(t0)
	sw	s1, 16(t0)
	sw	s2, 20(t0)
	sw	s3, 24(t0)
	sw	s4, 28(t0)
	sw	s5, 32(t0)
	sw	s6, 36(t0)
	sw	s7, 40(t0)
	sw	s8, 44(t0)
	sw	k0, 48(t0)
	mfc0	t1, CP0_STATUS
	sw	t1, 52(t0)
	jr	t8
	 nop
	END(x1600_rom_save)

LEAF(x1600_rom_return)
	la	t0, x1600_rom_ctx
	lw	t1, 52(t0)
	mtc0	t1, CP0_STATUS
	ehb
	lw	ra, 0(t0)
	lw	sp, 4(t0)
	lw	gp, 8(t0)
	lw	s0, 12(t0)
	lw	s1, 16(t0)
	lw	s2, 20(t0)
	lw	s3, 24(t0)
	lw	s4, 28(t0)
	lw	s5, 32(t0)
	lw	s6, 36(t0)
	lw	s7, 40(t0)
	lw	s8, 44(t0)
	lw	k0, 48(t0)
	jr	ra
	 move	v0, zero
	END(x1600_rom_return)

	.data
	.balign	4
x1600_rom_ctx:
	.space	56
