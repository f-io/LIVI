// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <asm/io.h>
#include <mach/x1600.h>

#define X1600_SFC		((void __iomem *)0xb3440000)
#define X1600_GPIO_B		((void __iomem *)0xb0010100)
#define X1600_GPIO_C		((void __iomem *)0xb0010200)

#define GPIO_INTC		0x18
#define GPIO_MSKC		0x28
#define GPIO_PAT1S		0x34
#define GPIO_PAT1C		0x38
#define GPIO_PAT0C		0x48

#define CPM_SFCCDR		0x74
#define CDR_CE			(1 << 29)
#define CDR_BUSY		(1 << 28)
#define SFC_DIV			19

#define SFC_GLB			0x0000
#define SFC_DEV_CONF		0x0004
#define SFC_TRAN_CONF0		0x0014
#define SFC_TRAN_LEN		0x002c
#define SFC_DEV_ADDR		0x0030
#define SFC_DEV_ADDR_PLUS	0x0048
#define SFC_TRIG		0x0064
#define SFC_SR			0x0068
#define SFC_SCR			0x006c
#define SFC_INTC		0x0070
#define SFC_TRAN_CONF1		0x009c
#define SFC_DR			0x1000

#define GLB_SETUP		(31 << 7 | 1 << 3 | 2)
#define DEV_CONF_SETUP		(3 << 11 | 3 << 9 | 15 << 5 | 7)
#define CONF0_READ		(1 << 24 | 3 << 26 | 1 << 16 | 0x03)
#define CONF0_QUAD_READ		(1 << 24 | 3 << 26 | 8 << 17 | 1 << 16 | 0x6b)
#define CONF0_READ_SR1		(1 << 24 | 1 << 16 | 0x05)
#define CONF0_READ_SR2		(1 << 24 | 1 << 16 | 0x35)
#define CONF0_WREN		(1 << 24 | 0x06)
#define CONF0_WRSR		(1 << 24 | 1 << 16 | 0x01)
#define CONF1_QUAD		(5 << 4)
#define SR1_WIP			(1 << 0)
#define SR2_QE			(1 << 1)
#define GLB_WRITE		(1 << 13)
#define TRIG_START		(1 << 0)
#define TRIG_STOP		(1 << 1)
#define TRIG_FLUSH		(1 << 2)
#define SR_ERR			(3 << 0)
#define SR_END			(1 << 4)
#define SR_RREQ			(1 << 2)
#define SR_TREQ			(1 << 3)
#define SR_ALL			0x1f
#define SR_FIFO(sr)		(((sr) >> 16) & 0x7f)

#define SFC_TIMEOUT_US		5000000
#define SFC_WRSR_US		100000

#define PINS_C			(0x3f << 17)
#define PIN_B			(1 << 4)

static void sfc_pins(void)
{
	writel(PINS_C, X1600_GPIO_C + GPIO_INTC);
	writel(PINS_C, X1600_GPIO_C + GPIO_MSKC);
	writel(PINS_C, X1600_GPIO_C + GPIO_PAT1C);
	writel(PINS_C, X1600_GPIO_C + GPIO_PAT0C);
	writel(PIN_B, X1600_GPIO_B + GPIO_INTC);
	writel(PIN_B, X1600_GPIO_B + GPIO_MSKC);
	writel(PIN_B, X1600_GPIO_B + GPIO_PAT1S);
	writel(PIN_B, X1600_GPIO_B + GPIO_PAT0C);
}

void x1600_sfc_init(void)
{
	sfc_pins();
	clrbits_le32(X1600_CPM + CPM_CLKGR0, CLKGR0_SFC);
	writel(CDR_CE | SFC_DIV, X1600_CPM + CPM_SFCCDR);
	if (x1600_wait(X1600_CPM + CPM_SFCCDR, CDR_BUSY, 0, 10000))
		x1600_status[ST_TIMEOUTS] |= TIMEOUT_SFC;
	writel(DEV_CONF_SETUP, X1600_SFC + SFC_DEV_CONF);
}

static void sfc_reset(void)
{
	writel(SR_ALL, X1600_SFC + SFC_INTC);
	writel(TRIG_STOP, X1600_SFC + SFC_TRIG);
	writel(TRIG_FLUSH, X1600_SFC + SFC_TRIG);
	writel(SR_ALL, X1600_SFC + SFC_SCR);
}

static bool quad;

