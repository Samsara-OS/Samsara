#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Build of xeyes against the Samsara kernel ABI.
#
# Same method as ports/libxkbfile/build.sh: pin one upstream commit, clone it into
# build/ (gitignored), apply patches from patches/, build with meson, install,
# then check the shape the loader needs. No xeyes source is vendored here.
#
# Everything this port needs lives in this directory:
#   build.sh                  this script
#   samsara.cross-file.in     the meson cross-compilation file, as a template
#   pkg-config-static          pkg-config with --static appended to every query
#   patches/                  patches applied on top of the pinned commit
#   README.md                 what was changed and why
#
# xeyes is the eyes: a pair of eyes that follow the pointer and blink when the
# window manager takes focus away and back. It is the smallest X client here that
# is entirely about *input* rather than output, which makes it the only honest test
# of whether the pointer reaches a client -- the other windows on screen would be
# showing something whether or not a single event was delivered.
#
# It also settles a question the earlier X work left open. twm reparents and
# decorates a window, and xeyes does not ask to be decorated, so between the two
# there is a client that has to be tracked, exposed, redrawn and delivered events
# through a window it does not own. If the eyes move, the whole chain works.
#
# It is here for that reason and not for its entertainment value.
#
# Deterministic within a pinned commit: for the same xeyes SHA the installed
# program is a function of ports/xeyes/ and the sysroot.
#
#   ./ports/xeyes/build.sh
#
# Optional knobs:
#   SAMSARA_XEYES_SRC       point at an existing checkout to reuse instead of
#                           cloning (still verified against the pinned SHA).
#
# Output (installed into the sysroot):
#   build/sysroot/usr/bin/xeyes
#
# Host requirements: git, meson, ninja, clang with --target=x86_64-pc-samsara
# support, lld, and a built mlibc sysroot with ports/xorgproto, ports/libx11,
# ports/libxext, ports/libxt and ports/libxmu already installed.

set -euo pipefail

# The only commit this port is ever built from.
POINT_OF_TRUTH=e26ce19f453020700be482f0f5a93d625254a0e7
XEYES_REPO="https://gitlab.freedesktop.org/xorg/app/xeyes.git"

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SRC="${SAMSARA_XEYES_SRC:-$ROOT/build/xeyes-src}"
BUILD="$ROOT/build/xeyes-build"
SYSROOT="$ROOT/build/sysroot"
LIBC="$SYSROOT/usr/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include

