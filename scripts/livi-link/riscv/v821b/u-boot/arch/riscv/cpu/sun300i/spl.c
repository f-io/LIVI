// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres

#include <image.h>
#include <init.h>
#include <spl.h>
#include <linux/bitops.h>
#include <linux/libfdt.h>
#include <linux/string.h>
#include <asm/io.h>
#include "sun300i.h"

#define PROGRESS		((void __iomem *)0x4a00020c)
#define CCU_BUS_RESET0		((void __iomem *)0x42001090)
#define USB_RESETS		(BIT(23) | BIT(19))

unsigned long sunxi_dram_init(void);

static void *fel_fit __section(".data");

static void progress(u32 step)
{
	writel(0x56210000 | step, PROGRESS);
}

u32 spl_boot_device(void)
{
	return BOOT_DEVICE_SPI;
}

static ulong fit_read(struct spl_load_info *load, ulong off, ulong size, void *buf)
{
	if (fel_fit) {
		memcpy(buf, fel_fit + off, size);
		return size;
	}
	return sun300i_spif_read(SUN300I_FIT_OFFS + off, buf, size) ? 0 : size;
}

static int fit_load(struct spl_image_info *spl_image, struct spl_boot_device *bootdev)
{
	struct legacy_img_hdr *header = spl_get_load_buffer(-sizeof(*header), sizeof(*header));
	struct spl_load_info load;
	int ret;

	progress(3);
	clrbits_le32(CCU_BUS_RESET0, USB_RESETS);
	sun300i_spif_init();
	spl_load_init(&load, fit_read, NULL, 1);
	if (load.read(&load, 0, sizeof(*header), header) != sizeof(*header) ||
	    image_get_magic(header) != FDT_MAGIC)
		return -EIO;
	ret = spl_load_simple_fit(spl_image, &load, 0, header);
	if (!ret && fel_fit)
		ret = fdt_setprop_string(spl_image->fdt_addr, fdt_path_offset(spl_image->fdt_addr, "/chosen"),
					 "bootargs", "livi.recovery");
	return ret;
}
SPL_LOAD_IMAGE_METHOD("SPIF", 0, BOOT_DEVICE_SPI, fit_load);

void board_init_f(ulong dummy)
{
	bool fel = readl((void __iomem *)SUN300I_SRAM + 8) == SUN300I_EGON_FEL;

	if (fel)
		fel_fit = (void *)readl((void __iomem *)SUN300I_FEL_FIT);
	progress(1);
	if (!fel || fel_fit)
		sun300i_rescue_arm();
	sun300i_clock_init();
	if (!fel_fit)
		sunxi_dram_init();
	progress(2);
	if (fel && !fel_fit)
		return_to_fel();
}
