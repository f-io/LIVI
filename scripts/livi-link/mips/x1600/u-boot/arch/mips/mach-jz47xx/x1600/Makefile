# SPDX-License-Identifier: GPL-2.0-or-later

obj-y := timer.o
ifdef CONFIG_XPL_BUILD
obj-y += spl.o sdram.o sfc.o
else
obj-y += reset.o rom.o
endif
