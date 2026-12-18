#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
"""ENKI 1.1 - Samsara's build configuration system.

ENKI chooses what gets baked into a Samsara image, saves the selection to
enki.config, regenerates target/enki-config.mk, and checks the host for the
toolchains needed by the selected build.

    tools/enki.py                 interactive TUI (dialog or curses)
    tools/enki.py --ui curses     force the ncurses interface
    tools/enki.py --ui dialog     force the dialog(1) interface
    tools/enki.py --check         check required host tools and exit
    tools/enki.py --generate      write target/enki-config.mk from enki.config
    tools/enki.py --config FILE   use an alternate config file
    tools/enki.py --version       print the ENKI version
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass, field
from pathlib import Path

ENKI_VERSION = "1.1"
ENKI_LABEL = f"ENKI {ENKI_VERSION}"

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_CONFIG = ROOT / "enki.config"
GENERATED_MK = ROOT / "target" / "enki-config.mk"
GENERATED_PACKAGES = ROOT / "target" / "enki-extra-packages.txt"

PACKAGE_RE = re.compile(r"^[A-Za-z0-9+_.~-]+$")

# ---------------------------------------------------------------------------
# Build schema
# ---------------------------------------------------------------------------


@dataclass
class Option:
    key: str
    title: str
    help: str
    kind: str = "bool"  # bool | choice | packages
    default: object = False
    choices: list[str] = field(default_factory=list)
    packages: list[str] = field(default_factory=list)
    section: str = ""


@dataclass
class ToolReq:
    name: str
    label: str
    hint: str
    check: str = "command"  # command | rust_toolchain | rust_target
    arg: str = ""
    optional: bool = False


OPTIONS: list[Option] = [
    Option(
        key="ENKI_IMAGE_TYPE",
        title="Image type",
        help=(
            "os builds a standalone Samsara OS image with selected apps baked "
            "in and no installer. installer builds the minimal installation "
            "medium; app choices are locked because software is selected "
            "inside the installer at install time."
        ),
        kind="choice",
        default="os",
        choices=["os", "installer"],
        section="Target",
    ),
    Option(
        key="ENKI_PROFILE",
        title="Build target profile",
        help=(
            "minimal builds the small installer/base ISO (make iso). test builds "
            "the desktop/audio/browser test ISO (make test). custom builds the "
            "installer ISO plus only the optional components selected below."
        ),
        kind="choice",
        default="minimal",
        choices=["minimal", "test", "custom"],
        section="Target",
    ),
    Option(
        key="ENKI_COMP_WESTON",
        title="Weston / Wayland desktop",
        help=(
            "Include Weston, Xorg modesetting and the Wayland desktop stack. "
            "This is the Wayland session used by the graphical image."
        ),
        packages=[
            "weston",
            "xorg-server",
            "xf86-video-modesetting",
            "xf86-input-libinput",
            "dbus",
            "dbus-x11",
            "elogind",
        ],
        section="Userspace components",
    ),
    Option(
        key="ENKI_COMP_SDDM",
        title="SDDM display manager",
        help="Include the SDDM graphical login manager.",
        packages=["sddm"],
        section="Userspace components",
    ),
    Option(
        key="ENKI_COMP_AUDIO",
        title="PipeWire audio stack",
        help="Include PipeWire, WirePlumber, ALSA tools and PulseAudio compatibility.",
        packages=["pipewire", "pipewire-pulse", "pipewire-alsa", "wireplumber", "alsa-utils"],
        section="Userspace components",
    ),
    Option(
        key="ENKI_COMP_BROWSER",
        title="Firefox browser",
        help="Include Firefox in the live/test image (large download).",
        packages=["firefox"],
        section="Userspace components",
    ),
    Option(
        key="ENKI_COMP_SHELL_TOOLS",
        title="Extra console tools",
        help="Include tmux, nano and less for debugging from the Samsara console.",
        packages=["tmux", "nano", "less"],
        section="Userspace components",
    ),
    Option(
        key="ENKI_PACKAGES",
        title="Search/additional Alpine packages",
        help=(
            "Search Alpine repositories and pick extra packages to bake into "
            "an OS image. Press / or p to search and toggle packages."
        ),
        kind="packages",
        default="",
        section="Userspace components",
    ),
    Option(
        key="ENKI_STRICT",
        title="Strict toolchain check before build",
        help="Make refuses to start when ENKI reports missing required host tools.",
        section="Build behaviour",
    ),
]

TOOLS: list[ToolReq] = [
    ToolReq("python3", "Python 3", "Install python3 (used by the rootfs generators)."),
    ToolReq("make", "GNU Make", "Install make."),
    ToolReq("cargo", "Cargo", "Install rustup: https://rustup.rs"),
    ToolReq("rustup", "rustup", "Install rustup: https://rustup.rs"),
    ToolReq("nasm", "NASM assembler", "Install nasm (e.g. apt/dnf/pacman install nasm)."),
    ToolReq("ld.lld", "LLD linker", "Install LLVM/LLD so ld.lld is on PATH (e.g. lld / llvm packages)."),
    ToolReq(
        "rust-nightly",
        "Rust nightly toolchain",
        "Install it with: rustup toolchain install nightly --profile minimal",
        check="rust_toolchain",
        arg="nightly",
    ),
    ToolReq(
        "rust-target-none",
        "Rust x86_64-unknown-none target",
        "Install it with: rustup target add x86_64-unknown-none --toolchain nightly",
        check="rust_target",
        arg="x86_64-unknown-none",
    ),
    ToolReq("podman", "Podman container runtime", "Install podman to stage the Alpine rootfs."),
    ToolReq("grub-mkrescue", "GRUB mkrescue", "Install GRUB tools (grub2-tools / grub-common / grub)."),
    ToolReq(
        "qemu-system-x86_64",
        "QEMU x86_64",
        "Install QEMU for make run/debug.",
        optional=True,
    ),
]


def option_map() -> dict[str, Option]:
    return {o.key: o for o in OPTIONS}


# ---------------------------------------------------------------------------
# Configuration
# ---------------------------------------------------------------------------


def normalize_value(opt: Option, raw: object) -> object:
    if opt.kind == "bool":
        if isinstance(raw, bool):
            return raw
        return str(raw).strip().lower() in ("y", "yes", "true", "1", "on")
    if opt.kind == "choice":
        val = str(raw).strip().strip("\"'")
        if val in opt.choices:
            return val
        return opt.default
    if opt.kind == "packages":
        if isinstance(raw, (list, tuple, set)):
            words = [str(x) for x in raw]
        else:
            words = str(raw).strip().strip("\"'").split()
        seen: set[str] = set()
        out: list[str] = []
        for word in words:
            if PACKAGE_RE.match(word) and word not in seen:
                seen.add(word)
                out.append(word)
        return " ".join(out)
    return raw


def load_config(path: Path) -> dict[str, object]:
    """Load enki.config, tolerating hand edits and missing/unknown keys."""
    values = {o.key: o.default for o in OPTIONS}
    if not path.exists():
        return values
    opts = option_map()
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, val = line.split("=", 1)
        key = key.strip()
        if key not in opts:
            continue
        values[key] = normalize_value(opts[key], val.strip().strip('"').strip("'"))
    return values


def _atomic_write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=f".{path.name}.", dir=str(path.parent))
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(text)
        os.replace(tmp_name, path)
    except BaseException:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise


def save_config(path: Path, values: dict[str, object]) -> None:
    lines = [
        f"# {ENKI_LABEL} - Samsara build configuration",
        "# Generated by tools/enki.py; edit with ENKI or by hand.",
        "",
    ]
    current: str | None = None
    for opt in OPTIONS:
        if opt.section != current:
            current = opt.section
            lines.append(f"# {current}")
        val = normalize_value(opt, values.get(opt.key, opt.default))
        if opt.kind == "bool":
            lines.append(f"{opt.key}={'y' if val else 'n'}")
        else:
            lines.append(f'{opt.key}="{val}"')
        lines.append("")
    _atomic_write(path, "\n".join(lines))


def is_installer(values: dict[str, object]) -> bool:
    return values.get("ENKI_IMAGE_TYPE", "os") == "installer"


def selected_packages(values: dict[str, object]) -> list[str]:
    packages: list[str] = []
    seen: set[str] = set()
    if is_installer(values):
        return packages
    for opt in OPTIONS:
        if opt.kind == "bool" and values.get(opt.key):
            for pkg in opt.packages:
                if pkg not in seen:
                    seen.add(pkg)
                    packages.append(pkg)
    for pkg in str(values.get("ENKI_PACKAGES", "")).split():
        if pkg not in seen and PACKAGE_RE.match(pkg):
            seen.add(pkg)
            packages.append(pkg)
    return packages


def lock_reason(opt: Option, values: dict[str, object]) -> str | None:
    """Why an option cannot be changed in the current configuration."""
    if is_installer(values):
        if opt.kind == "packages" or opt.packages:
            return "Installer medium installs apps at install time; switch image type to 'os'."
        if opt.key == "ENKI_PROFILE":
            return "Installer medium uses the minimal ISO profile."
    return None


def opt_value_text(opt: Option, values: dict[str, object]) -> str:
    if opt.kind == "bool":
        return "enabled" if values.get(opt.key) else "disabled"
    if opt.kind == "packages":
        extra = str(values.get(opt.key, "")).strip()
        count = len(extra.split()) if extra else 0
        return f"{count} extra package(s)" if count else "none"
    return str(values.get(opt.key, opt.default))


# ---------------------------------------------------------------------------
# Host toolchain checks
# ---------------------------------------------------------------------------


def lookup_ok(tool: ToolReq) -> bool:
    if tool.check == "command":
        return shutil.which(tool.name) is not None
    if tool.check == "rust_toolchain":
        if shutil.which("rustup") is None:
            return False
        try:
            out = subprocess.run(
                ["rustup", "toolchain", "list"], capture_output=True, text=True, timeout=8
            )
            return out.returncode == 0 and any(
                line.split()[0].startswith(tool.arg)
                for line in out.stdout.splitlines()
                if line.strip()
            )
        except Exception:
            return False
    if tool.check == "rust_target":
        if shutil.which("rustc") is None:
            return False
        try:
            sysroot = subprocess.run(
                ["rustc", "--print", "sysroot"], capture_output=True, text=True, timeout=8
            ).stdout.strip()
            if sysroot and (Path(sysroot) / "lib" / "rustlib" / tool.arg).is_dir():
                return True
            out = subprocess.run(
                ["rustup", "target", "list", "--installed", "--toolchain", "nightly"],
                capture_output=True,
                text=True,
                timeout=8,
            )
            return tool.arg in out.stdout.split()
        except Exception:
            return False
    return False


def required_tools(values: dict[str, object]) -> list[ToolReq]:
    del values  # the base host toolchain is needed for every image/profile
    return [tool for tool in TOOLS if not tool.optional]


def check_tools(values: dict[str, object]) -> list[tuple[ToolReq, bool, bool]]:
    """Return [(tool, ok, required)]."""
    required = {t.name for t in required_tools(values)}
    return [(tool, lookup_ok(tool), tool.name in required) for tool in TOOLS]


def profile_target(values: dict[str, object]) -> str:
    if is_installer(values):
        return "iso"
    return "test" if values.get("ENKI_PROFILE") == "test" else "iso"


def generate(values: dict[str, object], quiet: bool = False) -> None:
    packages = selected_packages(values)
    GENERATED_PACKAGES.parent.mkdir(parents=True, exist_ok=True)
    _atomic_write(
        GENERATED_PACKAGES,
        f"# Generated by tools/enki.py ({ENKI_LABEL}) - extra Alpine packages selected in ENKI\n"
        + "".join(pkg + "\n" for pkg in packages),
    )
    profile = str(normalize_value(option_map()["ENKI_PROFILE"], values.get("ENKI_PROFILE", "minimal")))
    strict = "1" if values.get("ENKI_STRICT") else "0"
    mk = f"""# Generated by tools/enki.py - do not edit by hand.
