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
that is content-independent is fixed (mtime 0, uid/gid 0, 0755 for programs
and directories, 0644 for data files). Same
target/ contents, same bytes -- a rebuild differs only when the images do.

Inputs (target/user-*.elf from `make user-bins`, target/fastfetch.elf from
ports/fastfetch/build.sh, target/about-samsara.png from ports/about/build.sh):
the DISTRIBUTION and RESOURCES tables below mirror the placement the kernel used
to do by hand -- which names go to /bin and which to /usr/bin, and where a
program's data file goes. There is one placement decision per file and these
tables are where it lives; nothing else in the tree carries the same list.
"""

import shutil
import subprocess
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
    ("/usr/bin/about", "user-about.elf"),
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

# Read-only data files, installed mode 0644 because nothing executes them.
# Like the binaries they are copied into target/ by the port that owns them.
RESOURCES = [
    # The about window's logo, from ports/about. The program probes this path
    # first, so the window carries the right image no matter the cwd.
    ("/usr/share/about/samsara.png", "about-samsara.png"),
]

# Directories that must exist and carry special meaning. `init` creates its
# own (and more of them); the archive carries these so the unpacker places the
# same namespace one way only. /etc and /etc/fastfetch make the shipped
# fastfetch configuration a complete file in a complete directory, and
# /usr/share/about does the same for the about logo.
DIRECTORIES = ["/bin", "/etc", "/etc/fastfetch", "/tmp", "/usr", "/usr/bin",
               "/usr/share", "/usr/share/about"]

# Ancestors the XFCE trees live under. The archive has no implicit mkdir -p:
# an entry can only be created once its parent directory entry exists, and
# t.add emits none of the ancestors of the tree it names.
XFCE_DIRS = ["/etc/xdg", "/usr/libexec", "/var", "/var/lib", "/usr/share/dbus-1", "/var/lib/dbus"]

# The XFCE desktop is not one image with its data compiled in: it is a set of
# programs plus the theme, icon, menu and configuration files they read at run
# time, and the ports install both into the sysroot. These tables pack them
# straight from there -- the alternative is copying every file into target/,
# which is a second list to keep in step with the first.
#
# Optional, like the capability that builds it: when the `xfce` capability is
# not in CAPS the session manager is absent, and this block is skipped rather
# than failing the archive. When it is present every named file must be too,
# because a desktop missing half its data files starts and then misbehaves.
SYSROOT = ROOT / "build/sysroot"

XFCE_SESSION = "/usr/bin/xfce4-session"

XFCE_BINARIES = [
    # The session: the manager, the logout dialog, and the daemon holding the
    # settings.
    "/usr/bin/xfce4-session",
    "/usr/bin/xfce4-session-logout",
    "/usr/bin/xfconf-query",
    # The window manager and its three settings dialogs.
    "/usr/bin/xfwm4",
    "/usr/bin/xfwm4-settings",
    "/usr/bin/xfwm4-tweaks-settings",
    "/usr/bin/xfwm4-workspace-settings",
    # The panel, the desktop, and the settings hub.
    "/usr/bin/xfce4-panel",
    "/usr/bin/xfdesktop",
    "/usr/bin/xfdesktop-settings",
    "/usr/bin/xfsettingsd",
    "/usr/bin/xfce4-settings-manager",
    "/usr/bin/xfce4-settings-editor",
    "/usr/bin/xfce4-appearance-settings",
    "/usr/bin/xfce4-display-settings",
    "/usr/bin/xfce4-keyboard-settings",
    "/usr/bin/xfce4-mouse-settings",
    "/usr/bin/xfce4-accessibility-settings",
    "/usr/bin/xfce4-mime-settings",
    # The ICE authority tool the session shells out to.
    "/usr/bin/iceauth",
    # The session bus. xfce4-session owns a name on it, xfconfd is activated
    # through it, and every settings change travels over it; dbus-run-session
    # is what starts it under xinit.
    "/usr/bin/dbus-daemon",
    "/usr/bin/dbus-launch",
    "/usr/bin/dbus-run-session",
    "/usr/bin/dbus-uuidgen",
]

# Whole trees, packed recursively. Every file under them is mode 0644: none of
# them is executed, and the one directory that holds programs under the panel's
# plugin path is not in this list.
XFCE_TREES = [
    # Panel plugins (their .desktop registrations), helpers and labwc files.
    "/usr/share/xfce4",
    # The window manager's themes and the backdrop images.
    "/usr/share/themes",
    "/usr/share/backgrounds",
    # Icons: the hicolor theme is what every application's icon name resolves
    # against.
    "/usr/share/icons",
    # Applications menu descriptions and the XFCE desktop entries.
    "/usr/share/applications",
    "/usr/share/mime",
    # The session's D-Bus service registrations (xfconfd's activation
    # entry is how xfce4-session gets its settings daemon on first use),
    # the bus configuration itself (session.conf, system.conf), and the
    # session desktop entry a display manager (or xinit) looks for.
    "/usr/share/dbus-1",
    "/usr/share/xsessions",
    # The xfconf channel defaults and the xinitrc the session runs.
    "/etc/xdg/xfce4",
    "/etc/xdg/menus",
    "/etc/xdg/autostart",
    # The legacy stub that points at the configuration above.
    "/etc/dbus-1",
]

# The session's out-of-process helpers. These are programs, so 0755, and they
# live under libexec rather than in PATH.
XFCE_LIBEXEC = [
    "/usr/libexec/xfce4",
]


def die(msg):
    sys.stderr.write(f"gen-rootfs: {msg}\n")
    sys.exit(1)


# The stripped copies are build outputs like rootfs.tar itself: they live
# under target/ and are regenerated, not tree state.
SCRATCH = TARGET / "rootfs-scratch"


def stripped(sysrel, mode=0o755):
    """A stripped copy of a sysroot image. Returns the copy's path; the
    archive packs from it. Non-ELF files (shipped scripts) arrive unstripped."""
    src = SYSROOT / sysrel.lstrip("/")
    SCRATCH.mkdir(parents=True, exist_ok=True)
    dst = SCRATCH / (sysrel.replace("/", "__"))
    if src.read_bytes()[:4] == b"\x7fELF":
        if subprocess.run(["strip", "-s", str(src), "-o", str(dst)]).returncode != 0:
            die(f"strip failed for sysroot image /{sysrel}")
    else:
        shutil.copyfile(src, dst)
    dst.chmod(mode)
    return dst


def main():
    # (path in the archive, source file under target/ or None, mode)
    sources = []
    for path, image in DISTRIBUTION:
        src = TARGET / image
        if not src.is_file():
            die(f"{image} is missing -- the build that produced the images did not run")
        sources.append((path, src, 0o755))
    for path, image in RESOURCES:
        src = TARGET / image
        if not src.is_file():
            die(f"{image} is missing -- the build that produced it did not run")
        sources.append((path, src, 0o644))
    for path, image, text in TEXTFILES:
        src = TARGET / image
        src.write_text(text)
        sources.append((path, src, 0o644))
    for d in DIRECTORIES:
        sources.append((d, None, 0o755))
    if (SYSROOT / XFCE_SESSION.lstrip("/")).is_file():
        for d in XFCE_DIRS:
            sources.append((d, None, 0o755))
        # A static GTK/XFCE binary reproduces the debug sections of every
        # static archive under it: -g0 at the compile stage cannot keep them
        # out of the link. Unstripped, each of these is ~32 MB, and the boot
        # unpacks this archive into RAM. Pack stripped copies; the sysroot's
        # own images stay whole, where the debug info is build material.
        for path in XFCE_BINARIES:
            src = stripped(path.lstrip("/"), mode=0o755)
            if not src.is_file():
                die(f"{path} is missing from the sysroot -- the XFCE port that"
                    " installs it did not run")
            sources.append((path, src, 0o755))
        for path in XFCE_LIBEXEC:
            src = SYSROOT / path.lstrip("/")
            if not src.is_dir():
                die(f"{path} is missing from the sysroot -- the XFCE port that"
                    " installs it did not run")
            # Same story as the binaries above, per file; the tree keeps its
            # shape, each playable image arrives stripped. The named
            # directory itself is an entry too -- recursion never emits it.
            sources.append((path, None, 0o755))
            for f in sorted(src.rglob("*")):
                name = str(path / f.relative_to(src))
                if f.is_dir():
                    sources.append((name, None, 0o755))
                else:
                    sources.append((name, stripped(name), 0o755))
        for path in XFCE_TREES:
            src = SYSROOT / path.lstrip("/")
            if not src.is_dir():
                continue
            sources.append((path, src, 0o644))
    sources.sort(key=lambda entry: entry[0])

    with tarfile.open(OUT, "w", format=tarfile.USTAR_FORMAT) as t:
        for path, src, mode in sources:
            if src is None:
                info = tarfile.TarInfo(name=path[1:])  # no leading slash in tar
                info.type = tarfile.DIRTYPE
                info.mode = mode
                t.addfile(info)
            else:
                # A directory entry brings its whole tree; recursive=False on
                # the single files keeps each header one file, one decision.
                recursive = src.is_dir()
                t.add(
                    src,
                    arcname=path[1:],
                    recursive=recursive,
                    filter=lambda ti: (
                        # A directory has to stay traversable; the mode the
                        # table names is the one its files get.
                        setattr(ti, "mode", 0o755 if ti.isdir() else mode),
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
