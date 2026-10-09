#!/bin/sh
# SPDX-License-Identifier: Zlib
# Copyright (C) 2026 Harsh Nikarsa
#
# Build user/socktest.c against the Samsara mlibc sysroot (see ports/mlibc).
#
# The same link as user/build-chello.sh, and for the same reasons: lld's default
# script produces the PT_LOAD/PT_TLS/PT_DYNAMIC arrangement the kernel loader
# wants, `--image-base` moves the image off the first page, and the two symbols a
# freestanding link has to be handed are given explicitly. See the comment at the
# top of user/build-getty.sh for why none of that is written out here by hand.
set -e

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SYSROOT="$ROOT/build/sysroot/usr"
LIB="$SYSROOT/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"

if [ ! -f "$LIB/libc.a" ]; then
	echo "socktest: no mlibc sysroot at $LIB -- run 'make mlibc' first" >&2
	exit 1
fi

# The shared object the loader cases load, and its bytes compiled in. See
# user/build-dltest.sh for why the fixture is carried inside the test rather
# than found on the filesystem.
sh "$ROOT/user/build-dltest.sh"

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
	-o "$ROOT/target/user-socktest.elf" \
	"$ROOT/user/socktest.c" "$ROOT/target/gen/dltest-bytes.c" \
	"$ANCHOR/dso.c" \
	"$LIB/libz.a" "$LIB/crt1.o" "$LIB/libc.a" \
	-Wl,--image-base=0x110000 \
	-Wl,--defsym=syscall=__do_syscall4 \
	-Wl,--build-id=none \
	-Wl,--export-dynamic

echo "socktest: built target/user-socktest.elf"