ENKI_VERSION := {ENKI_VERSION}
ENKI_PROFILE := {profile}
ENKI_IMAGE_TYPE := {"installer" if is_installer(values) else "os"}
ENKI_ALL_TARGET := {profile_target(values)}
ENKI_EXTRA_PACKAGES_FILE := target/enki-extra-packages.txt
ENKI_STRICT := {strict}
"""
    _atomic_write(GENERATED_MK, mk)
    if not quiet:
        print(
            f"{ENKI_LABEL}: wrote {GENERATED_MK.relative_to(ROOT)} "
            f"(image={values.get('ENKI_IMAGE_TYPE', 'os')}, profile={profile}, "
            f"{len(packages)} package(s))"
        )


# ---------------------------------------------------------------------------
# Alpine package search
# ---------------------------------------------------------------------------

APK_REPOS = ("main", "community", "testing")
APK_INDEX_CACHE = ROOT / "target" / "enki-apkindex.json"


def fetch_package_index(force: bool = False) -> dict[str, dict[str, str]]:
    import io
    import tarfile
    import urllib.request

    if APK_INDEX_CACHE.exists() and not force:
        try:
            data = json.loads(APK_INDEX_CACHE.read_text(encoding="utf-8"))
            if isinstance(data, dict) and data:
                return data
        except Exception:
            pass
    packages: dict[str, dict[str, str]] = {}
    for repo in APK_REPOS:
        url = f"https://dl-cdn.alpinelinux.org/alpine/edge/{repo}/x86_64/APKINDEX.tar.gz"
        try:
            with urllib.request.urlopen(url, timeout=15) as response:
                data = response.read()
            with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
                for member in archive.getmembers():
                    if member.name != "APKINDEX":
                        continue
                    extracted = archive.extractfile(member)
                    if extracted is None:
                        continue
                    text = extracted.read().decode("utf-8", "replace")
                    for stanza in text.split("\n\n"):
                        fields: dict[str, str] = {}
                        for line in stanza.splitlines():
                            if len(line) > 2 and line[1] == ":":
                                fields[line[0]] = line[2:]
                        if fields.get("P"):
                            packages.setdefault(
                                fields["P"],
                                {
                                    "description": fields.get("T", ""),
                                    "repo": repo,
                                },
                            )
        except Exception as exc:
            print(f"{ENKI_LABEL}: warning: could not fetch {repo} index: {exc}", file=sys.stderr)
    if packages:
        APK_INDEX_CACHE.parent.mkdir(parents=True, exist_ok=True)
        _atomic_write(APK_INDEX_CACHE, json.dumps(packages, sort_keys=True))
    return packages


def search_packages(query: str) -> list[tuple[str, str, str]]:
    index = fetch_package_index()
    q = query.strip().lower()
    return sorted(
        (name, info.get("description", ""), info.get("repo", ""))
        for name, info in index.items()
        if q in name.lower() or q in info.get("description", "").lower()
    )


# ---------------------------------------------------------------------------
# Reports
# ---------------------------------------------------------------------------


def print_report(values: dict[str, object], verbose: bool = True) -> int:
    results = check_tools(values)
    missing_required = [(t, ok) for t, ok, req in results if req and not ok]
    if not verbose:
        return 1 if missing_required else 0

    pkgs = selected_packages(values)
    print(f"{ENKI_LABEL} - Samsara build configuration")
    print(f"  config : {DEFAULT_CONFIG.name}  (ENKI config format {ENKI_VERSION})")
    print(f"  image  : {values.get('ENKI_IMAGE_TYPE', 'os')}  profile: {values.get('ENKI_PROFILE', 'minimal')}")
    print(f"  target : make {profile_target(values)}")
    if is_installer(values):
        print("  note   : installer medium - userspace choices happen at install time")
    print(f"  extra packages ({len(pkgs)}): {', '.join(pkgs) if pkgs else 'none'}")
    print()
    print("Host toolchain:")
    for tool, ok, req in results:
        status = "ok" if ok else ("MISSING" if req else "not found")
        scope = "required" if req else "optional"
        print(f"  [{status:<8}] {tool.label:<34} {scope}")
        if not ok and verbose:
            print(f"               fix: {tool.hint}")
    print()
    if missing_required:
        print(f"{ENKI_LABEL}: {len(missing_required)} required host tool(s) missing:")
        for tool, _ in missing_required:
            print(f"  - {tool.label}: {tool.hint}")
    else:
        print(f"{ENKI_LABEL}: all required host tools are available.")
        optional_missing = [t for t, ok, req in results if not req and not ok]
        if optional_missing:
            print("Optional tools not found: " + ", ".join(t.label for t in optional_missing))
    return 1 if missing_required else 0


# ---------------------------------------------------------------------------
# Menu model shared by both UIs
# ---------------------------------------------------------------------------


@dataclass
class Row:
    kind: str  # "header" | "option"
    section: str = ""
    option_index: int = -1


def build_rows() -> list[Row]:
    """Build explicit header and option rows.

    Section headers used to be inferred from an option's ``section`` field,
    which accidentally also matched the *first option* of every section and
    excluded it from keyboard navigation (Weston lives there).  Keeping
    headers as their own row type makes every option selectable.
    """
    rows: list[Row] = []
    current: str | None = None
    for idx, opt in enumerate(OPTIONS):
        if opt.section != current:
            current = opt.section
            rows.append(Row(kind="header", section=opt.section))
        rows.append(Row(kind="option", section=opt.section, option_index=idx))
    return rows


def selectable_positions(rows: list[Row]) -> list[int]:
    return [i for i, row in enumerate(rows) if row.kind == "option"]


def build_tool_status(values: dict[str, object]) -> list[tuple[ToolReq, bool, bool]]:
    return check_tools(values)


# ---------------------------------------------------------------------------
# Interactive TUI: ncurses backend
# ---------------------------------------------------------------------------


def _wrap_text(text: str, width: int) -> list[str]:
    lines: list[str] = []
    width = max(8, width)
    for paragraph in text.split("\n"):
        line = ""
        for word in paragraph.split():
            if line and len(line) + 1 + len(word) > width:
                lines.append(line)
                line = word
            else:
                line = f"{line} {word}".strip()
        if line:
            lines.append(line)
    return lines


def curses_main(config_path: Path, values: dict[str, object], saved_values: dict[str, object]) -> int:
    try:
        import curses
    except ImportError:
        print(f"{ENKI_LABEL}: curses is unavailable; use --ui dialog or --check.", file=sys.stderr)
        return 1

    state = dict(values)
    saved = dict(saved_values)
    rows = build_rows()
    selectable = selectable_positions(rows)
    tool_cache: list[tuple[ToolReq, bool, bool]] = []

    def refresh_tools() -> None:
        nonlocal tool_cache
        tool_cache = build_tool_status(state)

    def run(stdscr) -> int:
        nonlocal state, saved
        curses.curs_set(0)
        curses.use_default_colors()
        has_color = curses.has_colors()
        if has_color:
            try:
                curses.start_color()
                curses.init_pair(1, curses.COLOR_CYAN, -1)
                curses.init_pair(2, curses.COLOR_GREEN, -1)
                curses.init_pair(3, curses.COLOR_RED, -1)
                curses.init_pair(4, curses.COLOR_YELLOW, -1)
                curses.init_pair(5, curses.COLOR_BLACK, curses.COLOR_CYAN)
                curses.init_pair(6, curses.COLOR_BLUE, -1)
            except curses.error:
                has_color = False

        def col(n: int) -> int:
            return curses.color_pair(n) if has_color else 0

        pos = 0
        scroll = 0
        message = "Arrows/jk move  Space/Enter change  Left/Right cycle  / search packages  c check  s save  ? help  q quit"
        message_color = 4

        refresh_tools()

        while True:
            stdscr.erase()
            h, w = stdscr.getmaxyx()
            if h < 16 or w < 64:
                stdscr.addnstr(
                    0,
                    0,
                    f"{ENKI_LABEL}: terminal too small (need 64x16). Resize or press q.",
                    max(1, w - 1),
                )
                stdscr.refresh()
                key = stdscr.getch()
                if key in (ord("q"), ord("Q")):
                    return 0
                continue

            # Header bar.
            title = f" {ENKI_LABEL} - Samsara Build Configuration "
            stdscr.attron(col(5) | curses.A_BOLD)
            stdscr.addnstr(0, 0, title.ljust(w), w, col(5) | curses.A_BOLD)
            stdscr.attroff(col(5) | curses.A_BOLD)

            image = str(state.get("ENKI_IMAGE_TYPE", "os"))
            profile = str(state.get("ENKI_PROFILE", "minimal"))
            pkg_count = len(selected_packages(state))
            dirty = " *unsaved*" if state != saved else ""
            stdscr.addnstr(
                1,
                2,
                f"Config: {config_path.name}  Image: {image}  Profile: {profile}  "
                f"Target: make {profile_target(state)}  Extra packages: {pkg_count}{dirty}",
                w - 3,
                col(4) if state != saved else 0,
            )
            if is_installer(state):
                stdscr.addnstr(
                    2,
                    2,
                    "Installer mode: userspace component and package choices are locked until Image type is 'os'.",
                    w - 3,
                    col(4),
                )
            else:
                stdscr.addnstr(
                    2,
                    2,
                    "Changes are staged in memory; press s to save enki.config and regenerate target/enki-config.mk.",
                    w - 3,
                    col(6),
                )

            list_top = 4
            list_h = max(5, h - list_top - 4)
            detail_x = max(38, int(w * 0.46))
            list_w = detail_x - 2
            detail_w = w - detail_x - 2

            sel = selectable[pos]
            if sel < scroll:
                scroll = sel
            if sel >= scroll + list_h:
                scroll = sel - list_h + 1

            # Left pane: menu rows with true section headers.
            row_y = list_top
            for idx in range(scroll, len(rows)):
                if row_y >= list_top + list_h:
                    break
                row = rows[idx]
                if row.kind == "header":
                    stdscr.attron(curses.A_BOLD | col(1))
                    stdscr.addnstr(row_y, 1, f"[{row.section}]", list_w, curses.A_BOLD | col(1))
                    stdscr.attroff(curses.A_BOLD | col(1))
                else:
                    opt = OPTIONS[row.option_index]
                    locked = lock_reason(opt, state)
                    if opt.kind == "bool":
                        mark = "[*]" if state.get(opt.key) else "[ ]"
                        text = f"{mark} {opt.title}"
                    elif opt.kind == "packages":
                        extra = str(state.get(opt.key, "")).strip()
                        count = len(extra.split()) if extra else 0
                        text = f"[{count:>2}] {opt.title}"
                    else:
                        text = f"<{state.get(opt.key)}> {opt.title}"
                    if locked:
                        text += "  (locked)"
                    attr = curses.A_REVERSE if idx == sel else (curses.A_DIM if locked else 0)
                    stdscr.addnstr(row_y, 2, text.ljust(list_w - 2), list_w - 2, attr)
                row_y += 1

            # Vertical separator.
            for y in range(list_top, h - 4):
                stdscr.addnstr(y, detail_x - 1, "|", 1, col(6))

            # Right pane: selected option details.
            opt = OPTIONS[rows[sel].option_index]
            stdscr.attron(curses.A_BOLD)
            stdscr.addnstr(list_top, detail_x, opt.title, detail_w)
            stdscr.attroff(curses.A_BOLD)
            dy = list_top + 1
            value_line = f"Value: {opt_value_text(opt, state)}"
            stdscr.addnstr(dy, detail_x, value_line, detail_w, col(2))
            dy += 1
            reason = lock_reason(opt, state)
            if reason:
                for line in _wrap_text(f"Locked: {reason}", detail_w)[:3]:
                    stdscr.addnstr(dy, detail_x, line, detail_w, col(3))
                    dy += 1
            dy += 1
            for line in _wrap_text(opt.help, detail_w)[:6]:
                stdscr.addnstr(dy, detail_x, line, detail_w)
                dy += 1
            if opt.packages:
                dy += 1
                stdscr.addnstr(dy, detail_x, "Baked Alpine packages:", detail_w, col(1))
                dy += 1
                for line in _wrap_text(", ".join(opt.packages), detail_w)[:5]:
                    if dy >= h - 4:
                        break
                    stdscr.addnstr(dy, detail_x, line, detail_w, col(6))
                    dy += 1
            if opt.kind == "packages" and str(state.get(opt.key, "")).strip():
                dy += 1
                for line in _wrap_text("Selected: " + str(state.get(opt.key)), detail_w)[:4]:
                    if dy >= h - 4:
                        break
                    stdscr.addnstr(dy, detail_x, line, detail_w)
                    dy += 1

            # Tool status panel in the lower right when space allows.
            ty = max(dy + 1, list_top + 12)
            if ty < h - 5:
                stdscr.attron(curses.A_BOLD)
                stdscr.addnstr(ty, detail_x, "Host toolchain (c to re-check):", detail_w)
                stdscr.attroff(curses.A_BOLD)
                ty += 1
                for tool, ok, req in tool_cache:
                    if ty >= h - 4:
                        break
                    label = tool.label + ("" if req else " (optional)")
                    if ok:
                        mark, color = "ok", col(2)
                    else:
                        mark = "MISSING" if req else "absent"
                        color = col(3) if req else col(4)
                    stdscr.addnstr(ty, detail_x, f"[{mark:^7}] {label}", detail_w, color)
                    ty += 1

            # Footer/status.
            stdscr.addnstr(h - 3, 1, "-" * (w - 2), w - 2, col(6))
            stdscr.addnstr(h - 2, 1, message[: w - 2], w - 2, col(message_color))
            stdscr.refresh()

            try:
                key = stdscr.getch()
            except KeyboardInterrupt:
                return 130

            if key in (ord("q"), ord("Q")):
                if state != saved:
                    stdscr.addnstr(
                        h - 2,
                        1,
                        "Unsaved changes: press q again to discard, s to save, any other key to return.".ljust(w - 2),
                        w - 2,
                        col(4),
                    )
                    stdscr.refresh()
                    confirm = stdscr.getch()
                    if confirm in (ord("q"), ord("Q")):
                        return 0
                    message = "Quit cancelled; changes still staged."
                    message_color = 4
                    continue
                return 0
            if key in (curses.KEY_UP, ord("k")):
                pos = max(0, pos - 1)
            elif key in (curses.KEY_DOWN, ord("j")):
                pos = min(len(selectable) - 1, pos + 1)
            elif key == curses.KEY_PPAGE:
                pos = max(0, pos - list_h)
            elif key == curses.KEY_NPAGE:
                pos = min(len(selectable) - 1, pos + list_h)
            elif key in (curses.KEY_HOME, ord("g")):
                pos = 0
            elif key in (curses.KEY_END, ord("G")):
                pos = len(selectable) - 1
            elif key in (ord(" "), ord("\n"), curses.KEY_ENTER, ord("l")):
                opt = OPTIONS[rows[sel].option_index]
                reason = lock_reason(opt, state)
                if reason:
                    message = f"Locked: {reason}"
                    message_color = 4
                    continue
                if opt.kind == "packages":
                    message = "Press / or p to search Alpine packages and add them to the OS image."
                    message_color = 4
                    continue
                if opt.kind == "bool":
                    state[opt.key] = not bool(state.get(opt.key))
                elif opt.kind == "choice":
                    cur = str(state.get(opt.key))
                    idx = opt.choices.index(cur) if cur in opt.choices else 0
                    state[opt.key] = opt.choices[(idx + 1) % len(opt.choices)]
                last_touched = rows[sel].option_index
                message = f"Changed {opt.key} -> {opt_value_text(opt, state)}. Press s to save."
                message_color = 4
            elif key in (ord("h"), curses.KEY_LEFT):
                opt = OPTIONS[rows[sel].option_index]
                reason = lock_reason(opt, state)
                if reason:
                    message = f"Locked: {reason}"
                    message_color = 4
                    continue
                if opt.kind == "choice":
                    cur = str(state.get(opt.key))
                    idx = opt.choices.index(cur) if cur in opt.choices else 0
                    state[opt.key] = opt.choices[(idx - 1) % len(opt.choices)]
                    message = f"Changed {opt.key} -> {state[opt.key]}. Press s to save."
                    message_color = 4
                elif opt.kind == "bool":
                    state[opt.key] = not bool(state.get(opt.key))
                    message = f"Changed {opt.key} -> {opt_value_text(opt, state)}. Press s to save."
                    message_color = 4
            elif key in (ord("c"), ord("C")):
                refresh_tools()
                missing = [t.label for t, ok, req in tool_cache if req and not ok]
                if not missing:
                    message = "Host check passed: all required tools are available."
                    message_color = 2
                else:
                    message = f"Missing {len(missing)} required tool(s): " + ", ".join(missing)
                    message_color = 3
            elif key in (ord("s"), ord("S")):
                try:
                    save_config(config_path, state)
                    generate(state, quiet=True)
                except Exception as exc:
                    message = f"Save failed: {exc}"
                    message_color = 3
                    continue
                saved = dict(state)
                refresh_tools()
                missing = [t.label for t, ok, req in tool_cache if req and not ok]
                message = f"Saved {config_path.name} and regenerated target/enki-config.mk."
                if missing:
                    message += f" Missing: {', '.join(missing)}"
                    message_color = 4
                else:
                    message_color = 2
            elif key in (ord("r"), ord("R")):
                state = load_config(config_path)
                saved = dict(state)
                refresh_tools()
                message = "Reloaded saved configuration from disk."
                message_color = 4
            elif key in (ord("/"), ord("p"), ord("P")):
                if is_installer(state):
                    message = "Package search is locked on the installer medium; switch Image type to 'os'."
                    message_color = 4
                    continue
                stdscr.addnstr(h - 2, 1, "Search Alpine packages: ".ljust(w - 2), w - 2, col(4))
                curses.echo()
                curses.curs_set(1)
                try:
                    raw = stdscr.getstr(h - 2, 25, 56)
                    query = raw.decode("utf-8", "replace").strip()
                except Exception:
                    query = ""
                curses.noecho()
                curses.curs_set(0)
                if not query:
                    message = "Package search cancelled."
                    message_color = 4
                    continue
                message = f"Searching Alpine repositories for '{query}'..."
                message_color = 4
                stdscr.refresh()
                matches = search_packages(query)
                if not matches:
                    message = f"No packages matched '{query}'."
                    message_color = 4
                    continue
                chosen = set(str(state.get("ENKI_PACKAGES", "")).split())
                pos2 = 0
                while True:
                    stdscr.erase()
                    stdscr.attron(col(5) | curses.A_BOLD)
                    header = (
                        f" {ENKI_LABEL} - Package search: {query} ({len(matches)} matches) "
                        "Space add/remove  Enter apply  Esc cancel "
                    )
                    stdscr.addnstr(0, 0, header.ljust(w), w, col(5) | curses.A_BOLD)
                    stdscr.attroff(col(5) | curses.A_BOLD)
                    page = max(1, h - 3)
                    if pos2 < 0:
                        pos2 = 0
                    if pos2 >= len(matches):
                        pos2 = len(matches) - 1
                    start = max(0, min(pos2 - page // 2, len(matches) - page))
                    for row_i, (name, desc, repo) in enumerate(matches[start : start + page]):
                        mark = "[*]" if name in chosen else "[ ]"
                        line = f"{mark} {name} ({repo}) - {desc}"
                        attr = curses.A_REVERSE if start + row_i == pos2 else 0
                        stdscr.addnstr(2 + row_i, 2, line[: w - 4], w - 4, attr)
                    footer = f"Selected: {len(chosen)} package(s). Enter returns to configuration, s applies now."
                    stdscr.addnstr(h - 2, 2, footer[: w - 4], w - 4, col(4))
                    stdscr.refresh()
                    k2 = stdscr.getch()
                    if k2 in (curses.KEY_UP, ord("k")):
                        pos2 -= 1
                    elif k2 in (curses.KEY_DOWN, ord("j")):
                        pos2 += 1
                    elif k2 in (curses.KEY_PPAGE,):
                        pos2 -= page
                    elif k2 in (curses.KEY_NPAGE,):
                        pos2 += page
                    elif k2 in (ord(" "),):
                        name = matches[pos2][0]
                        if name in chosen:
                            chosen.remove(name)
                        else:
                            chosen.add(name)
                    elif k2 in (10, 13, curses.KEY_ENTER):
                        state["ENKI_PACKAGES"] = " ".join(sorted(chosen))
                        message = f"Selected {len(chosen)} extra Alpine package(s). Press s to save."
                        message_color = 4
                        break
                    elif k2 in (27, ord("q"), ord("Q")):
                        state["ENKI_PACKAGES"] = " ".join(sorted(chosen))
                        message = "Package search closed (selection kept in staged config)."
                        message_color = 4
                        break
            elif key in (ord("?"),):
                lines = [
                    f"{ENKI_LABEL} key reference",
                    "",
                    "Up/Down, k/j, PgUp/PgDn, Home/End  move through the menu",
                    "Space/Enter or h/l                 toggle or cycle the selected option",
                    "Left/Right                         cycle the selected choice",
                    "/ or p                             search and add Alpine packages",
                    "c                                  re-check the host toolchain",
                    "s                                  save enki.config and regenerate Make files",
                    "r                                  reload enki.config from disk",
                    "q                                  quit (asks before discarding unsaved changes)",
                    "",
                    "Section headings are labels; every option below them is selectable.",
                ]
                y = h // 2 - len(lines) // 2
                box_w = min(w - 4, 82)
                x = max(1, (w - box_w) // 2)
                stdscr.attron(col(5) | curses.A_BOLD)
                stdscr.addnstr(y, x, f" {ENKI_LABEL} help ".ljust(box_w), box_w, col(5) | curses.A_BOLD)
                stdscr.attroff(col(5) | curses.A_BOLD)
                for i, line in enumerate(lines):
                    if y + i + 1 >= h - 2:
                        break
                    stdscr.addnstr(y + i + 1, x, line[:box_w], box_w)
                stdscr.refresh()
                stdscr.getch()
                message = "Help closed."
                message_color = 4

    try:
        return curses.wrapper(run)
    except KeyboardInterrupt:
        return 130
    except Exception as exc:
        print(f"{ENKI_LABEL}: curses interface failed: {exc}", file=sys.stderr)
        return 1


# ---------------------------------------------------------------------------
# Interactive TUI: dialog(1) backend
# ---------------------------------------------------------------------------


class DialogUnavailable(Exception):
    pass


def dialog_main(config_path: Path, values: dict[str, object], saved_values: dict[str, object]) -> int:
    import shlex

    dialog_bin = shutil.which("dialog")
    if dialog_bin is None:
        raise DialogUnavailable("dialog is not installed")

    state = dict(values)
    saved = dict(saved_values)
    rows = build_rows()
    tool_cache: list[tuple[ToolReq, bool, bool]] = []

    def refresh_tools() -> None:
        nonlocal tool_cache
        tool_cache = build_tool_status(state)

    def run_dialog(args: list[str], *, capture: bool = True) -> tuple[int, str]:
        cmd = [dialog_bin, "--stdout"]
        if not capture:
            cmd = [dialog_bin]
        cmd.extend(args)
        try:
            proc = subprocess.run(cmd, capture_output=capture, text=True)
        except OSError as exc:
            raise DialogUnavailable(str(exc)) from exc
        return proc.returncode, (proc.stdout if capture else "")

    def msgbox(title: str, text: str) -> None:
        run_dialog(["--title", title, "--msgbox", text, "18", "76"], capture=False)

    def show_value() -> str:
        return (
            f"Config: {config_path.name}\n"
            f"Image: {state.get('ENKI_IMAGE_TYPE')}   Profile: {state.get('ENKI_PROFILE')}   "
            f"Target: make {profile_target(state)}\n"
            f"Extra packages: {len(selected_packages(state))}"
        )

    def edit_packages() -> None:
        if is_installer(state):
            msgbox(f"{ENKI_LABEL} - Locked", "Installer medium installs apps at install time. Switch Image type to 'os'.")
            return
        current = set(str(state.get("ENKI_PACKAGES", "")).split())
        if not current and not shutil.which("python3"):
            pass
        # Ask for a search query or a direct package list.
        rc, query = run_dialog(
            [
                "--title",
                f"{ENKI_LABEL} - Alpine package search",
                "--inputbox",
                "Enter a search term, or package names separated by spaces (prefix with = to add directly):",
                "10",
                "74",
                "",
            ]
        )
        if rc != 0 or not query.strip():
            return
        query = query.strip()
        if query.startswith("="):
            for pkg in query[1:].split():
                if PACKAGE_RE.match(pkg):
                    current.add(pkg)
            state["ENKI_PACKAGES"] = " ".join(sorted(current))
            return
        matches = search_packages(query)
        if not matches:
            msgbox(f"{ENKI_LABEL} - No matches", f"No Alpine packages matched '{query}'.")
            return
        # Keep the checklist manageable; direct-package input above covers the rest.
        matches = matches[:150]
        checklist: list[str] = []
        for name, desc, repo in matches:
            desc = desc.replace('"', "'")[:90]
            checklist.extend([name, f"({repo}) {desc}", "on" if name in current else "off"])
        rc, picked = run_dialog(
            [
                "--title",
                f"{ENKI_LABEL} - Package results ({len(matches)})",
                "--checklist",
                "Space selects packages, Enter applies.",
                "22",
                "88",
                "16",
                *checklist,
            ]
        )
        if rc in (0, 1, 3):
            picked_set = set(shlex.split(picked))
            selected = (current - {name for name, _, _ in matches}) | picked_set
            state["ENKI_PACKAGES"] = " ".join(sorted(selected))

    refresh_tools()
    try:
        while True:
            menu: list[str] = []
            for row in rows:
                if row.kind == "header":
                    menu.extend(["----" + row.section + "----", ""])
                    continue
                opt = OPTIONS[row.option_index]
                locked = lock_reason(opt, state)
                if opt.kind == "bool":
                    mark = "*" if state.get(opt.key) else " "
                    label = f"{mark} {opt.title}"
                elif opt.kind == "packages":
                    label = f"    {opt.title} ({opt_value_text(opt, state)})"
                else:
                    label = f"<{state.get(opt.key)}> {opt.title}"
                if locked:
                    label += " [locked]"
                menu.extend([f"opt:{opt.key}", label])
            menu.extend(
                [
                    "save",
                    "> Save configuration and regenerate Make files",
                    "check",
                    "> Check host toolchain",
                    "reload",
                    "> Reload saved configuration",
                    "help",
                    "> Help",
                    "quit",
                    "> Quit",
                ]
            )
            rc, choice = run_dialog(
                [
                    "--clear",
                    "--title",
                    f"{ENKI_LABEL} - Samsara Build Configuration",
                    "--menu",
                    show_value() + "\n\nChoose a component or action:",
                    "26",
                    "96",
                    "17",
                    *menu,
                ]
            )
            if rc != 0:
                if state != saved:
                    rc2, _ = run_dialog(
                        ["--yesno", "Discard unsaved ENKI changes and quit?", "10", "60"]
                    )
                    if rc2 == 0:
                        return 0
                    continue
                return 0
            if choice == "quit":
                if state != saved:
                    rc2, _ = run_dialog(["--yesno", "Discard unsaved ENKI changes and quit?", "10", "60"])
                    if rc2 != 0:
                        continue
                return 0
            if choice == "save":
                try:
                    save_config(config_path, state)
                    generate(state, quiet=True)
                    saved = dict(state)
                    refresh_tools()
                    missing = [t.label for t, ok, req in tool_cache if req and not ok]
                    extra = ("\nMissing required tools: " + ", ".join(missing)) if missing else ""
                    msgbox(
                        f"{ENKI_LABEL} - Saved",
                        f"Saved {config_path.name} and regenerated target/enki-config.mk.\n"
                        f"Extra packages: {len(selected_packages(state))}{extra}",
                    )
                except Exception as exc:
                    msgbox(f"{ENKI_LABEL} - Save failed", str(exc))
                continue
            if choice == "check":
                refresh_tools()
                lines = [f"{ENKI_LABEL} host toolchain:"]
                for tool, ok, req in tool_cache:
                    status = "ok" if ok else ("MISSING" if req else "absent")
                    scope = "required" if req else "optional"
                    lines.append(f"[{status:<7}] {tool.label} ({scope})")
                    if not ok:
                        lines.append(f"          fix: {tool.hint}")
                msgbox(f"{ENKI_LABEL} - Tool check", "\n".join(lines))
                continue
            if choice == "reload":
                state = load_config(config_path)
                saved = dict(state)
                refresh_tools()
                msgbox(f"{ENKI_LABEL} - Reloaded", f"Reloaded {config_path.name} from disk.")
                continue
            if choice == "help":
                msgbox(
                    f"{ENKI_LABEL} - Help",
                    "Use Up/Down (or the mouse if dialog supports it) to select an option.\n"
                    "Each option toggles or cycles its value; locked options are shown [locked].\n\n"
                    "Save writes enki.config and regenerates target/enki-config.mk.\n"
                    "Package search queries Alpine repositories and toggles extra packages.\n"
                    "Use '=pkg1 pkg2' in the search box to add packages directly.",
                )
                continue
            if not choice.startswith("opt:"):
                continue
            key = choice[4:]
            opt = option_map().get(key)
            if opt is None:
                continue
            reason = lock_reason(opt, state)
            if reason:
                msgbox(f"{ENKI_LABEL} - Locked", reason)
                continue
            if opt.kind == "bool":
                state[opt.key] = not bool(state.get(opt.key))
            elif opt.kind == "choice":
                cur = str(state.get(opt.key))
                idx = opt.choices.index(cur) if cur in opt.choices else 0
                state[opt.key] = opt.choices[(idx + 1) % len(opt.choices)]
            elif opt.kind == "packages":
                edit_packages()
    except DialogUnavailable:
        raise


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def tui_main(
    config_path: Path,
    values: dict[str, object],
    saved_values: dict[str, object],
    ui: str = "auto",
) -> int:
    backend = ui
    if backend == "auto":
        if shutil.which("dialog") and os.environ.get("TERM", "") not in ("", "dumb"):
            try:
                return dialog_main(config_path, values, saved_values)
            except DialogUnavailable:
                print(f"{ENKI_LABEL}: dialog backend unavailable; falling back to ncurses.", file=sys.stderr)
        backend = "curses"
    if backend == "dialog":
        try:
            return dialog_main(config_path, values, saved_values)
        except DialogUnavailable as exc:
            print(
                f"{ENKI_LABEL}: dialog backend unavailable ({exc}); trying ncurses.",
                file=sys.stderr,
            )
            backend = "curses"
    return curses_main(config_path, values, saved_values)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        prog="enki",
        description=f"{ENKI_LABEL} - Samsara build configuration menuconfig",
    )
    parser.add_argument("--version", action="store_true", help="print the ENKI version and exit")
    parser.add_argument(
        "--config", type=Path, default=DEFAULT_CONFIG, help="config file (default: enki.config)"
    )
    parser.add_argument("--check", action="store_true", help="check host tools for the saved config and exit")
    parser.add_argument("--generate", action="store_true", help="regenerate target/enki-config.mk from config and exit")
    parser.add_argument("--set", action="append", default=[], metavar="KEY=VALUE", help="set an option non-interactively")
    parser.add_argument("--list", action="store_true", help="list available ENKI options and exit")
    parser.add_argument("--search", metavar="QUERY", help="search Alpine packages and exit")
    parser.add_argument(
        "--ui",
        choices=("auto", "curses", "dialog"),
        default="auto",
        help="interactive frontend: dialog when available, ncurses fallback (default: auto)",
    )
    args = parser.parse_args(argv)

    if args.version:
        print(ENKI_LABEL)
        return 0

    config_path = args.config.resolve()
    values = load_config(config_path)
    saved_values = dict(values)

    if args.search:
        for name, desc, repo in search_packages(args.search):
            print(f"{name}\t{repo}\t{desc}")
        return 0

    if args.list:
        for opt in OPTIONS:
            default = ("y" if opt.default else "n") if opt.kind == "bool" else opt.default
            print(f"{opt.key:24} {opt.kind:8} default={default}  {opt.title}")
            if opt.choices:
                print(f"{'':24} choices={', '.join(opt.choices)}")
        return 0

    changed = False
    opts = option_map()
    for assignment in args.set:
        if "=" not in assignment:
            parser.error(f"--set expects KEY=VALUE, got: {assignment}")
        key, val = assignment.split("=", 1)
        if key not in opts:
            parser.error(f"unknown ENKI option: {key}")
        opt = opts[key]
        if opt.kind == "choice" and val not in opt.choices:
            parser.error(f"{key} must be one of: {', '.join(opt.choices)}")
        if opt.kind == "packages":
            cleaned = normalize_value(opt, val)
            if str(cleaned) != " ".join(val.strip().split()) and val.strip():
                bad = [p for p in val.split() if not PACKAGE_RE.match(p)]
                if bad:
                    parser.error(f"{key}: invalid package name(s): {', '.join(bad)}")
            values[key] = cleaned
        else:
            values[key] = normalize_value(opt, val)
        changed = True

    if changed:
        save_config(config_path, values)

    if args.generate or changed:
        generate(values)

    if args.check or args.generate or changed:
        return print_report(values)

    if not sys.stdin.isatty() or not sys.stdout.isatty():
        return print_report(values)

    return tui_main(config_path, values, saved_values, args.ui)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
