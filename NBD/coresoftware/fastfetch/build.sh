#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Build of fastfetch against the Samsara kernel ABI.
#
# The method is the one NBD/coresoftware/mlibc/build.sh, NBD/coresoftware/fbterm/build.sh and
# NBD/coresoftware/busybox/build.sh use, deliberately: pin one upstream commit, clone it
# into build/ (gitignored), apply patches from patches/, build with the port's
# own rules, print a fingerprint. No fastfetch source is vendored.
#
# fastfetch builds with CMake, so unlike fbterm there is nothing to replace
# here: the build system that ships upstream is the one used. It is driven by
# samsara.toolchain.cmake and by the flags in build.sh, both of which live in
# this directory, so the input to the build is still exactly "pinned commit +
# patches + this directory".
#
# Everything this port needs lives in this directory:
#   build.sh                  this script
#   samsara.toolchain.cmake   the CMake cross-compilation file
#   module-config             which modules and features are built, and why
#   patches/                  patches applied on top of the pinned commit
#   include/                  headers this libc lacks, supplied by the port
#   README.md                 what was changed and why
#
# Deterministic within a pinned commit: for the same fastfetch SHA the output
# binary is a function of ports/fastfetch/ and the sysroot alone.
#
#   ./NBD/coresoftware/fastfetch/build.sh
#
# Optional knobs:
#   SAMSARA_FASTFETCH_SRC   point at an existing fastfetch checkout to reuse
#                           instead of cloning (still verified against the
#                           pinned SHA).
#
# Output:
#   build/fastfetch-build/fastfetch
#   target/user-fastfetch.elf
#   target/fastfetch-config.jsonc
#
# Host requirements: git, cmake, ninja, clang with --target=x86_64-pc-samsara
# support, lld, and a built mlibc sysroot (run NBD/coresoftware/mlibc/build.sh first).

set -euo pipefail

# The only commit this port is ever built from.
POINT_OF_TRUTH=3a069b2331ffdd5d4dab7410fb55562293ec56e1
FASTFETCH_REPO="https://github.com/fastfetch-cli/fastfetch.git"

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../../.." && pwd)"
FASTFETCH_SRC="${SAMSARA_FASTFETCH_SRC:-$ROOT/build/fastfetch-src}"
FASTFETCH_BUILD="$ROOT/build/fastfetch-build"
SYSROOT="$ROOT/build/sysroot"
LIBC="$SYSROOT/usr/lib/x86_64-pc-samsara"
LIBMLIBC="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
TARGET="$ROOT/target"

