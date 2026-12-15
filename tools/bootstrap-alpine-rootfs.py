#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Install Alpine packages into the build root using Alpine's own APK."""

import argparse
import colorsys
import os
import posixpath
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import uuid
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
STAGE = ROOT / "target" / "alpine-rootfs"
PACKAGES = ROOT / "tools" / "alpine-packages.txt"
TESTING_REPOSITORY = "https://dl-cdn.alpinelinux.org/alpine/edge/testing"
# Alpine 3.22 still ships gdk-pixbuf 2.42, whose PNG/JPEG decoders live in
# the library instead of glycin's helper process.  The karma image pins that
# build (see tools/alpine-packages.txt), so its repository has to be visible
# to the resolver.
LEGACY_REPOSITORY = "https://dl-cdn.alpinelinux.org/alpine/v3.22/main"


def die(message):
    print(f"bootstrap-alpine: {message}", file=sys.stderr)
    raise SystemExit(1)


def read_packages(path):
    packages = [
        line.strip()
        for line in path.read_text(encoding="utf-8").splitlines()
        if line.strip() and not line.lstrip().startswith("#")
    ]
    if not packages or any(not re.fullmatch(r"[A-Za-z0-9+_.=-]+", p) for p in packages):
        die(f"{path} contains no packages or an invalid package name")
    return packages


def extract_rootfs(stream):
    seen_symlinks = set()
    with tarfile.open(fileobj=stream, mode="r:") as archive:
        for member in archive:
            relative = PurePosixPath(member.name)
            parts = tuple(part for part in relative.parts if part not in ("", "."))
            if not parts and member.isdir():
                continue
            if relative.is_absolute() or not parts or ".." in parts:
                die(f"unsafe path in Alpine root archive: {member.name!r}")
            if any(posixpath.join(*parts[:index]) in seen_symlinks
                   for index in range(1, len(parts))):
                die(f"archive member traverses a symlink: {member.name!r}")

            destination = STAGE.joinpath(*parts)
            destination.parent.mkdir(parents=True, exist_ok=True)
            if member.isdir():
                destination.mkdir(parents=True, exist_ok=True)
                destination.chmod(member.mode & 0o7777)
            elif member.issym():
                if destination.exists() or destination.is_symlink():
                    destination.unlink()
                destination.symlink_to(member.linkname)
                seen_symlinks.add(posixpath.join(*parts))
            elif member.isfile():
                source = archive.extractfile(member)
                if source is None:
                    die(f"could not read Alpine archive member {member.name!r}")
                with source, destination.open("wb") as output:
                    shutil.copyfileobj(source, output)
                destination.chmod(member.mode & 0o7777)
            else:
                die(f"unsupported Alpine archive member type: {member.name!r}")


