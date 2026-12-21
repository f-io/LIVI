// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <asm/io.h>
#include <linux/build_bug.h>
#include <linux/kernel.h>
#include <mach/x1600.h>

#define DDR_HZ		300000000
#define TCK_PS		((u32)(1000000000000ULL / DDR_HZ))
#define CYCD(ps, d)	(((ps) + (d) * TCK_PS - 1) / TCK_PS)
#define CYC(ps)		CYCD(ps, 1)

#define DDR_CL		5
#define DDR_BL		8
#define DDR_RL		DDR_CL
#define DDR_WL		(DDR_CL - 1)
#define DDR_ROW		13
#define DDR_COL		10

#define T_RAS		45000
#define T_RTP		8000
#define T_RP		16000
#define T_RCD		16000
#define T_RC		58125
#define T_RRD		10000
#define T_WR		15000
#define T_WTR		7500
#define T_RFC		130000
#define T_FAW		45000
#define T_REFI		3900000
#define T_XSNR		(T_RFC + 10000)
#define T_XSRD		(200 * TCK_PS)
#define N_XP		3
#define N_MRD		4
#define N_CCD		2
#define N_CKE		3
#define N_CKESR		3

#define TIMING1		(DDR_WL | CYC(T_WR) << 8 | \
			 (DDR_CL + DDR_BL / 2 + CYC(T_WTR) - 1) << 16 | CYC(T_RTP) << 24)
#define TIMING2		(DDR_RL | CYC(T_RCD) << 8 | CYC(T_RAS) << 16 | N_CCD << 24)
#define TIMING3		(CYC(T_RC) | CYC(T_RRD) << 8 | CYC(T_RP) << 16 | 4 << 27)
#define MINSR		(CYCD(N_CKESR * TCK_PS, 8) / 8 - 1)
#define TRFC		(CYCD(T_RFC, 2) / 2 - 1)
#define TIMING4		((N_MRD - 1) | N_XP << 4 | MINSR << 8 | (N_CKE + 1) << 16 | \
			 3 << 21 | TRFC << 24)
#define TIMING5		((DDR_WL - 1) | (DDR_RL - 3) << 8 | 6 << 16 | 0xffu << 24)
#define XSRD		(max_t(u32, CYCD(T_XSNR, 4), CYCD(T_XSRD, 4)) / 4)
#define TIMING6		(5 | 5 << 8 | CYC(T_FAW) << 16 | XSRD << 24)
#define REFI_CNT	((T_REFI / TCK_PS - 16) / 16)
#define REFCNT		(REFI_CNT << 16 | 1)

#define CFG_CS0EN	(1 << 6)
#define CFG_COL0	((DDR_COL - 8) << 8)
#define CFG_ROW0	((DDR_ROW - 12) << 11)
#define CFG_MISPE	(1 << 15)
#define CFG_ODTEN	(1 << 16)
#define CFG_DDR2	(4 << 17)
#define CFG_BSL8	(1 << 21)
#define CFG_IMBA	(1 << 22)
#define CFG_COL1	((DDR_COL - 8) << 24)
#define CFG_ROW1	((DDR_ROW - 12) << 27)
#define DDRC_CFG_VAL	(CFG_CS0EN | CFG_COL0 | CFG_ROW0 | CFG_MISPE | CFG_ODTEN | CFG_DDR2 | \
			 CFG_BSL8 | CFG_IMBA | CFG_COL1 | CFG_ROW1)

#define MR0		(3 | DDR_CL << 4 | 1 << 8 | (min_t(u32, CYC(T_WR), 8) - 1) << 9)
#define MR1		(1 << 2 | 1 << 13)
#define LMR_MR(mr)	(1 | 2 << 3 | (((mr) >> 13) & 3) << 8 | ((mr) & 0x1fff) << 12)
#define LMR_PREA	(7 << 8 | 1)
#define LMR_REF		(1 << 3 | 1)

#define DDRC_STATUS	0x00
#define DDRC_CFG	0x04
#define DDRC_CTRL	0x08
#define DDRC_LMR	0x0c
#define DDRC_REFCNT	0x18
#define DDRC_MMAP0	0x24
#define DDRC_MMAP1	0x28
#define DDRC_TIMING(n)	(0x60 + 4 * ((n) - 1))
#define DDRC_REMAP(n)	(0x9c + 4 * ((n) - 1))
#define DDRC_DLP	0xbc
#define DDRC_AUTOSR_EN	0x304
#define DDRC_AUTOSR_CNT	0x308

