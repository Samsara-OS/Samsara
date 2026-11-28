#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Install the PNG half of Adwaita 3.38 as a stand-alone icon theme.

The pinned Adwaita checkout carries both PNG icons and symbolic SVG icons.
Samsara's gdk-pixbuf has the PNG loader but no librsvg loader, so SVG icons
would all resolve to `image-missing`. Copy only the real PNG sizes and write
an index.theme listing exactly those directories. The result is a normal
freedesktop icon theme with no symbolic fallback that cannot load.
"""

import shutil
import sys
from pathlib import Path

SIZES = (16, 22, 24, 32, 48)
CONTEXTS = {
    "actions": "Actions", "apps": "Applications", "devices": "Devices",
    "places": "Places", "status": "Status", "legacy": "Applications",
    "emblems": "Emblems", "emotes": "Emotes", "mimetypes": "MimeTypes",
    "categories": "Categories",
}


def main():
    if len(sys.argv) != 3:
        sys.stderr.write("usage: install-icons.py <Adwaita-src> <dest-theme>\n")
        return 1
    src, dest = Path(sys.argv[1]), Path(sys.argv[2])
    dirs = []
    for size in SIZES:
        base = src / f"{size}x{size}"
        if not base.is_dir():
            continue
        for context_dir in sorted(base.iterdir()):
            if not context_dir.is_dir():
                continue
            pngs = sorted(context_dir.glob("*.png"))
            if not pngs:
                continue
            rel = f"{size}x{size}/{context_dir.name}"
            out = dest / rel
            out.mkdir(parents=True, exist_ok=True)
            for png in pngs:
                shutil.copy2(png, out / png.name)
            dirs.append((rel, size, context_dir.name))

    lines = [
        "[Icon Theme]",
        "Name=Adwaita",
        "Comment=PNG icon theme for Samsara",
        "Example=utilities-terminal",
        "Inherits=hicolor",
        "Directories=" + ",".join(rel for rel, _, _ in dirs),
        "",
    ]
    for rel, size, context in dirs:
        lines += [
            f"[{rel}]",
            f"Size={size}",
            f"Context={CONTEXTS.get(context, 'Applications')}",
            "Type=Fixed",
            "",
        ]
    (dest / "index.theme").write_text("\n".join(lines))
    print(f"adwaita-icons: {len(dirs)} directories installed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
