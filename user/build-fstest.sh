#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Build user/fstest.c against the Samsara mlibc sysroot. Same link as
# user/build-chello.sh: lld's default script + --image-base above the first
# page, the raw syscall entry defsym'd, and the static-PIE anchor supplied.

set -e

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SYSROOT="$ROOT/build/sysroot/usr"
LIB="$SYSROOT/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"

if [ ! -f "$LIB/libc.a" ]; then
	echo "fstest: no mlibc sysroot at $LIB -- run 'make mlibc' first" >&2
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
	-o "$ROOT/target/user-fstest.elf" \
	"$ROOT/user/fstest.c" \
	"$ANCHOR/dso.c" \
	"$LIB/libz.a" "$LIB/crt1.o" "$LIB/libc.a" \
	-Wl,--image-base=0x110000 \
	-Wl,--defsym=syscall=__do_syscall4 \
	-Wl,--build-id=none \
	-Wl,--export-dynamic

echo "fstest: built target/user-fstest.elf"
