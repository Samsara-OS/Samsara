#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
"""Generate user/font-data.c from the installed fonts and the search that finds them.

Two things have to exist on the running machine before any scalable font client
can draw anything, and neither is a library:

  * font *files*, because fontconfig resolves a name by looking at files, and
    this system had none -- the only fonts it had were `fixed` and `cursor`,
    compiled into the display server and served over the core font protocol,
    which is a different mechanism and cannot be handed to a font client that
    rasterises a glyph itself;
  * a configuration file, because fontconfig reads one. Without it, it falls
    back to a compiled-in default that does not know where this system's fonts
    are, which is a font search that finds nothing and reports nothing.

There is no filesystem image here -- `init` builds the namespace one `write` at a
time at boot -- so both have to be carried in a program image and written out
from there, which is what this script's output is for.

Run `./ports/freefont/build.sh` first: this reads what that installed, and does
not fetch anything itself. A generator that fetched its own input would make the
result depend on the network rather than on the tree.

The output is a build output: `.gitignore` carries it and the Makefile
regenerates before anything compiles against it, so a fresh tree builds the
same bytes from the tree alone. Regenerate by hand with

    ./user/gen-font-data.py

after changing ports/freefont or the configuration below.
"""

import pathlib
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent
FONTDIR = ROOT / "build" / "sysroot" / "usr" / "share" / "fonts" / "freefont"

# The bold cuts are here because a terminal asks for them, and asking for one that
# is not there does not fall back to the regular face: `st` compares the weight it
# requested with the weight it was given, finds they differ, and from then on
# replaces the foreground colour of *every bold run* with its `defaultattr`
# palette entry. In the configuration this system ships that entry is index 11,
# which is "yellow" -- so a program's bold dark-blue logo comes out bold and
# yellow, and the only evidence anywhere is one line at the terminal's start-up
# saying "font weight does not match".
#
# So the faces a program can ask for by weight are not decoration here. They are
# what keeps the colour a program asked for being the colour it gets.
FONTS = {
    "FreeMono.otf": "/usr/share/fonts/freefont/FreeMono.otf",
    "FreeMonoBold.otf": "/usr/share/fonts/freefont/FreeMonoBold.otf",
    "FreeSans.otf": "/usr/share/fonts/freefont/FreeSans.otf",
    "FreeSansBold.otf": "/usr/share/fonts/freefont/FreeSansBold.otf",
    "FreeSerif.otf": "/usr/share/fonts/freefont/FreeSerif.otf",
    "FreeSerifBold.otf": "/usr/share/fonts/freefont/FreeSerifBold.otf",
}


FONTCONFIG_PATH = "/etc/fonts/fonts.conf"

