# Sourced by arm/common.sh and riscv/common.sh: the pinned kernel.org tree and the helpers every board's
# kernel build uses. Needs BOARD, TOP and COMMON.
KVER=7.4-rc7
KRC_SHA=cd2dcf0b09e287d82d400897db820882f87e7a3b4824d8ea58513e0d41a0f0e4
KMAJOR=${KVER%%.*}
KURL="https://cdn.kernel.org/pub/linux/kernel/v${KMAJOR}.x/linux-${KVER}.tar.xz"
MIRROR=https://sources.buildroot.net
KDIR=$TOP/linux-$KVER
OUT=$TOP/out
USERSPACE=${USERSPACE:-$TOP/userspace/out}
mkdir -p "$TOP" "$OUT"
# A kernel tree under git gets a "+" on its release otherwise, and the modules in /lib/modules/$KVER
# no longer match uname -r.
export LOCALVERSION=

log(){ printf '\033[1;36m[%s-%s]\033[0m %s\n' "$BOARD" "${LOG_TAG:-build}" "$*"; }

krelease() { cat "$KDIR/include/config/kernel.release"; }

# A dead server fails after the connect timeout instead of the system's two minutes per try.
download() { curl -fsSL --connect-timeout 15 --retry 5 --retry-all-errors --retry-delay 5 "$@"; }

fetch() {
  local url=$1 out=$2 sha=$3 file=${2##*/} mirror from
  mirror=$MIRROR/${file%-*}/$file
  echo "$sha  $out" | sha256sum -c --status 2>/dev/null && return 0
  for from in "$url" "$mirror" "$url" "$mirror" "$url" "$mirror"; do
    log "fetch $from"
    if download --retry 0 "$from" -o "$out" && echo "$sha  $out" | sha256sum -c --status; then
      return 0
    fi
    sleep 5
  done
  rm -f "$out"
  log "no source has $file with its hash"
  exit 3
}

# Vanilla kernel.org tarball, checked against kernel.org's own published
# sha256sums rather than a hash we would have to keep in sync by hand.
fetch_kernel() {
  [[ -d $KDIR ]] && return 0
  if [[ $KVER == *-rc* ]]; then
    fetch "https://git.kernel.org/torvalds/t/linux-$KVER.tar.gz" "$TOP/linux-$KVER.tar.gz" "$KRC_SHA"
    tar -xzf "$TOP/linux-$KVER.tar.gz" -C "$TOP"
    return 0
  fi
  local expected
  expected=$(awk -v f="linux-$KVER.tar.xz" '$2 == f {print $1}' "$TOP/sha256sums.asc" 2>/dev/null || true)
  if [[ -z $expected ]] || ! echo "$expected  $TOP/linux-$KVER.tar.xz" | sha256sum -c --status 2>/dev/null; then
    log "fetch linux-$KVER"
    download "$KURL" -o "$TOP/linux-$KVER.tar.xz"
    download "https://cdn.kernel.org/pub/linux/kernel/v${KMAJOR}.x/sha256sums.asc" -o "$TOP/sha256sums.asc"
    expected=$(grep " linux-$KVER.tar.xz\$" "$TOP/sha256sums.asc" | awk '{print $1}')
    [[ -n $expected ]] || { log "linux-$KVER.tar.xz not found in kernel.org sha256sums"; exit 3; }
    echo "$expected  $TOP/linux-$KVER.tar.xz" | sha256sum -c -
  fi
  tar -xJf "$TOP/linux-$KVER.tar.xz" -C "$TOP"
}

# The gen_init_cpio list every initramfs starts from: a plain directory cannot carry device
# nodes, and /dev/console has to exist before init runs. Applet links are made by init itself
# (busybox --install), so only the binary goes in. The board appends its own files.
initramfs_common() {
  local busybox=$1
  cat <<EOF
dir /bin 0755 0 0
dir /sbin 0755 0 0
dir /usr 0755 0 0
dir /usr/bin 0755 0 0
dir /usr/sbin 0755 0 0
dir /etc 0755 0 0
dir /dev 0755 0 0
dir /proc 0755 0 0
dir /sys 0755 0 0
dir /tmp 1777 0 0
dir /mnt 0755 0 0
dir /var 0755 0 0
nod /dev/console 0600 0 0 c 5 1
nod /dev/null 0666 0 0 c 1 3
file /bin/busybox $busybox 0755 0 0
file /init $COMMON/initramfs/init 0755 0 0
file /sbin/net-up $COMMON/initramfs/net-up 0755 0 0
file /sbin/net-down $COMMON/initramfs/net-down 0755 0 0
file /sbin/nousb $COMMON/initramfs/nousb 0755 0 0
file /etc/board.sh $HERE/initramfs/board.sh 0644 0 0
EOF
}

# A script with a syntax error stops init or rcS before the ways in are up, so every shell script in
# the list is parsed here first.
check_initramfs_scripts() {
  local list=$1 kind dst src
  while read -r kind dst src _; do
    [[ $kind == file ]] || continue
    [[ $src == *.sh ]] || { [[ $(head -c 2 "$src") == '#!' ]] && head -n 1 "$src" | grep -q sh; } || continue
    sh -n "$src" || { log "syntax error in $src ($dst)"; exit 4; }
  done < "$list"
}

# Applies every patch in a directory to a tree, and accepts one that is already in. A series whose patches
# touch the same lines cannot be checked one by one on a tree that has them all, so a finished series is
# stamped and skipped the next time.
apply_patches() {
  local dir=$1 tree=$2 p sum stamp
  sum=$(cat "$dir"/*.patch 2>/dev/null | sha256sum | cut -d' ' -f1)
  stamp=$tree/.livi-applied-$(basename "$dir")
  [[ -f $stamp && $(cat "$stamp") == "$sum" ]] && return 0
  for p in "$dir"/*.patch; do
    [[ -e $p ]] || continue
    ( cd "$tree" && patch -p1 -N -r- -s < "$p" ) \
      || ( cd "$tree" && patch -p1 -R --dry-run -s < "$p" >/dev/null ) \
      || { log "patch $(basename "$p") failed, remove $tree to start from a clean tree"; exit 5; }
  done
  echo "$sum" > "$stamp"
}
