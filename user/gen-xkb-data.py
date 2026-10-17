#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Generate user/xkb-data.c from the keyboard data vendored in ports/.

The X server reads its keyboard description from `/usr/share/X11/xkb`: the
`rules/` files say which `symbols/`, `types/`, `keycodes/` and `compat/` files
compose a keymap, and those files hold the keymap itself. Without them the
server cannot compile a keymap at all and stops with

    XKB: Failed to compile keymap
    Failed to activate virtual core keyboard: 2

which is three words about a missing data package.

That tree is ~3.6 MB across 296 files. There is no filesystem image in this
system -- `init` builds the namespace one `write` at a time at boot -- so the
files have to be carried in a program image and written out from there. This
script turns the vendored tree into a C source file: one array of the
concatenated contents, plus a table of path and offset, which is what
`user/init.c` walks.

The output is a build output: `.gitignore` carries it and the Makefile
regenerates before anything compiles against it, so a fresh tree builds the
same bytes from the tree alone. Regenerate by hand with

    ./user/gen-xkb-data.py

after changing ports/xkeyboard-config/data/.

Paths are stored without the `/usr/share/X11/xkb` prefix because that is the
directory `init` creates them under, and repeating it in 296 table entries would
be a way for the two to disagree.
"""

import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
DATA = ROOT / "ports" / "xkeyboard-config" / "data"
OUT = ROOT / "user" / "xkb-data.c"

# Bytes per source line of the blob. Large enough that the generated file is a
# few hundred kilobytes rather than ten megabytes, small enough that no single
# line is a problem for a compiler to read.
CHUNK = 96


def escape(b):
    r"""One byte as a C escape sequence.

    Octal, and always three digits, because the escape has to have a fixed
    width. `\x` consumes as many hex digits as follow it, so a `\x` followed by a
    printable byte that happens to be a hex digit -- `a` through `f`, a fifth of
    the lowercase alphabet and constant in this text -- silently becomes one
    larger number. The file compiles, the data is wrong, and the wrongness shows
    up as a keyboard producing the wrong characters rather than as an error.

    Octal is exactly three digits, so nothing after it can be absorbed. `\0` is
    the short form C allows and it is deliberately not used: a NUL followed by a
    digit would read as an octal escape too.
    """
    return "\\%03o" % b


def literal(row):
    """One C string literal's worth of quoting for a run of bytes.

    Three things cannot go in as themselves: `"`, `\\`, and everything outside
    printable ASCII. `?` is escaped as well, because `??` followed by one of a
    handful of characters is a trigraph -- removed from C in 2017, but still
    translated by a compiler asked for them.
    """
    runs = []
    run = []
    for b in row:
        if 0x20 <= b < 0x7F and chr(b) not in '"\\?':
            run.append(chr(b))
            continue
        if run:
            runs.append("".join(run))
            run = []
        runs.append(escape(b))
    if run:
        runs.append("".join(run))
    return "".join(runs)


def main():
    # Sorted, so the generated file does not depend on the order the filesystem
    # happened to hand the entries back in.
    files = sorted(
        (p.relative_to(DATA).as_posix(), p) for p in DATA.rglob("*") if p.is_file()
    )
    if not files:
        sys.exit(f"{DATA} has no files in it")

    entries = []
    chunks = []
    offset = 0
    for name, path in files:
        body = path.read_bytes()
        entries.append((name, offset, len(body)))
        chunks.append(body)
        # Every file is NUL-terminated in the blob, so a path can be handed to
        # any string-taking call without copying. It costs one byte per file and
        # saves the alternative, which is bounds arithmetic at every read.
        chunks.append(b"\0")
        offset += len(body) + 1
    blob = b"".join(chunks)

    out = [
        "/* SPDX-License-Identifier: MIT",
        " * Copyright (C) 2026 Harsh Nikarsa",
        " *",
        " * The X keyboard database, as one array plus a table of paths.",
        " *",
        " * Generated from ports/xkeyboard-config/data/ by user/gen-xkb-data.py.",
        f" * {len(files)} files, {len(blob)} bytes. Do not edit by hand.",
        " */",
        "",
        '#include "xkb-data.h"',
        "",
        "/* The files, concatenated and each NUL-terminated. */",
        "const unsigned char xkb_blob[] =",
    ]
    # Each line is a complete literal, opened and closed. Adjacent literals
    # concatenate, so chunking costs nothing but does keep any single line short
    # enough for a compiler to read comfortably.
    for i in range(0, len(blob), CHUNK):
        out.append('    "' + literal(blob[i : i + CHUNK]) + '"')
    out.append("    ;")
    out.append(f"const unsigned int xkb_blob_len = {len(blob)};")
    out.append("")
    out.append(f"const struct xkb_file xkb_files[{len(entries)}] = {{")
    for name, off, length in entries:
        # The name is escaped the C way rather than the shell way: a path with a
        # quote in it would otherwise become a different string than the file it
        # names.
        esc = name.replace("\\", "\\\\").replace('"', '\\"')
        out.append(f'    {{ "{esc}", {off}, {length} }},')
    out.append("};")
    out.append(f"const unsigned int xkb_file_count = {len(entries)};")
    out.append("")

    OUT.write_text("\n".join(out))
    print(f"xkb-data: wrote {OUT} ({len(entries)} files, {len(blob)} bytes)")


if __name__ == "__main__":
    main()