def configure_openrc():
    initd = STAGE / "etc" / "init.d"
    if not (initd / "kmsconvt").is_file():
        die("the Alpine package set did not install the kmscon OpenRC service")
    openrc_init = STAGE / "sbin" / "openrc-init"
    if not openrc_init.is_file():
        die("the Alpine package set did not install openrc-init")
    if not (STAGE / "bin" / "bash").is_file():
        die("the Alpine package set did not install bash")

    # D-Bus refuses to start a bus without a machine id, and programs that
    # look at /var/lib/dbus expect the legacy path as well.
    machine_id = STAGE / "etc" / "machine-id"
    if not machine_id.is_file() or machine_id.stat().st_size == 0:
        machine_id.write_text(uuid.uuid4().hex + "\n", encoding="utf-8")
    machine_id.chmod(0o444)
    dbus_state = STAGE / "var" / "lib" / "dbus"
    dbus_state.mkdir(parents=True, exist_ok=True)
    dbus_machine_id = dbus_state / "machine-id"
    if dbus_machine_id.exists() or dbus_machine_id.is_symlink():
        dbus_machine_id.unlink()
    dbus_machine_id.symlink_to("/etc/machine-id")

    inittab = STAGE / "etc" / "inittab"
    inittab.write_text(
        "::sysinit:/sbin/openrc sysinit\n"
        "::wait:/sbin/openrc boot\n"
        "::wait:/sbin/openrc default\n"
        "::shutdown:/sbin/openrc shutdown\n",
        encoding="utf-8",
    )
    inittab.chmod(0o644)

    # openrc-init execs inittab commands directly, so a shell redirection in
    # inittab would just become an argument.  Put the redirection in a wrapper:
    # boot-stage output then reaches the serial-backed kernel console.
    openrc = STAGE / "sbin" / "openrc"
    openrc_bin = STAGE / "sbin" / "openrc.bin"
    if openrc.is_file() and not openrc_bin.exists():
        openrc.rename(openrc_bin)
        openrc.write_text(
            "#!/bin/sh\n"
            "exec /sbin/openrc.bin \"$@\" </dev/console >/dev/console 2>&1\n",
            encoding="utf-8",
        )
        openrc.chmod(0o755)

    init_link = STAGE / "sbin" / "init"
    if init_link.exists() or init_link.is_symlink():
        init_link.unlink()
    init_link.symlink_to("openrc-init")

    # The live medium is a signpost, not a destination.  The session starts
    # the installer; an installed system removes this marker and gets a shell
    # (or a desktop, if one was selected in the installer).
    live_marker = STAGE / "etc" / "samsara-live"
    live_marker.write_text(
        "This is the Samsara installer medium.\n", encoding="utf-8")
    live_marker.chmod(0o644)

    session = STAGE / "usr" / "bin" / "samsara-session"
    session.write_text(
        "#!/bin/sh\n"
        "# kmscon sizes the pty after it has brought up the display; wait for a\n"
        "# usable geometry so dialog cannot fail before the terminal exists.\n"
        "i=0\n"
        "while [ \"$i\" -lt 30 ]; do\n"
        "    size=\"$(stty size 2>/dev/null || true)\"\n"
        "    rows=\"${size%% *}\"\n"
        "    if [ -n \"$rows\" ] && [ \"$rows\" -ge 20 ]; then\n"
        "        break\n"
        "    fi\n"
        "    i=$((i + 1))\n"
        "    sleep 0.1\n"
        "done\n"
        "\n"
        "# The medium lands on a shell, not in the installer: the message tells\n"
        "# the user what the image is and how to start the installer themselves.\n"
        "if [ -f /etc/samsara-live ]; then\n"
        "    [ -r /etc/motd ] && cat /etc/motd\n"
        "fi\n"
        "\n"
        "exec /bin/bash --login\n",
        encoding="utf-8",
    )
    session.chmod(0o755)

    console_service = initd / "samsara-console"
    console_service.write_text(
        "#!/sbin/openrc-run\n"
        "description=\"Samsara KMS console and Bash login\"\n"
        "command=/usr/bin/kmscon\n"
        # kmscon activates the VT so its DRM output is what the display
        # shows; --no-switchvt would leave the kernel console visible.
        # --no-libseat: kmscon 10.0.0 has an upstream-fixed bug where libseat
        # reads the seatd enable_seat event into its buffer during
        # libseat_open_seat(), so the libseat fd never becomes readable and
        # enable_seat never fires; the seat never wakes and DRM is never
        # initialised.  The real-VT backend takes DRM master directly and
        # reaches the modeset deterministically.
        # Alpine's ncurses ships no kmscon terminfo entry, and kmscon's
        # default $TERM is literally "kmscon": clear(1) and every other
        # terminfo consumer fail until the shell is told what to look up.
        # The emulation is xterm compatible, so name that entry instead.
        "command_args=\"--vt=1 --no-hwaccel --no-libseat "
        "--term xterm-256color --login -- /usr/bin/samsara-session\"\n"
        "command_background=true\n"
        "output_log=/dev/console\n"
        "error_log=/dev/console\n"
        "pidfile=/run/samsara-console.pid\n"
        "\n"
        "start_pre() {\n"
        # Wait for the splash daemon to release the VT before kmscon takes it;
        # starting on top of a still-running plymouthd leaves an empty console.
        # Keep the wait short and bounded: this runs on the critical path to
        # the shell, and a daemon that ignores quit is killed below anyway.
        "    /usr/bin/plymouth quit 2>/dev/null || true\n"
        "    i=0\n"
        "    while /usr/bin/plymouth --ping 2>/dev/null && [ \"$i\" -lt 10 ]; do\n"
        "        i=$((i + 1))\n"
        "        sleep 0.1\n"
        "    done\n"
        "    if /usr/bin/plymouth --ping 2>/dev/null; then\n"
        "        pid=$(cat /run/plymouth/pid 2>/dev/null || true)\n"
        "        [ -n \"$pid\" ] && kill \"$pid\" 2>/dev/null || true\n"
        "        sleep 0.2\n"
        "    fi\n"
        "}\n"
        "\n"
        # No depend() here on purpose.  The splash is a sysinit service and
        # this console is a default service, so runlevel ordering already
        # guarantees Plymouth has started first.  Declaring 'after
        # samsara-plymouth' makes OpenRC treat the one-shot splash script as
        # a live dependency and restart it every time it looks at the console;
        # because the script exits after showing the splash, that dependency
        # never settles and the boot hangs in a restart loop before kmscon.
        ,
        encoding="utf-8",
    )
    console_service.chmod(0o755)

    for stale in (initd / "drmtest", initd / "westontest",
                  initd / "samsara-weston", initd / "samsara-plymouth",
                  STAGE / "usr" / "bin" / "samsara-drm-test",
                  STAGE / "usr" / "bin" / "samsara-weston-test",
                  STAGE / "usr" / "bin" / "samsara-weston"):
        if stale.exists() or stale.is_symlink():
            stale.unlink()

    # Plymouth daemonizes itself; the wrapper below starts it in the
    # background and waits until its abstract socket answers.  The service
    # must not set output_log/error_log without command_background: OpenRC
    # passes --output to start-stop-daemon, which then refuses to start.
    splash_start = STAGE / "usr" / "bin" / "samsara-splash-start"
    splash_start.write_text(
        "#!/bin/sh\n"
        "mkdir -p /run/plymouth 2>/dev/null\n"
        "log=/run/plymouth/plymouth.log\n"
        ": > \"$log\"\n"
        "/usr/sbin/plymouthd --mode=boot --graphical-boot --no-daemon "
        "--debug --debug-file=\"$log\" --pid-file=/run/plymouth/pid "
        ">>\"$log\" 2>&1 &\n"
        # plymouthd loads the theme and opens its socket asynchronously; on
        # this kernel the first frame can take most of ten seconds.  Wait
        # long enough that the sysinit attempt itself shows the splash
        # instead of relying on a later runlevel to retry it.
        "i=0\n"
        "while ! /usr/bin/plymouth --ping 2>/dev/null && [ \"$i\" -lt 300 ]; do\n"
        "    i=$((i + 1))\n"
        "    sleep 0.1\n"
        "done\n"
        "if /usr/bin/plymouth --ping 2>/dev/null; then\n"
        "    /usr/bin/plymouth show-splash 2>/dev/null || true\n"
        "else\n"
        "    echo \"samsara-splash: plymouthd did not answer; log follows\" >/dev/console\n"
        "    cat \"$log\" >/dev/console 2>&1 || true\n"
        "    exit 1\n"
        "fi\n",
        encoding="utf-8",
    )
    splash_start.chmod(0o755)

    splash_service = initd / "samsara-plymouth"
    splash_service.write_text(
        "#!/sbin/openrc-run\n"
        "description=\"Samsara Plymouth boot splash\"\n"
        # Supervise plymouthd itself.  The old one-shot wrapper backgrounded
        # the daemon and exited, so OpenRC had nothing to track, decided the
        # service had crashed, and restarted it in every later runlevel.  A
        # real pidfile makes started/stopped truthful and stops the repeats.
        "command=/usr/sbin/plymouthd\n"
        "command_args=\"--mode=boot --graphical-boot --no-daemon "
        "--pid-file=/run/plymouth/pid --debug "
        "--debug-file=/run/plymouth/plymouth.log\"\n"
        "command_background=true\n"
        "pidfile=/run/plymouth/pid\n"
        "output_log=/run/plymouth/plymouth.log\n"
        "error_log=/run/plymouth/plymouth.log\n"
        "\n"
        "start_pre() {\n"
        "    mkdir -p /run/plymouth\n"
        "    rm -f /run/plymouth/pid\n"
        "}\n"
        "\n"
        "stop() {\n"
        "    /usr/bin/plymouth quit 2>/dev/null || true\n"
        "}\n",
        encoding="utf-8",
    )
    splash_service.chmod(0o755)

    default = STAGE / "etc" / "runlevels" / "default"
    sysinit = STAGE / "etc" / "runlevels" / "sysinit"
    default.mkdir(parents=True, exist_ok=True)
    sysinit.mkdir(parents=True, exist_ok=True)
    for stale in (default / "samsara-console", default / "seatd",
                  default / "samsara-weston", default / "drmtest",
                  default / "westontest", sysinit / "samsara-plymouth"):
        if stale.exists() or stale.is_symlink():
            stale.unlink()
    (default / "samsara-console").symlink_to("../../init.d/samsara-console")
    (sysinit / "samsara-plymouth").symlink_to("../../init.d/samsara-plymouth")


