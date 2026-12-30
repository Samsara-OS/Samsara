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
import textwrap
import time
import uuid
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
STAGE = ROOT / "target" / "alpine-rootfs"
INSTALLER_MEDIUM = True
PACKAGES = ROOT / "tools" / "alpine-packages.txt"
# Required in every image, regardless of package list or build profile.
REQUIRED_PACKAGES = ("sudo",)
TESTING_REPOSITORY = "https://dl-cdn.alpinelinux.org/alpine/edge/testing"
# Alpine 3.22 still ships gdk-pixbuf 2.42
LEGACY_REPOSITORY = "https://dl-cdn.alpinelinux.org/alpine/v3.22/main"

# ENKI (tools/enki.py) writes these; respect them when present.
ENKI_CONFIG_MK = ROOT / "target" / "enki-config.mk"
ENKI_EXTRA_PACKAGES = ROOT / "target" / "enki-extra-packages.txt"


def read_enki_config():
    """Parse target/enki-config.mk into a dict of Make variables."""
    if not ENKI_CONFIG_MK.is_file():
        return {}
    values = {}
    for line in ENKI_CONFIG_MK.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#") or ":=" not in line:
            continue
        key, val = line.split(":=", 1)
        values[key.strip()] = val.strip().strip('"').strip("'")
    return values


def die(message):
    print(f"bootstrap-alpine: {message}", file=sys.stderr)
    raise SystemExit(1)


def read_packages(path, allow_empty=False):
    packages = [
        line.strip()
        for line in path.read_text(encoding="utf-8").splitlines()
        if line.strip() and not line.lstrip().startswith("#")
    ]
    if (not packages and not allow_empty) or any(
        not re.fullmatch(r"[A-Za-z0-9+_.=-]+", p) for p in packages
    ):
        die(f"{path} contains no packages or an invalid package name")
    return packages


def installed_packages():
    """Names (and provided names) in the staged apk database; None if there is none."""
    database = STAGE / "lib" / "apk" / "db" / "installed"
    if not database.is_file():
        database = STAGE / "usr" / "lib" / "apk" / "db" / "installed"
    if not database.is_file():
        return None
    names = set()
    for line in database.read_text(encoding="utf-8", errors="replace").splitlines():
        if line.startswith("P:"):
            names.add(line[2:])
        elif line.startswith("p:"):
            names.update(entry.split("=")[0] for entry in line[2:].split())
    return names


def add_missing(podman, image, missing, repositories):
    """Install only `missing` into the existing rootfs, leaving the rest alone."""
    options = [part for repository in repositories for part in ("--repository", repository)]
    script = (
        'apk --root /rootfs --keys-dir /etc/apk/keys "$@"; '
        # --no-scripts skips triggers: register SVG loader, MIME types and
        # GSettings schemas (Xfce dies in g_settings_new without the latter)
        "chroot /rootfs /usr/bin/gdk-pixbuf-query-loaders --update-cache || true; "
        "chroot /rootfs /usr/bin/update-mime-database /usr/share/mime || true; "
        "chroot /rootfs /usr/bin/glib-compile-schemas /usr/share/glib-2.0/schemas || true"
    )
    subprocess.run(
        [podman, "run", "--rm", "--pull=missing", "--security-opt", "label=disable",
         "-v", f"{STAGE}:/rootfs", image, "sh", "-eu", "-c", script, "sh",
         *options, "add", "--no-cache", "--no-scripts", "--", *missing],
        check=True,
    )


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
            elif member.islnk():
                # tar stores hard links (zoneinfo files, for example) as a
                # reference to an earlier member rather than as file data.
                link = PurePosixPath(member.linkname)
                link_parts = tuple(
                    part for part in link.parts if part not in ("", ".")
                )
                if link.is_absolute() or not link_parts or ".." in link_parts:
                    die(f"unsafe hard link in Alpine root archive: {member.linkname!r}")
                if any(posixpath.join(*link_parts[:index]) in seen_symlinks
                       for index in range(1, len(link_parts))):
                    die(f"hard link traverses a symlink: {member.linkname!r}")
                source = STAGE.joinpath(*link_parts)
                if not source.exists():
                    die(f"hard link target missing from Alpine root archive: {member.linkname!r}")
                if destination.exists() or destination.is_symlink():
                    destination.unlink()
                os.link(source, destination)
            else:
                die(f"unsupported Alpine archive member type: {member.name!r}")


