#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Generate the wallpapers shipped with Blaze Desktop.

The default wallpaper is drawn at runtime with cairo, so a fresh machine has
one without carrying any image at all. These three are the choices offered by
the wallpaper manager: small, deterministic PNGs built from a vertical colour
gradient with a soft diagonal light band. No upstream image, no licence to
carry and no dependency beyond the Python standard library, so the generated
bytes are a function of this script alone.

    python3 gen-wallpapers.py <output-directory>
"""

import struct
import sys
import zlib
from pathlib import Path

W, H = 1280, 720

# (name, top colour, middle colour, bottom colour)
THEMES = [
    ("blaze-dawn.png",  (245, 245, 243), (232, 234, 230), (218, 220, 216)),
    ("blaze-dusk.png",  (238, 236, 232), (222, 220, 215), (206, 204, 199)),
    ("blaze-night.png", (242, 242, 242), (226, 228, 228), (210, 212, 212)),
]


def chunk(tag, data):
    payload = tag + data
    return (struct.pack(">I", len(data)) + payload +
            struct.pack(">I", zlib.crc32(payload) & 0xffffffff))


def png(name, top, mid, bottom):
    raw = bytearray()
    for y in range(H):
        t = y / (H - 1)
        if t < 0.55:
            f = t / 0.55
            a, b = top, mid
        else:
            f = (t - 0.55) / 0.45
            a, b = mid, bottom
        raw.append(0)  # PNG filter type: None
        for x in range(W):
            # A diagonal sheen, brightest in the upper right, fading out.
            sheen = max(0.0, 1.0 - abs((x / W) - (1.0 - t)) * 2.2)
            sheen *= 0.10
            px = bytearray()
            for c in range(3):
                value = a[c] + (b[c] - a[c]) * f
                value = value + (255 - value) * sheen
                px.append(max(0, min(255, int(value))))
            raw.extend(px)

    return (b"\x89PNG\r\n\x1a\n" +
            chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) +
            chunk(b"IDAT", zlib.compress(bytes(raw), 9)) +
            chunk(b"IEND", b""))


def main():
    if len(sys.argv) != 2:
        sys.stderr.write("usage: gen-wallpapers.py <output-directory>\n")
        return 1
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for name, top, mid, bottom in THEMES:
        (out / name).write_bytes(png(name, top, mid, bottom))
        print(f"wallpapers: wrote {out / name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
