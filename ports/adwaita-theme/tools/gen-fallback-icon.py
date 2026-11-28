#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Write the one icon GTK insists must exist: hicolor's image-missing.

GTK aborts with `Icon 'image-missing' not present in theme hicolor` when an
application asks for an icon that cannot be resolved (a missing logo, for
example). Samsara ships no full icon theme, so provide the fallback itself:
a small grey frame with a red diagonal, drawn as RGBA pixels and written as a
PNG with only the standard library.
"""

import struct
import sys
import zlib
from pathlib import Path

SIZE = 48


def chunk(tag, data):
    payload = tag + data
    return (struct.pack(">I", len(data)) + payload +
            struct.pack(">I", zlib.crc32(payload) & 0xffffffff))


def make_icon():
    raw = bytearray()
    for y in range(SIZE):
        raw.append(0)  # PNG filter: none
        for x in range(SIZE):
            border = (x < 4 or x >= SIZE - 4 or y < 4 or y >= SIZE - 4)
            cross = abs((x - 4) - (y - 4)) < 3 or \
                    abs((x - 4) + (y - 4) - (SIZE - 8)) < 3
            if border:
                px = (90, 90, 90, 255)
            elif cross:
                px = (190, 55, 55, 255)
            else:
                px = (40, 40, 40, 255)
            raw.extend(px)
    return (b"\x89PNG\r\n\x1a\n" +
            chunk(b"IHDR", struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0)) +
            chunk(b"IDAT", zlib.compress(bytes(raw), 9)) +
            chunk(b"IEND", b""))


def main():
    if len(sys.argv) != 2:
        sys.stderr.write("usage: gen-fallback-icon.py <output-directory>\n")
        return 1
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    path = out / "image-missing.png"
    path.write_bytes(make_icon())
    print(f"fallback-icon: wrote {path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
