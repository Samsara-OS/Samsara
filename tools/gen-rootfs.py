#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Pack the Alpine package root and in-tree boot programs into a ustar image."""

import argparse
import io
import os
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = ROOT / "target"
ALPINE_ROOT = TARGET / "alpine-rootfs"
OUT = TARGET / "rootfs.tar"
MANIFEST = TARGET / "rootfs-manifest.txt"

# Boot programs spawned by the kernel for input and console service.
PROGRAMS = ("consoled", "inputd")

# Directories every boot must have, even when no package happened to ship them.
BASE_DIRS = (
    "bin",
    "dev",
    "etc",
    "home",
    "lib",
    "mnt",
    "opt",
    "proc",
    "root",
    "run",
    "sbin",
    "srv",
    "sys",
    "tmp",
    "usr",
    "usr/bin",
    "usr/lib",
    "usr/libexec",
    "usr/sbin",
    "var",
    "var/log",
    "var/run",
    "var/tmp",
)

# World-writable temporary directories need the sticky bit so one user cannot
# remove another user's sockets or files.
BASE_DIR_MODES = {
    "tmp": 0o1777,
    "var/tmp": 0o1777,
}

FSTAB = """\
# <device> <mountpoint> <type> <options> <dump> <pass>
proc      /proc      proc   defaults                 0 0
tmpfs     /run       tmpfs  mode=0755,nosuid,nodev   0 0
"""


def die(msg):
    sys.stderr.write(f"gen-rootfs: {msg}\n")
    raise SystemExit(1)


def normalized(info, mode):
    info.mode = mode
    info.mtime = 0
    info.uid = info.gid = 0
    info.uname = info.gname = "root"
    return info


def add_entry(entries, path, kind, source, mode, target=""):
    path = path.as_posix()
    if "\t" in path or "\n" in path:
        die(f"unsupported control character in rootfs path {path!r}")
    entries[path] = (kind, source, mode, target)


def collect_alpine(entries):
    if not (ALPINE_ROOT / ".installed").is_file():
        die(f"{ALPINE_ROOT} is missing -- run 'make alpine-rootfs' first")

    for current, dirs, files in os.walk(ALPINE_ROOT, topdown=True, followlinks=False):
        current_path = Path(current)
        dirs.sort()
        files.sort()

        for name in list(dirs):
            source = current_path / name
            rel = source.relative_to(ALPINE_ROOT)
            if source.is_symlink():
                dirs.remove(name)
                add_entry(entries, rel, "symlink", None, 0o777, os.readlink(source))
            else:
                add_entry(entries, rel, "dir", None, source.stat().st_mode & 0o7777)

        for name in files:
            source = current_path / name
            rel = source.relative_to(ALPINE_ROOT)
            if rel.as_posix() == ".installed":
                continue
            if source.is_symlink():
                add_entry(entries, rel, "symlink", None, 0o777, os.readlink(source))
            elif source.is_file():
                add_entry(entries, rel, "file", source, source.stat().st_mode & 0o7777)
            else:
                die(f"unsupported special file in Alpine root: {source}")


def ensure_dirs(entries, relative):
    """Create `relative` and its ancestors as plain 0755 directories."""
    parts = Path(relative).parts
    for index in range(1, len(parts) + 1):
        path = Path(*parts[:index]).as_posix()
        if path not in entries:
            add_entry(entries, Path(path), "dir", None, 0o755)


def add_busybox_applets(entries):
    """Recreate any applet links busybox's post-install trigger would make.

    Alpine ships the authoritative applet list in
    /etc/busybox-paths.d/busybox. This is an idempotent fallback for staged
    rootfs trees where the busybox install script did not populate them.
    """
    paths_file = ALPINE_ROOT / "etc" / "busybox-paths.d" / "busybox"
    if not paths_file.is_file():
        return
    for line in paths_file.read_text(encoding="utf-8").splitlines():
        relative = line.strip().lstrip("/")
        if not relative:
            continue
        if relative in entries:
            # A real package (coreutils, openrc, ...) owns this path.
            continue
        parent = Path(relative).parent
        if parent != Path("."):
            ensure_dirs(entries, parent)
        add_entry(entries, Path(relative), "symlink", None, 0o777, "/bin/busybox")


