#!/usr/bin/env bash
#
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Reproducible build of bsddialog (the BSD-licensed dialog(1)) against the
# Samsara kernel ABI.
#
# The same method NBD/coresoftware/mlibc/build.sh uses: pin one upstream
# commit, clone it into build/ (gitignored), apply patches from patches/, and
# print a fingerprint. No source is vendored.
#
# Upstream's own Makefiles are BSD make and produce a shared libbsddialog.so;
# this system has no dynamic loader, so this port does not invoke them. The
# build rules live in this port's Makefile and compile the pinned sources
# straight out of the clone -- a static libbsddialog.a for the sysroot and the
# bsddialog(1) utility as a static-PIE program image.
#
# Everything this port needs lives in this directory:
#   build.sh              this script
#   Makefile              the build rules (replace upstream's bmake/.so build)
#   patches/              patches applied on top of the pinned commit (may be
#                         empty; the loop below tolerates an absent directory)
#   README.md             what was changed and why
#
# Dependencies: NBD/coresoftware/mlibc (the libc) and NBD/coresoftware/
# netbsd-curses (curses.h + libcurses.a + libterminfo.a). bsddialog includes
# <curses.h>, which netbsd-curses installs under exactly that name.
#
# Outputs:
#   build/sysroot/usr/include/{bsddialog.h,bsddialog_theme.h,bsddialog_progressview.h}
#   build/sysroot/usr/lib/x86_64-pc-samsara/libbsddialog.a
#   target/user-bsddialog.elf
#
# Host requirements: git, clang with --target=x86_64-pc-samsara support,
# llvm-ar/llvm-ranlib.

set -euo pipefail

POINT_OF_TRUTH=c2ab2d8113b596d525cca035c08b830ff9c6bacc
REPO="https://gitlab.com/alfix/bsddialog.git"

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../../.." && pwd)"
SRC="${SAMSARA_BSDDIALOG_SRC:-$ROOT/build/bsddialog-src}"
BUILD="$ROOT/build/bsddialog-build"
SYSROOT="$ROOT/build/sysroot"
LIBC="$SYSROOT/usr/lib/x86_64-pc-samsara"

say() { printf '\033[1;34m[bsddialog]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[bsddialog]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Preconditions --------------------------------------------------------
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot at $LIBC -- run NBD/coresoftware/mlibc/build.sh first"
[ -f "$LIBC/libcurses.a" ] || die "no libcurses.a at $LIBC -- run NBD/coresoftware/netbsd-curses/build.sh first"
[ -f "$SYSROOT/usr/include/curses.h" ] || die "no curses.h in the sysroot -- run NBD/coresoftware/netbsd-curses/build.sh first"

# --- 1. Reconcile the pinned clone -------------------------------------------
if [ ! -d "$SRC/.git" ]; then
  if [ -n "${SAMSARA_BSDDIALOG_SRC:-}" ]; then
    die "SAMSARA_BSDDIALOG_SRC=$SRC is not a git checkout"
  fi
  say "cloning bsddialog @ ${POINT_OF_TRUTH:0:12}"
  rm -rf "$SRC"
  # Shallow: one commit, one tree -- the pin. The full history is upstream's,
  # not ours, and on a slow network it is the difference between minutes and
  # seconds. A server that refuses fetch-by-SHA falls back to a full fetch.
  git init -q "$SRC"
  git -C "$SRC" fetch --quiet --depth 1 "$REPO" "$POINT_OF_TRUTH" \
    || git -C "$SRC" fetch --quiet "$REPO"
fi

# The pinned object being in the local object store satisfies the pin:
# contact the network only when it is not (builds stay offline once a
# pinned checkout is local).
if ! git -C "$SRC" cat-file -e "$POINT_OF_TRUTH^{commit}" 2>/dev/null; then
  git -C "$SRC" fetch --quiet --depth 1 "$REPO" "$POINT_OF_TRUTH" \
    || git -C "$SRC" fetch --quiet "$REPO"
fi
if [ "$(git -C "$SRC" rev-parse HEAD)" != "$POINT_OF_TRUTH" ]; then
  say "checking out pinned commit"
  git -C "$SRC" checkout --quiet "$POINT_OF_TRUTH"
fi

# Roll back residue from a previous run so re-running is idempotent.
if ! git -C "$SRC" diff --quiet HEAD; then
  say "restoring pristine tree (state left by a previous run)"
  git -C "$SRC" reset --hard "$POINT_OF_TRUTH"
  git -C "$SRC" clean -qfd
fi
dirty="$(git -C "$SRC" status --porcelain || true)"
if [ -n "$dirty" ]; then
  die "bsddialog tree is not byte-identical to the pinned commit -- refusing to build:
$dirty"
fi

# --- 2. Apply patches (idempotent) --------------------------------------------
mkdir -p "$PORT/patches"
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

# --- 3. Build ------------------------------------------------------------------
say "building (freestanding clang, static)"
rm -rf "$BUILD"
make -f "$PORT/Makefile" \
  BSDDIALOG_SRC="$SRC" \
  BSDDIALOG_BUILD="$BUILD" \
  SYSROOT="$SYSROOT" \
  LIBC="$LIBC" \
  --no-print-directory

# --- 4. Install ------------------------------------------------------------------
say "installing into the sysroot"
make -f "$PORT/Makefile" install \
  BSDDIALOG_SRC="$SRC" \
  BSDDIALOG_BUILD="$BUILD" \
  SYSROOT="$SYSROOT" \
  LIBC="$LIBC" \
  --no-print-directory

cp "$BUILD/bsddialog.elf" "$ROOT/target/user-bsddialog.elf"

# --- 5. Report -------------------------------------------------------------------
say "done; pinned ${POINT_OF_TRUTH} at $SRC"
ls -l "$ROOT/target/user-bsddialog.elf" | sed 's/^/  /'
say "reproducibility fingerprint:"
sha256sum "$ROOT/target/user-bsddialog.elf" | sed 's/^/  /'
