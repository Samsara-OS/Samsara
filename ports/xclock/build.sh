#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Build of xclock against the Samsara kernel ABI.
#
# Same method as ports/libx11/build.sh: pin one upstream commit, clone it into
# build/ (gitignored), apply patches from patches/, build with the package's own
# build system, install into the sysroot, and then link a real consumer against
# the result. No upstream source is vendored here.
#
# The clock, with an analog face and a digital one, and the options panel a
# version of this has had since 1994.
#
# The first program here built out of a widget set rather than out of a protocol:
# its options window is Athena widgets, so libXaw7 is a requirement and not a
# convenience.
#
#   ./ports/xclock/build.sh
#
# Optional knobs:
#   SAMSARA_XCLOCK_SRC   point at an existing checkout to reuse instead of
#                       cloning (still verified against the pinned SHA).
#
# Host requirements: git, autoconf, automake, libtool, make, pkg-config, clang
# with --target=x86_64-pc-samsara support, lld, and a built mlibc sysroot.

set -euo pipefail

# The only commit this port is ever built from.
POINT_OF_TRUTH=a924be78686211bb1d3a04e8fdd37923be9dd540
REPO="https://gitlab.freedesktop.org/xorg/app/xclock.git"

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SRC="${SAMSARA_XCLOCK_SRC:-$ROOT/build/xclock-src}"
BUILD="$ROOT/build/xclock-build"
SYSROOT="$ROOT/build/sysroot"
LIBC="$SYSROOT/usr/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
ACLOCAL_DIR="$ROOT/build/xorg-aclocal/share/aclocal"

