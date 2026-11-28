#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
"""Pack the i3 runtime into target/i3-npkgs.

i3 itself is staged as target/user-i3.elf and packed by gen-rootfs.py at
/bin/i3. This set carries the programs it execs by name, the server's data
and i3's default configuration. XFCE's package set stays buildable but is
not shipped.

Paths are checked against ustar's 100-byte name field: neither the kernel's
bootfs reader nor npkg understands long-name extensions.
"""

import hashlib
import io
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SYS = ROOT / "build" / "sysroot"
TARGET = ROOT / "target"
OUT = TARGET / "i3-npkgs"
VERSION = "1.0"
# The kernel's ramfs caps a single file at 128 MiB. An npkg is one file, so
# keep every package well under that cap and split the runtime when needed.
MAX_PACKAGE = 96 * 1024 * 1024

BINARIES = [
    ("usr/bin/Xfbdev", SYS / "usr/bin/Xfbdev"),
    ("usr/bin/xkbcomp", SYS / "usr/bin/xkbcomp"),
    ("usr/bin/st", SYS / "usr/bin/st"),
    ("usr/bin/dbus-daemon", SYS / "usr/bin/dbus-daemon"),
    ("bin/mpv", TARGET / "user-mpv.elf"),
    ("bin/xinit", TARGET / "user-xinit.elf"),
    ("bin/xrootblue", TARGET / "user-xrootblue.elf"),
]

SYS_TREES = [
    "usr/libexec",
    "usr/share/dbus-1",
    "usr/share/glib-2.0",
    "usr/share/fonts",
    "usr/share/X11",
    "usr/share/fontconfig",
    "usr/share/alsa",
    "usr/share/Thunar",
    "usr/share/applications",
    "usr/share/metainfo",
    "usr/share/icons",
    "etc/fonts",
]

DATA_FILES = [
    ("etc/i3/config", ROOT / "ports" / "i3" / "config"),
    ("usr/bin/dmenu_run", ROOT / "ports" / "dmenu" / "dmenu_run"),
    ("bin/i3-start", ROOT / "ports" / "xinit" / "i3-start.sh"),
    ("etc/asound.conf", ROOT / "ports" / "alsa-lib" / "asound.conf"),
    # Interactive bash reads these, so st's shell shows the same prompt as
    # getty's fbterm shell on every login, not just the first one.
    ("root/.bashrc", ROOT / "ports" / "bash" / "bashrc"),
    ("etc/bash.bashrc", ROOT / "ports" / "bash" / "bashrc"),
]

SKIP_SUFFIXES = (".a", ".la", ".pc")
SKIP_PARTS = {"include", "man", "doc", "locale", "pkgconfig", "aclocal",
              "gettext", "cmake", "gdb", "bash-completion"}


def die(msg):
    sys.stderr.write(f"i3-npkgs: {msg}\n")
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
            mode = 0o755 if rel.startswith(("bin/", "usr/bin/")) \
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
    if out.stat().st_size >= 120 * 1024 * 1024:
        die(f"{out.name} is too large for the kernel ramfs per-file cap")
    print(f"i3-npkgs: {out.name} ({len(payload)} files, "
          f"{out.stat().st_size} bytes)")


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    for old in OUT.glob("*.npkg"):
        old.unlink()

    entries = []
    for rel, path in BINARIES:
        if not path.is_file():
            die(f"missing binary {path}")
        entries.append((rel, path, 0o755))
    for tree in SYS_TREES:
        add_tree(entries, SYS, tree)
    for rel, path in DATA_FILES:
        if not path.is_file():
            die(f"missing data file {path}")
        entries.append((rel, path, 0o644))

    # Greedy packing by size puts the largest payloads into their own
    # packages first, so no archive approaches the ramfs per-file cap.
    entries.sort(key=lambda e: (-e[1].stat().st_size, e[0]))
    groups = []
    sizes = []
    for e in entries:
        n = e[1].stat().st_size
        for i, size in enumerate(sizes):
            if size + n <= MAX_PACKAGE:
                groups[i].append(e)
                sizes[i] += n
                break
        else:
            groups.append([e])
            sizes.append(n)

    for i, group in enumerate(groups, 1):
        package(f"i3-runtime-{i}", group)

    total = sum(p.stat().st_size for p in OUT.glob("*.npkg"))
    print(f"i3-npkgs: {len(list(OUT.glob('*.npkg')))} packages, "
          f"{total} bytes in {OUT}")


if __name__ == "__main__":
    main()
