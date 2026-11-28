#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
set -euo pipefail
NAME=libxpresent
REPO=https://gitlab.freedesktop.org/xorg/lib/libxpresent.git
COMMIT=4d92149372461bf575e8a09b1064a2884c38c3aa
DEPS="x11:libx11 xext:libxext xproto:xorgproto presentproto:xorgproto"
PROVIDES_PC=xpresent
. "$(dirname "$0")/../common/autotools-cross.sh"