FONTCONF = """<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<!--
  The font search, told what this system has.

  Three faces, and the whole of the configuration is naming which is which:
  FreeMono for anything fixed-width, FreeSans for anything not, FreeSerif for
  anything that wants serifs. That is not a preference; it is what the three
  faces are for, and leaving the names unmapped means every request is answered
  by the synthesiser below or by nothing at all.

  Two things in here are not defaults.

  `<cachedir>` is where the index is written. It is a file, not a directory that
  is scanned: fontconfig creates it and writes one file per scanned directory.
  Leaving it unset puts the cache somewhere fontconfig chose at run time, and
  "somewhere fontconfig chose" is a path whose parent may not exist, and a
  cache write that fails is not an error, it is a font search redone on every
  single call.

  `<font_synthesize>false</font_synthesize>` turns off invented fonts. fontconfig
  answers a request for a family it does not have by taking the nearest match and
  stretching it. Here there are three faces, and a request for anything else is a
  request for a family that does not exist, so the honest answer is that it does
  not exist, and a client that draws a squashed version of a different
  letterform and calls it the right one is worse than a client that says no.

  There is no `<include>` of the distribution's conf.d and no cache of user
  preferences: three fonts, one screen, and nothing to remember.
-->
<fontconfig>
  <dir>/usr/share/fonts</dir>
  <cachedir>/var/cache/fontconfig</cachedir>

@@ALIASES@@

  <!-- Not fixed-width. Serif last, so a generic request with no family in it
       lands on the sans face, which is the convention every desktop uses. -->
@@ALIASES@@

@@ALIASES@@

  <!--
    A weak prepend, for everything the three blocks above did not name.

    `binding="weak"` means "put this first, but only if nothing stronger says
    otherwise", which is the whole of what is wanted here: a request for a family
    that does not exist here becomes a list in which the family that does exist is
    first, and fontconfig takes it. Without this the synthesiser's own fallback
    answers, which is the squashed different letterform.

    A substitution on the whole pattern rather than an alias on the name, because
    a request does not arrive as a bare family name: it arrives with a size, a
    weight and a slant attached, and an alias applies to the name and leaves the
    rest of the request to fail on its own.
  -->
  <match target="pattern">
    <edit name="family" mode="prepend_first" binding="weak">
      <string>FreeSans</string>
    </edit>
  </match>

  <match target="font">
    <edit name="font_synthesize" mode="assign">
      <bool>false</bool>
    </edit>
  </match>

  <!--
    Rendering goes through the server's picture and glyph extensions.

    libXft asks for RENDER, and glyphs through the glyph extension, when both are
    present. The display server implements both, and asking for them is what makes
    text antialiased in a way a core font cannot be: a glyph arrives as a mask the
    server blends, rather than as a rectangle of set pixels the client blits one at
    a time.

    An assertion rather than a fallback: if either extension ever stops being
    offered, the failure to find them should be a request that fails, not a path
    that quietly produces something different.
  -->
  <match target="font">
    <edit name="render" mode="assign">
      <bool>true</bool>
    </edit>
    <edit name="embeddedbitmap" mode="assign">
      <bool>false</bool>
    </edit>
  </match>
</fontconfig>
"""
# One `<match>` per name, not one `<match>` holding every name.
#
# A `<test>` that carries more than one `<string>` is not a list of alternatives;
# fontconfig takes the first and says so: "Having multiple values in <test> isn't
# supported and may not work as expected". Written the other way, `mono`, `fixed`
# and `6x13` would all be silently unanswered, every request for them would fall
# through to the weak prepend below, and a request for a monospace face would be
# answered with the sans one.
def _aliases(family, names):
    blocks = []
    for name in names:
        blocks.append(
            '  <match target="pattern">\n'
            '    <test name="family" qual="any">\n'
            '      <string>%s</string>\n'
            '    </test>\n'
            '    <edit name="family" mode="assign" binding="strong">\n'
            '      <string>%s</string>\n'
            '    </edit>\n'
            '  </match>\n' % (name, family))
    return "".join(blocks)


FONTCONF = FONTCONF.replace("@@ALIASES@@", "".join([
    _aliases("FreeMono", ["monospace", "mono", "fixed", "terminal",
                          "6x13", "7x13", "9x15", "6x13B"]),
    _aliases("FreeSans", ["sans-serif", "sans", "helvetica", "arial",
                          "verdana", "dialog", "ui"]),
    _aliases("FreeSerif", ["serif", "times", "times new roman", "georgia"]),
]))



def c_string(text):
    """A C string literal, with every byte escaped.

    The octal escapes are deliberate. A raw quote would end the literal, and the
    text being carried is XML full of them.
    """
    return '"%s"' % "".join(
        "\\%03o" % b if (b < 0x20 or b >= 0x7F or b in (0x22, 0x5C)) else chr(b)
        for b in text.encode()
    )


def c_bytes(data, per_line=70):
    """A C string literal, one source line per `per_line` bytes.

    The octal escapes are deliberate. A raw newline in the middle of a literal is
    legal C but makes the generated file unreadable, and a raw quote would end it
    -- and the file being carried is a font, which contains both by accident.
    """
    lines = []
    for i in range(0, len(data), per_line):
        chunk = data[i:i + per_line]
        body = "".join(
            "\\%03o" % b if (b < 0x20 or b >= 0x7F or b in (0x22, 0x5C)) else chr(b)
            for b in chunk
        )
        lines.append('    "%s"' % body)
    return "\n".join(lines)


def symbol(name):
    return "font_" + name.replace(".", "_")


