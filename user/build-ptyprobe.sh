#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Build user/ptyprobe.c against the Samsara mlibc sysroot (see ports/mlibc).
#
# The one program here that links the whole font stack rather than only libX11:
# it opens a display, initialises the font search, names a font, opens a face and
# rasterises a glyph, and it says which of those it is in. That is the same
# sequence a terminal performs, in the same order, so the last line in the log
# names the step a terminal would be in.
#
# The archives are named in dependency order rather than sorted, and the order is
# the reason for the `--start-group`: libXft calls fontconfig, which calls
# FreeType and Expat, and all of them call the X client library, which calls
# libxcb. A static archive is scanned once, in command-line order, and is pulled
# in only for a name that is still undefined when it is reached, so any order
# that is merely alphabetical will leave something undefined. The group makes the
# linker repeat the round until nothing new is pulled in, which is the same thing
# without having to get the order right by hand.
#
# Same link flags as the other C programs here, and for the same reasons: the
# kernel loader rejects an image that starts at or below the first page, which is
# what `--image-base` shifts it above; `syscall` is bound with --defsym because
# mlibc's <unistd.h> does not export the raw entry; and `__dso_handle` is supplied
# explicitly because a freestanding link does not get the anchor a hosted
# toolchain injects.
set -e

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SYSROOT="$ROOT/build/sysroot/usr"
LIB="$SYSROOT/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"

if [ ! -f "$LIB/libc.a" ]; then
	echo "ptyprobe: no mlibc sysroot at $LIB -- run 'make mlibc' first" >&2
	exit 1
fi
for a in libX11 libXft libfontconfig libfreetype libexpat; do
	if [ ! -f "$LIB/$a.a" ]; then
		echo "ptyprobe: no $a at $LIB -- run the port that provides it first" >&2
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
	-o "$ROOT/target/user-ptyprobe.elf" \
	"$ROOT/user/ptyprobe.c" "$ANCHOR/dso.c" \
	-Wl,--start-group \
	"$LIB/libXft.a" "$LIB/libfontconfig.a" "$LIB/libfreetype.a" "$LIB/libz.a" \
	"$LIB/libexpat.a" "$LIB/libXrender.a" \
	"$LIB/libX11.a" "$LIB/libxcb.a" "$LIB/libXau.a" "$LIB/libXdmcp.a" \
	"$LIB/libxkbfile.a" \
	"$LIB/libm.a" \
	-Wl,--end-group \
	"$LIB/crt1.o" "$LIB/libc.a" \
	-Wl,--image-base=0x110000 \
	-Wl,--defsym=syscall=__do_syscall4 \
	-Wl,--build-id=none

echo "ptyprobe: built target/user-ptyprobe.elf"
