#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Build user/lwipd.c against the Samsara mlibc sysroot and the lwip port.
#
# The daemon is the system's network stack, so it links liblwip.a — the
# archive the lwip port installs — next to libc. Everything else in the link
# is the same recipe getty uses; see user/build-getty.sh for why the
# specific flags are the specific flags.
#
# Prerequisite chain, deliberate: this script refuses to build without
# liblwip.a instead of silently building a daemon missing half its brain.
# `make` orders user-bins after the port stamps, so in the normal flow the
# chain has already run.
set -e

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SYSROOT="$ROOT/build/sysroot/usr"
LIB="$SYSROOT/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"

if [ ! -f "$LIB/libc.a" ]; then
	echo "lwipd: no mlibc sysroot at $LIB -- run 'make mlibc' first" >&2
	exit 1
fi
if [ ! -f "$LIB/liblwip.a" ]; then
	echo "lwipd: no $LIB/liblwip.a -- run ./ports/lwip/build.sh first" >&2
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
	-o "$ROOT/target/user-lwipd.elf" \
	"$ROOT/user/lwipd.c" "$ANCHOR/dso.c" \
	"$LIB/crt1.o" "$LIB/liblwip.a" "$LIB/libc.a" \
	-Wl,--image-base=0x110000 \
	-Wl,--defsym=syscall=__do_syscall4 \
	-Wl,--build-id=none

echo "lwipd: built target/user-lwipd.elf"
