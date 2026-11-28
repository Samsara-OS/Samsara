#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
set -euo pipefail
NAME=libxscrnsaver
REPO=https://gitlab.freedesktop.org/xorg/lib/libxscrnsaver.git
COMMIT=60c957ba8a727d01b376da0142aef7e18aa86fe1
DEPS="x11:libx11 xext:libxext xproto:xorgproto"
PROVIDES_PC=xscrnsaver
. "$(dirname "$0")/../common/autotools-cross.sh"
