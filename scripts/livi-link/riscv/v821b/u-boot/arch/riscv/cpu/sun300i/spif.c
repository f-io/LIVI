// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <asm/io.h>
#include <linux/bitops.h>
#include <linux/string.h>
#include "sun300i.h"

#define PIO_PC_CFG0		((void __iomem *)0x42000060)
#define PIO_PC_CFG1		((void __iomem *)0x42000064)
#define PIO_PC_DRV0		((void __iomem *)0x42000074)
#define PIO_PC_DRV1		((void __iomem *)0x42000078)
#define PIO_PC_PULL0		((void __iomem *)0x42000084)
#define CCU_SPIF_CLK		((void __iomem *)0x42001020)
#define CCU_BUS_GATE1		((void __iomem *)0x42001084)
#define CCU_BUS_RESET1		((void __iomem *)0x42001094)
#define SPIF_BUS		BIT(5)
#define SPIF_CLK_20M		(BIT(31) | 1)
#define SPIF_CLK_96M		(BIT(31) | (2 << 24) | 3)

#define SPIF			((void __iomem *)0x44f00000)
#define SPIF_GC			(SPIF + 0x04)
#define SPIF_GCA		(SPIF + 0x08)
#define SPIF_TC			(SPIF + 0x0c)
#define SPIF_INT_EN		(SPIF + 0x14)
#define SPIF_INT_STA		(SPIF + 0x18)
#define SPIF_CSD		(SPIF + 0x1c)
#define SPIF_DMA_CTL		(SPIF + 0x40)
#define SPIF_DSC		(SPIF + 0x44)
#define SPIF_CFT		(SPIF + 0x4c)

#define GC_CFG_MODE		BIT(0)
#define GC_CS_POL		BIT(8)
#define GCA_RF_RST		BIT(0)
#define GCA_WF_RST		BIT(1)
#define GCA_RESET		BIT(3)
#define TC_SAMPLE		(BIT(26) | BIT(20) | BIT(6) | GENMASK(18, 16) | GENMASK(5, 0))
#define TC_DELAY(x)		(BIT(20) | BIT(6) | (x))
#define DELAYS			64
#define INT_DMA_DONE		BIT(24)
#define INT_ERRORS		(BIT(8) | BIT(9) | BIT(10))
#define INT_ALL			(INT_DMA_DONE | BIT(25) | INT_ERRORS)

#define DESC_LAST		BIT(0)
#define DESC_TO_RAM		BIT(1)
#define DESC_INCR16		(7 << 4)
#define DESC_BLOCK_64B		(3 << 24)
#define PHASE_RX		BIT(8)
#define PHASE_DUMMY		BIT(16)
#define PHASE_ADDR		BIT(24)
#define PHASE_CMD		BIT(28)
#define COUNT_NORMAL		BIT(28)
#define COUNT_DUMMY8		(8 << 16)
#define COUNT_ADDR3		(2 << 24)
#define OP_READ_DUAL		((0x3b << 24) | 1)

#define PATTERN_LEN		256
#define SPIF_CHUNK		0xf000
#define SPIF_TIMEOUT_US		500000

struct spif_desc {
	u32 control, data_len, data_addr, next_desc;
	u32 phase, flash_addr, command, count;
};

static struct spif_desc desc __aligned(64);

static void dcache_clean_inval(void)
{
	asm volatile(".word 0x0030000b\n.word 0x0180000b" ::: "memory");
}

static int wait_clear(void __iomem *reg, u32 bits)
{
	u64 end = sun300i_ticks() + (u64)SPIF_TIMEOUT_US * (SUN300I_E907_HZ / 1000000);

	while (readl(reg) & bits)
		if (sun300i_ticks() > end)
			return -1;
	return 0;
}

