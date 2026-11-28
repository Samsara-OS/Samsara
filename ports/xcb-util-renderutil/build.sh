#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream build of xcb-util-renderutil for the Samsara sysroot.
set -euo pipefail
NAME=xcb-util-renderutil
REPO=https://gitlab.freedesktop.org/xorg/lib/libxcb-render-util.git
COMMIT=5293d8b6165f23b9f7a8bcc903da0e4d7a75984c
TARBALL_URL=https://xorg.freedesktop.org/archive/individual/lib/xcb-util-renderutil-0.3.10.tar.xz
TARBALL_SHA=3e15d4f0e22d8ddbfbb9f5d77db43eacd7a304029bf25a6166cc63caa96d04ba
DEPS="xcb:libxcb xcb-render:libxcb"
PROVIDES_PC=xcb-renderutil
EXTRA_CONFIG=""
. "$(dirname "$0")/../common/autotools-cross.sh"