say() { printf '\033[1;34m[xclock]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[xclock]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Preconditions --------------------------------------------------------
command -v autoreconf >/dev/null 2>&1 || die "autoreconf not found"
command -v libtool >/dev/null 2>&1 || die "libtool not found"
command -v pkg-config >/dev/null 2>&1 || die "pkg-config not found"
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot at $LIBC -- run ports/mlibc/build.sh first"
[ -f "$LIBC/crt1.o" ] || die "no crt1.o at $LIBC -- run ports/mlibc/build.sh first"
[ -d "$FREESTND" ] || die "no freestnd-c-hdrs at $FREESTND -- run ports/mlibc/build.sh first"
[ -f "$ACLOCAL_DIR/xorg-macros.m4" ] || \
  die "no xorg-macros at $ACLOCAL_DIR -- run ports/xorg-macros/build.sh first"

# Each dependency is checked where pkg-config will look for it, which is two
# directories -- see ports/libxcb's README on why listing only the first is a
# silent half-configuration rather than an error.
check_pc() {
  [ -f "$SYSROOT/usr/share/pkgconfig/$1" ] \
    || [ -f "$LIBC/pkgconfig/$1" ] \
    || die "$1 is not in the sysroot -- run ports/$2/build.sh first"
}

check_pc xproto.pc xorgproto
check_pc x11.pc libx11
check_pc xmu.pc libxmu
check_pc xaw7.pc libxaw7
check_pc xext.pc libxext
check_pc xft.pc libxft
check_pc xrender.pc libxrender
check_pc xt.pc libxt
check_pc xpm.pc libxpm

# --- 1. Reconcile the pinned clone -------------------------------------------
if [ ! -d "$SRC/.git" ]; then
  if [ -n "${SAMSARA_XCLOCK_SRC:-}" ]; then
    die "SAMSARA_XCLOCK_SRC=$SRC is not a git checkout"
  fi
  say "cloning xclock @ ${POINT_OF_TRUTH:0:12}"
  rm -rf "$SRC"
  git clone --quiet "$REPO" "$SRC"
fi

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

# --- 2. Apply patches (idempotent) ------------------------------------------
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

# --- 3. Bootstrap ------------------------------------------------------------
# ACLOCAL_PATH because xclock's configure.ac calls macros from
# `xorg-macros.m4`, which ports/xorg-macros places there. Without it autoreconf
# stops at the `m4_pattern_forbid` guard upstream put in to catch exactly this.
say "bootstrapping (autoreconf)"
mkdir -p "$BUILD"
( cd "$SRC" && ACLOCAL_PATH="$ACLOCAL_DIR" NOCONFIGURE=1 autoreconf -fvi ) \
  >"$BUILD/autoreconf.log" 2>&1 \
  || { tail -30 "$BUILD/autoreconf.log" >&2; die "autoreconf failed (full log: $BUILD/autoreconf.log)"; }

[ -x "$SRC/configure" ] || die "autoreconf produced no configure script"

# --- 4. Configure ------------------------------------------------------------
#   --with-xft=yes        the face is drawn through Xft. Pinned rather than left
#                         at upstream's default of "try", so that a configure
#                         which quietly falls back is not mistaken for a build:
#                         the two paths differ in the size and weight of the
#                         digits, and the only place that shows is the screen.
#
#                         The Xaw7 widgets keep core fonts either way -- they have
#                         no Xft path to take -- so the window ends up with a
#                         scalable face for the face and a bitmap one for its
#                         labels. That is not a mismatch to fix.
#   --without-xkb         the bells go through xkbfile, which is not in this
#                         tree. Upstream probes for it and carries on, but "try"
#                         means the answer depends on what the host happens to
#                         have installed, and the only sound that changes is a
#                         bell.
say "configuring (cross, static)"
rm -rf "$BUILD/_build"
mkdir -p "$BUILD/_build"

CROSS_CFLAGS="-ffreestanding -fno-stack-protector -fPIC"
# -fPIC for the reason ports/libxcb gives: programs here link -static-pie, so every
# object they pull in must be position independent, and libtool only adds it when
# building a shared object.
#
# crt1.o and libc.a in LDFLAGS rather than LIBS: see ports/libxdmcp.
# -static and --image-base because this port builds a program rather than a
# library, and the two matter for different reasons:
#
#   -static       There is no dynamic loader on this system, so a program that
#                 asks for one is refused at exec with "Exec format error" --
#                 which names a format problem for a program that is in fact
#                 complete. Automake passes a program's link line to the compiler
#                 directly rather than through libtool, so nothing else adds it.
#
# --image-base   The kernel's ELF loader uses fixed load addresses. A
#                 position-independent executable asks for an address it has not
#                 been given.
CROSS_LDFLAGS="-static -nostdlib -fuse-ld=lld -Wl,--defsym=syscall=__do_syscall4 -Wl,--build-id=none -Wl,--image-base=0x110000 $LIBC/crt1.o $LIBC/libc.a"

export PKG_CONFIG_LIBDIR="$SYSROOT/usr/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"

( cd "$BUILD/_build" && \
  CC="clang --target=x86_64-pc-samsara" \
  CFLAGS="$CROSS_CFLAGS" \
  CPPFLAGS="-nostdinc -isystem $SYSROOT/usr/include -isystem $FREESTND" \
  LDFLAGS="$CROSS_LDFLAGS" \
  "$SRC/configure" \
  --build=x86_64-unknown-linux-gnu \
  --host=x86_64-pc-linux-gnu \
  --prefix=/usr \
  --libdir=/usr/lib/x86_64-pc-samsara \
  --with-xft=yes \
  --with-appdefaultdir=/usr/share/X11/app-defaults \
  --without-xkb \
  --disable-shared \
  --enable-static \
  --disable-dependency-tracking \
  ) >"$BUILD/configure.log" 2>&1 \
  || { tail -60 "$BUILD/configure.log" >&2; die "configure failed (full log: $BUILD/configure.log)"; }

# libtool caches what it resolved during configure and re-invokes it when linking,
# without reliably inheriting LDFLAGS. Unpinned, the archive link picks up clang's
# defaults -- the host's start files and the host's libc -- and succeeds while
# producing an object for the wrong machine.
say "pinning libtool's linker to lld"
sed -i "s|^#.*CC=\".*\"$|CC=\"clang --target=x86_64-pc-samsara\"|; \
        s|^#.*CFLAGS=\".*\"$|CFLAGS=\"$CROSS_CFLAGS\"|; \
        s|^#.*CPPFLAGS=\".*\"$|CPPFLAGS=\"-nostdinc -isystem $SYSROOT/usr/include -isystem $FREESTND\"|; \
        s|^#.*LDFLAGS=\".*\"$|LDFLAGS=\"$CROSS_LDFLAGS\"|; \
        s|^#.*LD=.*$|LD=\"lld\"|; \
        s|^#.*NM=.*$|NM=\"llvm-nm\"|; \
        s|^#.*AR=.*$|AR=\"llvm-ar\"|; \
        s|^#.*RANLIB=.*$|RANLIB=\"llvm-ranlib\"|" \
  "$BUILD/_build"/libtool 2>/dev/null || true

# --- 4b. Name the dependencies as archives, not as -l flags -----------------
# PKG_CHECK_MODULES leaves `-lX11` and friends on the link line. libtool resolves
# the first of those to the *installed* `.la`, warns that it "was moved" -- because
# the file records `libdir='/usr/lib/x86_64-pc-samsara'` and that is not where the
# file is -- and then expands the `dependency_libs` it finds there, which names a
# path inside the sysroot and not on the build host. The error names a missing
# *archive* that is present and correct.
#
# Naming the archives directly sidesteps the `.la` altogether: libtool has no
# `dependency_libs` to expand for a plain `*.a`, and every file named is there.
#
# Order is fixed and is not sorted, because a static archive is scanned once, in
# command-line order, and is pulled in only for a name that is still undefined
# when it is reached.
archives_for() {
  pkg-config --libs --static "$@" \
    | tr ' ' '\n' \
    | awk -v libdir="$LIBC" '/^-l/ { printf "%s/lib%s.a\n", libdir, substr($0, 3) }'
}
# xft and xrender are here because --with-xft=yes means xclock draws its digits
# through libXft, which is a client of libXrender, which is a client of libXext.
# pkg-config for xaw7 does not name them -- the widget library does not use Xft --
# so they have to be named here or the link ends in a list of undefined Xft and
# XRender names that the archives for, by then, sit behind.
SYSROOT_DEPLIBS=$( { archives_for xft; archives_for xrender; archives_for xaw7; archives_for xpm; archives_for xmu; archives_for xt; archives_for xext; archives_for x11; } | awk '!seen[$0]++' | tr '\n' ' ')
[ -n "$SYSROOT_DEPLIBS" ] || die "pkg-config resolved none of the dependencies to
archives under $LIBC"

missing=""
for a in $SYSROOT_DEPLIBS; do
  [ -f "$a" ] || missing="$missing $a"
done
[ -z "$missing" ] || die "these archives named by the dependencies are not in the sysroot:$missing"

# xclock has one Makefile, at the top of the tree, unlike libXaw7 and libXpm which
# have a src/ directory. Checked rather than assumed: a make variable that does not
# appear in the generated Makefile is accepted silently, and the link then fails on
# a `.la` while naming an archive that is present and correct.
grep -qE '^xclock_LDADD[[:space:]]*=' "$BUILD/_build/Makefile" \
  || die "no xclock_LDADD in the generated Makefile.
This port overrides the variable it expands to -- XCLOCK_LIBS -- to name archives
instead of -l flags; without the line there is nothing to override."

# --- 5. Build and install ----------------------------------------------------
say "building against $SYSROOT_DEPLIBS"
make -C "$BUILD/_build" XCLOCK_LIBS="$SYSROOT_DEPLIBS" -j"$(nproc)" >"$BUILD/make.log" 2>&1 \
  || { tail -60 "$BUILD/make.log" >&2; die "make failed (full log: $BUILD/make.log)"; }

say "installing into $SYSROOT"
DESTDIR="$SYSROOT" make -C "$BUILD/_build" install >"$BUILD/install.log" 2>&1 \
  || { tail -40 "$BUILD/install.log" >&2; die "make install failed (full log: $BUILD/install.log)"; }

binary="$SYSROOT/usr/bin/xclock"
[ -x "$binary" ] || die "xclock was not installed to $binary"

# The image itself is the check here. A program is a link and then it is a run,
# and a run is not something a build script can do: the binary is for this
# machine's kernel. So what is verified is the shape the loader needs -- an
# ET_EXEC image with no INTERP, because there is no dynamic loader here and an
# image that asks for one is refused with "Exec format error" for a program that is
# in fact complete.
readelf -l "$binary" | grep -q INTERP \
  && die "xclock has an INTERP segment: it is dynamically linked and this system
has no dynamic loader. -static did not reach the link."
readelf -h "$binary" | grep -q "Type: *EXEC" \
  || die "xclock is not an ET_EXEC image.
The kernel's ELF loader takes fixed load addresses; a position-independent
executable asks for an address it has not been given."
say "installed xclock, $(wc -c <"$binary" | tr -d ' ') bytes, and the loader will take it"
say "done"
mkdir -p "$ROOT/target"
cp -f "$binary" "$ROOT/target/user-xclock.elf"