def install_plymouth():
    """Copy the Samsara theme and make it Plymouth's default."""
    source = ROOT / "NBD" / "plymouth" / "samsara"
    destination = STAGE / "usr" / "share" / "plymouth" / "themes" / "samsara"
    destination.mkdir(parents=True, exist_ok=True)
    for entry in sorted(source.iterdir()):
        if entry.is_file():
            target = destination / entry.name
            shutil.copyfile(entry, target)
            target.chmod(0o644)

    config = STAGE / "etc" / "plymouth" / "plymouthd.conf"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(
        "[Daemon]\n"
        "Theme=samsara\n"
        "ShowDelay=0\n"
        "DeviceTimeout=8\n",
        encoding="utf-8",
    )
    config.chmod(0o644)


def install_installer(version):
    source = ROOT / "NBD" / "installer"
    destination = STAGE / "usr" / "share" / "samsara" / "installer"
    destination.mkdir(parents=True, exist_ok=True)
    for entry in sorted(source.iterdir()):
        if entry.is_file():
            target = destination / entry.name
            shutil.copyfile(entry, target)
            target.chmod(entry.stat().st_mode & 0o777)

    launcher = STAGE / "usr" / "bin" / "samsara-installer"
    shutil.copyfile(source / "samsara-installer", launcher)
    launcher.chmod(0o755)

    version_file = STAGE / "etc" / "samsara-version"
    version_file.write_text(version + "\n", encoding="utf-8")
    version_file.chmod(0o644)


