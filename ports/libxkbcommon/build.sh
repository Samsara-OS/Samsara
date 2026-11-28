#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream libxkbcommon 1.9.2 for the Samsara sysroot.
set -euo pipefail
PORT="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SYSROOT="$ROOT/build/sysroot"
USR="$SYSROOT/usr"
LIBC="$USR/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
SRC="$ROOT/build/libxkbcommon-src"
BUILD="$ROOT/build/libxkbcommon-build"
SHA=8d68a8b45796f34f7cace357b9f89b8c92b158557274fef5889b03648b55fe59
say() { printf '\033[1;34m[libxkbcommon]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[libxkbcommon]\033[0m %s\n' "$*" >&2; exit 1; }
command -v meson >/dev/null 2>&1 || die "meson not found"
for pc in xcb xcb-xkb; do
  [ -f "$LIBC/pkgconfig/$pc.pc" ] || [ -f "$USR/share/pkgconfig/$pc.pc" ] || die "$pc.pc missing"
done
mkdir -p "$BUILD"
tarball="$BUILD/xkbcommon-1.9.2.tar.gz"
if [ ! -f "$tarball" ] || [ "$(sha256sum "$tarball" | awk '{print $1}')" != "$SHA" ]; then
  say "downloading libxkbcommon"
  curl -fsSL https://github.com/xkbcommon/libxkbcommon/archive/refs/tags/xkbcommon-1.9.2.tar.gz -o "$tarball" || die "download failed"
fi
rm -rf "$SRC" && mkdir -p "$SRC"
tar -xf "$tarball" -C "$SRC" --strip-components=1 || die "extract failed"
# libxkbcommon's parser needs bison; the image build has no system bison.
# Fetch the host tool as an RPM and use it from a build-local directory.
BISON_DIR="$BUILD/bison-tools"
if ! command -v bison >/dev/null 2>&1; then
  mkdir -p "$BISON_DIR"
  if [ ! -x "$BISON_DIR/usr/bin/bison" ]; then
    dnf -q download bison --destdir "$BUILD/bison-rpms" >/dev/null 2>&1 || die "cannot download bison"
    rpm=$(find "$BUILD/bison-rpms" -name 'bison-*.x86_64.rpm' | head -1)
    [ -n "$rpm" ] || die "no bison rpm"
    ( cd "$BISON_DIR" && rpm2cpio "$rpm" | cpio -idm ) >/dev/null 2>&1 || die "bison extract failed"
  fi
  export PATH="$BISON_DIR/usr/bin:$PATH"
  export BISON_PKGDATADIR="$BISON_DIR/usr/share/bison"
fi
export PKG_CONFIG_LIBDIR="$USR/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"
CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include
CLANG_RTLIB=$(clang --target=x86_64-pc-samsara -print-file-name=libclang_rt.builtins-x86_64.a)
[ -f "$CLANG_RTLIB" ] || CLANG_RTLIB="$(dirname "$CLANG_INCLUDE")/lib/linux/libclang_rt.builtins-x86_64.a"
[ -f "$CLANG_RTLIB" ] || CLANG_RTLIB="$(clang --print-runtime-dir)/libclang_rt.builtins.a"
[ -f "$CLANG_RTLIB" ] || die "no compiler builtins archive found"
CROSS="$BUILD/samsara.cross-file"
sed -e "s|@SAMSARA_LIBDIR@|$LIBC|g" \
    -e "s|@SAMSARA_CLANG_RTLIB@|$CLANG_RTLIB|g" \
    -e "s|@SAMSARA_CLANG_INCLUDE@|$CLANG_INCLUDE|g" \
    -e "s|@SAMSARA_SYSROOT@|$SYSROOT|g" \
    -e "s|@SAMSARA_FREESTND@|$FREESTND|g" \
    -e "s|@SAMSARA_GLIB_COMPILE_RESOURCES@|$(command -v glib-compile-resources || true)|g" \
    -e "s|@SAMSARA_GLIB_COMPILE_SCHEMAS@|$(command -v glib-compile-schemas || true)|g" \
    -e "s|@SAMSARA_PKGCFG_STATIC@|$PORT/pkgconfig-static|g" \
    "$PORT/samsara.cross-file.in" > "$CROSS"
rm -rf "$BUILD/_build"
say "configuring"
meson setup "$BUILD/_build" "$SRC" --cross-file "$CROSS" \
  --prefix=/usr --libdir=/usr/lib/x86_64-pc-samsara --default-library=static \
  -Denable-tools=false -Denable-docs=false -Denable-wayland=false \
  -Denable-xkbregistry=false -Denable-x11=true \
  -Dxkb-config-root=/usr/share/X11/xkb >"$BUILD/meson.log" 2>&1 \
  || { tail -40 "$BUILD/meson.log" >&2; die "meson setup failed"; }
say "building"
meson compile -C "$BUILD/_build" >"$BUILD/ninja.log" 2>&1 \
  || { tail -40 "$BUILD/ninja.log" >&2; die "compile failed"; }
say "installing"
DESTDIR="$SYSROOT" meson install -C "$BUILD/_build" >"$BUILD/install.log" 2>&1 \
  || { tail -40 "$BUILD/install.log" >&2; die "install failed"; }
for pc in xkbcommon xkbcommon-x11; do
  [ -f "$LIBC/pkgconfig/$pc.pc" ] || die "$pc.pc was not installed"
done
say "done"
