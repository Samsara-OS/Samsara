#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Port the PNG icon set from Adwaita 3.38.0. Newer Adwaita releases ship
# almost entirely symbolic SVG icons, which this tree cannot render (no
# librsvg loader in gdk-pixbuf), so 3.38 is pinned on purpose: it is the
# last generation with a complete set of real PNG icons.
#
#   ./ports/adwaita-icons/build.sh
#
# Output: build/sysroot/usr/share/icons/Adwaita and target/blaze-data/...

set -euo pipefail

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
COMMIT=710fcd314a56e4e856388f2cc0a2de02e3941920   # 3.38.0
REPO=https://gitlab.gnome.org/GNOME/adwaita-icon-theme.git
SRC="$ROOT/build/adwaita-icons-src"
SYSROOT="$ROOT/build/sysroot"
DATA="$ROOT/target/blaze-data"

say() { printf '\033[1;34m[adwaita-icons]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[adwaita-icons]\033[0m %s\n' "$*" >&2; exit 1; }

if [ ! -d "$SRC/.git" ]; then
  say "cloning Adwaita icons @ ${COMMIT:0:12}"
  rm -rf "$SRC"
  git clone --quiet --depth 1 "$REPO" "$SRC" || die "clone failed"
fi
if ! git -C "$SRC" cat-file -e "$COMMIT^{commit}" 2>/dev/null; then
  git -C "$SRC" fetch --quiet "$REPO" "$COMMIT" || die "fetch failed"
fi
if [ "$(git -C "$SRC" rev-parse HEAD)" != "$COMMIT" ]; then
  git -C "$SRC" checkout --quiet "$COMMIT" || die "checkout failed"
fi

install_tree() {
  local dest="$1"
  rm -rf "$dest"
  mkdir -p "$dest"
  python3 "$PORT/tools/install-icons.py" "$SRC/Adwaita" "$dest" \
    || die "icon installation failed"
}

say "installing into $SYSROOT/usr/share/icons/Adwaita"
install_tree "$SYSROOT/usr/share/icons/Adwaita"

say "staging into $DATA/usr/share/icons/Adwaita"
install_tree "$DATA/usr/share/icons/Adwaita"

say "done"
