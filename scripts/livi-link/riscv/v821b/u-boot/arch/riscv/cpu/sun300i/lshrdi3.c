// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <linux/types.h>

u64 __lshrdi3(u64 value, int shift);

u64 __lshrdi3(u64 value, int shift)
{
	u32 hi = value >> 32;
	u32 lo = value;

	if (shift >= 32)
		return hi >> (shift - 32);
	if (shift)
		lo = lo >> shift | hi << (32 - shift);
	return (u64)(hi >> shift) << 32 | lo;
}
