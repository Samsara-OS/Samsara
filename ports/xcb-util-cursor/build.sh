#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream build of xcb-util-cursor for the Samsara sysroot.
set -euo pipefail
NAME=xcb-util-cursor
REPO=https://gitlab.freedesktop.org/xorg/lib/libxcb-cursor.git
COMMIT=7b0fa99aa13084a9bf7be4180066f6a74b0adef1
TARBALL_URL=https://xorg.freedesktop.org/archive/individual/lib/xcb-util-cursor-0.1.6.tar.xz
TARBALL_SHA=fdeb8bd127873519be5cc70dcd0d3b5d33b667877200f9925a59fdcad8f7a933
DEPS="xcb:libxcb xcb-render:libxcb xcb-image:xcb-util-image xcb-renderutil:xcb-util-renderutil"
PROVIDES_PC=xcb-cursor
EXTRA_CONFIG=""
. "$(dirname "$0")/../common/autotools-cross.sh"
