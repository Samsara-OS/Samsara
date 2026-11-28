#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream build of xcb-util for the Samsara sysroot.
set -euo pipefail
NAME=xcb-util
REPO=https://gitlab.freedesktop.org/xorg/lib/libxcb-util.git
COMMIT=3a157762578a2e4253a7cb40d2854a3444d5a9df
TARBALL_URL=https://xorg.freedesktop.org/archive/individual/lib/xcb-util-0.4.1.tar.xz
TARBALL_SHA=5abe3bbbd8e54f0fa3ec945291b7e8fa8cfd3cccc43718f8758430f94126e512
DEPS="xcb:libxcb xproto:xorgproto"
PROVIDES_PC=xcb-util
EXTRA_CONFIG=""
. "$(dirname "$0")/../common/autotools-cross.sh"
