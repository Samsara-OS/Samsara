#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
"""Pack the Blaze Desktop runtime into target/blaze-npkgs.

The XFCE package set (make-xfce-npkgs.py) is still built by hand for anyone
who wants an XFCE boot, but it is no longer part of the image. This script is
the set that ships: the X server, its keyboard compiler, the session starter,
Blaze WM, Blaze Desktop and the data those programs read. Everything is static,
so there is no shared-library closure to follow.

Paths are checked against ustar's 100-byte name field before writing: neither
the kernel's bootfs reader nor npkg understands long-name extensions, and a
package that cannot be installed is worse than a build that fails here.
"""

import hashlib
import io
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SYS = ROOT / "build" / "sysroot"
TARGET = ROOT / "target"
OUT = TARGET / "blaze-npkgs"
VERSION = "1.0"

# Binaries the session execs by name. Blaze WM and Blaze Desktop are already
# embedded at /bin by gen-rootfs.py (every target/user-*.elf goes there), so
# they are not duplicated into a package here.
BINARIES = {
    "blaze-session": [
        ("usr/bin/Xfbdev", SYS / "usr/bin/Xfbdev"),
        ("usr/bin/xkbcomp", SYS / "usr/bin/xkbcomp"),
        # The panel's Terminal launcher execs `st` by name. st installs into
        # the sysroot rather than staging target/user-st.elf, so it has to
        # come from here.
        ("usr/bin/st", SYS / "usr/bin/st"),
        ("bin/xinit", TARGET / "user-xinit.elf"),
        ("bin/xrootblue", TARGET / "user-xrootblue.elf"),
        ("bin/blaze-start",
         ROOT / "ports" / "xinit" / "blaze-start.sh"),
    ],
}

# Runtime data trees from the sysroot, copied whole. The X server resolves
# these through compiled-in prefixes; moving any of them would mean patching
# the server. XFCE's own data trees and its applications are deliberately not
# here: XFCE stays buildable but does not ship.
SYS_TREES = [
    "usr/share/fonts",
    "usr/share/X11",
    "usr/share/fontconfig",
    "usr/share/glib-2.0",
    "usr/share/gtk-3.0",
    "usr/share/pixmaps",
    "etc/fonts",
    "etc/gtk-3.0",
]

# Everything the Blaze ports staged into target/blaze-data: the panel CSS,
# .desktop launchers, wallpapers, the Adwaita theme and GTK settings.
BLAZE_DATA = TARGET / "blaze-data"

# A file from another in-tree port that a desktop program reads by path.
DATA_FILES = [
    ("usr/share/about/samsara.png", ROOT / "ports" / "about" / "samsara.png"),
]

# Files that are build inputs, never runtime data.
SKIP_SUFFIXES = (".a", ".la", ".pc")
SKIP_PARTS = {"include", "man", "doc", "locale", "pkgconfig", "aclocal",
              "gettext", "cmake", "gdb", "bash-completion"}


def die(msg):
    sys.stderr.write(f"blaze-npkgs: {msg}\n")
    sys.exit(1)


def add_tree(entries, root, rel_root):
    src_root = root / rel_root
    if not src_root.is_dir():
        die(f"missing runtime tree {src_root}")
    for path in sorted(src_root.rglob("*")):
        rel = path.relative_to(root).as_posix()
        if path.suffix in SKIP_SUFFIXES:
            continue
        if any(part in SKIP_PARTS for part in path.parts):
            continue
        # XFCE's data trees stay buildable but never enter the image. Its
        # pixmaps live in a shared directory, so filter by name here.
        if "xfce" in rel.lower() or "xfwm" in rel.lower():
            continue
        if path.is_file():
            entries.append((rel, path, None))


def package(name, entries):
    seen = {}
    for rel, src, mode in entries:
        if rel in seen:
            die(f"{name}: duplicate payload {rel}")
        seen[rel] = (src, mode)

    lines = [f"n {name}", f"v {VERSION}", f"c {len(seen)}"]
    payload = []
    for rel in sorted(seen):
        src, mode = seen[rel]
        data = src.read_bytes()
        if mode is None:
            mode = 0o755 if rel.startswith(("bin/", "usr/bin/", "usr/libexec/")) \
                else (src.stat().st_mode & 0o777)
        lines.append(f"f {mode:o} {hashlib.sha256(data).hexdigest()} {rel}")
        payload.append((rel, data, mode))
    manifest = ("\n".join(lines) + "\n").encode()

    OUT.mkdir(parents=True, exist_ok=True)
    out = OUT / f"{name}.npkg"
    with tarfile.open(out, "w", format=tarfile.USTAR_FORMAT) as t:
        def add(arcname, data, mode):
            if len(arcname) >= 100:
                die(f"archive member name too long for ustar: {arcname}")
            info = tarfile.TarInfo(name=arcname)
            info.type = tarfile.REGTYPE
            info.size = len(data)
            info.mode = mode
            info.mtime = 0
            info.uid = info.gid = 0
            info.uname = info.gname = "root"
            t.addfile(info, io.BytesIO(data))

        add("manifest", manifest, 0o644)
        for rel, data, mode in payload:
            add("data/" + rel, data, mode)
    print(f"blaze-npkgs: {out.name} ({len(payload)} files, "
          f"{out.stat().st_size} bytes)")


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    for old in OUT.glob("*.npkg"):
        old.unlink()

    packages = {}
    for pkg, files in BINARIES.items():
        entries = packages.setdefault(pkg, [])
        for rel, path in files:
            if not path.is_file():
                die(f"missing binary {path}")
            entries.append((rel, path, 0o755))

    data = []
    for tree in SYS_TREES:
        add_tree(data, SYS, tree)
    add_tree(data, BLAZE_DATA, "")
    for rel, path in DATA_FILES:
        if not path.is_file():
            die(f"missing data file {path}")
        data.append((rel, path, 0o644))
    packages["blaze-data"] = data

    for name in sorted(packages):
        package(name, packages[name])
    total = sum(p.stat().st_size for p in OUT.glob("*.npkg"))
    print(f"blaze-npkgs: {len(list(OUT.glob('*.npkg')))} packages, "
          f"{total} bytes in {OUT}")


if __name__ == "__main__":
    main()
