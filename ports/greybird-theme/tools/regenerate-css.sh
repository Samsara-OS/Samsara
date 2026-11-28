#!/usr/bin/env bash
# Regenerate the checked-in Greybird stylesheets from the pinned SCSS.
# Requires `sassc` (libsass) on the build host; the image build itself does
# not, because generated/*.css is committed.
set -euo pipefail
PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SRC="$ROOT/build/greybird-src"
[ -d "$SRC/light/gtk-3.0" ] || {
  echo "run ports/greybird-theme/build.sh once to fetch the pinned checkout" >&2
  exit 1
}
command -v sassc >/dev/null || { echo "sassc not found" >&2; exit 1; }
( cd "$SRC/light/gtk-3.0" && \
  sassc -t compact gtk.scss "$PORT/generated/gtk.css" && \
  sassc -t compact gtk-dark.scss "$PORT/generated/gtk-dark.css" )
echo "regenerated $PORT/generated/gtk.css and gtk-dark.css"