say() { printf '\033[1;34m[xeyes]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[xeyes]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Preconditions --------------------------------------------------------
command -v meson >/dev/null 2>&1 || die "meson not found"
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot at $LIBC -- run ports/mlibc/build.sh first"
[ -f "$LIBC/crt1.o" ] || die "no crt1.o at $LIBC -- run ports/mlibc/build.sh first"
[ -d "$FREESTND" ] || die "no freestnd-c-hdrs at $FREESTND -- run ports/mlibc/build.sh first"
[ -d "$CLANG_INCLUDE" ] || die "no compiler headers at $CLANG_INCLUDE"

# Two directories, because the sysroot keeps `.pc` files in both. Listing only the
# first resolves the protocol packages and fails on libx11, with an error that
# reads like a missing port rather than a half-set search path.
# See ports/libx11/README.md.
check_pc() {
  [ -f "$SYSROOT/usr/share/pkgconfig/$1" ] \
    || [ -f "$LIBC/pkgconfig/$1" ] \
    || die "$1 is not in the sysroot -- run ports/$2/build.sh first"
}
check_pc xproto.pc  xorgproto
check_pc x11.pc    libx11
check_pc xext.pc   libxext
check_pc xt.pc     libxt
check_pc xmu.pc    libxmu
check_pc xi.pc     libxi

# --- 1. Reconcile the pinned clone -------------------------------------------
if [ ! -d "$SRC/.git" ]; then
  if [ -n "${SAMSARA_XEYES_SRC:-}" ]; then
    die "SAMSARA_XEYES_SRC=$SRC is not a git checkout"
  fi
  say "cloning xeyes @ ${POINT_OF_TRUTH:0:12}"
  rm -rf "$SRC"
  git clone --quiet "$XEYES_REPO" "$SRC"
fi

# The pinned object being in the local object store satisfies the pin:
# contact the network only when it is not (builds stay offline once a
# pinned checkout is local).
if ! git -C "$SRC" cat-file -e "$POINT_OF_TRUTH^{commit}" 2>/dev/null; then
git -C "$SRC" fetch --quiet "$XEYES_REPO" "$POINT_OF_TRUTH" \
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
# Three cases, not two: `apply --check` fails both when a patch is applied and
# when it does not apply at all, and reporting both as "already applied" is how a
# patch stops being applied without anyone finding out. See ports/mlibc.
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

# --- 3. Configure ------------------------------------------------------------
# Four settings, each with a reason.
#
#   -Ddefault_library=static
#                       there is no dynamic loader for this build.
#
#   --libdir=/usr/lib/x86_64-pc-samsara
#                       every other port in this tree installs there.
#                       See ports/libx11/README.md.
#
#   -Dxrender=disabled  xeyes draws through plain Xlib calls either way; the
#                       RENDER path only adds an anti-aliased text path for the
#                       version label. Upstream probes for it, and "probe" means
#                       the answer depends on what the build host happens to have.
#
#   -Dpresent=disabled  the same argument, harder: the Present extension is only
#                       usable over an XCB connection with xcb-present, xcb-xfixes
#                       and xcb-damage, and it is not worth deciding at
#                       configure time whether a fourth extension is present. The
#                       eyes are drawn once per event either way; the extension
#                       only changes which path presents the result.
say "configuring (freestanding clang, static)"
rm -rf "$BUILD"
mkdir -p "$BUILD"

CROSS="$BUILD/xorg-cross-file"
sed -e "s|@SAMSARA_LIBDIR@|$LIBC|g" \
    -e "s|@SAMSARA_SYSROOT@|$SYSROOT|g" \
    -e "s|@SAMSARA_FREESTND@|$FREESTND|g" \
    -e "s|@SAMSARA_CLANG_INCLUDE@|$CLANG_INCLUDE|g" \
    -e "s|@SAMSARA_PORT@|$PORT|g" \
  "$PORT/samsara.cross-file.in" > "$CROSS"

export PKG_CONFIG_LIBDIR="$SYSROOT/usr/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"

meson setup "$BUILD/_m" "$SRC" \
  --cross-file "$CROSS" \
  --prefix=/usr \
  --libdir=/usr/lib/x86_64-pc-samsara \
  -Ddefault_library=static \
  -Dxrender=disabled \
  -Dpresent=disabled \
  -Dbuildtype=release

# --- 4. Build and install ----------------------------------------------------
say "building"
meson compile -C "$BUILD/_m"

# DESTDIR rather than a prefix into the sysroot: the prefix is baked into every
# consumer's search path, and rewriting it makes the sysroot self-referential.
say "installing into $SYSROOT"
DESTDIR="$SYSROOT" meson install -C "$BUILD/_m" --no-rebuild >/dev/null

binary="$SYSROOT/usr/bin/xeyes"
[ -x "$binary" ] || die "xeyes was not installed to $binary"

# --- 5. Check the shape the loader needs -------------------------------------
# A program is a link and then it is a run, and a run is not something a build
# script can do: the binary is for this machine's kernel. So what is verified is
# the shape the loader requires -- an ET_EXEC image with no INTERP, because there
# is no dynamic loader here and an image that asks for one is refused with "Exec
# format error" for a program that is in fact complete.
readelf -l "$binary" | grep -q INTERP \
  && die "xeyes has an INTERP segment: it is dynamically linked and this system
has no dynamic loader. -static did not reach the link."
readelf -h "$binary" | grep -q "Type: *EXEC" \
  || die "xeyes is not an ET_EXEC image.
The kernel's ELF loader takes fixed load addresses; a position-independent
executable asks for an address it has not been given."

say "installed xeyes, $(wc -c <"$binary" | tr -d ' ') bytes, and the loader will take it"mkdir -p "$ROOT/target"
cp -f "$binary" "$ROOT/target/user-xeyes.elf"
