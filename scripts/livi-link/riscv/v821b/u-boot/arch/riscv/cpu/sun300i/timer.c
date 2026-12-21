// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <div64.h>
#include <time.h>
#include <linux/delay.h>
#include "sun300i.h"

#define CSR_MCYCLE	0xb00
#define CSR_MCYCLEH	0xb80

#define TICKS_PER_US	(SUN300I_E907_HZ / 1000000)

u64 sun300i_ticks(void)
{
	u32 hi, lo;

	do {
		hi = csr_read(CSR_MCYCLEH);
		lo = csr_read(CSR_MCYCLE);
	} while (hi != csr_read(CSR_MCYCLEH));

	return (u64)hi << 32 | lo;
}

unsigned long long get_ticks(void)
{
	return sun300i_ticks();
}

ulong get_tbclk(void)
{
	return SUN300I_E907_HZ;
}

ulong get_timer(ulong base)
{
	return (ulong)lldiv(sun300i_ticks(), SUN300I_E907_HZ / 1000) - base;
}

void __udelay(unsigned long usec)
{
	u64 end = sun300i_ticks() + (u64)usec * TICKS_PER_US;

	while (sun300i_ticks() < end)
		;
}
