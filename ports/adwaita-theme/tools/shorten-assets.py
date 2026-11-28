#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Install Adwaita's CSS and assets with ustar-safe asset names.

The kernel's bootfs reader and NBD npkg both read POSIX ustar with a 100-byte
name field and no GNU longname extension. GTK's Adwaita source carries PNG
assets whose full install path is 105 bytes once `data/...` is prefixed by the
package reader -- a file that cannot be put into the image at all.

This script copies the CSS, rewrites every `url('assets/<file>.png')` to a
short deterministic name (`a000.png`, `a001.png`, ...), and copies the PNGs
under those names. The mapping is written to assets.txt beside the CSS, so the
install still says which upstream file each short name came from. Nothing is
lost: GTK only ever looks up the name the CSS gives it.
"""

import re
import sys
from pathlib import Path

URL = re.compile(r"assets/([A-Za-z0-9_.@+-]+\.png)")


def main():
    if len(sys.argv) != 3:
        sys.stderr.write("usage: shorten-assets.py <gtk3-src/theme> <dest/gtk-3.0>\n")
        return 1
    src, dest = Path(sys.argv[1]), Path(sys.argv[2])
    assets = dest / "assets"
    assets.mkdir(parents=True, exist_ok=True)

    mapping = {}
    for css in sorted(src.glob("gtk*.css")):
        text = css.read_text()

        def replace(match):
            name = match.group(1)
            if name not in mapping:
                source = src / "assets" / name
                if not source.is_file():
                    sys.stderr.write(f"shorten-assets: missing {source}\n")
                    return match.group(0)
                short = f"a{len(mapping):03d}.png"
                (assets / short).write_bytes(source.read_bytes())
                mapping[name] = short
            return "assets/" + mapping[name]

        (dest / css.name).write_text(URL.sub(replace, text))

    lines = [f"{short} {original}" for original, short in sorted(mapping.items())]
    (dest / "assets.txt").write_text("\n".join(lines) + "\n")
    print(f"shorten-assets: {len(mapping)} assets installed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
