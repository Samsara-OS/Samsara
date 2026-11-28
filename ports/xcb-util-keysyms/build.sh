#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream build of xcb-util-keysyms for the Samsara sysroot.
set -euo pipefail
NAME=xcb-util-keysyms
REPO=https://gitlab.freedesktop.org/xorg/lib/libxcb-keysyms.git
COMMIT=85e093f14b0ade2956e0a5d1c37cfde06d8b1ba6
TARBALL_URL=https://xorg.freedesktop.org/archive/individual/lib/xcb-util-keysyms-0.4.1.tar.xz
TARBALL_SHA=7c260a5294412aed429df1da2f8afd3bd07b7cba3fec772fba15a613a6d5c638
DEPS="xcb:libxcb"
PROVIDES_PC=xcb-keysyms
EXTRA_CONFIG=""
. "$(dirname "$0")/../common/autotools-cross.sh"
