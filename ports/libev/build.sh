#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream libev 4.33 for the Samsara sysroot.
set -euo pipefail
NAME=libev
REPO=http://dist.schmorp.de/libev/
COMMIT=4.33
TARBALL_URL=https://dist.schmorp.de/libev/libev-4.33.tar.gz
TARBALL_SHA=507eb7b8d1015fbec5b935f34ebed15bf346bed04a11ab82b8eee848c4205aea
DEPS=""
PROVIDES_LIB=ev
EXTRA_CONFIG="--disable-dependency-tracking"
. "$(dirname "$0")/../common/autotools-cross.sh"
LIBC="$ROOT/build/sysroot/usr/lib/x86_64-pc-samsara"
mkdir -p "$LIBC/pkgconfig"
cat > "$LIBC/pkgconfig/libev.pc" <<'PC'
prefix=/usr
libdir=/usr/lib/x86_64-pc-samsara
includedir=/usr/include

Name: libev
Description: high performance event loop
Version: 4.33
Libs: -L${libdir} -lev
Cflags: -I${includedir}
PC
