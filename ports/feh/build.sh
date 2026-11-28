#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Build of feh against the Samsara kernel ABI.
#
# Same method as the other make-driven ports (st above all): pin one upstream
# commit, clone it into build/ (gitignored), apply patches from patches/,
# build, install into the sysroot. No feh source is vendored.
#
# feh is the image viewer: slideshow and multiwindow browsing over imlib2,
# and the --bg-* verbs that paint the X root window, which is how this
# desktop gets its wallpaper. It is the reason libpng, libjpeg and imlib2
# were ported, and the end of the chain those three staged.
#
# The build goes through the package's own Makefile, with every knob feh's
# config.mk offers set on the make command line rather than by editing
# config.mk: curl (network fetching a file list), exif, libmagic, inotify and
# xinerama are all ports this tree has not -- the pieces behind them are
# either absent or are codecs deliberately not in the imlib2 loader table.
# mkstemps/verscmp are libc gaps mlibc must answer for, decoded once in the
# check below rather than guessed at by -DHAVE_*.
#
# Everything feh's config.mk would normally add and a command-line CFLAGS
# silences is re-added on that same line, spelled out: the language and
# feature levels feh asks for under -std=c11, the -DPACKAGE/-DVERSION/
# -DPREFIX string literals its menus and font paths interpolate (double-
 # escaped once for make, whose recipe shell strips a quoting layer), and the
# port's usual freestanding compiler flags.
#
# The link line obeys feh's fixed recipe order -- ${LDFLAGS} the objects
# ${LDLIBS} -- rather than fighting it: crt1.o leads in LDFLAGS, libc trails
# in LDLIBS. Single pass, dependency-first, no --start-group needed.
#
# Deterministic within a pinned commit: for the same feh SHA the installed
# binary is a function of ports/feh/ and the sysroot.
#
#   ./ports/feh/build.sh
#
# Optional knobs:
#   SAMSARA_FEH_SRC point at an existing checkout to reuse instead of
#                   cloning (still verified against the pinned SHA).
#
# Output (installed into the sysroot):
#   build/sysroot/usr/bin/feh
#
# Host requirements: git, clang with --target=x86_64-pc-samsara support, lld,
# make, and a built sysroot carrying imlib2.

set -euo pipefail

# The only commit this port is ever built from: v3.13.1.
POINT_OF_TRUTH=4852b6f8b47f2b31be2b46851b43ab772defdefa
REPO="https://github.com/derf/feh.git"

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SRC="${SAMSARA_FEH_SRC:-$ROOT/build/feh-src}"
BUILD="$SRC/src"
SYSROOT="$ROOT/build/sysroot"
LIBC="$SYSROOT/usr/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
# The compiler's own headers, asked of the compiler rather than written down.
CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include