def ensure_system_group(name):
    """Ensure a system group exists, mirroring an APK pre-install script."""
    group = STAGE / "etc" / "group"
    lines = group.read_text(encoding="utf-8").splitlines()
    for line in lines:
        if line.split(":", 1)[0] == name:
            return int(line.split(":")[2])
    gids = {int(fields[2]) for line in lines
            for fields in (line.split(":"),)
            if len(fields) > 2 and fields[2].isdigit()}
    gid = 100
    while gid in gids:
        gid += 1
    lines.append(f"{name}:x:{gid}:")
    group.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return gid


def ensure_system_user(name, home="/dev/null", shell="/sbin/nologin",
                       gecos="", groups=()):
    """Ensure a system user exists; APK was run with --no-scripts."""
    etc = STAGE / "etc"
    passwd = etc / "passwd"
    shadow = etc / "shadow"
    group = etc / "group"
    gid = ensure_system_group(name)
    passwd_lines = passwd.read_text(encoding="utf-8").splitlines()
    if not any(line.split(":", 1)[0] == name for line in passwd_lines):
        uids = {int(fields[2]) for line in passwd_lines
                for fields in (line.split(":"),)
                if len(fields) > 2 and fields[2].isdigit()}
        uid = 100
        while uid in uids:
            uid += 1
        passwd_lines.append(f"{name}:x:{uid}:{gid}:{gecos}:{home}:{shell}")
        passwd.write_text("\n".join(passwd_lines) + "\n", encoding="utf-8")
    if shadow.is_file():
        shadow_lines = shadow.read_text(encoding="utf-8").splitlines()
        if not any(line.split(":", 1)[0] == name for line in shadow_lines):
            shadow_lines.append(f"{name}:!::0:::::")
            shadow.write_text("\n".join(shadow_lines) + "\n", encoding="utf-8")
    for group_name in groups:
        ensure_system_group(group_name)
        group_lines = group.read_text(encoding="utf-8").splitlines()
        for index, line in enumerate(group_lines):
            fields = line.split(":")
            if fields[0] == group_name:
                members = fields[3].split(",") if fields[3] else []
                if name not in members:
                    members.append(name)
                    fields[3] = ",".join(members)
                    group_lines[index] = ":".join(fields)
                break
        group.write_text("\n".join(group_lines) + "\n", encoding="utf-8")
    if home not in ("", "/dev/null"):
        (STAGE / home.lstrip("/")).mkdir(parents=True, exist_ok=True)