def configure_network():
    """Make `apk add` usable from inside Samsara.

    The kernel has no TLS stack, so the image's repositories are rewritten to
    plain HTTP (the same mirrors serve both), and a resolver is seeded with
    QEMU's slirp address. DHCP overwrites /etc/resolv.conf with the server's
    own DNS once the stack binds a lease, so this only covers the boot before
    that happens.
    """
    repositories = STAGE / "etc" / "apk" / "repositories"
    if repositories.is_file():
        text = repositories.read_text(encoding="utf-8")
        rewritten = text.replace("https://", "http://")
        if rewritten != text:
            repositories.write_text(rewritten, encoding="utf-8")

    resolver = STAGE / "etc" / "resolv.conf"
    if not resolver.exists():
        resolver.write_text("nameserver 10.0.2.3\n", encoding="utf-8")
        resolver.chmod(0o644)


def configure_shell():
    """Colourise the GNU tools by default.

    GNU ls makes colour opt-in, so the fix is an alias with --color=auto.
    Getting that alias into every interactive shell the image can start takes
    a little care:

    - A login shell sources /etc/profile, which sources every
      /etc/profile.d/*.sh, so the aliases live in one file there.
    - weston-terminal starts busybox ash, not bash, and a non-login ash does
      not read /etc/profile at all.  Busybox ash does read $ENV for an
      interactive shell, so the same file exports ENV to point back at itself
      and the probe script also exports it for the shell it spawns.
    - A non-login interactive bash reads ~/.bashrc, so that sources the same
      file too.

    `auto` keeps pipes and redirects plain.
    """
    profile = STAGE / "etc" / "profile.d" / "samsara-color.sh"
    profile.parent.mkdir(parents=True, exist_ok=True)
    profile.write_text(
        "# colourise the GNU tools by default; --color=auto stays plain off a tty\n"
        "alias ls='ls --color=auto'\n"
        "alias dir='dir --color=auto'\n"
        "alias vdir='vdir --color=auto'\n"
        "# busybox ash reads $ENV for interactive shells; point it here so a\n"
        "# non-login shell (weston-terminal) gets the same aliases\n"
        "export ENV=/etc/profile.d/samsara-color.sh\n"
        "\n"
        "# kmscon advertises TERM=kmscon, but Alpine's ncurses has no such\n"
        "# terminfo entry, so clear(1) and friends fail with \"unknown terminal\".\n"
        "# The emulation is xterm-compatible; name the entry the image ships.\n"
        "case \"$TERM\" in\n"
        "    kmscon*) TERM=xterm-256color; export TERM ;;\n"
        "esac\n"
        "export COLORTERM=truecolor\n"
        "\n"
        "# Two-line prompt: account and directory first, the command mark second.\n"
        "if [ -n \"$BASH_VERSION\" ]; then\n"
        "    PS1='\\[\\e[38;5;177m\\]\\u\\[\\e[38;5;244m\\]@"
        "\\[\\e[38;5;111m\\]\\h\\[\\e[38;5;244m\\] "
        "\\[\\e[38;5;141m\\]\\w\\[\\e[0m\\]\\n"
        "\\[\\e[38;5;177m\\]\\$ \\[\\e[0m\\]'\n"
        "fi\n",
        encoding="utf-8",
    )
    profile.chmod(0o644)

    bashrc = STAGE / "root" / ".bashrc"
    bashrc.write_text(
        "# a non-login interactive bash does not read /etc/profile; give it the\n"
        "# same colour aliases the login shell gets\n"
        "[ -r /etc/profile.d/samsara-color.sh ] && "
        ". /etc/profile.d/samsara-color.sh\n",
        encoding="utf-8",
    )
    bashrc.chmod(0o644)


