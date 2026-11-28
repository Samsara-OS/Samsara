#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream startup-notification 0.9 for the Samsara sysroot.
set -euo pipefail
NAME=startup-notification
REPO=https://gitlab.freedesktop.org/xdg/startup-notification.git
COMMIT=fce365db713897a9cc6b52cac6536f4cb9c3abf1
DEPS="x11:libx11 xproto:xorgproto"
export lf_cv_sane_realloc=yes
FORCE_AUTORECONF=1
CLEAR_ACLOCAL=1
PROVIDES_PC=libstartup-notification-1.0
EXTRA_CONFIG="--x-includes=$(cd "$(dirname "$0")/../.." && pwd)/build/sysroot/usr/include --x-libraries=$(cd "$(dirname "$0")/../.." && pwd)/build/sysroot/usr/lib/x86_64-pc-samsara"
. "$(dirname "$0")/../common/autotools-cross.sh"