static int sfc_xfer(u32 conf0, u32 conf1, u32 offset, u32 *dst, u32 len)
{
	u64 deadline = x1600_ticks() + (u64)SFC_TIMEOUT_US * (X1600_OST_HZ / 1000000);
	u32 *end = dst + len / 4;
	u32 sr, n;

	sfc_reset();
	writel(GLB_SETUP, X1600_SFC + SFC_GLB);
	writel(conf0, X1600_SFC + SFC_TRAN_CONF0);
	writel(conf1, X1600_SFC + SFC_TRAN_CONF1);
	writel(offset, X1600_SFC + SFC_DEV_ADDR);
	writel(0, X1600_SFC + SFC_DEV_ADDR_PLUS);
	writel(len, X1600_SFC + SFC_TRAN_LEN);
	writel(TRIG_START, X1600_SFC + SFC_TRIG);

	for (;;) {
		sr = readl(X1600_SFC + SFC_SR);
		if (sr & SR_ERR)
			break;
		for (n = SR_FIFO(sr); n && dst < end; n--)
			*dst++ = readl(X1600_SFC + SFC_DR);
		if ((sr & SR_END) && dst == end)
			break;
		if (sr & SR_RREQ)
			writel(SR_RREQ, X1600_SFC + SFC_SCR);
		if (x1600_ticks() >= deadline)
			break;
	}
	sfc_reset();
	return dst == end ? 0 : -1;
}

int x1600_sfc_read(u32 offset, u32 *dst, u32 len)
{
	if (quad)
		return sfc_xfer(CONF0_QUAD_READ, CONF1_QUAD, offset, dst, len);
	return sfc_xfer(CONF0_READ, 0, offset, dst, len);
}

static int sfc_out(u32 conf0, u32 data, u32 len)
{
	u64 deadline = x1600_ticks() + (u64)SFC_TIMEOUT_US * (X1600_OST_HZ / 1000000);
	bool sent = !len;
	int err = -1;
	u32 sr;

	sfc_reset();
	writel(GLB_SETUP | GLB_WRITE, X1600_SFC + SFC_GLB);
	writel(conf0, X1600_SFC + SFC_TRAN_CONF0);
	writel(0, X1600_SFC + SFC_TRAN_CONF1);
	writel(0, X1600_SFC + SFC_DEV_ADDR);
	writel(0, X1600_SFC + SFC_DEV_ADDR_PLUS);
	writel(len, X1600_SFC + SFC_TRAN_LEN);
	writel(TRIG_START, X1600_SFC + SFC_TRIG);

	for (;;) {
		sr = readl(X1600_SFC + SFC_SR);
		if (sr & SR_ERR)
			break;
		if (!sent && (sr & SR_TREQ)) {
			writel(SR_TREQ, X1600_SFC + SFC_SCR);
			writel(data, X1600_SFC + SFC_DR);
			sent = true;
		}
		if (sr & SR_END) {
			err = sent ? 0 : -1;
			break;
		}
		if (x1600_ticks() >= deadline)
			break;
	}
	sfc_reset();
	return err;
}

static int sfc_wait_ready(void)
{
	u64 deadline = x1600_ticks() + (u64)SFC_WRSR_US * (X1600_OST_HZ / 1000000);
	u32 sr1;

	do {
		if (sfc_xfer(CONF0_READ_SR1, 0, 0, &sr1, 4))
			return -1;
		if (!(sr1 & SR1_WIP))
			return 0;
	} while (x1600_ticks() < deadline);
	return -1;
}

static int sfc_set_qe(u32 sr2)
{
	u32 sr1;

	if (sfc_xfer(CONF0_READ_SR1, 0, 0, &sr1, 4) || sfc_out(CONF0_WREN, 0, 0))
		return -1;
	if (sfc_out(CONF0_WRSR, (sr1 & 0xff) | ((sr2 & 0xff) | SR2_QE) << 8, 2))
		return -1;
	return sfc_wait_ready();
}

void x1600_sfc_quad(void)
{
	u32 sr2;

	if (sfc_xfer(CONF0_READ_SR2, 0, 0, &sr2, 4))
		return;
	if (!(sr2 & SR2_QE) && (sfc_set_qe(sr2) || sfc_xfer(CONF0_READ_SR2, 0, 0, &sr2, 4)))
		return;
	quad = sr2 & SR2_QE;
}

#define SFC_CHECK		((u32 *)0xa3000000)
#define SFC_CHECK_LEN		0x1000
#define SFC_TRIES		3

static int sfc_chunk(u32 offset, u32 *dst, u32 n)
{
	u32 i;

	if (x1600_sfc_read(offset, dst, n) || x1600_sfc_read(offset, SFC_CHECK, n))
		return -1;
	for (i = 0; i < n / 4; i++)
		if (SFC_CHECK[i] != dst[i])
			return -1;
	return 0;
}

int x1600_sfc_read_verified(u32 offset, u32 *dst, u32 len)
{
	u32 n;
	int i;

	for (; len; offset += n, dst += n / 4, len -= n) {
		n = len < SFC_CHECK_LEN ? len : SFC_CHECK_LEN;
		for (i = 0; sfc_chunk(offset, dst, n); i++)
			if (i == SFC_TRIES)
				return -1;
	}
	return 0;
}
