#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Generate target/rootfs.tar, the program image the kernel boots with.

The kernel unpacks this POSIX ustar archive into its ramfs before user space
runs (kernel/src/bootfs.rs); GRUB hands it over as a Multiboot2 module
(`module2 /boot/rootfs.tar` in grub/grub.cfg).

This script is deliberately dumb. It carries no placement table and knows no
program by name:

  * every target/user-*.elf the build left behind goes to /bin/<name>;
  * the handful of shipped data files below go where they go;
  * a manifest of every packed file is written to target/rootfs-manifest.txt
    so tools/gen-ext2-testimg.sh can mirror the same layout without parsing
    anything.

A port decides what ships by staging a `user-<name>.elf` into target/ (see
NBD/coresoftware/*/build.sh); adding a program to the system never means
editing this file.

ustar rather than cpio or a private format: every header is a fixed 512-byte
block with fields at fixed byte offsets, the format has ANSI/POSIX standing
and readers on every system, and the header carries a checksum the kernel
verifies, so a truncated or corrupted module fails loudly instead of planting
a half system. No compression: the kernel reads cartloads of blob already.

Reproducible: entries are packed in sorted path order, and every header field
that is content-independent is fixed (mtime 0, uid/gid 0, 0755 for programs
and directories, 0644 for data files).
"""

import sys
import os
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = ROOT / "target"
OUT = TARGET / "rootfs.tar"
MANIFEST = TARGET / "rootfs-manifest.txt"

# The one data file the NBD userland ships beside init's own writes: init's
# configuration. init reads /etc/init.conf at boot and falls back to its
# built-in defaults when it is missing, so this file is what makes the shipped
# defaults visible and editable on the machine.
CONFIG = [
    ("/etc/init.conf",
     Path(os.environ.get("SAMSARA_INIT_CONF",
                         ROOT / "NBD" / "init.conf"))),
]

# The fastfetch configuration, shipped by the fastfetch port beside its own
# sources; the port names this path, so the rootfs does too.
FASTFETCH_CONFIG = ("/etc/fastfetch/config.jsonc",
                    ROOT / "NBD" / "coresoftware" / "fastfetch" / "config.jsonc")

# Text files generated here (always rewritten into target/), packed exactly
# like the binaries. They are the honest defaults for a machine whose network
# daemon did not come up: lwipd rewrites resolv.conf from its DHCP lease on
# every boot with a NIC; this file only answers when lwipd never ran, and its
# content names the one resolver the static fallback address also assumes
# (slirp's fixed 10.0.2.3).
TEXTFILES = [
    ("/etc/resolv.conf",
     "# static fallback; lwipd rewrites this from its DHCP lease\n"
     "nameserver 10.0.2.3\n"),
    ("/etc/hosts",
     "127.0.0.1 localhost\n"),
    # npkg's configuration: the centrals it installs from. Empty on purpose --
    # a machine's centrals are its own -- with the format stated where npkg
    # install reads it back out.
    ("/etc/npkg.conf",
     "# /etc/npkg.conf -- the Numeric Package Manager's centrals.\n"
     "#\n"
     "# One central per line, name then url:\n"
     "#\n"
     "#   central <name> <url>\n"
     "#\n"
     "# npkg install speaks a local path (or file://) today; a network url is\n"
     "# accepted and reported as not wired until lwipd's client face exists.\n"),
]

# Directories the archive carries so the unpacker places the namespace one way
# only. init creates its own (and more of them) at boot.
DIRECTORIES = ["/bin", "/etc", "/etc/fastfetch", "/tmp", "/usr", "/usr/bin",
               "/usr/lib", "/usr/lib/npkg"]


def die(msg):
    sys.stderr.write(f"gen-rootfs: {msg}\n")
    sys.exit(1)


def _text(name, text):
    """A generated text file in target/, outside the entry loop."""
    path = TARGET / ("textfile-" + name)
    path.write_text(text)
    return path


def main():
    sources = []  # (path in the archive, source file or None, mode)

    # Every program image the build staged, under one rule and no table.
    images = sorted(TARGET.glob("user-*.elf"))
    if not images:
        die("no target/user-*.elf images -- run the build that produces them")
    for image in images:
        sources.append((f"/bin/{image.stem.removeprefix('user-')}", image, 0o755))

    # The package cache: every .npkg the packer produced, at the one path
    # npkg seed installs from. The packages carry the same files /bin
    # already has -- shipping both is the point: the images make the first
    # boot work, and the cache makes the same files installable, verifiable
    # and removable by the machine's own package manager.
    for pkg in sorted((TARGET / "npkgs").glob("*.npkg")):
        sources.append((f"/usr/lib/npkg/{pkg.name}", pkg, 0o644))

    # The Blaze Desktop runtime packages, assembled by
    # .central/make-blaze-npkgs.py: the server, the session starter and the
    # data the desktop reads. The XFCE package set is built by hand when
    # wanted but is not part of this image.
    for pkg in sorted((TARGET / "blaze-npkgs").glob("*.npkg")):
        sources.append((f"/usr/lib/npkg/{pkg.name}", pkg, 0o644))

    for path, src in CONFIG:
        if not src.is_file():
            die(f"{src} is missing -- the NBD userland ships init's configuration")
        sources.append((path, src, 0o644))

    for path, src in [FASTFETCH_CONFIG]:
        if src.is_file():
            sources.append((path, src, 0o644))

    for path, text in TEXTFILES:
        src = TARGET / ("textfile-" + path.rsplit("/", 1)[1])
        src.write_text(text)
        sources.append((path, src, 0o644))

    # Development boots: an image that already carries the installer's marker
    # skips the setup dialogs and goes straight to a login prompt. The shipped
    # image leaves the marker out, so a fresh machine still configures itself.
    if os.environ.get("SAMSARA_SETUP_DONE") == "1":
        sources.append(("/etc/setup-done", _text("setup-done", "applied\n"),
                        0o644))

    for d in DIRECTORIES:
        sources.append((d, None, 0o755))

    sources.sort(key=lambda entry: entry[0])

    with tarfile.open(OUT, "w", format=tarfile.USTAR_FORMAT) as t, \
            MANIFEST.open("w") as m:
        for path, src, mode in sources:
            if src is None:
                info = tarfile.TarInfo(name=path[1:])  # no leading slash in tar
                info.type = tarfile.DIRTYPE
                info.mode = mode
                t.addfile(info)
                continue
            t.add(
                src,
                arcname=path[1:],
                recursive=False,
                filter=lambda ti: (
                    setattr(ti, "mode", mode),
                    setattr(ti, "mtime", 0),
                    setattr(ti, "uid", 0),
                    setattr(ti, "gid", 0),
                    setattr(ti, "uname", "root"),
                    setattr(ti, "gname", "root"),
                    ti,
                )[-1],
            )
            m.write(f"{path}\t{src}\n")

    print(f"rootfs: wrote {OUT} ({OUT.stat().st_size} bytes, {len(sources)} entries)")


if __name__ == "__main__":
    main()
