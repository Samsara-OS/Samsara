#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream gsettings-desktop-schemas 47.1 (data only).
set -euo pipefail
PORT="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
COMMIT=cf1946e8886bb29d9c4b793d0ee4253e38ae6fa8
REPO=https://gitlab.gnome.org/GNOME/gsettings-desktop-schemas.git
SYSROOT="$ROOT/build/sysroot"
USR="$SYSROOT/usr"
LIBC="$USR/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
SRC="$ROOT/build/gsettings-desktop-schemas-src"
BUILD="$ROOT/build/gsettings-desktop-schemas-build"
say() { printf '\033[1;34m[gsettings-desktop-schemas]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[gsettings-desktop-schemas]\033[0m %s\n' "$*" >&2; exit 1; }
command -v meson >/dev/null 2>&1 || die "meson not found"
if [ ! -d "$SRC/.git" ]; then
  say "cloning"
  rm -rf "$SRC"
  git clone --quiet "$REPO" "$SRC" || die "clone failed"
fi
if [ "$(git -C "$SRC" rev-parse HEAD)" != "$COMMIT" ]; then
  git -C "$SRC" checkout --quiet "$COMMIT" || die "checkout failed"
fi
export PKG_CONFIG_LIBDIR="$USR/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"
CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include
CLANG_RTLIB=$(clang --target=x86_64-pc-samsara -print-file-name=libclang_rt.builtins-x86_64.a)
[ -f "$CLANG_RTLIB" ] || CLANG_RTLIB="$(clang --print-runtime-dir)/libclang_rt.builtins.a"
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
meson setup "$BUILD/_build" "$SRC" --cross-file "$CROSS" \
  --prefix=/usr --libdir=/usr/lib/x86_64-pc-samsara --default-library=static \
  -Dintrospection=false >"$BUILD/meson.log" 2>&1 || { tail -40 "$BUILD/meson.log" >&2; die "meson setup failed"; }
DESTDIR="$SYSROOT" meson install -C "$BUILD/_build" >"$BUILD/install.log" 2>&1 \
  || { tail -40 "$BUILD/install.log" >&2; die "install failed"; }
[ -f "$USR/share/pkgconfig/gsettings-desktop-schemas.pc" ] || \
  [ -f "$LIBC/pkgconfig/gsettings-desktop-schemas.pc" ] || die "pc not installed"
say "done"
