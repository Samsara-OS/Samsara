#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Build user/xprobe.c against the Samsara mlibc sysroot (see ports/mlibc).
#
# It links libX11 and libxcb and nothing else: it exists to ask the display
# server questions, so anything else it pulled in would be a variable that
# changes between one answer and the next. The archive order and the --start-group
# are the same as build-ptyprobe.sh's and for the same reason -- a static
# archive is scanned once, in order, and the group makes the linker repeat the
# round rather than leaving the order to be got right by hand.
set -e

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SYSROOT="$ROOT/build/sysroot/usr"
LIB="$SYSROOT/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"

if [ ! -f "$LIB/libc.a" ]; then
	echo "xprobe: no mlibc sysroot at $LIB -- run 'make mlibc' first" >&2
	exit 1
fi
for a in libX11 libxcb libXft libfontconfig libfreetype libexpat; do
	if [ ! -f "$LIB/$a.a" ]; then
		echo "xprobe: no $a at $LIB -- run the port that provides it first" >&2
		exit 1
	fi
done

ANCHOR=$(mktemp -d)
trap 'rm -rf "$ANCHOR"' EXIT
printf 'void *__dso_handle = 0;\n' > "$ANCHOR/dso.c"

# shellcheck disable=SC2086
clang --target=x86_64-pc-samsara \
	-ffreestanding -nostdlib -static-pie -fPIE \
	-fno-builtin -D_GNU_SOURCE -D_DEFAULT_SOURCE -O2 \
	-nostdinc \
	-isystem "$SYSROOT/include/freetype2" \
	-isystem "$SYSROOT/include" \
	-isystem "$FREESTND" \
	-o "$ROOT/target/user-xprobe.elf" \
	"$ROOT/user/xprobe.c" "$ANCHOR/dso.c" \
	-Wl,--start-group \
	"$LIB/libXft.a" "$LIB/libfontconfig.a" "$LIB/libfreetype.a" "$LIB/libz.a" \
	"$LIB/libexpat.a" "$LIB/libXrender.a" \
	"$LIB/libX11.a" "$LIB/libxcb.a" "$LIB/libXau.a" "$LIB/libXdmcp.a" \
	"$LIB/libm.a" \
	-Wl,--end-group \
	"$LIB/crt1.o" "$LIB/libc.a" \
	-Wl,--image-base=0x110000 \
	-Wl,--defsym=syscall=__do_syscall4 \
	-Wl,--build-id=none

echo "xprobe: built target/user-xprobe.elf"
