#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Build dmenu, the X11 menu, against the Samsara sysroot. Pinned upstream
# 5.4 release; no source is vendored here.
#
#   ./ports/dmenu/build.sh
#
# Output: target/user-dmenu.elf -> /bin/dmenu, plus a sysroot copy.

set -euo pipefail

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
COMMIT=d893c63cdd927c33b9b8c9bc52aaa284199a650a
REPO=https://git.suckless.org/dmenu
SRC="${SAMSARA_DMENU_SRC:-$ROOT/build/dmenu-src}"
BUILD="$ROOT/build/dmenu-build"
SYSROOT="$ROOT/build/sysroot"
USR="$SYSROOT/usr"
LIBC="$USR/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
TARGET="$ROOT/target"

say() { printf '\033[1;34m[dmenu]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[dmenu]\033[0m %s\n' "$*" >&2; exit 1; }

[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot at $LIBC"

if [ ! -d "$SRC/.git" ]; then
  say "cloning dmenu @ ${COMMIT:0:12}"
  rm -rf "$SRC"
  git clone --quiet "$REPO" "$SRC" || die "clone failed"
fi
if ! git -C "$SRC" cat-file -e "$COMMIT^{commit}" 2>/dev/null; then
  git -C "$SRC" fetch --quiet "$REPO" "$COMMIT" || die "fetch failed"
fi
if [ "$(git -C "$SRC" rev-parse HEAD)" != "$COMMIT" ]; then
  git -C "$SRC" checkout --quiet "$COMMIT" || die "checkout failed"
fi

cp -f "$SRC/config.def.h" "$SRC/config.h"
python3 "$PORT/tools/patch-no-xim.py" "$SRC/dmenu.c" || die "XIM patch failed"

export PKG_CONFIG_LIBDIR="$USR/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"
archives_for() {
  pkg-config --libs --static "$@" | tr ' ' '\n' \
    | awk -v libdir="$LIBC" '/^-l/ { printf "%s/lib%s.a\n", libdir, substr($0, 3) }'
}
DEPLIBS=$( { archives_for x11 xinerama xft fontconfig freetype2 xrender; } \
          | awk '!seen[$0]++' | tr '\n' ' ')
[ -n "$DEPLIBS" ] || die "no dependency archives resolved"

CFLAGS="-g0 -O2 -ffreestanding -fno-stack-protector -fPIC -D_DEFAULT_SOURCE \
-D_BSD_SOURCE -D_XOPEN_SOURCE=700 -D_POSIX_C_SOURCE=200809L -DVERSION=\"5.4\""
CPPFLAGS="-nostdinc -isystem $USR/include/freetype2 -isystem $USR/include \
-isystem $FREESTND"
LDFLAGS="-static -nostdlib -fuse-ld=lld -Wl,--defsym=syscall=__do_syscall4 \
-Wl,--build-id=none -Wl,--image-base=0x110000 $LIBC/crt1.o $LIBC/libc.a"

mkdir -p "$BUILD" "$TARGET"
say "building"
clang --target=x86_64-pc-samsara $CFLAGS $CPPFLAGS \
  -o "$BUILD/dmenu" "$SRC/dmenu.c" "$SRC/drw.c" "$SRC/util.c" \
  $LDFLAGS $DEPLIBS "$LIBC/libc.a" \
  || die "compile or link failed"

readelf -l "$BUILD/dmenu" | grep -q INTERP && die "dmenu has an INTERP segment"
cp -f "$BUILD/dmenu" "$TARGET/user-dmenu.elf"
mkdir -p "$USR/bin"
cp -f "$BUILD/dmenu" "$USR/bin/dmenu"
say "built $TARGET/user-dmenu.elf ($(du -h "$TARGET/user-dmenu.elf" | cut -f1))"