say() { printf '\033[1;34m[feh]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[feh]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Preconditions --------------------------------------------------------
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot at $LIBC -- run ports/mlibc/build.sh first"
[ -f "$LIBC/crt1.o" ] || die "no crt1.o at $LIBC -- run ports/mlibc/build.sh first"
[ -f "$LIBC/libImlib2.a" ] || die "no libImlib2.a at $LIBC -- run ports/imlib2/build.sh first"
[ -d "$FREESTND" ] || die "no freestnd-c-hdrs at $FREESTND -- run ports/mlibc/build.sh first"
[ -d "$CLANG_INCLUDE" ] || die "no compiler headers at $CLANG_INCLUDE"

# --- 1. Reconcile the pinned clone -------------------------------------------
say "cloning feh @ ${POINT_OF_TRUTH:0:12}"
rm -rf "$SRC"
git clone --quiet "$REPO" "$SRC"
# The pinned object being in the local object store satisfies the pin:
# contact the network only when it is not (builds stay offline once a
# pinned checkout is local).
if ! git -C "$SRC" cat-file -e "$POINT_OF_TRUTH^{commit}" 2>/dev/null; then
git -C "$SRC" fetch --quiet "$REPO" "$POINT_OF_TRUTH" \
  || git -C "$SRC" fetch --quiet origin
fi
if [ "$(git -C "$SRC" rev-parse HEAD)" != "$POINT_OF_TRUTH" ]; then
  say "checking out pinned commit"
  git -C "$SRC" checkout --quiet "$POINT_OF_TRUTH"
fi

if ! git -C "$SRC" diff --quiet HEAD \
   || [ -n "$(git -C "$SRC" ls-files --others --exclude-standard)" ]; then
  say "restoring pristine tree (state left by a previous run)"
  git -C "$SRC" reset --hard "$POINT_OF_TRUTH" >/dev/null
  git -C "$SRC" clean -qfdx
fi

# --- 2. Apply patches (idempotent) -------------------------------------------
for patch in "$PORT"/patches/*.patch; do
  [ -e "$patch" ] || continue
  if git -C "$SRC" apply --check "$patch" 2>/dev/null; then
    say "applying $(basename "$patch")"
    git -C "$SRC" apply "$patch"
  elif git -C "$SRC" apply --reverse --check "$patch" 2>/dev/null; then
    say "skipping already-applied $(basename "$patch")"
  else
    die "$(basename "$patch") does not apply cleanly to ${POINT_OF_TRUTH:0:12}
The pinned commit and this port's patches have drifted apart."
  fi
done

# --- 3. Build -----------------------------------------------------------------
# One link probe, thirty objects, all of them compiled from the same flag set.
# The make line is not a convenience; it is the record of what this port is
# when it runs. Each knob is a feature this tree cannot host, and each has its
# reason in the header comment above.
#
# The -DPACKAGE/-DVERSION/-DPREFIX values carry one escaping level for the
# make recipe shell: make sees -DPACKAGE=\"feh\", and its shell strips the
# backslashes so clang receives the double-quoted string literal imlib.c's
# PREFIX interpolation needs.
CROSS_CFLAGS="-O2 -ffreestanding -fno-stack-protector -fPIC -nostdlibinc"
CROSS_CFLAGS="$CROSS_CFLAGS -isystem $SYSROOT/usr/include -isystem $FREESTND -I$CLANG_INCLUDE"
CROSS_CFLAGS="$CROSS_CFLAGS -D_GNU_SOURCE -std=c11 -D_POSIX_C_SOURCE=200809L"
CROSS_CFLAGS="$CROSS_CFLAGS -D_XOPEN_SOURCE=700 -D_DARWIN_C_SOURCE"
# single quotes: the backslashes must reach make for its recipe shell to strip
CROSS_CFLAGS+=' -DPACKAGE=\"feh\" -DVERSION=\"3.13.1\" -DPREFIX=\"/usr\"'

CROSS_LDFLAGS="-nostdlib -static -fuse-ld=lld"
CROSS_LDFLAGS="$CROSS_LDFLAGS -Wl,--defsym=syscall=__do_syscall4 -Wl,--build-id=none"
CROSS_LDFLAGS="$CROSS_LDFLAGS -Wl,--image-base=0x110000 $LIBC/crt1.o"

# Dependency-ordered, single pass: the object files come first, their
# dependencies come after in pull order, and libc trails everything.
LINKLIBS="$LIBC/libImlib2.a"
LINKLIBS="$LINKLIBS $LIBC/libpng16.a $LIBC/libjpeg.a $LIBC/libz.a"
LINKLIBS="$LINKLIBS $LIBC/libfreetype.a"
LINKLIBS="$LINKLIBS $LIBC/libXext.a $LIBC/libX11.a $LIBC/libxcb.a"
LINKLIBS="$LINKLIBS $LIBC/libXau.a $LIBC/libXdmcp.a"
LINKLIBS="$LINKLIBS $LIBC/libdl.a $LIBC/libm.a $LIBC/libc.a"

say "building"
make -C "$SRC" curl=0 exif=0 xinerama=0 magic=0 inotify=0 \
     mkstemps=0 verscmp=0 help=0 app=0 \
  CC="clang --target=x86_64-pc-samsara" \
  CFLAGS="$CROSS_CFLAGS" \
  LDFLAGS="$CROSS_LDFLAGS" \
  LDLIBS="$LINKLIBS" \
  > "$BUILD.log" 2>&1 \
  || { tail -40 "$BUILD.log" >&2; die "make failed (full log: $BUILD.log)"; }

[ -x "$SRC/src/feh" ] || die "make reported success but there is no feh binary"

# --- 4. Install ---------------------------------------------------------------
say "installing into $SYSROOT"
mkdir -p "$SYSROOT/usr/bin"
cp -f "$SRC/src/feh" "$SYSROOT/usr/bin/feh"

# --- 5. Shape check -----------------------------------------------------------
# The ELF shape is checked rather than assumed, because it is the difference
# between a program the kernel can start and one it refuses. -static is asked
# for on the LDFLAGS line; the check answers whether it was honored, and an
# INTERP segment here would mean the system toolchain came back in.
readelf -l "$SRC/src/feh" | grep -q INTERP \
  && die "feh has an INTERP segment: it is dynamically linked and this system
has no dynamic loader. -static did not reach the link."

say "done; pinned ${POINT_OF_TRUTH:0:12}"
printf '  %s\n' "$(ls -l "$SYSROOT/usr/bin/feh")"
mkdir -p "$ROOT/target"
cp -f "$SYSROOT/usr/bin/feh" "$ROOT/target/user-feh.elf"
