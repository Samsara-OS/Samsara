#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Install Alpine packages into the build root using Alpine's own APK."""

import argparse
import os
import posixpath
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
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


def configure_openrc(weston=False):
    initd = STAGE / "etc" / "init.d"
    if not (initd / "kmsconvt").is_file():
        die("the Alpine package set did not install the kmscon OpenRC service")
    openrc_init = STAGE / "sbin" / "openrc-init"
    if not openrc_init.is_file():
        die("the Alpine package set did not install openrc-init")
    if not (STAGE / "bin" / "bash").is_file():
        die("the Alpine package set did not install bash")

    # Weston's desktop shell loads its cursor from the Xcursor theme named
    # "default"; the installed cursor package provides the real theme and
    # the alias keeps --no-config weston finding it.
    icons = STAGE / "usr" / "share" / "icons"
    icons.mkdir(parents=True, exist_ok=True)
    default_theme = icons / "default"
    if default_theme.exists() or default_theme.is_symlink():
        default_theme.unlink()
    default_theme.symlink_to("capitaine-cursors-dark")

    # D-Bus refuses to start a bus without a machine id, and Thunar's
    # Xfconf/dconf initialisation aborts when it cannot reach a session bus.
    # `apk --no-scripts` means OpenRC never ran Alpine's machine-id service,
    # so seed the same 32-hex-character id here and give libdbus the legacy
    # /var/lib/dbus path as an alias.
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

    # seatd's package creates this group from its install script; apk is run
    # with --no-scripts here, so create the same system group explicitly.
    group_file = STAGE / "etc" / "group"
    groups = group_file.read_text(encoding="utf-8").splitlines()
    if not any(line.startswith("seat:") for line in groups):
        groups.append("seat:x:101:")
        group_file.write_text("\n".join(groups) + "\n", encoding="utf-8")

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
    # inittab would just become an argument. Put the redirection in a wrapper:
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

    console_service = initd / "samsara-console"
    console_service.write_text(
        "#!/sbin/openrc-run\n"
        "description=\"Samsara KMS console and Bash login\"\n"
        "command=/usr/bin/kmscon\n"
        # kmscon activates the VT so its DRM output is what the display
        # shows; --no-switchvt would leave the kernel console visible.
        # --no-libseat: kmscon 10.0.0 has an upstream-fixed bug where
        # libseat reads the seatd enable_seat event into its buffer during
        # libseat_open_seat(), so the libseat fd never becomes readable and
        # enable_seat never fires; the seat never wakes and DRM is never
        # initialised.  The real-VT backend takes DRM master directly and
        # reaches the modeset deterministically.
        # --login -- /bin/bash --login: run a root shell directly instead of
        # /bin/login, which this image does not contain.
        "command_args=\"--vt=1 --no-hwaccel --no-libseat "
        "--login -- /bin/bash --login\"\n"
        "command_background=true\n"
        "output_log=/dev/console\n"
        "error_log=/dev/console\n"
        "pidfile=/run/samsara-console.pid\n"
        "\n"
        "depend() {\n"
        "    after local\n"
        "}\n",
        encoding="utf-8",
    )
    console_service.chmod(0o755)

    runlevel = STAGE / "etc" / "runlevels" / "default"
    runlevel.mkdir(parents=True, exist_ok=True)
    service = runlevel / "samsara-console"
    if service.exists() or service.is_symlink():
        service.unlink()
    # a probe link from an earlier test build must not survive a normal build
    stale_test_link = runlevel / "drmtest"
    if stale_test_link.exists() or stale_test_link.is_symlink():
        stale_test_link.unlink()

    # SAMSARA_DRM_TEST=1 builds a bring-up image instead of a desktop image:
    # the DRM and shared-memory probes run at boot, before anything can hold
    # DRM master, and the kernel console is left showing their output.  The
    # console service is deliberately not started: kmscon would take master
    # and paint over the results.  Ordinary boots keep the console and never
    # run the probes.
    if os.environ.get("SAMSARA_DRM_TEST") == "1":
        probe = STAGE / "usr" / "bin" / "samsara-drm-test"
        probe.write_text(
            "#!/bin/sh\n"
            "exec >/dev/console 2>&1\n"
            "echo\n"
            "echo '=============================================='\n"
            "echo ' Samsara bring-up: libdrm/KMS + memfd/wl_shm'\n"
            "echo '=============================================='\n"
            "echo\n"
            "echo '--- drm-smoke: allocation and capability ioctls ---'\n"
            "/usr/bin/drm-smoke\n"
            "smoke=$?\n"
            "echo\n"
            "echo '--- drm-smoke --modeset: SetCrtc on the connector ---'\n"
            "/usr/bin/drm-smoke --modeset\n"
            "modeset=$?\n"
            "echo\n"
            "echo '--- drm-flip: two dumb buffers and page flips (5 rounds) ---'\n"
            "flip=0\n"
            "round=1\n"
            "while [ \"$round\" -le 5 ]; do\n"
            "    echo \"round $round\"\n"
            "    /usr/bin/drm-flip --count 30 || flip=$?\n"
            "    round=$((round + 1))\n"
            "done\n"
            "echo\n"
            "echo '--- shm-probe: memfd_create + ftruncate + MAP_SHARED ---'\n"
            "/usr/bin/shm-probe\n"
            "shm=$?\n"
            "echo\n"
            "echo '=============================================='\n"
            "echo \" phase 1 results: smoke=$smoke modeset=$modeset flip=$flip\"\n"
            "echo \" phase 2 results: shm=$shm\"\n"
            "if [ \"$smoke\" = 0 ] && [ \"$modeset\" = 0 ] && [ \"$flip\" = 0 ]; then\n"
            "    echo ' DRM PHASE 1: PASS'\n"
            "else\n"
            "    echo ' DRM PHASE 1: FAIL'\n"
            "fi\n"
            "if [ \"$shm\" = 0 ]; then\n"
            "    echo ' SHM PHASE 2: PASS'\n"
            "else\n"
            "    echo ' SHM PHASE 2: FAIL'\n"
            "fi\n"
            "echo '=============================================='\n"
            "# Hold the console on the results so they can be read from the\n"
            "# framebuffer; serial already has a copy.\n"
            "while :; do sleep 3600; done\n",
            encoding="utf-8",
        )
        probe.chmod(0o755)

        test_service = initd / "drmtest"
        test_service.write_text(
            "#!/sbin/openrc-run\n"
            "description=\"Samsara DRM + shared-memory bring-up probe\"\n"
            "command=/usr/bin/samsara-drm-test\n"
            "\n"
            "depend() {\n"
            "    after local\n"
            "    before samsara-console\n"
            "}\n",
            encoding="utf-8",
        )
        test_service.chmod(0o755)
        test_link = runlevel / "drmtest"
        if test_link.exists() or test_link.is_symlink():
            test_link.unlink()
        test_link.symlink_to("../../init.d/drmtest")
        for stale in (runlevel / "westontest", runlevel / "seatd",
                       runlevel / "samsara-weston",
                       STAGE / "usr" / "bin" / "samsara-weston",
                       initd / "samsara-weston"):
            if stale.exists() or stale.is_symlink():
                stale.unlink()
    elif os.environ.get("SAMSARA_WESTON_TEST") == "1":
        # Weston bring-up: start the compositor on the DRM backend with the
        # software renderer, print its log to the serial console, and hold so
        # the result can be inspected.  kmscon is not started because it
        # would take DRM master first.
        probe = STAGE / "usr" / "bin" / "samsara-weston-test"
        probe.write_text(
            "#!/bin/sh\n"
            "exec >/dev/console 2>&1\n"
            "echo\n"
            "echo '=============================================='\n"
            "echo ' Samsara bring-up: Weston on DRM/KMS'\n"
            "echo '=============================================='\n"
            # coreutils' `mkdir -p` drives gnulib's savewd machinery, which
            # needs fchdir(2); the kernel does not implement it yet.  Create
            # each level with a plain mkdir, which OpenRC's checkpath already
            # proved works on the /run tmpfs.
            "mkdir /run/user 2>/dev/null\n"
            "mkdir /run/user/0 2>/dev/null\n"
            "mkdir /root/.config 2>/dev/null\n"
            "mkdir /root/.cache 2>/dev/null\n"
            "chmod 700 /run/user/0\n"
            "export XDG_RUNTIME_DIR=/run/user/0\n"
            "export HOME=/root\n"
            "export XDG_CONFIG_HOME=/root/.config\n"
            "export XDG_CACHE_HOME=/root/.cache\n"
            "export PATH=/usr/bin:/bin:/usr/sbin:/sbin\n"
            # weston-terminal starts busybox ash; an interactive ash gets its
            # aliases from $ENV.  Export it here so the compositor and every
            # terminal it launches inherit it.
            "export ENV=/etc/profile.d/samsara-color.sh\n"
            # This image runs no udevd, so libudev has no property database and
            # libinput refuses every device without ID_INPUT.  Seed the two
            # evdev nodes' entries; the kernel side (sysfs + evdev ioctls)
            # then supplies everything else libinput needs.
            "mkdir /run/udev 2>/dev/null\n"
            "mkdir /run/udev/data 2>/dev/null\n"
            "printf 'I:1\\nE:ID_INPUT=1\\nE:ID_INPUT_MOUSE=1\\nE:ID_INPUT_KEY=1\\n' > /run/udev/data/c13:64\n"
            "printf 'I:1\\nE:ID_INPUT=1\\nE:ID_INPUT_KEYBOARD=1\\nE:ID_INPUT_KEY=1\\n' > /run/udev/data/c13:65\n"
            "echo '--- drm nodes ---'\n"
            "ls -l /dev/dri 2>&1\n"
            "echo '--- input nodes ---'\n"
            "ls -l /dev/input 2>&1\n"
            "echo '--- starting weston ---'\n"
            "weston --backend=drm --renderer=pixman --continue-without-input \\\n"
            "    --no-config --socket=wayland-0 --log=/tmp/weston.log &\n"
            "wpid=$!\n"
            "echo \"weston pid=$wpid\"\n"
            "sleep 12\n"
            "if kill -0 \"$wpid\" 2>/dev/null; then\n"
            "    echo 'WESTON: still running after 12s'\n"
            "    wstate=running\n"
            "else\n"
            "    wait \"$wpid\"\n"
            "    echo \"WESTON: exited rc=$?\"\n"
            "    wstate=exited\n"
            "fi\n"
            "echo '--- launching weston-terminal ---'\n"
            "weston-terminal >/tmp/weston-terminal.log 2>&1 &\n"
            "tpid=$!\n"
            "sleep 2\n"
            "if kill -0 \"$tpid\" 2>/dev/null; then\n"
            "    echo \"WESTON-TERMINAL: running (pid $tpid)\"\n"
            "else\n"
            "    wait \"$tpid\"\n"
            "    echo \"WESTON-TERMINAL: exited rc=$?\"\n"
            "    cat /tmp/weston-terminal.log 2>&1\n"
            "fi\n"
            "echo '--- runtime dir ---'\n"
            "ls -l /run/user/0 2>&1\n"
            "echo '--- weston log ---'\n"
            "cat /tmp/weston.log 2>&1\n"
            "if [ \"$wstate\" = running ] && [ -S /run/user/0/wayland-0 ]; then\n"
            "    echo ' WESTON PHASE 3: PASS'\n"
            "else\n"
            "    echo ' WESTON PHASE 3: FAIL'\n"
            "fi\n"
            "echo '=============================================='\n"
            "while :; do sleep 3600; done\n",
            encoding="utf-8",
        )
        probe.chmod(0o755)

        test_service = initd / "westontest"
        test_service.write_text(
            "#!/sbin/openrc-run\n"
            "description=\"Samsara Weston bring-up probe\"\n"
            "command=/usr/bin/samsara-weston-test\n"
            "\n"
            "depend() {\n"
            "    need seatd\n"
            "    after local seatd\n"
            "    before samsara-console\n"
            "}\n",
            encoding="utf-8",
        )
        test_service.chmod(0o755)
        test_link = runlevel / "westontest"
        if test_link.exists() or test_link.is_symlink():
            test_link.unlink()
        test_link.symlink_to("../../init.d/westontest")
        # Weston's DRM backend opens the device through libseat, so the seat
        # manager has to be up before the compositor starts.
        seatd_link = runlevel / "seatd"
        if seatd_link.exists() or seatd_link.is_symlink():
            seatd_link.unlink()
        seatd_link.symlink_to("../../init.d/seatd")
        for stale in (STAGE / "usr" / "bin" / "samsara-drm-test", initd / "drmtest",
                      runlevel / "drmtest", runlevel / "samsara-weston",
                      STAGE / "usr" / "bin" / "samsara-weston",
                      initd / "samsara-weston"):
            if stale.exists() or stale.is_symlink():
                stale.unlink()
    elif weston:
        # The karma image boots straight into a Weston session.  kmscon is
        # never started: it would take DRM master before the compositor
        # gets to it.  seatd is needed because Weston opens the DRM device
        # through libseat.
        session = STAGE / "usr" / "bin" / "samsara-weston"
        session.write_text(
            "#!/bin/sh\n"
            "exec >/dev/console 2>&1\n"
            # coreutils' `mkdir -p` drives gnulib's savewd machinery, which
            # needs fchdir(2); the kernel does not implement it yet.  Create
            # each level with a plain mkdir, which OpenRC's checkpath already
            # proved works on the /run tmpfs.
            "mkdir /run/user 2>/dev/null\n"
            "mkdir /run/user/0 2>/dev/null\n"
            "mkdir /root/.config 2>/dev/null\n"
            "mkdir /root/.cache 2>/dev/null\n"
            "chmod 700 /run/user/0\n"
            "export XDG_RUNTIME_DIR=/run/user/0\n"
            "export HOME=/root\n"
            "export XDG_CONFIG_HOME=/root/.config\n"
            "export XDG_CACHE_HOME=/root/.cache\n"
            "export PATH=/usr/bin:/bin:/usr/sbin:/sbin\n"
            # weston-terminal starts busybox ash; an interactive ash gets its
            # aliases from $ENV, so export it for every shell it starts.
            "export ENV=/etc/profile.d/samsara-color.sh\n"
            # The image has no GPU driver Mesa can bind, so point every GL/EGL
            # client at llvmpipe (Mesa's software rasteriser).
            "export LIBGL_ALWAYS_SOFTWARE=1\n"
            # There is no X server in this session; make GTK clients choose
            # the Wayland backend even if a stale DISPLAY is inherited.
            "export GDK_BACKEND=wayland\n"
            # GTK, Thunar and XFCE settings all expect a session bus.  Alpine's
            # `dbus` package does not ship dbus-launch (that lives in
            # dbus-x11), so start dbus-daemon directly and export the address
            # and pid it prints.  Without this Thunar starts Xfconf without a
            # bus and the toolkit retries the autolaunch path repeatedly.
            "dbus-daemon --session --fork --print-address=1 --print-pid=1 "
            "> /run/dbus-session 2>/dev/null\n"
            "if [ -s /run/dbus-session ]; then\n"
            "    DBUS_SESSION_BUS_ADDRESS=$(sed -n '1p' /run/dbus-session)\n"
            "    DBUS_SESSION_BUS_PID=$(sed -n '2p' /run/dbus-session)\n"
            "    export DBUS_SESSION_BUS_ADDRESS DBUS_SESSION_BUS_PID\n"
            "fi\n"
            # This image runs no udevd, so libudev has no property database
            # and libinput refuses every device without ID_INPUT.  Seed the
            # two evdev nodes; the kernel side (sysfs + evdev ioctls) then
            # supplies everything else libinput needs.
            "mkdir /run/udev 2>/dev/null\n"
            "mkdir /run/udev/data 2>/dev/null\n"
            "printf 'I:1\\nE:ID_INPUT=1\\nE:ID_INPUT_MOUSE=1\\nE:ID_INPUT_KEY=1\\n' > /run/udev/data/c13:64\n"
            "printf 'I:1\\nE:ID_INPUT=1\\nE:ID_INPUT_KEYBOARD=1\\nE:ID_INPUT_KEY=1\\n' > /run/udev/data/c13:65\n"
            "weston --backend=drm --renderer=pixman --no-config \\\n"
            "    --socket=wayland-0 --log=/tmp/weston.log &\n"
            "wpid=$!\n"
            # Wait for the compositor socket before opening a terminal on
            # it, so the terminal does not race the compositor's startup.
            "i=0\n"
            "while [ ! -S /run/user/0/wayland-0 ] && [ \"$i\" -lt 20 ]; do\n"
            "    sleep 1\n"
            "    i=$((i+1))\n"
            "done\n"
            "export WAYLAND_DISPLAY=wayland-0\n"
            "weston-terminal\n"
            "wait \"$wpid\"\n"
            "rc=$?\n"
            "echo \"--- weston exited rc=$rc, log follows ---\"\n"
            "cat /tmp/weston.log 2>&1\n"
            "echo '--- end weston log ---'\n"
            # hold the console on the dump so it survives to be read
            "while :; do sleep 3600; done\n",
            encoding="utf-8",
        )
        session.chmod(0o755)

        session_service = initd / "samsara-weston"
        session_service.write_text(
            "#!/sbin/openrc-run\n"
            "description=\"Samsara Weston desktop session\"\n"
            "command=/usr/bin/samsara-weston\n"
            "\n"
            "depend() {\n"
            "    need seatd\n"
            "    after local seatd\n"
            "}\n",
            encoding="utf-8",
        )
        session_service.chmod(0o755)

        for stale in (STAGE / "usr" / "bin" / "samsara-drm-test", initd / "drmtest",
                      STAGE / "usr" / "bin" / "samsara-weston-test", initd / "westontest",
                      runlevel / "drmtest", runlevel / "westontest"):
            if stale.exists() or stale.is_symlink():
                stale.unlink()
        for link, target in ((runlevel / "samsara-weston", "../../init.d/samsara-weston"),
                              (runlevel / "seatd", "../../init.d/seatd")):
            if link.exists() or link.is_symlink():
                link.unlink()
            link.symlink_to(target)
    else:
        for stale in (STAGE / "usr" / "bin" / "samsara-drm-test", initd / "drmtest",
                      STAGE / "usr" / "bin" / "samsara-weston-test", initd / "westontest",
                      STAGE / "usr" / "bin" / "samsara-weston", initd / "samsara-weston",
                      runlevel / "drmtest", runlevel / "westontest",
                      runlevel / "samsara-weston", runlevel / "seatd"):
            if stale.exists() or stale.is_symlink():
                stale.unlink()
        service.symlink_to("../../init.d/samsara-console")

    # seatd is not in the default runlevel: kmscon uses the real-VT
    # backend, which opens /dev/dri/card0 directly and never talks to a
    # seat manager.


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
        "export ENV=/etc/profile.d/samsara-color.sh\n",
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
    parser.add_argument("--weston", action="store_true",
                        help="boot into a Weston session instead of kmscon")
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
            "cp /etc/apk/repositories /tmp/rootfs/etc/apk/repositories; "
            "printf '%s\\n' " + LEGACY_REPOSITORY + " " + TESTING_REPOSITORY
            + " >> /tmp/rootfs/etc/apk/repositories; "
            "mkdir -p /tmp/rootfs/etc/apk/keys; "
            "cp -a /etc/apk/keys/. /tmp/rootfs/etc/apk/keys/; "
            # The shared-mime-info and gdk-pixbuf caches are also built by
            # post-install scripts.  Without mime.cache gdk-pixbuf cannot
            # recognise PNG data at all, and GTK aborts the first time it
            # tries to load a symbolic icon.
            "chroot /tmp/rootfs /usr/bin/update-mime-database "
            "/usr/share/mime >/dev/stderr; "
            "chroot /tmp/rootfs /usr/bin/gdk-pixbuf-query-loaders "
            "--update-cache >/dev/stderr; "
            # Build the DRM ioctl probe against the same musl the rootfs uses,
            # so it links against the rootfs libdrm at runtime.
            "apk add --no-cache gcc musl-dev libdrm-dev >/dev/stderr; "
            "mkdir -p /tmp/rootfs/usr/bin; "
            "cc -O2 -Wall -Wextra -I/usr/include/libdrm "
            "-o /tmp/rootfs/usr/bin/drm-smoke /src/tools/drm-smoke.c -ldrm "
            ">/dev/stderr; "
            "cc -O2 -Wall -Wextra -I/usr/include/libdrm "
            "-o /tmp/rootfs/usr/bin/drm-flip /src/tools/drm-flip.c -ldrm "
            ">/dev/stderr; "
            "cc -O2 -Wall -Wextra "
            "-o /tmp/rootfs/usr/bin/shm-probe /src/tools/shm-probe.c "
            ">/dev/stderr; "
            "tar -C /tmp/rootfs -cf - ."
        ),
    ]
    try:
        with tempfile.TemporaryFile(dir=STAGE.parent) as archive:
            subprocess.run(command, cwd=ROOT, stdout=archive, check=True)
            archive.seek(0)
            extract_rootfs(archive)
        configure_openrc(args.weston)
        patch_weston_null_surface(STAGE)
        configure_network()
        configure_shell()
        install_fastfetch_config()
    except FileNotFoundError:
        die(f"could not start {podman}")
    except subprocess.CalledProcessError as error:
        die(f"APK bootstrap failed (podman exited {error.returncode})")

    (STAGE / ".installed").touch()
    print(f"bootstrap-alpine: installed {', '.join(packages)} into {STAGE}")


if __name__ == "__main__":
    main()