def configure_openrc():
    initd = STAGE / "etc" / "init.d"
    if not (initd / "kmsconvt").is_file():
        die("the Alpine package set did not install the kmscon OpenRC service")
    openrc_init = STAGE / "sbin" / "openrc-init"
    if not openrc_init.is_file():
        die("the Alpine package set did not install openrc-init")
    if not (STAGE / "bin" / "bash").is_file():
        die("the Alpine package set did not install bash")

    # APK runs with --no-scripts, so busybox's post-install klogd account is ours
    ensure_system_user("klogd", gecos="klogd")

    # D-Bus refuses to start a bus without a machine id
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

    # openrc-init execs inittab commands directly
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

    # The live medium is a signpost, not a destination.
    live_marker = STAGE / "etc" / "samsara-live"
    if globals().get("INSTALLER_MEDIUM", True):
        live_marker.write_text(
            "This is the Samsara installer medium.\n", encoding="utf-8")
        live_marker.chmod(0o644)
    elif live_marker.exists():
        live_marker.unlink()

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
        "# kmscon does not export HOME; startx and xauth need it.\n"
        "if [ -z \"$HOME\" ]; then\n"
        "    HOME=\"$(awk -F: -v u=\"$(id -un)\" '$1 == u { print $6; exit }' /etc/passwd 2>/dev/null)\"\n"
        "    [ -n \"$HOME\" ] || HOME=/root\n"
        "    export HOME\n"
        "fi\n"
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
        # kmscon activates the VT so its DRM output is what the display shows
        "command_args=\"--vt=1 --no-hwaccel --no-libseat "
        "--term xterm-256color --login -- /usr/bin/samsara-session\"\n"
        "command_background=true\n"
        "output_log=/dev/console\n"
        "error_log=/dev/console\n"
        "pidfile=/run/samsara-console.pid\n"
        "\n"
        "start_pre() {\n"
        # Wait for the splash daemon to release the VT before kmscon takes it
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
        # No depend() here . The splash is a sysinit service and this console is a default service
        ,
        encoding="utf-8",
    )
    console_service.chmod(0o755)

    for stale in (initd / "drmtest", initd / "westontest",
                  initd / "samsara-weston", initd / "samsara-plymouth",
                  STAGE / "usr" / "bin" / "samsara-splash-start",
                  STAGE / "usr" / "bin" / "samsara-drm-test",
                  STAGE / "usr" / "bin" / "samsara-weston-test",
                  STAGE / "usr" / "bin" / "samsara-weston"):
        if stale.exists() or stale.is_symlink():
            stale.unlink()

    splash_service = initd / "samsara-plymouth"
    splash_service.write_text(
        "#!/sbin/openrc-run\n"
        "description=\"Samsara Plymouth boot splash\"\n"
        # Supervise plymouthd itself. The old one-shot wrapper backgrounded the daemon and exited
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
        "start_post() {\n"
        "    i=0\n"
        "    while ! /usr/bin/plymouth --ping 2>/dev/null && [ \"$i\" -lt 150 ]; do\n"
        "        i=$((i + 1))\n"
        "        sleep 0.1\n"
        "    done\n"
        "    if /usr/bin/plymouth --ping 2>/dev/null; then\n"
        "        /usr/bin/plymouth show-splash 2>/dev/null || true\n"
        "    else\n"
        "        echo \"samsara-plymouth: daemon socket did not become ready\" >/dev/console\n"
        "    fi\n"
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
    (STAGE / "etc" / "udev" / "rules.d").mkdir(parents=True, exist_ok=True)
    for name in ("udev", "udev-trigger", "udev-settle"):
        if (initd / name).is_file():
            link = sysinit / name
            if link.exists() or link.is_symlink():
                link.unlink()
            link.symlink_to(f"../../init.d/{name}")
    if (initd / "udev-postmount").is_file():
        link = default / "udev-postmount"
        if link.exists() or link.is_symlink():
            link.unlink()
        link.symlink_to("../../init.d/udev-postmount")


def configure_test_profile():
    """Configure the test image to boot through SDDM into Weston."""
    etc = STAGE / "etc"
    default = etc / "runlevels" / "default"
    initd = etc / "init.d"

    # APK's pre/post-install scripts create these accounts and groups. The
    # bootstrap disables scripts, so dbus/sddm/weston/pipewire would otherwise
    # fail on missing users (dbus: "checkpath: owner 'root:messagebus' not found").
    ensure_system_user("messagebus", gecos="messagebus")
    ensure_system_user("sddm", home="/var/lib/sddm", groups=("video",))
    ensure_system_group("weston-launch")
    ensure_system_group("pipewire")

    (STAGE / "etc" / "runlevels" / "default" / "samsara-console").unlink(missing_ok=True)
    (etc / "samsara-live").unlink(missing_ok=True)

    passwd = etc / "passwd"
    group = etc / "group"
    shadow = etc / "shadow"
    passwd_lines = passwd.read_text(encoding="utf-8").splitlines()
    group_lines = group.read_text(encoding="utf-8").splitlines()
    account = next((line.split(":") for line in passwd_lines
                    if line.split(":", 1)[0] == "samsara"), None)
    samsara_group = next((line.split(":") for line in group_lines
                          if line.split(":", 1)[0] == "samsara"), None)
    used_gids = {int(fields[2]) for fields in (line.split(":") for line in group_lines)
                 if len(fields) > 2 and fields[2].isdigit()}
    if samsara_group is None:
        test_gid = 1000
        while test_gid in used_gids:
            test_gid += 1
        samsara_group = ["samsara", "x", str(test_gid), ""]
        group_lines.append(":".join(samsara_group))
    test_gid = int(samsara_group[2])
    if account is None:
        used_uids = {int(fields[2]) for fields in (line.split(":") for line in passwd_lines)
                     if len(fields) > 2 and fields[2].isdigit()}
        test_uid = 1000
        while test_uid in used_uids:
            test_uid += 1
        account = ["samsara", "x", str(test_uid), str(test_gid),
                   "Samsara Test", "/home/samsara", "/bin/bash"]
        passwd_lines.append(":".join(account))
        passwd.write_text("\n".join(passwd_lines) + "\n", encoding="utf-8")
    test_uid = int(account[2])
    for group_name in ("audio", "video", "input", "wheel"):
        for index, line in enumerate(group_lines):
            fields = line.split(":")
            if fields[0] == group_name:
                members = fields[3].split(",") if fields[3] else []
                if "samsara" not in members:
                    members.append("samsara")
                    fields[3] = ",".join(members)
                    group_lines[index] = ":".join(fields)
                break
    group.write_text("\n".join(group_lines) + "\n", encoding="utf-8")
    shells = etc / "shells"
    shell_lines = shells.read_text(encoding="utf-8").splitlines() if shells.is_file() else []
    if "/bin/bash" not in shell_lines:
        shell_lines.append("/bin/bash")
        shells.write_text("\n".join(shell_lines) + "\n", encoding="utf-8")
    shadow_lines = shadow.read_text(encoding="utf-8").splitlines() if shadow.is_file() else []
    lastchg = str(int(time.time() // 86400))
    samsara_shadow = f"samsara::{lastchg}:0:99999:7:::"
    for index, line in enumerate(shadow_lines):
        if line.startswith("samsara:"):
            shadow_lines[index] = samsara_shadow
            break
    else:
        shadow_lines.append(samsara_shadow)
    shadow.write_text("\n".join(shadow_lines) + "\n", encoding="utf-8")
    home = STAGE / "home" / "samsara"
    home.mkdir(parents=True, exist_ok=True)
    home.chmod(0o755)

    sddm_config = etc / "sddm.conf.d" / "samsara-test.conf"
    sddm_config.parent.mkdir(parents=True, exist_ok=True)
    sddm_config.write_text(
        "[General]\n"
        "DisplayServer=wayland\n"
        "\n"
        "[Wayland]\n"
        "SessionDir=/usr/share/wayland-sessions\n"
        "CompositorCommand=/usr/bin/weston --backend=drm-backend.so --use-pixman --shell=kiosk --log=/dev/console\n"
        "\n"
        "[X11]\n"
        "SessionDir=/usr/share/xsessions\n"
        "\n"
        "[Users]\n"
        "MinimumUid=1000\n"
        "MaximumUid=60000\n",
        encoding="utf-8",
    )

    session_dir = STAGE / "usr" / "share" / "wayland-sessions"
    session_dir.mkdir(parents=True, exist_ok=True)
    (session_dir / "samsara-weston.desktop").write_text(
        "[Desktop Entry]\n"
        "Name=Samsara Weston Test\n"
        "Comment=Weston with PipeWire audio and Firefox test settings\n"
        "Exec=/usr/bin/samsara-test-session\n"
        "Type=Application\n",
        encoding="utf-8",
    )

    test_session = STAGE / "usr" / "bin" / "samsara-test-session"
    test_session.write_text(
        "#!/bin/sh\n"
        "exec >/dev/console 2>&1\n"
        "session_uid=$(id -u)\n"
        "export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$session_uid}\n"
        "mkdir -p \"$XDG_RUNTIME_DIR\"\n"
        "chmod 700 \"$XDG_RUNTIME_DIR\"\n"
        "export MOZ_DISABLE_CONTENT_SANDBOX=1\n"
        "export MOZ_DISABLE_GMP_SANDBOX=1\n"
        "export MOZ_DISABLE_SOCKET_PROCESS_SANDBOX=1\n"
        "export MOZ_WEBRENDER=1\n"
        "exec dbus-run-session -- /usr/bin/samsara-test-weston\n",
        encoding="utf-8",
    )
    test_session.chmod(0o755)

    weston_session = STAGE / "usr" / "bin" / "samsara-test-weston"
    weston_session.write_text(
        "#!/bin/sh\n"
        # image decoders otherwise run under bubblewrap, which needs namespaces
        "export GLYCIN_DISABLE_SANDBOX=i-know-the-risks\n"
        "pipewire >/dev/console 2>&1 &\n"
        "i=0\n"
        "while [ ! -S \"$XDG_RUNTIME_DIR/pipewire-0\" ] && [ \"$i\" -lt 50 ]; do\n"
        "    i=$((i + 1)); sleep 0.1\n"
        "done\n"
        "wireplumber >/dev/console 2>&1 &\n"
        "pipewire-pulse >/dev/console 2>&1 &\n"
        "exec /usr/bin/weston --backend=drm-backend.so --use-pixman --idle-time=0 --log=/dev/console \"$@\" >/dev/console 2>&1\n",
        encoding="utf-8",
    )
    weston_session.chmod(0o755)

    firefox_policy = STAGE / "usr" / "lib" / "firefox" / "distribution" / "policies.json"
    firefox_policy.parent.mkdir(parents=True, exist_ok=True)
    firefox_policy.write_text(
        '{"policies":{"Preferences":{'
        '"security.sandbox.content.level":{"Value":0,"Status":"locked"},'
        '"security.sandbox.gpu.level":{"Value":0,"Status":"locked"},'
        '"security.sandbox.rdd.level":{"Value":0,"Status":"locked"},'
        '"security.sandbox.socket.process.level":{"Value":0,"Status":"locked"},'
        '"security.sandbox.utility.level":{"Value":0,"Status":"locked"},'
        '"gfx.webrender.all":{"Value":true,"Status":"locked"},'
        '"gfx.webrender.software":{"Value":true,"Status":"locked"},'
        '"layers.acceleration.disabled":{"Value":true,"Status":"locked"}'
        '}}}\n',
        encoding="utf-8",
    )

    handoff = initd / "samsara-test-display"
    handoff.write_text(
        "#!/sbin/openrc-run\n"
        "description=\"Release Plymouth display for SDDM test session\"\n"
        "depend() { need localmount; before sddm; }\n"
        "start() {\n"
        # apk ran with --no-scripts, so GTK has no file type database and
        # cannot tell that its icons are PNGs.
        "    [ -f /usr/share/mime/mime.cache ] || update-mime-database /usr/share/mime\n"
        # the boot unpacker makes every file root-owned
        "    chown -R samsara:samsara /home/samsara\n"
        "    /usr/bin/plymouth quit 2>/dev/null || true\n"
        "    i=0\n"
        "    while /usr/bin/plymouth --ping 2>/dev/null && [ \"$i\" -lt 20 ]; do\n"
        "        i=$((i + 1)); sleep 0.1\n"
        "    done\n"
        "    if /usr/bin/plymouth --ping 2>/dev/null; then\n"
        "        pid=$(cat /run/plymouth/pid 2>/dev/null || true)\n"
        "        [ -n \"$pid\" ] && kill \"$pid\" 2>/dev/null || true\n"
        "    fi\n"
        "}\n",
        encoding="utf-8",
    )
    handoff.chmod(0o755)

    sddm_service = initd / "sddm"
    sddm_service.write_text(
        "#!/sbin/openrc-run\n"
        "description=\"SDDM desktop-test display manager\"\n"
        "command=/usr/bin/sddm\n"
        "command_background=true\n"
        "pidfile=/run/sddm.pid\n"
        "output_log=/var/log/sddm.log\n"
        "error_log=/var/log/sddm.log\n"
        "start_pre() { mkdir -p /run/sddm; chmod 755 /run/sddm; }\n"
        "depend() { need localmount dbus elogind; after samsara-test-display; }\n",
        encoding="utf-8",
    )
    sddm_service.chmod(0o755)

    for name in ("samsara-test-display", "elogind", "dbus", "sddm", "alsasound"):
        service = initd / name
        if service.is_file():
            link = default / name
            link.unlink(missing_ok=True)
            link.symlink_to(f"../../init.d/{name}")

    # --- Xfce X11 session (only meaningful if xfce4 is in the package set) ---
    xfce_session = STAGE / "usr" / "share" / "xsessions"
    xfce_session.mkdir(parents=True, exist_ok=True)
    if (STAGE / "usr" / "bin" / "startxfce4").is_file():
        (xfce_session / "xfce.desktop").write_text(
            "[Desktop Entry]\n"
            "Name=Xfce Session\n"
            "Comment=Samsara Xfce desktop\n"
            "Exec=/usr/bin/dbus-run-session -- /usr/bin/startxfce4\n"
            "Type=Application\n"
            "DesktopNames=XFCE\n",
            encoding="utf-8",
        )
        # SDDM on X11 needs an explicit Xorg command with modesetting.
        xorg_conf = etc / "X11" / "xorg.conf.d"
        xorg_conf.mkdir(parents=True, exist_ok=True)
        (xorg_conf / "10-samsara-modesetting.conf").write_text(
            'Section "Device"\n'
            '    Identifier "Samsara modesetting"\n'
            '    Driver "modesetting"\n'
            'EndSection\n',
            encoding="utf-8",
        )

    # --- WebKitGTK 4.1 runtime hints (only if webkit2gtk-4.1 is installed) ---
    if (STAGE / "usr" / "lib" / "libwebkit2gtk-4.1.so").exists() or \
       any((STAGE / "usr" / "lib").glob("libwebkit2gtk-4.1.so*")):
        webkit_env = etc / "profile.d" / "samsara-webkit.sh"
        webkit_env.write_text(
            "export WEBKIT_DISABLE_COMPOSITING_MODE=1\n"
            "export WEBKIT_DISABLE_DMABUF_RENDERER=1\n",
            encoding="utf-8",
        )
        webkit_env.chmod(0o644)

    firefox_env = etc / "profile.d" / "samsara-test-firefox.sh"
    firefox_env.parent.mkdir(parents=True, exist_ok=True)
    firefox_env.write_text(
        "export MOZ_DISABLE_CONTENT_SANDBOX=1 MOZ_DISABLE_GMP_SANDBOX=1 MOZ_WEBRENDER=1\n"
        "export GLYCIN_DISABLE_SANDBOX=i-know-the-risks\n",
        encoding="utf-8",
    )
    firefox_env.chmod(0o644)



def refresh_caches():
    """Re-run package triggers skipped because APK ran with --no-scripts."""
    schemas = STAGE / "usr" / "share" / "glib-2.0" / "schemas"
    compiler = shutil.which("glib-compile-schemas")
    if compiler and schemas.is_dir():
        subprocess.run([compiler, str(schemas)], check=False)
    mime = STAGE / "usr" / "share" / "mime"
    updater = shutil.which("update-mime-database")
    if updater and mime.is_dir():
        subprocess.run([updater, str(mime)], check=False)


def configure_xfce():
    """Register Xfce as an X11 session when the desktop stack is installed."""
    if not (STAGE / "usr" / "bin" / "startxfce4").exists() and not (STAGE / "usr" / "bin" / "xfce4-session").exists():
        return
    xsessions = STAGE / "usr" / "share" / "xsessions"
    xsessions.mkdir(parents=True, exist_ok=True)
    (xsessions / "xfce.desktop").write_text(
        "[Desktop Entry]\n"
        "Name=Xfce Session\n"
        "Comment=Use this session to run Xfce as your desktop environment\n"
        "Exec=/usr/bin/dbus-run-session -- /usr/bin/startxfce4\n"
        "TryExec=/usr/bin/startxfce4\n"
        "Icon=org.xfce.session\n"
        "Type=Application\n"
        "DesktopNames=XFCE\n",
        encoding="utf-8",
    )
    sddm_dir = STAGE / "etc" / "sddm.conf.d"
    sddm_dir.mkdir(parents=True, exist_ok=True)
    path = sddm_dir / "10-samsara-x11.conf"
    path.write_text(
        "[X11]\n"
        "SessionDir=/usr/share/xsessions\n",
        encoding="utf-8",
    )
    path.chmod(0o644)
    # Xfce's default session helpers expect a writable HOME and X11 bits.
    xinitrc = STAGE / "etc" / "X11" / "xinit" / "xinitrc"
    if xinitrc.parent.is_dir() and not xinitrc.exists():
        xinitrc.write_text("#!/bin/sh\nexec /usr/bin/startxfce4\n", encoding="utf-8")
        xinitrc.chmod(0o755)


def configure_sudo():
    """Give wheel passwordless administrative access in every image."""
    etc = STAGE / "etc"
    sudoers = etc / "sudoers"
    # The package may ship a read-only default sudoers file.
    sudoers.unlink(missing_ok=True)
    sudoers.write_text(
        "root ALL=(ALL:ALL) ALL\n"
        "%wheel ALL=(ALL:ALL) NOPASSWD: ALL\n",
        encoding="utf-8",
    )
    sudoers.chmod(0o440)
    sudoers_dir = etc / "sudoers.d"
    sudoers_dir.mkdir(parents=True, exist_ok=True)
    sudoers_dir.chmod(0o750)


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


def install_version(version):
    version_file = STAGE / "etc" / "samsara-version"
    version_file.write_text(version + "\n", encoding="utf-8")
    version_file.chmod(0o644)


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

    install_version(version)


def configure_network(include_legacy_repository=True, include_testing_repository=True):
    """Make `apk add` usable from inside Samsara.

    The kernel has no TLS stack, so the image's repositories are rewritten to
    plain HTTP (the same mirrors serve both), and a resolver is seeded with
    QEMU's slirp address. DHCP overwrites /etc/resolv.conf with the server's
    own DNS once the stack binds a lease, so this only covers the boot before
    that happens.
    """
    repositories = STAGE / "etc" / "apk" / "repositories"
    if repositories.is_file():
        lines = repositories.read_text(encoding="utf-8").splitlines()
        legacy_http = LEGACY_REPOSITORY.replace("https://", "http://")
        testing_http = TESTING_REPOSITORY.replace("https://", "http://")
        rewritten = [line.replace("https://", "http://") for line in lines]
        if not include_legacy_repository:
            rewritten = [line for line in rewritten if line.strip() != legacy_http]
        if not include_testing_repository:
            rewritten = [line for line in rewritten if line.strip() != testing_http]
        text = "\n".join(rewritten) + "\n"
        repositories.write_text(text, encoding="utf-8")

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


def configure_motd(version, installer_medium=True):
    """Write the live medium's welcome message.

    The first screen after the splash is a shell, so this text has to do the
    job the old auto-started installer did: say what the image is, warn that
    packages live in RAM until Samsara is installed, and name the command
    that starts the install.  The colour plates at the end are the terminal's
    standard 16-color palette, in the two-row layout used by fastfetch.
    """
    reset = "\x1b[0m"
    title = f"\x1b[1;31mNBD/Samsara {version}" + reset
    if installer_medium:
        body = (
            "Welcome to the Samsara x84_64 installation medium. You can explore "
            "the operating system and initially install stuff with APK. Note that "
            "everything you install takes space of the flash drive the medium is "
            "installed on until you install Samsara on the hard disk. To do that "
            "simply run the installer script via \"samsara-installer\" and the "
            "installation script should guide you through everything"
        )
    else:
        body = (
            "Welcome to Samsara. This is a preconfigured Samsara OS image with "
            "the components and packages selected in ENKI. Use APK to install "
            "additional software from Alpine repositories."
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
    parser.add_argument("--extra-packages", action="append", default=[],
                        help="additional package list; may be supplied more than once")
    parser.add_argument("--stage", default=str(STAGE),
                        help="rootfs staging directory (default: target/alpine-rootfs)")
    parser.add_argument("--reinstall", action="store_true",
                        help="delete the staged rootfs and install every package again")
    parser.add_argument("--version", default="0.1.0",
                        help="Samsara version written into /etc/samsara-version")
    parser.add_argument("--refresh", action="store_true",
                        help="refresh Samsara configuration in an existing staged rootfs without installing packages")
    parser.add_argument("--no-legacy-repository", action="store_true",
                        help="use only the image's release repositories and edge testing")
    parser.add_argument("--no-testing-repository", action="store_true",
                        help="do not add Alpine edge/testing to the package resolver or staged repositories")
    parser.add_argument("--test-profile", action="store_true",
                        help="configure this rootfs for the SDDM/Weston/audio/Firefox test image")
    parser.add_argument("--image-type", choices=("os", "installer"), default="installer",
                        help="os: standalone OS image with no installer; installer: installation medium")
    args = parser.parse_args()

    # ENKI config overrides the CLI defaults unless the user was explicit.
    enki = read_enki_config()
    if enki:
        if args.image_type == "installer" and enki.get("ENKI_IMAGE_TYPE") == "os":
            args.image_type = "os"
        if not args.test_profile and enki.get("ENKI_PROFILE") == "test":
            args.test_profile = True
        if not args.refresh and not args.extra_packages and enki.get("ENKI_EXTRA_PACKAGES_FILE"):
            extra = ROOT / enki["ENKI_EXTRA_PACKAGES_FILE"]
            if extra.is_file():
                args.extra_packages = [str(extra)]

    global INSTALLER_MEDIUM
    INSTALLER_MEDIUM = args.image_type == "installer"

    STAGE = Path(args.stage).resolve()

    if args.refresh:
        if not (STAGE / ".installed").is_file():
            die(f"{STAGE} has no .installed marker; run the package bootstrap first")
        refresh_caches()
        configure_openrc()
        configure_xfce()
        configure_sudo()
        install_plymouth()
        install_version(args.version)
        if INSTALLER_MEDIUM:
            install_installer(args.version)
        configure_network(
            not args.no_legacy_repository,
            not args.no_testing_repository,
        )
        configure_shell()
        configure_motd(args.version, INSTALLER_MEDIUM)
        if args.test_profile:
            configure_test_profile()
        print(f"bootstrap-alpine: refreshed configuration in {STAGE} (no APK install)")
        return

    podman = shutil.which("podman")
    if podman is None:
        die("podman is required to run Alpine APK in a clean Alpine userspace")

    packages = read_packages(Path(args.packages))
    for package_file in args.extra_packages:
        packages.extend(read_packages(Path(package_file), allow_empty=True))
    for package in REQUIRED_PACKAGES:
        if package not in packages:
            packages.append(package)
    extra_repositories = []
    if not args.no_testing_repository:
        extra_repositories.append(TESTING_REPOSITORY)
    if not args.no_legacy_repository:
        extra_repositories.insert(0, LEGACY_REPOSITORY)
    repository_options = " ".join(
        f"--repository {repository}" for repository in extra_repositories
    )
    repository_lines = " ".join(extra_repositories)
    have = installed_packages()
    if have is not None and not args.reinstall:
        missing = [p for p in packages if p.split("=")[0] not in have]
        if missing:
            print(f"bootstrap-alpine: adding {' '.join(missing)}")
            add_missing(podman, args.image, missing, extra_repositories)
        else:
            print("bootstrap-alpine: every package is already installed")
        # newer than the package lists, so make does not come back here
        (STAGE / ".installed").touch()
        return

    STAGE.parent.mkdir(parents=True, exist_ok=True)
    if STAGE.exists():
        shutil.rmtree(STAGE)
    STAGE.mkdir()

    command = [
        podman, "run", "--rm", "--pull=missing",
        # The build tree is bind-mounted read-only.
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
            f"{repository_options} -- "
            + " ".join(packages)
            + " >/dev/stderr; "
            # apk was told --no-scripts so a package trigger could not run
            "chroot /tmp/rootfs /bin/busybox --install -s; "
            "chroot /tmp/rootfs /usr/bin/gdk-pixbuf-query-loaders --update-cache || true; "
            "chroot /tmp/rootfs /usr/bin/update-mime-database /usr/share/mime || true; "
            "chroot /tmp/rootfs /usr/bin/glib-compile-schemas /usr/share/glib-2.0/schemas || true; "
            "cp /etc/apk/repositories /tmp/rootfs/etc/apk/repositories; "
            "printf '%s\\n' " + repository_lines
            + " >> /tmp/rootfs/etc/apk/repositories; "
            "mkdir -p /tmp/rootfs/etc/apk/keys; "
            "cp -a /etc/apk/keys/. /tmp/rootfs/etc/apk/keys/; "
            "tar -C /tmp/rootfs -cf - ."
        ),
    ]
    try:
        # Keep the container's tar stream on disk so a failure while
        # extracting or configuring does not force another full APK download.
        archive_path = STAGE.parent / f"{STAGE.name}.tar"
        if archive_path.is_file():
            print(f"bootstrap-alpine: reusing rootfs archive {archive_path}")
        else:
            partial = archive_path.with_name(archive_path.name + ".partial")
            with partial.open("wb") as archive:
                subprocess.run(command, cwd=ROOT, stdout=archive, check=True)
            partial.replace(archive_path)
        with archive_path.open("rb") as archive:
            extract_rootfs(archive)
        configure_openrc()
        configure_xfce()
        configure_sudo()
        install_plymouth()
        install_version(args.version)
        if INSTALLER_MEDIUM:
            install_installer(args.version)
        configure_network(
            not args.no_legacy_repository,
            not args.no_testing_repository,
        )
        configure_shell()
        configure_motd(args.version, INSTALLER_MEDIUM)
        if args.test_profile:
            configure_test_profile()
        archive_path.unlink(missing_ok=True)
    except FileNotFoundError:
        die(f"could not start {podman}")
    except subprocess.CalledProcessError as error:
        die(f"APK bootstrap failed (podman exited {error.returncode})")

    (STAGE / ".installed").touch()
    print(f"bootstrap-alpine: installed {', '.join(packages)} into {STAGE}")


if __name__ == "__main__":
    main()