static int spif_read_chunk(u32 from, void *to, u32 len)
{
	u64 end = sun300i_ticks() + (u64)SPIF_TIMEOUT_US * (SUN300I_E907_HZ / 1000000);
	u32 sta;

	desc.control = DESC_LAST | DESC_TO_RAM | DESC_INCR16;
	desc.data_len = DESC_BLOCK_64B | len;
	desc.data_addr = (ulong)to >> 2;
	desc.next_desc = 0;
	desc.phase = PHASE_CMD | PHASE_ADDR | PHASE_DUMMY | PHASE_RX;
	desc.flash_addr = from;
	desc.command = OP_READ_DUAL;
	desc.count = COUNT_NORMAL | COUNT_ADDR3 | COUNT_DUMMY8 | len;

	dcache_clean_inval();
	setbits_le32(SPIF_GCA, GCA_RF_RST | GCA_WF_RST);
	writel(INT_ALL, SPIF_INT_STA);
	setbits_le32(SPIF_GC, GC_CFG_MODE);
	writel((ulong)&desc >> 2, SPIF_DSC);
	writel((sizeof(desc) << 4) | 1, SPIF_DMA_CTL);

	do {
		sta = readl(SPIF_INT_STA);
		if (sun300i_ticks() > end)
			break;
	} while (!(sta & (INT_DMA_DONE | INT_ERRORS)));

	writel(INT_ALL, SPIF_INT_STA);
	dcache_clean_inval();
	if (!(sta & INT_DMA_DONE) || (sta & INT_ERRORS)) {
		writel(0, SPIF_DMA_CTL);
		return -1;
	}
	return 0;
}

static void spif_calibrate(void)
{
	u8 *want = (u8 *)CONFIG_SYS_LOAD_ADDR, *got = want + PATTERN_LEN;
	u32 delay, run = 0, best = 0, end = 0;

	if (spif_read_chunk(0, want, PATTERN_LEN))
		return;
	writel(SPIF_CLK_96M, CCU_SPIF_CLK);
	for (delay = 0; delay < DELAYS; delay++) {
		clrsetbits_le32(SPIF_TC, TC_SAMPLE, TC_DELAY(delay));
		memset(got, 0, PATTERN_LEN);
		if (spif_read_chunk(0, got, PATTERN_LEN) || memcmp(got, want, PATTERN_LEN)) {
			run = 0;
			continue;
		}
		if (++run > best) {
			best = run;
			end = delay;
		}
	}
	if (best) {
		clrsetbits_le32(SPIF_TC, TC_SAMPLE, TC_DELAY(end - best / 2));
	} else {
		clrbits_le32(SPIF_TC, TC_SAMPLE);
		writel(SPIF_CLK_20M, CCU_SPIF_CLK);
	}
}

void sun300i_spif_init(void)
{
	clrsetbits_le32(PIO_PC_CFG0, GENMASK(31, 24), 0x22 << 24);
	clrsetbits_le32(PIO_PC_CFG1, GENMASK(15, 0), 0x2222);
	clrsetbits_le32(PIO_PC_PULL0, GENMASK(15, 12) | GENMASK(21, 20),
			(5 << 12) | (1 << 20));
	setbits_le32(PIO_PC_DRV0, 0x33 << 24);
	setbits_le32(PIO_PC_DRV1, 0x3333);

	clrbits_le32(CCU_BUS_RESET1, SPIF_BUS);
	writel(SPIF_CLK_20M, CCU_SPIF_CLK);
	setbits_le32(CCU_BUS_GATE1, SPIF_BUS);
	setbits_le32(CCU_BUS_RESET1, SPIF_BUS);

	writel(GCA_RESET, SPIF_GCA);
	wait_clear(SPIF_GCA, GCA_RESET);
	writel(GCA_RF_RST | GCA_WF_RST, SPIF_GCA);
	writel(GC_CS_POL, SPIF_GC);
	clrbits_le32(SPIF_TC, TC_SAMPLE);
	writel((6 << 16) | (6 << 8) | 5, SPIF_CSD);
	writel(0x64106410, SPIF_CFT);
	writel(0, SPIF_INT_EN);
	writel(INT_ALL, SPIF_INT_STA);

	spif_calibrate();
}

int sun300i_spif_read(u32 from, void *to, u32 len)
{
	u32 n;

	for (; len; from += n, to += n, len -= n) {
		n = len < SPIF_CHUNK ? len : SPIF_CHUNK;
		if (spif_read_chunk(from, to, n))
			return -1;
	}
	return 0;
}
