#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Port the Greybird GTK 3 theme and its xfwm4 decoration assets into the
# sysroot and the Blaze Desktop image.
#
# Upstream ships SCSS and expects sassc at build time. Samsara's image build
# has no Sass toolchain, so the two compiled stylesheets are checked in under
# generated/ (tools/regenerate-css.sh records how they were made). The rest
# of the theme -- PNG assets and the xfwm4 XPM button set -- is copied from
# the pinned checkout, so stylesheet and artwork stay at one revision.
#
# Output:
#   build/sysroot/usr/share/themes/Greybird/...
#   target/blaze-data/usr/share/themes/Greybird/...
#
#   ./ports/greybird-theme/build.sh

set -euo pipefail

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
COMMIT=7e4507d7713b2aaf41f8cfef2a1a9e214a4d8b6f   # v3.23.4
REPO=https://github.com/shimmerproject/Greybird.git
SRC="$ROOT/build/greybird-src"
SYSROOT="$ROOT/build/sysroot"
TARGET="$ROOT/target"
DATA="$TARGET/blaze-data"

say() { printf '\033[1;34m[greybird-theme]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[greybird-theme]\033[0m %s\n' "$*" >&2; exit 1; }

if [ ! -d "$SRC/.git" ]; then
  say "cloning Greybird @ ${COMMIT:0:12}"
  rm -rf "$SRC"
  git clone --quiet --depth 1 "$REPO" "$SRC" \
    || die "clone failed"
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
  mkdir -p "$dest/gtk-3.0/assets" "$dest/xfwm4"

  # index.theme: keep Greybird's own name, but point the icon lookup at the
  # PNG icon theme this tree actually ships.
  sed -e 's/^IconTheme=.*/IconTheme=Adwaita/' \
      "$SRC/light/index.theme" > "$dest/index.theme"

  cp -f "$PORT/generated/gtk.css" "$dest/gtk-3.0/gtk.css"
  cp -f "$PORT/generated/gtk-dark.css" "$dest/gtk-3.0/gtk-dark.css"
  cp -f "$SRC"/light/gtk-3.0/assets/*.png "$dest/gtk-3.0/assets/"
  cp -f "$SRC"/light/gtk-3.0/assets/*.svg "$dest/gtk-3.0/assets/" 2>/dev/null || true

  # Blaze WM reads these with libXpm from /usr/share/themes/Greybird/xfwm4.
  cp -f "$SRC"/light/xfwm4/*.xpm "$dest/xfwm4/"
  cp -f "$SRC"/light/xfwm4/*.png "$dest/xfwm4/"
  cp -f "$SRC"/light/xfwm4/themerc "$dest/xfwm4/"
}

say "installing into $SYSROOT/usr/share/themes/Greybird"
install_tree "$SYSROOT/usr/share/themes/Greybird"

say "staging into $DATA/usr/share/themes/Greybird"
install_tree "$DATA/usr/share/themes/Greybird"

say "done"
