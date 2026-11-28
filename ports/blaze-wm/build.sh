#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Build of Blaze WM, the Samsara X11 window manager, against the sysroot.
#
# Unlike the ports that fetch upstream, this one builds the sources that live
# beside this script in src/. Blaze WM is Samsara's own program: there is no
# upstream commit to pin, just the source in this port and the sysroot it was
# written against. A build is still a function of ports/blaze-wm/ and the
# sysroot, so it is reproducible in the same sense the other ports are.
#
#   ./ports/blaze-wm/build.sh
#
# Output: build/sysroot/usr/bin/blaze-wm

set -euo pipefail

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SRC="$PORT/src"
BUILD="$ROOT/build/blaze-wm-build"
SYSROOT="$ROOT/build/sysroot"
LIBC="$SYSROOT/usr/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"

say() { printf '\033[1;34m[blaze-wm]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[blaze-wm]\033[0m %s\n' "$*" >&2; exit 1; }

command -v clang >/dev/null 2>&1 || die "clang not found"
command -v pkg-config >/dev/null 2>&1 || die "pkg-config not found"
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot -- run ports/mlibc/build.sh first"
[ -f "$SRC/blaze-wm.c" ] || die "missing $SRC/blaze-wm.c"
[ -f "$SRC/blaze-wm.h" ] || die "missing $SRC/blaze-wm.h"

for pc in x11.pc xft.pc fontconfig.pc freetype2.pc xrender.pc; do
  [ -f "$LIBC/pkgconfig/$pc" ] || [ -f "$SYSROOT/usr/share/pkgconfig/$pc" ] \
    || die "$pc is not in the sysroot -- build the X client stack first"
done

export PKG_CONFIG_LIBDIR="$SYSROOT/usr/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"

# The same ordered, absolute-archive link the other X clients use: static
# archives are scanned once in command-line order, so dependencies come after
# the libraries that call them.
archives_for() {
  pkg-config --libs --static "$@" \
    | tr ' ' '\n' \
    | awk -v libdir="$LIBC" '/^-l/ { printf "%s/lib%s.a\n", libdir, substr($0, 3) }'
}
DEPLIBS=$( { archives_for xft; archives_for xpm; archives_for fontconfig;
             archives_for freetype2; archives_for xrender; archives_for x11; } \
          | awk '!seen[$0]++' | tr '\n' ' ')
[ -n "$DEPLIBS" ] || die "pkg-config resolved no X archives under $LIBC"
for a in $DEPLIBS; do
  [ -f "$a" ] || die "missing dependency archive $a"
done

CFLAGS="-g0 -ffreestanding -fno-stack-protector -fPIC -D_DEFAULT_SOURCE"
CPPFLAGS="-nostdinc -isystem $SYSROOT/usr/include/freetype2 \
          -isystem $SYSROOT/usr/include -isystem $FREESTND"
LDFLAGS="-static -nostdlib -fuse-ld=lld -Wl,--defsym=syscall=__do_syscall4 \
         -Wl,--build-id=none -Wl,--image-base=0x110000 \
         $LIBC/crt1.o $LIBC/libc.a"

mkdir -p "$BUILD"
say "compiling"
clang --target=x86_64-pc-samsara $CFLAGS $CPPFLAGS \
  -c "$SRC/blaze-wm.c" -o "$BUILD/blaze-wm.o" \
  || die "compile failed"

say "linking against $DEPLIBS"
clang --target=x86_64-pc-samsara -nostdlib -static -fuse-ld=lld \
  -Wl,--defsym=syscall=__do_syscall4 -Wl,--build-id=none \
  -Wl,--image-base=0x110000 \
  "$LIBC/crt1.o" "$BUILD/blaze-wm.o" $DEPLIBS "$LIBC/libc.a" -o "$BUILD/blaze-wm" \
  || die "link failed"

# The image carries the WM at /bin/blaze-wm (gen-rootfs packs every
# target/user-*.elf there); the sysroot copy is for other ports to see.
bin="$SYSROOT/usr/bin/blaze-wm"
mkdir -p "$(dirname "$bin")" "$ROOT/target"
cp -f "$BUILD/blaze-wm" "$bin"
chmod 755 "$bin"
cp -f "$BUILD/blaze-wm" "$ROOT/target/user-blaze-wm.elf"

readelf -l "$bin" | grep -q INTERP \
  && die "blaze-wm has an INTERP segment: it is dynamically linked"
readelf -h "$bin" | grep -q 'Type: *EXEC' \
  || die "blaze-wm is not an ET_EXEC image"

say "installed $bin ($(wc -c <"$bin" | tr -d ' ') bytes)"
say "done"
