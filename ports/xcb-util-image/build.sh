#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream build of xcb-util-image for the Samsara sysroot.
set -euo pipefail
NAME=xcb-util-image
REPO=https://gitlab.freedesktop.org/xorg/lib/libxcb-image.git
COMMIT=525ce59fe2329d4b23fc0c52ed9dd92daac8ac2a
TARBALL_URL=https://xorg.freedesktop.org/archive/individual/lib/xcb-util-image-0.4.1.tar.xz
TARBALL_SHA=ccad8ee5dadb1271fd4727ad14d9bd77a64e505608766c4e98267d9aede40d3d
DEPS="xcb:libxcb xcb-render:libxcb"
PROVIDES_PC=xcb-image
EXTRA_CONFIG=""
. "$(dirname "$0")/../common/autotools-cross.sh"