def configure_motd(version):
    """Write the live medium's welcome message.

    The first screen after the splash is a shell, so this text has to do the
    job the old auto-started installer did: say what the image is, warn that
    packages live in RAM until Samsara is installed, and name the command
    that starts the install.  The colour plates at the end are the terminal
    palette (two rows of eight cells, as fastfetch draws it) followed by a
    24-bit hue sweep, so a screenshot shows exactly which colours the console
    renders.
    """
    reset = "\x1b[0m"
    title = f"\x1b[1;38;2;199;160;255mNBD/Samsara {version}" + reset
    body = (
        "Welcome to the Samsara x84_64 installation medium. You can explore "
        "the operating system and initially install stuff with APK. Note that "
        "everything you install takes space of the flash drive the medium is "
        "installed on until you install Samsara on the hard disk. To do that "
        "simply run the installer script via \"samsara-installer\" and the "
        "installation script should guide you through everything"
    )
    wrapped = textwrap.fill(
        body, width=78, initial_indent="  ", subsequent_indent="  ",
        break_long_words=False, break_on_hyphens=False,
    )
    copyright_line = (
        "\x1b[38;5;244mCopyright 2023 - 2026. Harsh nikarsa." + reset
    )

    plates = []
    plates.append("  " + "".join(
        f"\x1b[{40 + i}m   " for i in range(8)) + reset)
    plates.append("  " + "".join(
        f"\x1b[{100 + i}m   " for i in range(8)) + reset)
    gradient = []
    for i in range(24):
        red, green, blue = colorsys.hsv_to_rgb(i / 24.0, 0.9, 1.0)
        gradient.append(
            f"\x1b[48;2;{round(red * 255)};{round(green * 255)};"
            f"{round(blue * 255)}m   ")
    plates.append("  " + "".join(gradient) + reset)

    motd = "\n".join([
        title,
        wrapped,
        "",
        copyright_line,
        "",
        *plates,
        "",
    ])
    path = STAGE / "etc" / "motd"
    path.write_text(motd, encoding="utf-8")
    path.chmod(0o644)


