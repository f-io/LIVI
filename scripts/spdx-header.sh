#!/bin/sh
set -eu

root=$(git rev-parse --show-toplevel)
mark='SPDX-FileCopyrightText:'
year="2025-$(date +%Y)"

header_line() { head -n 5 "$1" 2>/dev/null | grep "$mark.*Lasse Heitgres" | head -n1; }
first_is_rs_header() { head -n1 "$1" 2>/dev/null | grep -q "^// $mark"; }

if [ "${1:-}" = "--check" ]; then
  missing=$(git -C "$root" ls-files '*.rs' '*.slint' '*.java' ':!native/vendor' | while read -r f; do
    first_is_rs_header "$root/$f" || echo "$f"
  done)
  [ -z "$missing" ] && exit 0
  echo "missing license header:" >&2
  echo "$missing" >&2
  exit 1
fi

for f in "$@"; do
  line=$(header_line "$f" || true)
  if [ -n "$line" ]; then
    case "$line" in
      *"$mark $year Lasse Heitgres"*) : ;;
      *)
        tmp=$(mktemp)
        sed "s/${mark} [0-9-]* Lasse Heitgres/${mark} ${year} Lasse Heitgres/" "$f" > "$tmp"
        cat "$tmp" > "$f"
        rm -f "$tmp" ;;
    esac
  else
    case "$f" in
      *.rs | *.slint)
        tmp=$(mktemp)
        {
          echo "// ${mark} ${year} Lasse Heitgres"
          echo "// SPDX-License-Identifier: GPL-3.0-or-later"
          echo "// Additional terms: see NOTICE"
          echo
          cat "$f"
        } > "$tmp"
        cat "$tmp" > "$f"
        rm -f "$tmp" ;;
    esac
  fi
done
