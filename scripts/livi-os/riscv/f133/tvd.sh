# Sourced by build.sh: CVBS TV decoder. Register layer from the radxa BSP, V4L2 side in sun20i-tvd.c.
# Needs KDIR, HERE, log() and the BSP cache from g2d.sh.
TVD_DRV=$KDIR/drivers/media/platform/sunxi/sun20i-tvd

tvd_install() {
  if [[ ! -e $G2D_CACHE/drivers/tvd/bsp_tvd.c ]]; then
    log "fetch radxa allwinner-bsp TVD register layer ($G2D_REF)"
    git -C "$G2D_CACHE" sparse-checkout add /drivers/tvd/
  fi

  log "overlay the TVD driver into drivers/media/platform/sunxi/sun20i-tvd"
  rm -rf "$TVD_DRV"
  mkdir -p "$TVD_DRV"
  cp "$G2D_CACHE/drivers/tvd/bsp_tvd.c" "$G2D_CACHE/drivers/tvd/bsp_tvd.h" "$HERE/sun20i-tvd.c" "$TVD_DRV/"
  cat >"$TVD_DRV/Kconfig" <<'EOF'
config VIDEO_SUN20I_TVD
	tristate "Allwinner D1/F133 CVBS TV decoder"
	depends on V4L_PLATFORM_DRIVERS && VIDEO_DEV
	depends on ARCH_SUNXI || COMPILE_TEST
	select VIDEOBUF2_DMA_CONTIG
EOF
  echo 'obj-$(CONFIG_VIDEO_SUN20I_TVD) += sun20i_tvd.o
sun20i_tvd-y := sun20i-tvd.o bsp_tvd.o' >"$TVD_DRV/Makefile"

  grep -q 'sun20i-tvd/Kconfig' "$KDIR/drivers/media/platform/sunxi/Kconfig" \
    || echo 'source "drivers/media/platform/sunxi/sun20i-tvd/Kconfig"' >>"$KDIR/drivers/media/platform/sunxi/Kconfig"
  grep -q 'sun20i-tvd/' "$KDIR/drivers/media/platform/sunxi/Makefile" \
    || echo 'obj-y += sun20i-tvd/' >>"$KDIR/drivers/media/platform/sunxi/Makefile"
}
