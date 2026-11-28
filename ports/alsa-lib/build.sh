#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream alsa-lib 1.2.16 for the Samsara sysroot.
set -euo pipefail
NAME=alsa-lib
REPO=https://github.com/alsa-project/alsa-lib.git
COMMIT=08b532cd3da9ac8f683bcb4e4beb9b74c39c1782
DEPS=""
EXTRA_CPPFLAGS="-isystem $(cd "$(dirname "$0")" && pwd)/include"
PROVIDES_PC=alsa
POST_CHECKOUT="sed -i 's/#define versionsort64 versionsort/#define versionsort64 alphasort/' include/local.h"
EXTRA_CONFIG="--disable-python --disable-python2 --disable-resmgr \
--disable-aload --without-libdl --disable-mixer-modules \
--disable-mixer-pymods --disable-old-symbols --disable-ucm --disable-topology"
. "$(dirname "$0")/../common/autotools-cross.sh"

mkdir -p "$SYSROOT/usr/include/sys"
cp -f "$(dirname "$0")/include/sys/endian.h" "$SYSROOT/usr/include/sys/endian.h"
