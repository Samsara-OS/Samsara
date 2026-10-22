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
the kernel used to do by hand -- which names go to /bin, which to /usr/bin, and
which are test programs under /test. There is one placement decision per
program and this table is where it lives; nothing else in the tree carries the
same list.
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
    ("/bin/httptest", "user-httptest.elf"),
    # The outbound proof program: a client, not a service, so it lives with
    # the tests it belongs beside even though init runs it once at boot.
    ("/test/fetchtest", "user-fetchtest.elf"),
    ("/usr/bin/bash", "user-bash.elf"),
    ("/usr/bin/Xfbdev", "user-xserver.elf"),
    ("/usr/bin/xkbcomp", "user-xkbcomp.elf"),
    ("/usr/bin/xrootblue", "user-xrootblue.elf"),
    ("/usr/bin/twm", "user-twm.elf"),
    ("/usr/bin/st", "user-st.elf"),
    ("/usr/bin/fonttest", "user-fonttest.elf"),
    ("/usr/bin/fontdraw", "user-fontdraw.elf"),
    ("/usr/bin/xclock", "user-xclock.elf"),
    ("/usr/bin/xeyes", "user-xeyes.elf"),
    ("/usr/bin/ptyprobe", "user-ptyprobe.elf"),
    ("/usr/bin/xprobe", "user-xprobe.elf"),
    ("/usr/bin/xinit", "user-xinit.elf"),
    ("/usr/bin/feh", "user-feh.elf"),
    ("/usr/bin/fbterm", "user-fbterm.elf"),
    # The self-test programs, under /test rather than /bin, where busybox's
    # applet links live: a test binary next to the applets would read as one.
    ("/test/chello", "user-chello.elf"),
    ("/test/forkx", "user-forkx.elf"),
    ("/test/pipetest", "user-pipetest.elf"),
    ("/test/credtst", "user-credtst.elf"),
    ("/test/signaltst", "user-signaltst.elf"),
    ("/test/termiostst", "user-termiostst.elf"),
    ("/test/exectst", "user-exectst.elf"),
    ("/test/socktest", "user-socktest.elf"),
    ("/test/mousetest", "user-mousetest.elf"),
]

# Directories that must exist and carry special meaning. The kernel creates
# these itself today (same four); the archive carries them so the unpacker
# places the same namespace one way only.
DIRECTORIES = ["/bin", "/test", "/usr", "/usr/bin"]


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
