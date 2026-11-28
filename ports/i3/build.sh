#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Build i3, the tiling X11 window manager, against the Samsara sysroot.
# Upstream is fetched and pinned to the 4.25.1 release commit; no i3 source
# is vendored here.
#
#   ./ports/i3/build.sh
#
# Host requirements: git, meson, ninja, python3, clang with
# --target=x86_64-pc-samsara, lld, and a sysroot carrying every dependency
# i3 declares in its meson.build. Missing dependencies are reported by name
# and the build stops before fetching, rather than failing later with a
# misleading meson error.

set -euo pipefail

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
COMMIT=254879d291353aa36858379b6f87aaafa1bd0fe5
REPO=https://github.com/i3/i3.git
SRC="${SAMSARA_I3_SRC:-$ROOT/build/i3-src}"
BUILD="$ROOT/build/i3-build"
SYSROOT="$ROOT/build/sysroot"
USR="$SYSROOT/usr"
LIBC="$USR/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
TARGET="$ROOT/target"

say() { printf '\033[1;34m[i3]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[i3]\033[0m %s\n' "$*" >&2; exit 1; }

command -v meson >/dev/null 2>&1 || die "meson not found"
command -v ninja >/dev/null 2>&1 || die "ninja not found"
command -v pkg-config >/dev/null 2>&1 || die "pkg-config not found"
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot at $LIBC -- run ports/mlibc/build.sh first"

# Every .pc file i3 names in its meson.build. A missing one is a port that
# still has to be built; say which, so this is a build-order problem and not
# a compiler error three levels deep.
missing=()
for pc in xcb xcb-xkb xcb-xinerama xcb-randr xcb-shape xcb-util xcb-cursor \
          xcb-keysyms xcb-icccm xcb-xrm xkbcommon xkbcommon-x11 yajl \
          libpcre2-8 cairo pangocairo glib-2.0 gobject-2.0 \
          libstartup-notification-1.0; do
  [ -f "$USR/share/pkgconfig/$pc.pc" ] || [ -f "$LIBC/pkgconfig/$pc.pc" ] \
    || missing+=("$pc")
done
if [ ${#missing[@]} -gt 0 ]; then
  die "missing i3 dependencies in the sysroot: ${missing[*]} -- build their ports first"
fi

export PKG_CONFIG_LIBDIR="$USR/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"

if [ ! -d "$SRC/.git" ]; then
  say "cloning i3 @ ${COMMIT:0:12}"
  rm -rf "$SRC"
  git clone --quiet "$REPO" "$SRC" || die "clone failed"
fi
if ! git -C "$SRC" cat-file -e "$COMMIT^{commit}" 2>/dev/null; then
  git -C "$SRC" fetch --quiet "$REPO" "$COMMIT" || die "fetch failed"
fi
if [ "$(git -C "$SRC" rev-parse HEAD)" != "$COMMIT" ]; then
  git -C "$SRC" checkout --quiet "$COMMIT" || die "checkout failed"
fi

# Meson's find_library cannot see the sysroot archive in this cross build;
# libev ships a pkg-config file, so use it instead.
sed -i "s/ev_dep = cc.find_library('ev')/ev_dep = dependency('libev')/" "$SRC/meson.build"
CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include
CLANG_RTLIB=$(clang --target=x86_64-pc-samsara -print-file-name=libclang_rt.builtins-x86_64.a)
[ -f "$CLANG_RTLIB" ] || CLANG_RTLIB="$(dirname "$CLANG_INCLUDE")/lib/linux/libclang_rt.builtins-x86_64.a"
[ -f "$CLANG_RTLIB" ] || CLANG_RTLIB="$(clang --print-runtime-dir)/libclang_rt.builtins.a"
[ -f "$CLANG_RTLIB" ] || die "no compiler builtins archive found"
CROSS="$BUILD/samsara.cross-file"
mkdir -p "$BUILD"
sed -e "s|@SAMSARA_LIBDIR@|$LIBC|g" \
    -e "s|@SAMSARA_CLANG_RTLIB@|$CLANG_RTLIB|g" \
    -e "s|@SAMSARA_CLANG_INCLUDE@|$CLANG_INCLUDE|g" \
    -e "s|@SAMSARA_SYSROOT@|$SYSROOT|g" \
    -e "s|@SAMSARA_FREESTND@|$FREESTND|g" \
    -e "s|@SAMSARA_PORT_INCLUDE@|$PORT/include|g" \
    -e "s|@SAMSARA_GLIB_COMPILE_RESOURCES@|$(command -v glib-compile-resources || true)|g" \
    -e "s|@SAMSARA_GLIB_COMPILE_SCHEMAS@|$(command -v glib-compile-schemas || true)|g" \
    -e "s|@SAMSARA_PKGCFG_STATIC@|$PORT/pkgconfig-static|g" \
    "$PORT/samsara.cross-file.in" > "$CROSS"

rm -rf "$BUILD/_build"
say "configuring"
meson setup "$BUILD/_build" "$SRC" \
  --cross-file "$CROSS" \
  --prefix=/usr --libdir=/usr/lib/x86_64-pc-samsara \
  -Ddocs=false -Dmans=false \
  >"$BUILD/meson.log" 2>&1 \
  || { tail -40 "$BUILD/meson.log" >&2; die "meson setup failed"; }

say "building"
meson compile -C "$BUILD/_build" >"$BUILD/ninja.log" 2>&1 \
  || { tail -40 "$BUILD/ninja.log" >&2; die "compile failed"; }

say "installing into $SYSROOT"
DESTDIR="$SYSROOT" meson install -C "$BUILD/_build" >"$BUILD/install.log" 2>&1 \
  || { tail -40 "$BUILD/install.log" >&2; die "install failed"; }

bin="$USR/bin/i3"
[ -x "$bin" ] || die "i3 was not installed at $bin"
readelf -l "$bin" | grep -q INTERP && die "i3 has an INTERP segment"
mkdir -p "$TARGET"
cp -f "$bin" "$TARGET/user-i3.elf"
# i3bar is a separate binary the config starts; it must reach the image too.
bar="$USR/bin/i3bar"
[ -x "$bar" ] || die "i3bar was not installed"
cp -f "$bar" "$TARGET/user-i3bar.elf"
say "built $TARGET/user-i3.elf ($(du -h "$TARGET/user-i3.elf" | cut -f1))"
say "built $TARGET/user-i3bar.elf ($(du -h "$TARGET/user-i3bar.elf" | cut -f1))"
