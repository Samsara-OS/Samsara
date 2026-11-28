#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream build of xcb-util-xrm for the Samsara sysroot.
set -euo pipefail
NAME=xcb-util-xrm
REPO=https://github.com/Airblader/xcb-util-xrm.git
COMMIT=a485748ec1a1d2125ce25c7cca0ef6062bff8c88
TARBALL_URL=https://github.com/Airblader/xcb-util-xrm/archive/refs/tags/v1.3.tar.gz
TARBALL_SHA=9d4a66c7366abb4840f6f822c613e1776c5898235358de728ba4554263fa0783
DEPS="xcb:libxcb xcb-aux:xcb-util x11:libx11"
PROVIDES_PC=xcb-xrm
EXTRA_CPPFLAGS="-isystem $(cd "$(dirname "$0")" && pwd)/include"
EXTRA_CONFIG=""
. "$(dirname "$0")/../common/autotools-cross.sh"