def install_fastfetch_config():
    """Install the Samsara fastfetch config into root's home.

    tools/config/fastfetch holds the wheel drawn from samsara.svg and the
    config that points at it.  Copy the pair to /root/.config/fastfetch so a
    plain `fastfetch` picks them up.  It is installed but never run
    automatically; opening a terminal should just give you a shell.
    """
    source = ROOT / "tools" / "config" / "fastfetch"
    destination = STAGE / "root" / ".config" / "fastfetch"
    destination.mkdir(parents=True, exist_ok=True)
    for entry in sorted(source.iterdir()):
        if entry.is_file():
            shutil.copyfile(entry, destination / entry.name)


def patch_weston_null_surface(stage):
    """Make weston_surface_is_desktop_surface() tolerate a NULL surface.

    Weston 16 dereferences the argument unconditionally, so a NULL reached the
    ``committed`` comparison at offset 0x320 and took the compositor down with
    a user page fault after a DPMS sleep/wake cycle under load.  The helper is
    only a few bytes, so append a guarded copy in the executable padding after
    the library's text segment and redirect the exported symbol to it.
    """
    library = stage / "usr" / "lib" / "libweston-16.so.0.0.0"
    if not library.exists():
        return
    data = bytearray(library.read_bytes())

    def u16(offset):
        return struct.unpack_from("<H", data, offset)[0]

    def u32(offset):
        return struct.unpack_from("<I", data, offset)[0]

    def u64(offset):
        return struct.unpack_from("<Q", data, offset)[0]

    e_shoff, e_shentsize = u64(0x28), u16(0x3A)
    e_shnum, e_shstrndx = u16(0x3C), u16(0x3E)
    sections = []
    for index in range(e_shnum):
        offset = e_shoff + index * e_shentsize
        sections.append({
            "name": u32(offset),
            "offset": u64(offset + 24),
            "size": u64(offset + 32),
            "link": u32(offset + 40),
        })
    strings = sections[e_shstrndx]["offset"]
    for section in sections:
        end = data.index(b"\0", strings + section["name"])
        section["name"] = data[strings + section["name"]:end].decode()

    symbols = next(s for s in sections if s["name"] == ".dynsym")
    strings = sections[symbols["link"]]["offset"]
    function = None
    for index in range(symbols["size"] // 24):
        offset = symbols["offset"] + index * 24
        end = data.index(b"\0", strings + u32(offset))
        if data[strings + u32(offset):end] == b"weston_surface_is_desktop_surface":
            function = {"value": u64(offset + 8), "size": u64(offset + 16)}
            break
    if function is None:
        die("libweston is missing weston_surface_is_desktop_surface")

    e_phoff, e_phentsize = u64(0x20), u16(0x36)
    e_phnum = u16(0x38)
    loads = []
    for index in range(e_phnum):
        offset = e_phoff + index * e_phentsize
        if u32(offset) != 1:
            continue
        loads.append({
            "header": offset,
            "flags": u32(offset + 4),
            "file_offset": u64(offset + 8),
            "vaddr": u64(offset + 16),
            "filesz": u64(offset + 32),
            "memsz": u64(offset + 40),
        })

    value, size = function["value"], function["size"]
    text = next((s for s in loads
                 if s["flags"] & 1 and s["vaddr"] <= value < s["vaddr"] + s["memsz"]),
                None)
    if text is None or not 5 <= size <= 256:
        die("unexpected libweston layout; cannot install the NULL-surface guard")
    func_offset = text["file_offset"] + value - text["vaddr"]
    if data[func_offset:func_offset + 3] != b"\x48\x8d\x05":
        die("unexpected weston_surface_is_desktop_surface prologue")

    target = value + 7 + struct.unpack_from("<i", data, func_offset + 3)[0]
    segment_end = text["vaddr"] + text["memsz"]
    page_end = (segment_end + 0xFFF) & ~0xFFF
    cave = (segment_end + 15) & ~15
    length = 7 + size
    if cave + length > page_end:
        die("no executable padding for the weston NULL-surface guard")

    cave_offset = text["file_offset"] + cave - text["vaddr"]
    if len(data) < cave_offset + length:
        data.extend(b"\0" * (cave_offset + length - len(data)))
    disp = (target - (cave + 14)) & 0xFFFFFFFF
    code = bytearray(b"\x85\xff\x75\x03\x31\xc0\xc3")
    code += b"\x48\x8d\x05" + struct.pack("<i", struct.unpack("<i",
                                                               struct.pack("<I", disp))[0])
    code += data[func_offset + 7:func_offset + size]
    data[cave_offset:cave_offset + length] = code

    rel = (cave - (value + 5)) & 0xFFFFFFFF
    data[func_offset:func_offset + size] = (
        b"\xe9" + struct.pack("<I", rel) + b"\x90" * (size - 5)
    )
    new_size = cave + length - text["vaddr"]
    struct.pack_into("<Q", data, text["header"] + 32, new_size)
    struct.pack_into("<Q", data, text["header"] + 40, new_size)
    library.write_bytes(data)


def main():
    global STAGE

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", default="alpine:edge")
    parser.add_argument("--packages", default=str(PACKAGES),
                        help="package list to install (default: the full set)")
    parser.add_argument("--stage", default=str(STAGE),
                        help="rootfs staging directory (default: target/alpine-rootfs)")
    parser.add_argument("--version", default="0.1.0",
                        help="Samsara version written into /etc/samsara-version")
    args = parser.parse_args()

    STAGE = Path(args.stage).resolve()

    podman = shutil.which("podman")
    if podman is None:
        die("podman is required to run Alpine APK in a clean Alpine userspace")

    packages = read_packages(Path(args.packages))
    STAGE.parent.mkdir(parents=True, exist_ok=True)
    if STAGE.exists():
        shutil.rmtree(STAGE)
    STAGE.mkdir()

    command = [
        podman, "run", "--rm", "--pull=missing",
        # The build tree is bind-mounted read-only.  On an SELinux host the
        # default container label denies access to the user's home, so opt out
        # of label separation for this throwaway build container rather than
        # relabelling the whole checkout with :Z.
        "--security-opt", "label=disable",
        # the DRM smoke test is built from the tree, not from a package
        "-v", f"{ROOT}:/src:ro",
        args.image,
        "sh", "-eu", "-c",
        (
            "mkdir -p /tmp/rootfs/etc/apk; "
            "apk --root /tmp/rootfs --initdb "
            "--repositories-file /etc/apk/repositories "
            "--keys-dir /etc/apk/keys add --no-cache --no-scripts "
            f"--repository {LEGACY_REPOSITORY} "
            f"--repository {TESTING_REPOSITORY} -- "
            + " ".join(packages)
            + " >/dev/stderr; "
            # apk was told --no-scripts so a package trigger could not run;
            # busybox's trigger is what creates its applet links (tar, grep,
            # sed, awk, adduser, cryptpw, ...).  Create them explicitly.
            "chroot /tmp/rootfs /bin/busybox --install -s; "
            "cp /etc/apk/repositories /tmp/rootfs/etc/apk/repositories; "
            "printf '%s\\n' " + LEGACY_REPOSITORY + " " + TESTING_REPOSITORY
            + " >> /tmp/rootfs/etc/apk/repositories; "
            "mkdir -p /tmp/rootfs/etc/apk/keys; "
            "cp -a /etc/apk/keys/. /tmp/rootfs/etc/apk/keys/; "
            "tar -C /tmp/rootfs -cf - ."
        ),
    ]
    try:
        with tempfile.TemporaryFile(dir=STAGE.parent) as archive:
            subprocess.run(command, cwd=ROOT, stdout=archive, check=True)
            archive.seek(0)
            extract_rootfs(archive)
        configure_openrc()
        install_plymouth()
        install_installer(args.version)
        configure_network()
        configure_shell()
        configure_motd(args.version)
    except FileNotFoundError:
        die(f"could not start {podman}")
    except subprocess.CalledProcessError as error:
        die(f"APK bootstrap failed (podman exited {error.returncode})")

    (STAGE / ".installed").touch()
    print(f"bootstrap-alpine: installed {', '.join(packages)} into {STAGE}")


if __name__ == "__main__":
    main()
