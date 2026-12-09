#!/bin/sh
case $ACTION in
add)
    label=$(busybox blkid /dev/$MDEV | sed -n 's/.* LABEL="\([^"]*\)".*/\1/p')
    dir=/media/${label:-$MDEV}
    mkdir -p "$dir"
    mount -o ro,noatime /dev/$MDEV "$dir" 2>/dev/null || busybox rmdir "$dir"
    ;;
remove)
    umount -l /dev/$MDEV 2>/dev/null
    busybox rmdir /media/* 2>/dev/null
    ;;
esac
