#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Port the Adwaita theme and assets that ship inside GTK's own source tree
# into the Samsara sysroot and the Blaze Desktop runtime data.
#
# GTK 3 builds Adwaita from build/gtk3-src/gtk/theme/Adwaita into a GResource,
# so a GTK program can use the theme without any files on disk. Blaze Desktop
# still needs the installed theme for two reasons: GTK theme lookups by name
# outside the built-in resource, and programs that want to read the CSS or an
# asset off the filesystem. Copying from the pinned GTK checkout rather than
# fetching a separate tarball keeps the theme and the library at one revision.
#
# Output:
#   build/sysroot/usr/share/themes/Adwaita/...
#   target/blaze-data/usr/share/themes/Adwaita/...
#   target/blaze-data/etc/gtk-3.0/settings.ini
#
#   ./ports/adwaita-theme/build.sh

set -euo pipefail

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SRC="$ROOT/build/gtk3-src/gtk/theme/Adwaita"
SYSROOT="$ROOT/build/sysroot"
TARGET="$ROOT/target"
DATA="$TARGET/blaze-data"

say() { printf '\033[1;34m[adwaita-theme]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[adwaita-theme]\033[0m %s\n' "$*" >&2; exit 1; }

[ -d "$SRC" ] || die "no Adwaita source at $SRC -- run ports/gtk3/build.sh first"

install_tree() {
  local dest="$1"
  mkdir -p "$dest/gtk-3.0/assets"
  python3 "$PORT/tools/shorten-assets.py" "$SRC" "$dest/gtk-3.0" \
    || die "asset installation failed"
  cp -f "$PORT/index.theme" "$dest/index.theme"
}

say "installing theme into $SYSROOT/usr/share/themes/Adwaita"
install_tree "$SYSROOT/usr/share/themes/Adwaita"

say "staging theme into $DATA/usr/share/themes/Adwaita"
install_tree "$DATA/usr/share/themes/Adwaita"

mkdir -p "$DATA/etc/gtk-3.0" "$DATA/usr/share/icons/hicolor"
cp -f "$PORT/settings.ini" "$DATA/etc/gtk-3.0/settings.ini"
cp -f "$PORT/hicolor-index.theme" "$DATA/usr/share/icons/hicolor/index.theme"

# GTK aborts when it cannot resolve an icon and therefore falls back to
# image-missing. Samsara has no full icon theme, so ship the fallback.
python3 "$PORT/tools/gen-fallback-icon.py" \
  "$SYSROOT/usr/share/icons/hicolor/48x48/apps"
python3 "$PORT/tools/gen-fallback-icon.py" \
  "$DATA/usr/share/icons/hicolor/48x48/apps"

say "done"
