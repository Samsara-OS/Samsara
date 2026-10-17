#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Build user/xinit.c against the Samsara mlibc sysroot (see ports/mlibc).
#
# It links the C library and nothing else. It is a program that starts three
# other programs and waits for one of them, so anything it pulled in would be a
# library that has to be correct for this program to reach its first fork --
# which is the one part of it that cannot be checked by running it, because by
# the time it has run, the bug it was going to have is behind it.
set -e

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SYSROOT="$ROOT/build/sysroot/usr"
LIB="$SYSROOT/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"

if [ ! -f "$LIB/libc.a" ]; then
	echo "xinit: no mlibc sysroot at $LIB -- run 'make mlibc' first" >&2
	exit 1
fi

ANCHOR=$(mktemp -d)
trap 'rm -rf "$ANCHOR"' EXIT
printf 'void *__dso_handle = 0;\n' > "$ANCHOR/dso.c"

# shellcheck disable=SC2086
clang --target=x86_64-pc-samsara \
	-ffreestanding -nostdlib -static-pie -fPIE \
	-fno-builtin -D_GNU_SOURCE -D_DEFAULT_SOURCE -O2 \
	-nostdinc \
	-isystem "$SYSROOT/include" \
	-isystem "$FREESTND" \
	-o "$ROOT/target/user-xinit.elf" \
	"$ROOT/user/xinit.c" "$ROOT/user/twm-data.c" "$ANCHOR/dso.c" \
	-Wl,--start-group \
	"$LIB/libm.a" \
	-Wl,--end-group \
	"$LIB/crt1.o" "$LIB/libc.a" \
	-Wl,--image-base=0x110000 \
	-Wl,--defsym=syscall=__do_syscall4 \
	-Wl,--build-id=none

echo "xinit: built target/user-xinit.elf"