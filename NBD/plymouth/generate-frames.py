#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Render the Samsara Plymouth animation.

The mark is a wheel on a disc, so the animation treats that disc as a thick
coin: it turns about the vertical axis, its front face narrowing to an ellipse
while the indigo edge becomes visible.  Each frame is a normal PNG sprite;
Plymouth's script plugin needs no 3D support for that.

Run from the repository root with `python3 NBD/plymouth/generate-frames.py`.
The generated frames are committed, so a normal build only needs rsvg-convert
and ImageMagick when the artwork changes.
"""

import math
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
THEME = ROOT / "NBD" / "plymouth" / "samsara"
SIZE = 256
FRAMES = 72
THICKNESS = 34
EDGE = "#2c2260"
EDGE_LIGHT = "#3d2f7d"


def run(args):
    subprocess.run(args, check=True, stdout=subprocess.DEVNULL,
                   stderr=subprocess.DEVNULL)


def main():
    THEME.mkdir(parents=True, exist_ok=True)
    face = THEME / ".face.png"
    edge = THEME / ".edge.png"
    mark = THEME / ".mark.svg"
    # The SVG's indigo ground disc is the logo's own background.  The splash
    # is backgroundless: keep the white wheel and drop the disc, so the black
    # screen shows through the mark and between its spokes.
    svg = (ROOT / "samsara.svg").read_text(encoding="utf-8")
    svg = re.sub(r'<circle\s+[^>]*id="samsara-ground".*?/>', "", svg, flags=re.S)
    mark.write_text(svg, encoding="utf-8")
    run(["rsvg-convert", "-w", str(SIZE), "-h", str(SIZE),
         str(mark), "-o", str(face)])
    run(["magick", str(face), "-fill", EDGE, "-colorize", "100",
         str(edge)])

    for index in range(FRAMES):
        theta = 2.0 * math.pi * index / FRAMES
        cos_t = math.cos(theta)
        sin_t = math.sin(theta)

        # Width of the visible face; never zero, because ImageMagick has no
        # zero-width image and one pixel reads as an edge-on disc anyway.
        face_w = max(1, round(SIZE * abs(cos_t)))
        depth = round(THICKNESS * abs(sin_t))
        if cos_t < 0:
            face_w = max(1, face_w)

        face_scaled = THEME / ".face-scaled.png"
        edge_scaled = THEME / ".edge-scaled.png"
        resize = f"{face_w}x{SIZE}!"
        run(["magick", str(face), "-resize", resize,
             *(["-flop"] if cos_t < 0 else []), str(face_scaled)])
        run(["magick", str(edge), "-resize", resize,
             *(["-flop"] if cos_t < 0 else []), str(edge_scaled)])

        # The face shifts toward the viewer while the edge trails behind it.
        # Laying the edge copies down first gives a solid, shaded cylinder.
        sign = 1 if sin_t >= 0 else -1
        face_center = SIZE / 2.0 - sign * depth / 2.0
        output = THEME / f"frame-{index}.png"
        command = ["magick", "-size", f"{SIZE}x{SIZE}", "xc:none"]
        for d in range(depth + 1):
            center = face_center + sign * d
            x = round(center - face_w / 2.0)
            shade = EDGE_LIGHT if d == depth else EDGE
            command += ["(", str(edge_scaled),
                        "-fill", shade, "-colorize", "100",
                        "-repage", f"+{x}+0", ")"]
        x = round(face_center - face_w / 2.0)
        command += ["(", str(face_scaled), "-repage", f"+{x}+0", ")",
                    "-background", "none", "-layers", "flatten", str(output)]
        run(command)

    for temporary in (".face.png", ".edge.png", ".face-scaled.png",
                      ".edge-scaled.png", ".mark.svg"):
        (THEME / temporary).unlink(missing_ok=True)
    print(f"rendered {FRAMES} frames into {THEME}")


if __name__ == "__main__":
    main()