#define PHY_RST		0x000
#define PHY_MEM_CFG	0x004
#define PHY_TRAINING	0x008
#define PHY_CL		0x014
#define PHY_AL		0x018
#define PHY_CWL		0x01c
#define PHY_CYCSEL	0x028
#define PHY_DLL_14	0x050
#define PHY_DLL_15	0x054
#define PHY_DQ_WIDTH	0x07c
#define PHY_PLL_FBDIV	0x080
#define PHY_PLL_CTRL	0x084
#define PHY_PLL_PDIV	0x088
#define PHY_PLL_LOCK	0x108
#define PHY_CALIB_DONE	0x10c
#define PHY_CALIB_AL	0x1d0
#define PHY_CALIB_AH	0x1d4

#define APB_PHY_INIT	0x8c

#define EFUSE_CTRL	0x00
#define EFUSE_CFG	0x04
#define EFUSE_STATE	0x08
#define EFUSE_DATA0	0x0c
#define EFUSE_TRIM1	0x1f

static void ddrc_w(u32 v, u32 off) { writel(v, X1600_DDRC + off); }
static u32 ddrc_r(u32 off) { return readl(X1600_DDRC + off); }
static void phy_w(u32 v, u32 off) { writel(v, X1600_DDR_PHY + off); }
static u32 phy_r(u32 off) { return readl(X1600_DDR_PHY + off); }

static void phy_field(u32 off, u32 mask, u32 val)
{
	phy_w((phy_r(off) & ~mask) | val, off);
}

static u32 read_trim1(void)
{
	u32 v;

	writel(2 << 20 | 5 << 16, X1600_EFUSE + EFUSE_CFG);
	writel(0, X1600_EFUSE + EFUSE_CTRL);
	writel(EFUSE_TRIM1 << 21 | 3 << 16 | 1, X1600_EFUSE + EFUSE_CTRL);
	if (x1600_wait(X1600_EFUSE + EFUSE_STATE, 1, 1, 10000))
		x1600_status[ST_TIMEOUTS] |= TIMEOUT_EFUSE;
	v = readl(X1600_EFUSE + EFUSE_DATA0);
	writel(0, X1600_EFUSE + EFUSE_STATE);
	return v;
}

static void ddr_clock(void)
{
	void __iomem *cdr = X1600_CPM + CPM_DDRCDR;

	clrsetbits_le32(cdr, 3u << 30, 2u << 30);
	clrsetbits_le32(cdr, 3 << 27 | 0xff, 1 << 29 | (1200000000 / DDR_HZ - 1));
	if (x1600_wait(cdr, 1 << 28, 0, 10000))
		x1600_status[ST_TIMEOUTS] |= TIMEOUT_DDRCDR;
	x1600_status[ST_DDRCDR] = readl(cdr);

	writel(0x73 | 1 << 6, X1600_CPM + CPM_DRCG);
	x1600_udelay(1000);
	writel(0x71 | 1 << 6, X1600_CPM + CPM_DRCG);
	x1600_udelay(1000);
}

static void phy_setup(void)
{
	u32 rst = phy_r(PHY_RST);

	phy_w(0, PHY_RST);
	x1600_udelay(1000);
	phy_w(rst, PHY_RST);
	x1600_udelay(1000);

	phy_w(3, PHY_DQ_WIDTH);
	phy_w(1 | 1 << 4, PHY_MEM_CFG);
	phy_field(PHY_CL, 0xf, DDR_CL);
	phy_field(PHY_CWL, 0xf, DDR_WL);
	phy_field(PHY_AL, 0xf, 0);
	phy_field(PHY_DLL_15, 0xff, 0x18);
	phy_field(PHY_DLL_14, 0, 0x10);
	ddrc_w(ddrc_r(DDRC_CTRL) & ~(1 << 20), DDRC_CTRL);

	phy_field(PHY_PLL_FBDIV, 0xff, 0x10);
	phy_field(PHY_PLL_CTRL, 0, 1 << 1);
	phy_field(PHY_PLL_PDIV, 0xff, 0x24);
	x1600_udelay(5);
	phy_field(PHY_PLL_CTRL, 1 << 1, 0);
	x1600_udelay(5);
	if (x1600_wait(X1600_DDR_PHY + PHY_PLL_LOCK, 1 << 3, 1 << 3, 10000))
		x1600_status[ST_TIMEOUTS] |= TIMEOUT_PHY_PLL;
	x1600_udelay(5);
	if (x1600_wait(X1600_DDR_APB + APB_PHY_INIT, 1 << 2, 1 << 2, 10000))
		x1600_status[ST_TIMEOUTS] |= TIMEOUT_APB_PLL;
	x1600_udelay(5);
}

