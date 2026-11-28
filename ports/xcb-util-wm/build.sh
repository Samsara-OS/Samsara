#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream build of xcb-util-wm for the Samsara sysroot.
set -euo pipefail
NAME=xcb-util-wm
REPO=https://gitlab.freedesktop.org/xorg/lib/libxcb-wm.git
COMMIT=0c6681e465c9cc7b1fbb60778ba1eaa61ab01a14
TARBALL_URL=https://xorg.freedesktop.org/archive/individual/lib/xcb-util-wm-0.4.2.tar.xz
TARBALL_SHA=62c34e21d06264687faea7edbf63632c9f04d55e72114aa4a57bb95e4f888a0b
DEPS="xcb:libxcb"
PROVIDES_PC=xcb-icccm
EXTRA_CONFIG=""
. "$(dirname "$0")/../common/autotools-cross.sh"
