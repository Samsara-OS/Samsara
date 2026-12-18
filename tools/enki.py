#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
"""ENKI - Samsara's build configuration system.

ENKI lets you choose what gets built into a Samsara image, saves that
selection to enki.config, and checks the host for the toolchains and tools
needed by the selected build.

    tools/enki.py                 interactive TUI (or report if not a tty)
    tools/enki.py --check         check required host tools and exit
    tools/enki.py --generate      write target/enki-config.mk from enki.config
    tools/enki.py --config FILE   use an alternate config file
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_CONFIG = ROOT / "enki.config"
GENERATED_MK = ROOT / "target" / "enki-config.mk"
GENERATED_PACKAGES = ROOT / "target" / "enki-extra-packages.txt"

# ---------------------------------------------------------------------------
# Build schema
# ---------------------------------------------------------------------------


@dataclass
class Option:
    key: str
    title: str
    help: str
    kind: str = "bool"  # bool | choice
    default: object = False
    choices: list[str] = field(default_factory=list)
    packages: list[str] = field(default_factory=list)
    section: str = ""
    indent: int = 0


@dataclass
class ToolReq:
    name: str
    label: str
    hint: str
    check: str = "command"  # command | rust_toolchain | rust_target
    arg: str = ""
    optional: bool = False
    profiles: tuple[str, ...] = ()  # empty = always
    components: tuple[str, ...] = ()  # any selected component needs it


OPTIONS: list[Option] = [
    Option(
        key="ENKI_IMAGE_TYPE",
        title="Image type",
        help=("os builds a standalone Samsara OS image with selected apps baked in and no installer. "
              "installer builds the minimal installation medium; app and package choices are locked because "
              "software is chosen inside the installer at install time."),
        kind="choice", default="os", choices=["os", "installer"], section="Target",
    ),
    Option(
        key="ENKI_PROFILE",
        title="Build target profile",
        help=(
            "minimal builds the small installer ISO (make iso). test builds the "
            "desktop/audio/browser test ISO (make test). custom builds the "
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
        help="Include Weston, Xorg modesetting and the Wayland desktop stack.",
        packages=["weston", "xorg-server", "xf86-video-modesetting", "xf86-input-libinput", "dbus", "dbus-x11", "elogind"],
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
        title="Search/add Alpine packages",
        help="Press Enter or / to search Alpine repositories and choose extra packages baked into an OS image.",
        kind="packages", default="", section="Userspace components",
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
    ToolReq("qemu-system-x86_64", "QEMU x86_64", "Install QEMU for make run/debug.", optional=True),
]


def option_map() -> dict[str, Option]:
    return {o.key: o for o in OPTIONS}


def load_config(path: Path) -> dict[str, object]:
    values = {o.key: o.default for o in OPTIONS}
    if not path.exists():
        return values
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, val = line.split("=", 1)
        key = key.strip()
        val = val.strip().strip('"').strip("'")
        if key not in values:
            continue
        opt = option_map()[key]
        if opt.kind == "bool":
            values[key] = val.lower() in ("y", "yes", "true", "1", "on")
        elif opt.kind == "packages":
            values[key] = " ".join(x for x in val.split() if x)
        else:
            values[key] = val
    return values


def save_config(path: Path, values: dict[str, object]) -> None:
    lines = [
        "# ENKI - Samsara build configuration",
        "# Generated by tools/enki.py; edit with ENKI or by hand.",
        "",
    ]
    current = None
    for opt in OPTIONS:
        if opt.section != current:
            current = opt.section
            lines.append(f"# {current}")
        val = values.get(opt.key, opt.default)
        if opt.kind == "bool":
            lines.append(f"{opt.key}={'y' if val else 'n'}")
        elif opt.kind == "packages":
            lines.append(f'{opt.key}="{val}"')
        else:
            lines.append(f'{opt.key}="{val}"')
        lines.append("")
    path.write_text("\n".join(lines), encoding="utf-8")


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
        if pkg not in seen and __import__("re").fullmatch(r"[A-Za-z0-9+_.~-]+", pkg):
            seen.add(pkg)
            packages.append(pkg)
    return packages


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
                line.split()[0].startswith(tool.arg) for line in out.stdout.splitlines() if line.strip()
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
            # Target std/core libraries are installed under the sysroot/rustlib/<target>.
            if sysroot and (Path(sysroot) / "lib" / "rustlib" / tool.arg).is_dir():
                return True
            out = subprocess.run(
                ["rustup", "target", "list", "--installed", "--toolchain", "nightly"],
                capture_output=True, text=True, timeout=8,
            )
            return tool.arg in out.stdout.split()
        except Exception:
            return False
    return False


def required_tools(values: dict[str, object]) -> list[ToolReq]:
    profile = str(values.get("ENKI_PROFILE", "minimal"))
    req: list[ToolReq] = []
    for tool in TOOLS:
        if tool.optional:
            continue  # qemu only needed for run/debug, reported separately
        req.append(tool)
    if profile == "test" or any(
        values.get(o.key) for o in OPTIONS if o.kind == "bool" and o.packages
    ):
        # Building any image still only needs the base build tools above.
        pass
    return req


def check_tools(values: dict[str, object]) -> list[tuple[ToolReq, bool, bool]]:
    """Return (tool, ok, required)."""
    required = {t.name for t in required_tools(values)}
    results = []
    for tool in TOOLS:
        results.append((tool, lookup_ok(tool), tool.name in required))
    return results


def profile_target(values: dict[str, object]) -> str:
    if is_installer(values):
        return "iso"
    return "test" if values.get("ENKI_PROFILE") == "test" else "iso"


def generate(values: dict[str, object], quiet: bool = False) -> None:
    GENERATED_MK.parent.mkdir(parents=True, exist_ok=True)
    packages = selected_packages(values)
    GENERATED_PACKAGES.write_text(
        "# Generated by tools/enki.py - extra Alpine packages selected in ENKI\n"
        + "".join(pkg + "\n" for pkg in packages),
        encoding="utf-8",
    )
    profile = str(values.get("ENKI_PROFILE", "minimal"))
    strict = "1" if values.get("ENKI_STRICT") else "0"
    mk = f"""# Generated by tools/enki.py - do not edit by hand.
