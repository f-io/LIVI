// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <asm/io.h>
#include <linux/bitops.h>
#include "sun300i.h"

#define PRCM_WDT_RESET		((void __iomem *)0x4a00001c)
#define PRCM_WDT_RESET_ON	BIT(3)
#define PRCM_FEL		((void __iomem *)0x4a0001d0)
#define FEL_KEY			0x429b0000
#define FEL_REQUEST		BIT(0)
#define WDT_CFG			((void __iomem *)0x4a001014)
#define WDT_MODE		((void __iomem *)0x4a001018)
#define WDT_KEY			0x16aa0000
#define WDT_SYSTEM_RESET	BIT(0)
#define WDT_INTERVAL		(0xb << 4)
#define WDT_ENABLE		BIT(0)

void sun300i_rescue_arm(void)
{
	setbits_le32(PRCM_WDT_RESET, PRCM_WDT_RESET_ON);
	writel(FEL_KEY | FEL_REQUEST, PRCM_FEL);
	writel(WDT_KEY | WDT_SYSTEM_RESET, WDT_CFG);
	writel(WDT_KEY | WDT_INTERVAL | WDT_ENABLE, WDT_MODE);
}

void sun300i_rescue_disarm(void)
{
	writel(WDT_KEY, WDT_MODE);
	writel(FEL_KEY, PRCM_FEL);
}
