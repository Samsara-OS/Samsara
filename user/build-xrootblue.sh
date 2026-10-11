#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Build user/xrootblue.c against the Samsara mlibc sysroot (see ports/mlibc).
#
# The one C program here that links against libX11 rather than only libc, and
# the reason is the point of it: it has to speak the X protocol over the socket
# the display server binds, so it goes through the same client library every
# other X program in the tree does. A hand-written client would be a second
# implementation of a protocol that already has one.
#
# The link order is the same one ports/libxkbfile's consumer uses and for the
# same reason: libX11's XKB runtime calls back into libxkbfile, so libxkbfile
# comes first.
#
# Same link flags as the other C programs here, and for the same reasons: the
# kernel loader rejects an image that starts at or below the first page, which
# is what `--image-base` shifts it above; `syscall` is bound with --defsym
# because mlibc's <unistd.h> does not export the raw entry; and `__dso_handle`
# is supplied explicitly because libX11.a has C++ objects in it and a
# freestanding link does not get the anchor a hosted toolchain injects.
set -e

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SYSROOT="$ROOT/build/sysroot/usr"
LIB="$SYSROOT/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"

if [ ! -f "$LIB/libc.a" ]; then
	echo "xrootblue: no mlibc sysroot at $LIB -- run 'make mlibc' first" >&2
	exit 1
fi
if [ ! -f "$LIB/libX11.a" ]; then
	echo "xrootblue: no libX11 at $LIB -- run ports/libx11/build.sh first" >&2
	exit 1
fi

ANCHOR=$(mktemp -d)
trap 'rm -rf "$ANCHOR"' EXIT
printf 'void *__dso_handle = 0;\n' > "$ANCHOR/dso.c"

# shellcheck disable=SC2086
clang --target=x86_64-pc-samsara \
	-ffreestanding -nostdlib -static-pie -fPIE \
	-fno-builtin -D_GNU_SOURCE -O2 \
	-nostdinc \
	-isystem "$SYSROOT/include" \
	-isystem "$FREESTND" \
	-o "$ROOT/target/user-xrootblue.elf" \
	"$ROOT/user/xrootblue.c" "$ANCHOR/dso.c" \
	-Wl,--start-group \
	"$LIB/libX11.a" "$LIB/libxcb.a" "$LIB/libXau.a" "$LIB/libXdmcp.a" \
	"$LIB/libxkbfile.a" \
	-Wl,--end-group \
	"$LIB/crt1.o" "$LIB/libc.a" \
	-Wl,--image-base=0x110000 \
	-Wl,--defsym=syscall=__do_syscall4 \
	-Wl,--build-id=none

echo "xrootblue: built target/user-xrootblue.elf"