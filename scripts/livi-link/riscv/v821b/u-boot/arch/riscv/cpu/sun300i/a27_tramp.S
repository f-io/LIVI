/* SPDX-License-Identifier: GPL-2.0-or-later */
/* SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres */

#define CSR_MXSTATUS		0x7c4
#define CSR_MCACHE_CTL		0x7ca
#define CSR_MMISC_CTL		0x7d0
#define MXSTATUS_ISA_EXT	(1 << 22)
#define MCACHE_CTL_ON		0xca72b
#define MCACHE_CTL_DC_COHEN	(1 << 19)
#define MCACHE_CTL_DC_COHSTA	(1 << 20)
#define MMISC_NON_BLOCKING	(1 << 8)
#define L2_CTRL			0x49000008
#define L2_CTRL_ON		0x2d79

	.section .text.sun300i_a27_tramp, "ax"
	.option push
	.option norelax
	.balign 8
	.globl sun300i_a27_tramp
sun300i_a27_tramp:
	csrw	mie, zero
	li	t1, MXSTATUS_ISA_EXT
	csrs	CSR_MXSTATUS, t1
	fence.i
	li	t0, L2_CTRL
	li	t1, L2_CTRL_ON
	sw	t1, 0(t0)
	fence	iorw, iorw

	li	t2, MCACHE_CTL_ON
	csrs	CSR_MCACHE_CTL, t2
	csrr	t1, CSR_MCACHE_CTL
	li	t2, MCACHE_CTL_DC_COHEN
	and	t1, t1, t2
	beqz	t1, 2f
	li	t2, MCACHE_CTL_DC_COHSTA
1:	csrr	t1, CSR_MCACHE_CTL
	and	t1, t1, t2
	beqz	t1, 1b
2:	li	t1, MMISC_NON_BLOCKING
	csrs	CSR_MMISC_CTL, t1
	fence.i

	csrr	a0, mhartid
	lla	t0, sun300i_a27_args
	lw	a1, 0(t0)
	lw	t1, 4(t0)
	addi	a2, t0, 8
	sw	a0, 28(t0)
	jr	t1

	.balign 4
	.globl sun300i_a27_args
sun300i_a27_args:
	.space	8 + 24
	.globl sun300i_a27_tramp_end
sun300i_a27_tramp_end:
	.option pop