say() { printf '\033[1;34m[fastfetch]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[fastfetch]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Preconditions --------------------------------------------------------
# Before anything is cloned, so a missing sysroot fails in a second rather than
# after a network round trip.
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot at $LIBC -- run NBD/coresoftware/mlibc/build.sh first"
[ -f "$LIBC/crt1.o" ] || die "no crt1.o at $LIBC -- run NBD/coresoftware/mlibc/build.sh first"
[ -d "$LIBMLIBC" ] || die "no freestnd-c-hdrs at $LIBMLIBC -- run NBD/coresoftware/mlibc/build.sh first"

# --- 1. Reconcile the pinned clone -------------------------------------------
if [ ! -d "$FASTFETCH_SRC/.git" ]; then
  if [ -n "${SAMSARA_FASTFETCH_SRC:-}" ]; then
    die "SAMSARA_FASTFETCH_SRC=$FASTFETCH_SRC is not a git checkout"
  fi
  say "cloning fastfetch @ ${POINT_OF_TRUTH:0:12}"
  rm -rf "$FASTFETCH_SRC"
  # Shallow: one commit, one tree -- the pin. The full history is upstream's,
  # not ours, and on a slow network it is the difference between minutes and
  # seconds. A server that refuses fetch-by-SHA falls back to a full fetch.
  git init -q "$FASTFETCH_SRC"
  git -C "$FASTFETCH_SRC" fetch --quiet --depth 1 "$FASTFETCH_REPO" "$POINT_OF_TRUTH" \
    || git -C "$FASTFETCH_SRC" fetch --quiet "$FASTFETCH_REPO"
fi

# The pinned object being in the local object store satisfies the pin:
# contact the network only when it is not (builds stay offline once a
# pinned checkout is local).
if ! git -C "$FASTFETCH_SRC" cat-file -e "$POINT_OF_TRUTH^{commit}" 2>/dev/null; then
  git -C "$FASTFETCH_SRC" fetch --quiet --depth 1 "$FASTFETCH_REPO" "$POINT_OF_TRUTH" \
    || git -C "$FASTFETCH_SRC" fetch --quiet "$FASTFETCH_REPO"
fi
if [ "$(git -C "$FASTFETCH_SRC" rev-parse HEAD)" != "$POINT_OF_TRUTH" ]; then
  say "checking out pinned commit"
  git -C "$FASTFETCH_SRC" checkout --quiet "$POINT_OF_TRUTH"
fi

# Roll back residue from a previous run so re-running is idempotent, then refuse
# to build a tree that is not the pinned commit plus our patches. Silently
# building a modified tree is how a port stops being reproducible.
if ! git -C "$FASTFETCH_SRC" diff --quiet HEAD; then
  say "restoring pristine tree (state left by a previous run)"
  git -C "$FASTFETCH_SRC" reset --hard "$POINT_OF_TRUTH"
  git -C "$FASTFETCH_SRC" clean -qfd
fi

# --- 2. Apply patches (idempotent) -------------------------------------------
for patch in "$PORT"/patches/*.patch; do
  [ -e "$patch" ] || continue
  if git -C "$FASTFETCH_SRC" apply --check "$patch" 2>/dev/null; then
    say "applying $(basename "$patch")"
    git -C "$FASTFETCH_SRC" apply "$patch"
  elif git -C "$FASTFETCH_SRC" apply --reverse --check "$patch" 2>/dev/null; then
    say "skipping already-applied $(basename "$patch")"
  else
    die "$(basename "$patch") does not apply cleanly to ${POINT_OF_TRUTH:0:12}
The pinned commit and this port's patches have drifted apart."
  fi
done

# Patches may add tracked files, so check for untracked residue only after they
# are in. The build/ products CMake writes are not drift: they live in
# $FASTFETCH_BUILD, outside the source tree, and this source tree is expected to
# stay clean.
untracked="$(git -C "$FASTFETCH_SRC" ls-files --others --exclude-standard || true)"
if [ -n "$untracked" ]; then
  die "fastfetch tree has untracked files -- refusing to build:
$untracked"
fi

# --- 3. Configure --------------------------------------------------------------
# module-config is the port's own record of what is built and what is left out.
# It is sourced rather than written out here so that the reasoning travels with
# the flags: a reviewer comparing it against ports/busybox/config is reading the
# same shape of file.
#
# Nothing that is a fact about *this checkout* is in there. A flag naming a
# sysroot path cannot be moved to another tree, so the paths go in through the
# environment, from variables computed above.
FF_CMAKE_OPTS=()
# shellcheck source=module-config
. "$PORT/module-config"
[ "${#FF_CMAKE_OPTS[@]}" -gt 0 ] || die "module-config set no options -- refusing to configure"

# Exported, not passed with -D, because CMake re-reads the toolchain file inside
# every try_compile and a try_compile does not inherit the outer cache. The
# environment is what reaches it; see the note in samsara.toolchain.cmake.
export FF_SYSROOT="$SYSROOT"
export FF_FREESTND="$LIBMLIBC"
export FF_PORT_INCLUDE="$PORT/include"

rm -rf "$FASTFETCH_BUILD"
mkdir -p "$FASTFETCH_BUILD"

# The static-PIE anchor: `void *__dso_handle = 0;`.
#
# A static-PIE binary still references __dso_handle and no archive defines it,
# because there is no dynamic loader to have defined it. ports/busybox links a
# checked-in support/dso.c for this; ports/fbterm generates one at build time.
# Generated here for the same reason fbterm does it -- it is one line, and a
# checked-in C file whose entire content is a pointer set to zero is a strange
# thing to review.
#
# The zero is not arbitrary. See ports/busybox/support/dso.c: the value has to
# be null, because __dso_handle is compared against itself to identify the main
# program, and a non-zero value would make every dlopen in the process think it
# was being called from the main executable.
export FF_BUILD_DIR="$FASTFETCH_BUILD"
printf 'void *__dso_handle = 0;\n' >"$FF_BUILD_DIR/fastfetch-dso.c"
clang --target=x86_64-pc-samsara -ffreestanding -nostdinc -fno-builtin \
  -c -o "$FF_BUILD_DIR/fastfetch-dso.o" "$FF_BUILD_DIR/fastfetch-dso.c"

say "configuring"
cmake -S "$FASTFETCH_SRC" -B "$FASTFETCH_BUILD" -G Ninja \
  -DCMAKE_TOOLCHAIN_FILE="$PORT/samsara.toolchain.cmake" \
  -DCMAKE_BUILD_TYPE=Release \
  \
  -DBUILD_TESTS=OFF \
  -DBUILD_FLASHFETCH=OFF \
  -DINSTALL_LICENSE=OFF \
  -DBINARY_LINK_TYPE=static \
  -DSET_TWEAK=OFF \
  \
  "${FF_CMAKE_OPTS[@]}" \
  >/dev/null

# --- 4. Build -------------------------------------------------------------------
say "building"
cmake --build "$FASTFETCH_BUILD"

# --- 5. Install ------------------------------------------------------------------
mkdir -p "$TARGET"
# The image ships as user-fastfetch.elf: the rootfs packer (tools/gen-rootfs.py)
# stages every target/user-*.elf into /bin/<name>, and the port's documented
# output (above) is /bin/fastfetch. A bare fastfetch.elf here would never be
# packed and the installed system would have no fastfetch to run.
cp "$FASTFETCH_BUILD/fastfetch" "$TARGET/user-fastfetch.elf"

# The configuration comes with the binary. config.jsonc in this directory is
# the source of truth; it is named target/fastfetch-config.jsonc so that
# gen-rootfs installs it at /etc/fastfetch/config.jsonc like the binary. It used
# to be the reverse: a C string in user/fastfetch-config.c that init wrote at
# boot, which made the configuration part of init's image instead of part of
# fastfetch's port.
cp "$PORT/config.jsonc" "$TARGET/fastfetch-config.jsonc"

say "done; pinned ${POINT_OF_TRUTH} at $FASTFETCH_SRC"
ls -l "$TARGET/user-fastfetch.elf" | sed 's/^/  /'
say "reproducibility fingerprint:"
sha256sum "$TARGET/user-fastfetch.elf" | sed 's/^/  /'