def main():
    missing = [n for n in sorted(FONTS) if not (FONTDIR / n).is_file()]
    if missing:
        sys.exit(
            "%s: %s not there.\nRun ./ports/freefont/build.sh first: this reads what\n"
            "that installed rather than fetching anything itself."
            % (FONTDIR, ", ".join(missing))
        )

    faces = []
    for name in sorted(FONTS):
        data = (FONTDIR / name).read_bytes()
        # The OpenType signature. A hash of the wrong file matches itself
        # perfectly, and a truncated archive looks exactly like a font that is not
        # a font.
        #
        # A TrueType build of the same font would be accepted by a check for
        # 00010000 and would then produce no glyphs at all, which is worse than
        # refusing it: see ports/freefont/build.sh.
        if data[:4] != b"OTTO":
            sys.exit("%s does not begin with OTTO; that is not an OpenType font with "
                     "CFF outlines." % (FONTDIR / name))
        faces.append((FONTS[name], data))

    conf = FONTCONF.encode()
    if b"\0" in conf:
        sys.exit("the font configuration has a NUL in it")

    total = sum(len(d) for _, d in faces)

    out = []
    out.append(
        "/* SPDX-License-Identifier: MIT\n"
        " * Copyright (C) 2026 Harsh Nikarsa\n"
        " *\n"
        " * The system fonts, and the search that finds them, as arrays.\n"
        " *\n"
        " * Generated from the fonts ports/freefont installed, and from the\n"
        " * configuration in user/gen-font-data.py, by that script.\n"
        " * %d bytes of font, %d bytes of configuration. Do not edit by hand.\n"
        " */\n\n"
        '#include "font-data.h"\n\n'
        "/* Where init writes the font search that points at them. */\n"
        "const char fontconfig_path[] = %s;\n"
        "const char fontconfig_blob[] =\n%s;\n\n"
        "const unsigned int fontconfig_length = %d;\n\n"
        % (total, len(conf), c_string(FONTCONFIG_PATH), c_bytes(conf), len(conf))
    )
    # The faces first, then the table that names them.
    #
    # Not a style choice: C has no forward reference for an object at file scope,
    # and the table's entries are pointers to the arrays. Written the other way
    # round it is
    #
    #     error: use of undeclared identifier 'font_FreeMono_ttf'
    #
    # for a file that is in the same directory, in the same compilation, in the
    # same variable block.
    for path, data in faces:
        out.append("/* %s */\nconst unsigned char %s[] =\n%s;\n\n"
                   % (path, symbol(path.rsplit("/", 1)[1]), c_bytes(data)))
    out.append("/* Where each of them goes. */\nconst struct samsara_font samsara_fonts[] = {\n")
    for path, data in faces:
        out.append("    {\n        %s,\n        %s,\n        %d,\n    },\n"
                   % (c_string(path), symbol(path.rsplit("/", 1)[1]), len(data)))
    out.append("};\n\n")
    out.append("const unsigned int samsara_font_count =\n"
               "    sizeof(samsara_fonts) / sizeof(samsara_fonts[0]);\n")

    (HERE / "font-data.c").write_text("".join(out))

    (HERE / "font-data.h").write_text(
        "/* SPDX-License-Identifier: MIT\n"
        " * Copyright (C) 2026 Harsh Nikarsa\n"
        " *\n"
        " * Generated by user/gen-font-data.py. Do not edit by hand.\n"
        " */\n\n"
        "#ifndef FONT_DATA_H\n"
        "#define FONT_DATA_H\n\n"
        "/* Where `init` writes the font search that points at the fonts. */\n"
        "extern const char fontconfig_path[];\n"
        "extern const char fontconfig_blob[];\n"
        "extern const unsigned int fontconfig_length;\n\n"
        "/* One face: where it goes, and the bytes that go there. */\n"
        "struct samsara_font {\n"
        "    const char* path;\n"
        "    const unsigned char* bytes;\n"
        "    unsigned int length;\n"
        "};\n\n"
        "extern const struct samsara_font samsara_fonts[];\n"
        "extern const unsigned int samsara_font_count;\n\n"
        "#endif\n"
    )
    print("wrote %s (%d bytes of font in %d faces, %d bytes of configuration)"
          % (HERE / "font-data.c", total, len(faces), len(conf)))
    return 0


sys.exit(main())
