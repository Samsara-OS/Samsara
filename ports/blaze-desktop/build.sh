#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Build Blaze Desktop, the Samsara GTK 3 shell, against this tree's sysroot.
#
# The source lives beside this script: there is no upstream to pin. The link
# is the one ports/about/build.sh proved against the same GTK chain -- every
# static archive in one --start-group, because GObject/GIO, GTK/GDK, Pango/
# Cairo and X11/XCB refer to each other in both directions.
#
# Output:
#   target/user-blaze-desktop.elf   installed at /bin/blaze-desktop
#   target/blaze-data/              runtime data staged into the image
#   build/sysroot/usr/bin/          a build-visible copy for other ports
#
#   ./ports/blaze-desktop/build.sh

set -euo pipefail

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SYSROOT="$ROOT/build/sysroot"
USR="$SYSROOT/usr"
LIB="$USR/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
TARGET="$ROOT/target"
DATA="$TARGET/blaze-data"

say() { printf '\033[1;34m[blaze-desktop]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[blaze-desktop]\033[0m %s\n' "$*" >&2; exit 1; }

[ -f "$LIB/libc.a" ] || die "no mlibc sysroot at $LIB -- run ports/mlibc/build.sh first"
[ -f "$LIB/libgtk-3.a" ] || die "no libgtk-3.a -- run ports/gtk3/build.sh first"
[ -f "$PORT/src/blaze-desktop.c" ] || die "missing $PORT/src/blaze-desktop.c"

export PKG_CONFIG_LIBDIR="$USR/share/pkgconfig:$LIB/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"

INC=$(pkg-config --cflags gtk+-3.0)
DEPLIBS=$(pkg-config --libs --static gtk+-3.0 \
  | tr ' ' '\n' \
  | awk -v libdir="$LIB" '
      /^-latomic$/ { next }
      /^-pthread$/ { next }
      /^-L/ { next }
      /^\// { print; next }
      /^-l/ { printf "%s/lib%s.a\n", libdir, substr($0, 3) }' \
  | awk '!seen[$0]++' | tr '\n' ' ')
case "$DEPLIBS" in
  *libgtk-3.a*) : ;;
  *) die "the gtk+-3.0 resolution is not the library chain: $DEPLIBS" ;;
esac

ANCHOR=$(mktemp -d)
trap 'rm -rf "$ANCHOR"' EXIT
printf 'void *__dso_handle = 0;\n' > "$ANCHOR/dso.c"

CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include
CLANG_RTLIB=$(clang --target=x86_64-pc-samsara -print-file-name=libclang_rt.builtins-x86_64.a)
[ -f "$CLANG_RTLIB" ] || \
  CLANG_RTLIB="$(dirname "$CLANG_INCLUDE")/lib/linux/libclang_rt.builtins-x86_64.a"
[ -f "$CLANG_RTLIB" ] || \
  CLANG_RTLIB="$(clang --print-runtime-dir)/libclang_rt.builtins.a"
[ -f "$CLANG_RTLIB" ] || die "no compiler builtins archive found"

mkdir -p "$TARGET"
say "compiling and linking"
clang --target=x86_64-pc-samsara \
  -ffreestanding -nostdlib -static-pie -fPIE \
  -fno-builtin -D_GNU_SOURCE -D_DEFAULT_SOURCE -O2 -g0 \
  -nostdinc $INC \
  -isystem "$USR/include" \
  -isystem "$FREESTND" \
  -o "$TARGET/user-blaze-desktop.elf" \
  "$PORT/src/blaze-desktop.c" "$ANCHOR/dso.c" \
  -Wl,--start-group \
  "$LIB/libgtk-3.a" \
  $DEPLIBS \
  -Wl,--end-group \
  "$LIB/crt1.o" "$LIB/libc.a" "$CLANG_RTLIB" \
  -Wl,--image-base=0x110000 \
  -Wl,--defsym=syscall=__do_syscall4 \
  -Wl,--build-id=none \
  || die "compile or link failed"

if readelf -l "$TARGET/user-blaze-desktop.elf" | grep -q INTERP; then
  die "the linked binary has an INTERP segment"
fi

mkdir -p "$USR/bin"
cp -f "$TARGET/user-blaze-desktop.elf" "$USR/bin/blaze-desktop"
chmod 755 "$USR/bin/blaze-desktop"

# Runtime data. Staged in target/ so tools/gen-rootfs.py can carry it into the
# image without pulling the whole 3.9 GiB sysroot in.
say "staging runtime data"
mkdir -p "$DATA/usr/share/blaze" "$DATA/usr/share/applications" \
         "$DATA/usr/share/backgrounds/blaze"
cp -f "$PORT/blaze.css" "$DATA/usr/share/blaze/blaze.css"
for desktop in "$PORT"/applications/*.desktop; do
  [ -e "$desktop" ] || continue
  cp -f "$desktop" "$DATA/usr/share/applications/$(basename "$desktop")"
done
python3 "$PORT/tools/gen-wallpapers.py" "$DATA/usr/share/backgrounds/blaze" \
  || die "wallpaper generation failed"
mkdir -p "$DATA/usr/share/blaze/icons"
python3 "$PORT/tools/gen-icons.py" "$DATA/usr/share/blaze/icons" \
  || die "icon generation failed"

say "built $TARGET/user-blaze-desktop.elf ($(du -h "$TARGET/user-blaze-desktop.elf" | cut -f1))"
say "done"