static void ddrc_setup(void)
{
	static const u32 remap[5] = {
		0x03020d0c, 0x07060504, 0x0b0a0908, 0x0f0e0100, 0x13121110,
	};
	int i;

	ddrc_w(TIMING1, DDRC_TIMING(1));
	ddrc_w(TIMING2, DDRC_TIMING(2));
	ddrc_w(TIMING3, DDRC_TIMING(3));
	ddrc_w(TIMING4, DDRC_TIMING(4));
	ddrc_w(TIMING5, DDRC_TIMING(5));
	ddrc_w(TIMING6, DDRC_TIMING(6));
	ddrc_w(0x20 << 8 | 0xfc, DDRC_MMAP0);
	ddrc_w(0x24 << 8, DDRC_MMAP1);
	ddrc_w(0, DDRC_AUTOSR_EN);
	ddrc_w(0, DDRC_AUTOSR_CNT);
	ddrc_w(0, DDRC_REFCNT);
	for (i = 0; i < 5; i++)
		ddrc_w(remap[i], DDRC_REMAP(i + 1));
}

static void dram_power_up(u32 cfg)
{
	writel(1, X1600_DDR_APB + APB_PHY_INIT);
	writel(0, X1600_DDR_APB + APB_PHY_INIT);
	if (x1600_wait(X1600_DDR_APB + APB_PHY_INIT, 1 << 1, 1 << 1, 10000))
		x1600_status[ST_TIMEOUTS] |= TIMEOUT_DFI_INIT;

	ddrc_w(ddrc_r(DDRC_CTRL) & ~(1 << 23), DDRC_CTRL);
	x1600_udelay(500);
	ddrc_w(cfg, DDRC_CFG);
	ddrc_w(1 << 1, DDRC_CTRL);

	x1600_udelay(1);
	ddrc_w(LMR_PREA, DDRC_LMR);
	ddrc_w(LMR_MR(MR1), DDRC_LMR);
	x1600_udelay(1000);
	ddrc_w(LMR_MR(MR0), DDRC_LMR);
	x1600_udelay(1000);
	ddrc_w(LMR_PREA, DDRC_LMR);
	x1600_udelay(100);
	ddrc_w(LMR_REF, DDRC_LMR);
	x1600_udelay(100);
	ddrc_w(LMR_REF, DDRC_LMR);
	x1600_udelay(100);
}

static void phy_training(void)
{
	u32 c0, c1;

	phy_field(PHY_TRAINING, 1 << 1, 1 << 0);
	if (x1600_wait(X1600_DDR_PHY + PHY_CALIB_DONE, 0x13, 0x3, 100000))
		x1600_status[ST_TIMEOUTS] |= TIMEOUT_CALIB;
	x1600_status[ST_CALIB_DONE] = phy_r(PHY_CALIB_DONE);
	phy_w(0, PHY_TRAINING);
	x1600_udelay(5000);

	c0 = phy_r(PHY_CALIB_AL);
	c1 = phy_r(PHY_CALIB_AH);
	x1600_status[ST_CALIB_AL] = c0;
	x1600_status[ST_CALIB_AH] = c1;
	phy_field(PHY_CYCSEL, 7 << 1, (max((c0 >> 4) & 7, (c1 >> 4) & 7) + 1) << 1);
	phy_field(PHY_MEM_CFG, 0, 1 << 6);
}

void x1600_sdram_init(void)
{
	u32 cfg = DDRC_CFG_VAL;
	u32 autosr = 1;
	u32 trim1;

	BUILD_BUG_ON(TCK_PS != 3333);
	BUILD_BUG_ON(REFI_CNT > 255);
	BUILD_BUG_ON(TRFC > 63 || XSRD > 255 || CYC(T_FAW) > 63);

	clrbits_le32(X1600_CPM + CPM_CLKGR0, CLKGR0_DDR | CLKGR0_EFUSE);
	clrbits_le32(X1600_CPM + CPM_CLKGR1, CLKGR1_INTC);

	trim1 = read_trim1();
	x1600_status[ST_TRIM1] = trim1;
	if (trim1 & 1 << 8)
		cfg &= ~CFG_ODTEN;
	if (trim1 & 1 << 9)
		autosr = 0;

	ddr_clock();

	ddrc_w(0xf << 20, DDRC_CTRL);
	x1600_udelay(5000);
	ddrc_w(0x8 << 20, DDRC_CTRL);
	x1600_udelay(5000);
	ddrc_w(0, DDRC_AUTOSR_EN);

	phy_setup();
	ddrc_setup();
	dram_power_up(cfg);
	phy_training();

	ddrc_w(REFCNT, DDRC_REFCNT);
	ddrc_w(257, DDRC_AUTOSR_CNT);
	ddrc_w(autosr, DDRC_AUTOSR_EN);
	ddrc_w(ddrc_r(DDRC_DLP) | 7, DDRC_DLP);
	x1600_status[ST_DDRC_STATUS] = ddrc_r(DDRC_STATUS);
}
