/* SPDX-License-Identifier: GPL-2.0-or-later */
/* SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres */

#include <linux/linkage.h>

#define CSR_MHCR	0x7c1

.section .data
.balign 4
fel_regs:
	.space	20 * 4

.section .text
ENTRY(save_boot_params)
	la	t0, fel_regs
	sw	sp, 0(t0)
	sw	ra, 4(t0)
	sw	gp, 8(t0)
	sw	tp, 12(t0)
	sw	s0, 16(t0)
	sw	s1, 20(t0)
	sw	s2, 24(t0)
	sw	s3, 28(t0)
	sw	s4, 32(t0)
	sw	s5, 36(t0)
	sw	s6, 40(t0)
	sw	s7, 44(t0)
	sw	s8, 48(t0)
	sw	s9, 52(t0)
	sw	s10, 56(t0)
	sw	s11, 60(t0)
	csrr	t1, mtvec
	sw	t1, 64(t0)
	csrr	t1, mie
	sw	t1, 68(t0)
	csrr	t1, mstatus
	sw	t1, 72(t0)
	csrr	t1, CSR_MHCR
	sw	t1, 76(t0)
	li	t1, 8
	csrc	mstatus, t1
	jr	t6
ENDPROC(save_boot_params)

ENTRY(return_to_fel)
	la	t0, fel_regs
	.word	0x0030000b
	.word	0x0180000b
	lw	t1, 76(t0)
	csrw	CSR_MHCR, t1
	lw	t1, 68(t0)
	csrw	mie, t1
	lw	t1, 64(t0)
	csrw	mtvec, t1
	lw	s11, 60(t0)
	lw	s10, 56(t0)
	lw	s9, 52(t0)
	lw	s8, 48(t0)
	lw	s7, 44(t0)
	lw	s6, 40(t0)
	lw	s5, 36(t0)
	lw	s4, 32(t0)
	lw	s3, 28(t0)
	lw	s2, 24(t0)
	lw	s1, 20(t0)
	lw	s0, 16(t0)
	lw	tp, 12(t0)
	lw	gp, 8(t0)
	lw	ra, 4(t0)
	lw	sp, 0(t0)
	lw	t1, 72(t0)
	csrw	mstatus, t1
	ret
ENDPROC(return_to_fel)