def main():
    global ALPINE_ROOT, OUT, MANIFEST

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--alpine-root", default=str(ALPINE_ROOT),
                        help="packaged root to pack (default: target/alpine-rootfs)")
    parser.add_argument("--output", default=str(OUT),
                        help="tar image to write (default: target/rootfs.tar)")
    parser.add_argument("--manifest", default=str(MANIFEST),
                        help="manifest to write (default: target/rootfs-manifest.txt)")
    parser.add_argument("--kernel", default="",
                        help="kernel ELF to place at /boot/samsara.bin for the installer")
    parser.add_argument("--grub-config", default="",
                        help="GRUB configuration to place at /boot/grub/grub.cfg for the installer")
    args = parser.parse_args()

    ALPINE_ROOT = Path(args.alpine_root).resolve()
    OUT = Path(args.output).resolve()
    MANIFEST = Path(args.manifest).resolve()

    TARGET.mkdir(parents=True, exist_ok=True)
    entries = {}
    collect_alpine(entries)

    for directory in BASE_DIRS:
        ensure_dirs(entries, directory)

    for directory, mode in BASE_DIR_MODES.items():
        entry = entries.get(directory)
        if entry is not None and entry[0] == "dir":
            entries[directory] = (entry[0], entry[1], mode, entry[3])

    entries[Path("etc/fstab").as_posix()] = (
        "inline",
        FSTAB.encode("utf-8"),
        0o644,
        "",
    )
    # Modern mtab is a view of the kernel's mount table.
    if "etc/mtab" not in entries:
        add_entry(entries, Path("etc/mtab"), "symlink", None, 0o777,
                  "/proc/self/mounts")

    add_busybox_applets(entries)

    for name in PROGRAMS:
        image = TARGET / f"user-{name}.elf"
        if not image.is_file():
            die(f"{image} is missing -- run 'make user-bins' first")
        add_entry(entries, Path("bin") / name, "file", image, 0o755)

    if args.kernel:
        kernel = Path(args.kernel).resolve()
        if not kernel.is_file():
            die(f"{kernel} is missing -- build the kernel first")
        add_entry(entries, Path("boot/samsara.bin"), "file", kernel, 0o755)

    if args.grub_config:
        config = Path(args.grub_config).resolve()
        if not config.is_file():
            die(f"{config} is missing")
        add_entry(entries, Path("boot/grub/grub.cfg"), "file", config, 0o644)

    with tarfile.open(OUT, "w", format=tarfile.USTAR_FORMAT) as archive, \
            MANIFEST.open("w", encoding="utf-8") as manifest:
        order = {"dir": 0, "symlink": 1, "file": 2, "inline": 2}
        ordered_entries = sorted(entries.items(), key=lambda item: (order[item[1][0]], item[0]))
        for path, (kind, source, mode, link_target) in ordered_entries:
            info = tarfile.TarInfo(path)
            info = normalized(info, mode)
            if kind == "dir":
                info.type = tarfile.DIRTYPE
                archive.addfile(info)
                manifest.write(f"{path}\tdir\t{mode:o}\t\n")
            elif kind == "symlink":
                if "\t" in link_target or "\n" in link_target:
                    die(f"unsupported control character in symlink target for {path}")
                info.type = tarfile.SYMTYPE
                info.linkname = link_target
                archive.addfile(info)
                manifest.write(f"{path}\tsymlink\t{mode:o}\t{link_target}\n")
            elif kind == "inline":
                info.type = tarfile.REGTYPE
                info.size = len(source)
                archive.addfile(info, io.BytesIO(source))
                manifest.write(f"{path}\tfile\t{mode:o}\t<generated>\n")
            else:
                info.type = tarfile.REGTYPE
                info.size = source.stat().st_size
                with source.open("rb") as stream:
                    archive.addfile(info, stream)
                manifest.write(f"{path}\tfile\t{mode:o}\t{source}\n")

    print(f"rootfs: wrote {OUT} ({OUT.stat().st_size} bytes, {len(entries)} entries)")


if __name__ == "__main__":
    main()
