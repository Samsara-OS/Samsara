#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Generate target/rootfs.tar, the program image the kernel boots with.

The kernel used to carry every program inside its own image and copy each one
into the filesystem at boot (`place()` in kernel/src/lib.rs, one
`include_bytes!` per program in kernel/src/user.rs). This script is step one of
the replacement: the programs are built files, and this packs them into a POSIX
ustar archive that GRUB hands the kernel as a Multiboot2 module --
`module2 /boot/rootfs.tar` in grub/grub.cfg -- and the kernel unpacks into its
ramfs before user space runs (kernel/src/bootfs.rs).

ustar rather than cpio or a private format: every header is a fixed 512-byte
block with fields at fixed byte offsets, the format has ANSI/POSIX standing and
readers on every system, and the header carries a checksum the kernel verifies,
so a truncated or corrupted module fails loudly instead of planting a half
system. No compression: the kernel reads cartloads of blob already, and
compression would put a decompressor between the boot and the first mistake.

Reproducible: entries are packed in sorted path order, and every header field
that is content-independent is fixed (mtime 0, uid/gid 0, mode 0755). Same
target/ contents, same bytes -- a rebuild differs only when the images do.

Inputs (target/user-*.elf from `make user-bins`, target/fastfetch.elf from
ports/fastfetch/build.sh): the DISTRIBUTION table below mirrors the placement
the kernel used to do by hand -- which names go to /bin and which to /usr/bin.
There is one placement decision per program and this table is where it lives;
nothing else in the tree carries the same list.
"""

import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = ROOT / "target"
OUT = TARGET / "rootfs.tar"

# path in the archive -> image file under target/
DISTRIBUTION = [
    # The system userland. busybox is the one applet host; everything else here
    # is a program of this system's own that a login shell reaches through
    # PATH=/bin:/usr/bin.
    ("/bin/busybox", "user-busybox.elf"),
    ("/bin/consoled", "user-consoled.elf"),
    ("/bin/inputd", "user-inputd.elf"),
    ("/bin/fastfetch", "fastfetch.elf"),
    ("/bin/init", "user-init.elf"),
    ("/bin/getty", "user-getty.elf"),
    ("/bin/mkpasswd", "user-mkpasswd.elf"),
    ("/bin/lwipd", "user-lwipd.elf"),
    ("/usr/bin/bash", "user-bash.elf"),
    ("/usr/bin/Xfbdev", "user-xserver.elf"),
    ("/usr/bin/xkbcomp", "user-xkbcomp.elf"),
    ("/usr/bin/xrootblue", "user-xrootblue.elf"),
    ("/usr/bin/twm", "user-twm.elf"),
    ("/usr/bin/st", "user-st.elf"),
    ("/usr/bin/fontdraw", "user-fontdraw.elf"),
    ("/usr/bin/xclock", "user-xclock.elf"),
    ("/usr/bin/xeyes", "user-xeyes.elf"),
    ("/usr/bin/xinit", "user-xinit.elf"),
    ("/usr/bin/feh", "user-feh.elf"),
    ("/usr/bin/fbterm", "user-fbterm.elf"),
    ("/usr/bin/gtkdemo", "user-gtkdemo.elf"),
    ("/usr/bin/eventfdtest", "user-eventfdtest.elf"),
    ("/usr/bin/drmtest", "user-drmtest.elf"),
    # The fastfetch configuration, shipped by the fastfetch port: its build.sh
    # copies ports/fastfetch/config.jsonc to target/ next to the fastfetch
    # binary it belongs to.
    ("/etc/fastfetch/config.jsonc", "fastfetch-config.jsonc"),
]

# Text files generated here (always rewritten into target/), packed exactly
# like the binaries. They are the honest defaults for a machine whose network
# daemon did not come up, not per-program configuration: lwipd rewrites
# resolv.conf from its DHCP lease (fallback block below) on every boot with a
# NIC; these files only answer when lwipd never ran, so their contents name
# the one resolver the static fallback address also assumes (slirp's fixed
# 10.0.2.3 for resolv.conf).
TEXTFILES = [
    ("/etc/resolv.conf", "textfile-resolv.conf",
     "# static fallback; lwipd rewrites this from its DHCP lease\n"
     "nameserver 10.0.2.3\n"),
    ("/etc/hosts", "textfile-hosts",
     "127.0.0.1 localhost\n"),
]

# Directories that must exist and carry special meaning. `init` creates its
# own (and more of them); the archive carries these so the unpacker places the
# same namespace one way only. /etc and /etc/fastfetch make the shipped
# fastfetch configuration a complete file in a complete directory.
DIRECTORIES = ["/bin", "/etc", "/etc/fastfetch", "/usr", "/usr/bin"]


def die(msg):
    sys.stderr.write(f"gen-rootfs: {msg}\n")
    sys.exit(1)


def main():
    sources = []
    for path, image in DISTRIBUTION:
        src = TARGET / image
        if not src.is_file():
            die(f"{image} is missing -- the build that produced the images did not run")
        sources.append((path, src))
    for path, image, text in TEXTFILES:
        src = TARGET / image
        src.write_text(text)
        sources.append((path, src))
    for d in DIRECTORIES:
        sources.append((d, None))
    sources.sort(key=lambda entry: entry[0])

    with tarfile.open(OUT, "w", format=tarfile.USTAR_FORMAT) as t:
        for path, src in sources:
            if src is None:
                info = tarfile.TarInfo(name=path[1:])  # no leading slash in tar
                info.type = tarfile.DIRTYPE
                info.mode = 0o755
                t.addfile(info)
            else:
                t.add(
                    src,
                    arcname=path[1:],
                    recursive=False,
                    filter=lambda ti: (
                        setattr(ti, "mode", 0o755),
                        setattr(ti, "mtime", 0),
                        setattr(ti, "uid", 0),
                        setattr(ti, "gid", 0),
                        setattr(ti, "uname", "root"),
                        setattr(ti, "gname", "root"),
                        ti,
                    )[-1],
                )

    print(f"rootfs: wrote {OUT} ({OUT.stat().st_size} bytes, {len(sources)} entries)")


if __name__ == "__main__":
    main()