ENKI_PROFILE := {profile}
ENKI_IMAGE_TYPE := {"installer" if is_installer(values) else "os"}
ENKI_ALL_TARGET := {profile_target(values)}
ENKI_EXTRA_PACKAGES_FILE := target/enki-extra-packages.txt
ENKI_STRICT := {strict}
"""
    GENERATED_MK.write_text(mk, encoding="utf-8")
    if not quiet:
        print(f"ENKI: wrote {GENERATED_MK.relative_to(ROOT)} (profile={profile}, {len(packages)} extra package(s))")


APK_REPOS = ("main", "community", "testing")
APK_INDEX_CACHE = ROOT / "target" / "enki-apkindex.json"


def fetch_package_index(force: bool = False):
    import json, tarfile, urllib.request, io
    if APK_INDEX_CACHE.exists() and not force:
        try:
            return json.loads(APK_INDEX_CACHE.read_text(encoding="utf-8"))
        except Exception:
            pass
    packages = {}
    for repo in APK_REPOS:
        url = f"https://dl-cdn.alpinelinux.org/alpine/edge/{repo}/x86_64/APKINDEX.tar.gz"
        try:
            with urllib.request.urlopen(url, timeout=15) as response:
                data = response.read()
            with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
                for member in archive.getmembers():
                    if member.name != "APKINDEX":
                        continue
                    text = archive.extractfile(member).read().decode("utf-8", "replace")
                    for stanza in text.split("\n\n"):
                        fields = {}
                        for line in stanza.splitlines():
                            if len(line) > 2 and line[1] == ":":
                                fields[line[0]] = line[2:]
                        if fields.get("P"):
                            packages.setdefault(fields["P"], {
                                "description": fields.get("T", ""),
                                "repo": repo,
                            })
        except Exception as exc:
            print(f"ENKI: warning: could not fetch {repo} index: {exc}", file=sys.stderr)
    if packages:
        APK_INDEX_CACHE.parent.mkdir(parents=True, exist_ok=True)
        APK_INDEX_CACHE.write_text(json.dumps(packages, sort_keys=True), encoding="utf-8")
    return packages


def search_packages(query: str):
    index = fetch_package_index()
    q = query.strip().lower()
    return sorted(
        (name, info.get("description", ""), info.get("repo", ""))
        for name, info in index.items()
        if q in name.lower() or q in info.get("description", "").lower()
    )


def print_report(values: dict[str, object], verbose: bool = True) -> int:
    results = check_tools(values)
    missing_required = [(t, ok) for t, ok, req in results if req and not ok]
    if verbose:
        print("ENKI - Samsara build configuration")
        print(f"  profile: {values.get('ENKI_PROFILE')} -> make {profile_target(values)}")
        pkgs = selected_packages(values)
        print(f"  optional packages ({len(pkgs)}): {', '.join(pkgs) if pkgs else 'none'}")
        print("\nHost toolchain:")
        for tool, ok, req in results:
            mark = "ok     " if ok else ("MISSING" if req else "missing")
            scope = "required" if req else "optional"
            print(f"  [{mark}] {tool.label:<32} {scope}")
            if not ok and verbose:
                print(f"            fix: {tool.hint}")
        print()
        if missing_required:
            print(f"ENKI: {len(missing_required)} required host tool(s) missing:")
            for tool, _ in missing_required:
                print(f"  - {tool.label}: {tool.hint}")
        else:
            print("ENKI: all required host tools are available.")
            optional_missing = [t for t, ok, req in results if not req and not ok]
            if optional_missing:
                print("Optional tools not found: " + ", ".join(t.label for t in optional_missing))
    return 1 if missing_required else 0


# ---------------------------------------------------------------------------
# Interactive TUI (curses)
# ---------------------------------------------------------------------------


def tui_main(config_path: Path, values: dict[str, object]) -> int:
    try:
        import curses
    except ImportError:
        print("ENKI: curses is unavailable; use --check or --generate.", file=sys.stderr)
        return 1

    saved = load_config(config_path)
    state = dict(values)
    rows = OPTIONS
    tool_cache = check_tools(state)

    def refresh_tools() -> None:
        nonlocal tool_cache
        tool_cache = check_tools(state)

    def wrapped(stdscr) -> int:
        curses.curs_set(0)
        curses.use_default_colors()
        if curses.has_colors():
            curses.init_pair(1, curses.COLOR_CYAN, -1)
            curses.init_pair(2, curses.COLOR_GREEN, -1)
            curses.init_pair(3, curses.COLOR_RED, -1)
            curses.init_pair(4, curses.COLOR_YELLOW, -1)
            curses.init_pair(5, curses.COLOR_BLACK, curses.COLOR_CYAN)

        def col(n: int) -> int:
            return curses.color_pair(n) if curses.has_colors() else 0

        selectable = [
            i for i in range(len(rows))
            if not (rows[i].section and (i == 0 or rows[i].section != rows[i - 1].section))
        ]
        pos = 0
        scroll = 0
        message = "Space/Enter toggle or cycle | c check tools | s save/apply | / search packages | r reload | q quit"

        while True:
            stdscr.erase()
            h, w = stdscr.getmaxyx()
            if h < 14 or w < 60:
                stdscr.addnstr(0, 0, "ENKI: terminal too small (need 60x14). q to quit.", max(1, w - 1))
                stdscr.refresh()
                if stdscr.getch() in (ord("q"), ord("Q")):
                    return 0
                continue

            sel = selectable[pos]
            title = " ENKI - Samsara Build Configuration "
            stdscr.attron(col(5) | curses.A_BOLD)
            stdscr.addnstr(0, 0, title.ljust(w), w - 1)
            stdscr.attroff(col(5) | curses.A_BOLD)
            profile = str(state.get("ENKI_PROFILE", "minimal"))
            stdscr.addnstr(
                1, 2,
                f"Config: {config_path.name}   Profile: {profile}   Target: make {profile_target(state)}   "
                f"Extra packages: {len(selected_packages(state))}",
                w - 3,
            )

            list_top = 3
            list_h = h - list_top - 4
            detail_x = max(40, int(w * 0.52))
            detail_w = w - detail_x - 2

            # Keep selection visible; include section header rows in scroll estimates.
            y_cursor = sel
            if y_cursor < scroll:
                scroll = y_cursor
            if y_cursor >= scroll + list_h:
                scroll = y_cursor - list_h + 1

            first_row = max(0, scroll - 2)
            row_y = list_top
            idx = first_row
            while idx < len(rows) and row_y < list_top + list_h:
                opt = rows[idx]
                is_header = bool(opt.section) and (idx == 0 or opt.section != rows[idx - 1].section)
                if is_header:
                    stdscr.attron(curses.A_BOLD)
                    stdscr.addnstr(row_y, 1, f"[{opt.section}]", detail_x - 2)
                    stdscr.attroff(curses.A_BOLD)
                    row_y += 1
                    if row_y >= list_top + list_h:
                        break
                locked = is_installer(state) and (bool(opt.packages) or opt.kind == "packages" or opt.key == "ENKI_PROFILE")
                if opt.kind == "bool":
                    mark = "[*]" if state.get(opt.key) else "[ ]"
                    text = f"{mark} {opt.title}"
                elif opt.kind == "packages":
                    count = len(selected_packages(state))
                    text = f"[{count} selected] {opt.title}"
                else:
                    text = f"<{state.get(opt.key)}> {opt.title}"
                if locked:
                    text += "  (locked)"
                attr = curses.A_REVERSE if idx == sel else (curses.A_DIM if locked else 0)
                stdscr.addnstr(row_y, 2, text.ljust(detail_x - 4), detail_x - 4, attr)
                row_y += 1
                idx += 1

            # Details for the selected option.
            opt = rows[sel]
            stdscr.attron(curses.A_BOLD)
            stdscr.addnstr(list_top, detail_x, opt.title, detail_w)
            stdscr.attroff(curses.A_BOLD)
            dy = list_top + 1
            wrapped_help: list[str] = []
            for paragraph in opt.help.split("\n"):
                words = paragraph.split()
                line = ""
                for word in words:
                    if line and len(line) + len(word) + 1 > detail_w:
                        wrapped_help.append(line)
                        line = word
                    else:
                        line = f"{line} {word}".strip()
                if line:
                    wrapped_help.append(line)
            for line in wrapped_help[:5]:
                stdscr.addnstr(dy, detail_x, line, detail_w)
                dy += 1
            if opt.kind == "packages" and str(state.get("ENKI_PACKAGES", "")).strip():
                dy += 1
                stdscr.addnstr(dy, detail_x, "Selected: " + str(state.get("ENKI_PACKAGES")), detail_w)
                dy += 1
            if opt.packages:
                dy += 1
                stdscr.addnstr(dy, detail_x, "Alpine packages:", detail_w, col(1))
                dy += 1
                pkg_text = ", ".join(opt.packages)
                for i in range(0, len(pkg_text), detail_w):
                    stdscr.addnstr(dy, detail_x, pkg_text[i : i + detail_w], detail_w)
                    dy += 1

            # Persistent tool status panel.
            ty = max(dy + 1, list_top + 10)
            if ty < h - 5:
                stdscr.attron(curses.A_BOLD)
                stdscr.addnstr(ty, detail_x, "Host toolchain status (c to refresh):", detail_w)
                stdscr.attroff(curses.A_BOLD)
                ty += 1
                for tool, ok, req in tool_cache:
                    if ty >= h - 4:
                        break
                    label = tool.label + ("" if req else " (optional)")
                    mark = "ok" if ok else ("MISSING" if req else "absent")
                    color = col(2) if ok else (col(3) | curses.A_BOLD if req else col(4))
                    stdscr.addnstr(ty, detail_x, f"[{mark:^7}] ", detail_w, color)
                    stdscr.addnstr(ty, detail_x + 10, label, max(0, detail_w - 10), color)
                    ty += 1

            stdscr.addnstr(h - 3, 1, "-" * (w - 2), w - 2)
            stdscr.addnstr(h - 2, 1, message[: w - 2], w - 2, col(4))
            stdscr.refresh()

            key = stdscr.getch()
            if key in (ord("q"), ord("Q")):
                if state != load_config(config_path):
                    stdscr.addnstr(h - 2, 1, "Unsaved changes: q again to discard, s to save.".ljust(w - 2), w - 2, col(4))
                    stdscr.refresh()
                    if stdscr.getch() in (ord("q"), ord("Q")):
                        return 0
                    message = "Discarded quit cancelled."
                    continue
                return 0
            if key in (curses.KEY_UP, ord("k")):
                pos = max(0, pos - 1)
            elif key in (curses.KEY_DOWN, ord("j")):
                pos = min(len(selectable) - 1, pos + 1)
            elif key in (curses.KEY_HOME, ord("g")):
                pos = 0
            elif key in (curses.KEY_END, ord("G")):
                pos = len(selectable) - 1
            elif key in (ord(" "), ord("\n"), curses.KEY_ENTER, ord("l"), curses.KEY_RIGHT):
                opt = rows[sel]
                if is_installer(state) and (bool(opt.packages) or opt.kind == "packages" or opt.key == "ENKI_PROFILE"):
                    message = "Locked: installer medium installs apps at install time. Select image type 'os' to preinstall apps."
                    continue
                if opt.kind == "packages":
                    message = "Press / to search Alpine packages and add them to the OS image."
                    continue
                if opt.kind == "bool":
                    state[opt.key] = not bool(state.get(opt.key))
                elif opt.kind == "choice":
                    cur = str(state.get(opt.key))
                    idx = opt.choices.index(cur) if cur in opt.choices else 0
                    state[opt.key] = opt.choices[(idx + 1) % len(opt.choices)]
                refresh_tools()
                message = f"Changed {opt.key}. Press s to save and regenerate build files."
            elif key in (ord("h"), curses.KEY_LEFT):
                opt = rows[sel]
                if opt.kind == "choice":
                    cur = str(state.get(opt.key))
                    idx = opt.choices.index(cur) if cur in opt.choices else 0
                    state[opt.key] = opt.choices[(idx - 1) % len(opt.choices)]
                    refresh_tools()
            elif key in (ord("c"), ord("C")):
                refresh_tools()
                missing = [t.label for t, ok, req in tool_cache if req and not ok]
                if not missing:
                    message = "Host check passed: all required tools are available."
                else:
                    message = f"Missing {len(missing)} required tool(s): " + ", ".join(missing)
            elif key in (ord("s"), ord("S")):
                save_config(config_path, state)
                generate(state, quiet=True)
                refresh_tools()
                missing = [t.label for t, ok, req in tool_cache if req and not ok]
                message = f"Saved {config_path.name}, regenerated target/enki-config.mk"
                if missing:
                    message += f" | missing: {', '.join(missing)}"
            elif key in (ord("r"), ord("R")):
                state.clear()
                state.update(load_config(config_path))
                refresh_tools()
                message = "Reloaded saved configuration."
            elif key in (ord("/"), ord("p")):
                if is_installer(state):
                    message = "Package search is locked on installer medium."
                    continue
                stdscr.addnstr(h - 2, 1, "Search Alpine packages: ".ljust(w - 2), w - 2)
                curses.echo(); curses.curs_set(1)
                try:
                    query = stdscr.getstr(h - 2, 24, 48).decode("utf-8", "replace")
                except Exception:
                    query = ""
                curses.noecho(); curses.curs_set(0)
                if query:
                    message = f"Searching for '{query}'..."
                    stdscr.refresh()
                    matches = search_packages(query)
                    chosen = set(str(state.get("ENKI_PACKAGES", "")).split())
                    pos2 = 0
                    while matches:
                        stdscr.erase()
                        stdscr.addnstr(0, 1, f"Package search: {query} ({len(matches)} matches) - Space add/remove, Enter done, Esc cancel", w - 2, col(5))
                        page = max(1, h - 3)
                        if pos2 < 0: pos2 = 0
                        if pos2 >= len(matches): pos2 = len(matches) - 1
                        start = max(0, pos2 - page // 2)
                        for row_i, (name, desc, repo) in enumerate(matches[start:start + page]):
                            mark = "[*]" if name in chosen else "[ ]"
                            line = f"{mark} {name} ({repo}) - {desc}"
                            stdscr.addnstr(2 + row_i, 2, line[:w - 4], w - 4, curses.A_REVERSE if start + row_i == pos2 else 0)
                        stdscr.refresh()
                        k2 = stdscr.getch()
                        if k2 in (curses.KEY_UP, ord("k")): pos2 -= 1
                        elif k2 in (curses.KEY_DOWN, ord("j")): pos2 += 1
                        elif k2 in (ord(" "),):
                            name = matches[pos2][0]
                            if name in chosen: chosen.remove(name)
                            else: chosen.add(name)
                        elif k2 in (10, 13, curses.KEY_ENTER):
                            state["ENKI_PACKAGES"] = " ".join(sorted(chosen))
                            message = f"Selected {len(chosen)} extra Alpine package(s). Press s to save."
                            break
                        elif k2 in (27, ord("q")):
                            break
                    else:
                        message = f"No packages matched '{query}'."
            elif key in (ord("?"),):
                message = "Arrows/jk move, Space/Enter/h/l change, / search packages, c check tools, s save, r reload, q quit."

    try:
        return curses.wrapper(wrapped)
    except KeyboardInterrupt:
        return 130


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="ENKI - Samsara build configuration menuconfig")
    parser.add_argument("--config", type=Path, default=DEFAULT_CONFIG, help="config file (default: enki.config)")
    parser.add_argument("--check", action="store_true", help="check host tools for the saved config and exit")
    parser.add_argument("--generate", action="store_true", help="regenerate target/enki-config.mk from config and exit")
    parser.add_argument("--set", action="append", default=[], metavar="KEY=VALUE", help="set an option non-interactively")
    parser.add_argument("--list", action="store_true", help="list available ENKI options and exit")
    parser.add_argument("--search", metavar="QUERY", help="search Alpine packages and exit")
    args = parser.parse_args(argv)

    config_path = args.config.resolve()
    values = load_config(config_path)

    if args.search:
        for name, desc, repo in search_packages(args.search):
            print(f"{name}\t{repo}\t{desc}")
        return 0

    if args.list:
        for opt in OPTIONS:
            default = ("y" if opt.default else "n") if opt.kind == "bool" else opt.default
            print(f"{opt.key:24} {opt.kind:6} default={default}  {opt.title}")
            if opt.choices:
                print(f"{'':24} choices={', '.join(opt.choices)}")
        return 0

    changed = False
    opt_map = option_map()
    for assignment in args.set:
        if "=" not in assignment:
            parser.error(f"--set expects KEY=VALUE, got: {assignment}")
        key, val = assignment.split("=", 1)
        if key not in opt_map:
            parser.error(f"unknown ENKI option: {key}")
        opt = opt_map[key]
        if opt.kind == "bool":
            values[key] = val.strip().lower() in ("1", "y", "yes", "true", "on")
        else:
            if opt.choices and val not in opt.choices:
                parser.error(f"{key} must be one of: {', '.join(opt.choices)}")
            values[key] = val
        changed = True

    if changed:
        save_config(config_path, values)

    if args.generate or changed:
        generate(values)

    if args.check or args.generate or changed:
        return print_report(values)

    if not sys.stdin.isatty() or not sys.stdout.isatty():
        return print_report(values)

    return tui_main(config_path, values)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
