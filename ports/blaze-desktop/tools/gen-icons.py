#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Generate the Blaze panel's own PNG icons.

The Adwaita PNG icons resolve to dark glyphs that disappear on the dark
Greybird panel, and GTK's themed icon lookup returns nothing on this image.
These are small, high-contrast icons written as plain RGBA PNGs with only
the standard library, so the panel always has visible artwork.
"""

import struct
import sys
import zlib
from pathlib import Path

SIZE = 16


def chunk(tag, data):
    payload = tag + data
    return (struct.pack(">I", len(data)) + payload +
            struct.pack(">I", zlib.crc32(payload) & 0xffffffff))


class Canvas:
    def __init__(self):
        self.px = [[(0, 0, 0, 0) for _ in range(SIZE)] for _ in range(SIZE)]

    def rect(self, x0, y0, x1, y1, color):
        for y in range(max(0, y0), min(SIZE, y1 + 1)):
            for x in range(max(0, x0), min(SIZE, x1 + 1)):
                self.px[y][x] = color

    def frame(self, x0, y0, x1, y1, color):
        self.rect(x0, y0, x1, y0, color)
        self.rect(x0, y1, x1, y1, color)
        self.rect(x0, y0, x0, y1, color)
        self.rect(x1, y0, x1, y1, color)

    def disc(self, cx, cy, r, color):
        for y in range(SIZE):
            for x in range(SIZE):
                if (x - cx) ** 2 + (y - cy) ** 2 <= r * r:
                    self.px[y][x] = color

    def line(self, x0, y0, x1, y1, color):
        steps = max(abs(x1 - x0), abs(y1 - y0)) or 1
        for i in range(steps + 1):
            x = round(x0 + (x1 - x0) * i / steps)
            y = round(y0 + (y1 - y0) * i / steps)
            if 0 <= x < SIZE and 0 <= y < SIZE:
                self.px[y][x] = color

    def png(self):
        raw = bytearray()
        for row in self.px:
            raw.append(0)
            for p in row:
                raw.extend(p)
        return (b"\x89PNG\r\n\x1a\n" +
                chunk(b"IHDR", struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0)) +
                chunk(b"IDAT", zlib.compress(bytes(raw), 9)) +
                chunk(b"IEND", b""))


BLUE = (56, 132, 228, 255)
WHITE = (245, 245, 245, 255)
DARK = (26, 26, 26, 255)
GREEN = (115, 207, 126, 255)
GREY = (170, 170, 170, 255)
LIGHT = (225, 225, 225, 255)
RED = (224, 92, 92, 255)


def make(name):
    c = Canvas()
    if name == "start-here":
        c.rect(1, 1, 14, 14, BLUE)
        for x, y in ((3, 3), (9, 3), (3, 9), (9, 9)):
            c.rect(x, y, x + 3, y + 3, WHITE)
    elif name == "utilities-terminal":
        c.rect(1, 1, 14, 14, DARK)
        c.frame(1, 1, 14, 14, GREY)
        c.line(3, 5, 6, 8, GREEN)
        c.line(6, 8, 3, 11, GREEN)
        c.line(7, 11, 12, 11, GREEN)
    elif name == "help-about":
        c.disc(7, 7, 6, BLUE)
        c.rect(6, 4, 8, 6, WHITE)
        c.rect(7, 7, 7, 11, WHITE)
    elif name == "system-log-out":
        c.disc(7, 8, 5, GREY)
        c.rect(6, 1, 8, 8, RED)
        c.rect(2, 8, 3, 14, LIGHT)
        c.rect(12, 8, 13, 14, LIGHT)
    elif name == "window":
        c.rect(1, 2, 14, 14, LIGHT)
        c.frame(1, 2, 14, 14, GREY)
        c.rect(1, 2, 14, 5, GREY)
        c.rect(2, 3, 3, 4, WHITE)
    elif name == "image-x-generic":
        c.rect(1, 2, 14, 13, LIGHT)
        c.frame(1, 2, 14, 13, GREY)
        c.rect(2, 3, 13, 9, BLUE)
        c.line(3, 9, 7, 6, GREEN)
        c.line(7, 6, 12, 9, GREEN)
    elif name == "preferences-system":
        c.disc(7, 7, 5, GREY)
        c.disc(7, 7, 2, DARK)
        for x0, y0, x1, y1 in ((6, 0, 8, 3), (6, 11, 8, 14),
                               (0, 6, 3, 8), (11, 6, 14, 8)):
            c.rect(x0, y0, x1, y1, GREY)
    elif name == "audio-volume-high":
        c.rect(2, 6, 5, 9, LIGHT)
        c.rect(5, 4, 7, 11, LIGHT)
        c.line(9, 5, 11, 3, GREY)
        c.line(9, 7, 13, 7, GREY)
        c.line(9, 9, 11, 11, GREY)
    elif name == "network-workgroup":
        c.disc(3, 12, 2, GREEN)
        c.disc(12, 12, 2, GREEN)
        c.line(5, 10, 10, 10, GREY)
        c.line(3, 9, 3, 6, GREY)
        c.line(12, 9, 12, 6, GREY)
    else:
        c.rect(2, 2, 13, 13, GREY)
        c.frame(2, 2, 13, 13, DARK)
    return c.png()


def main():
    if len(sys.argv) != 2:
        sys.stderr.write("usage: gen-icons.py <output-directory>\n")
        return 1
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    names = ("start-here", "utilities-terminal", "help-about",
             "system-log-out", "window", "image-x-generic",
             "preferences-system", "audio-volume-high", "network-workgroup")
    for name in names:
        (out / f"{name}.png").write_bytes(make(name))
    print(f"icons: wrote {len(names)} panel icons to {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
