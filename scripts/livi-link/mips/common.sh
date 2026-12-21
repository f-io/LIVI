: "${BOARD:?set BOARD before sourcing mips/common.sh}"
MIPS=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
COMMON=$(cd "$MIPS/../../firmware" && pwd)
REPO=$(cd "$MIPS/../../.." && pwd)
TOP=${TOP:-${XDG_CACHE_HOME:-$HOME/.cache}/livi/$BOARD-kernel}
JOBS=${JOBS:-$(nproc)}
# bootlin mips32el--musl: a static musl cross toolchain, prefix mipsel-buildroot-linux-musl-.
# CI unpacks it under ~/x-tools/mips32el-musl.
TC_BIN=${TC_BIN:-$HOME/x-tools/mips32el-musl/bin}
CROSS_COMPILE=${CROSS_COMPILE:-mipsel-buildroot-linux-musl-}
US_PATH=$TC_BIN
US_CROSS=mipsel-buildroot-linux-musl-
US_ARCH=mips
US_LINK=static
MUSL_TARGET=mipsel-linux-musl
LIBNL_HOST=mipsel-linux-musl
RUST_NIGHTLY=$(<"$MIPS/../rust-nightly")

source "$COMMON/kernel.sh"

build_livid() {
  local native=$REPO/native rtarget=mipsel-unknown-linux-musl livid unwind
  local PATH=$TC_BIN:$PATH
  command -v "${CROSS_COMPILE}gcc" >/dev/null || {
    log "no ${CROSS_COMPILE}gcc in PATH (set TC_BIN)"
    exit 3
  }
  unwind=${CARGO_TARGET_DIR:-$native/target}/$rtarget/unwind
  mkdir -p "$unwind"
  ln -sf "$("${CROSS_COMPILE}gcc" -print-file-name=libgcc_eh.a)" "$unwind/libunwind.a"
  log "cargo +$RUST_NIGHTLY build livid ($rtarget)"
  (cd "$native" && cargo "+$RUST_NIGHTLY" build --profile embedded -p livid --target "$rtarget" \
    --config "target.$rtarget.rustflags=[\"-Lnative=$unwind\"]" -Z build-std=std,panic_abort)
  livid=${CARGO_TARGET_DIR:-$native/target}/$rtarget/embedded/livid
  [[ -x $livid ]] || {
    log "missing $livid"
    exit 4
  }
  cp -f "$livid" "$OUT/livid"
  log "  livid: $(stat -c%s "$OUT/livid") B"
}
