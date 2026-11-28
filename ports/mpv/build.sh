#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream mpv 0.40.0 for the Samsara sysroot.
set -euo pipefail
PORT="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SHA=10a0f4654f62140a6dd4d380dcf0bbdbdcf6e697556863dc499c296182f081a3
TARBALL_URL=https://github.com/mpv-player/mpv/archive/refs/tags/v0.40.0.tar.gz
SYSROOT="$ROOT/build/sysroot"
USR="$SYSROOT/usr"
LIBC="$USR/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
SRC="$ROOT/build/mpv-src"
BUILD="$ROOT/build/mpv-build"
say() { printf '\033[1;34m[mpv]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[mpv]\033[0m %s\n' "$*" >&2; exit 1; }
command -v meson >/dev/null 2>&1 || die "meson not found"
mkdir -p "$BUILD"
tarball="$BUILD/mpv-0.40.0.tar.gz"
if [ ! -f "$tarball" ] || \
   [ "$(sha256sum "$tarball" | awk '{print $1}')" != "$SHA" ]; then
  say "downloading mpv source"
  curl -fsSL "$TARBALL_URL" -o "$tarball" || die "download failed"
  [ "$(sha256sum "$tarball" | awk '{print $1}')" = "$SHA" ] || die "checksum mismatch"
fi
PATCH_STAMP="$SRC/.samsara-patched"
if [ ! -f "$PATCH_STAMP" ] || \
   [ "$PORT/tools/patch-meson.py" -nt "$PATCH_STAMP" ] || \
   [ "$PORT/tools/patch-atomics.py" -nt "$PATCH_STAMP" ] || \
   [ "$PORT/tools/patch-ffmpeg8.py" -nt "$PATCH_STAMP" ]; then
  say "extracting and patching source"
  rm -rf "$SRC" && mkdir -p "$SRC"
  tar -xf "$tarball" -C "$SRC" --strip-components=1 || die "extract failed"
  python3 "$PORT/tools/patch-meson.py" "$SRC/meson.build" || die "libplacebo patch failed"
  python3 "$PORT/tools/patch-atomics.py" "$SRC" || die "atomic patch failed"
  python3 "$PORT/tools/patch-ffmpeg8.py" "$SRC" || die "ffmpeg 8 patch failed"
  touch "$PATCH_STAMP"
fi

export PKG_CONFIG_LIBDIR="$USR/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"
CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include
CLANG_RTLIB=$(clang --target=x86_64-pc-samsara -print-file-name=libclang_rt.builtins-x86_64.a)
[ -f "$CLANG_RTLIB" ] || CLANG_RTLIB="$(clang --print-runtime-dir)/libclang_rt.builtins.a"
CROSS="$BUILD/samsara.cross-file"
CROSS_TMP="$CROSS.tmp"
sed -e "s|@SAMSARA_LIBDIR@|$LIBC|g" -e "s|@SAMSARA_CLANG_RTLIB@|$CLANG_RTLIB|g" \
    -e "s|@SAMSARA_CLANG_INCLUDE@|$CLANG_INCLUDE|g" -e "s|@SAMSARA_SYSROOT@|$SYSROOT|g" \
    -e "s|@SAMSARA_FREESTND@|$FREESTND|g" -e "s|@SAMSARA_PORT_INCLUDE@|$PORT/include|g" \
    -e "s|@SAMSARA_GLIB_COMPILE_RESOURCES@|$(command -v glib-compile-resources || true)|g" \
    -e "s|@SAMSARA_GLIB_COMPILE_SCHEMAS@|$(command -v glib-compile-schemas || true)|g" \
    -e "s|@SAMSARA_PKGCFG_STATIC@|$PORT/pkgconfig-static|g" \
    "$ROOT/ports/gvfs/samsara.cross-file.in" > "$CROSS_TMP"
if ! cmp -s "$CROSS_TMP" "$CROSS"; then
  mv -f "$CROSS_TMP" "$CROSS"
else
  rm -f "$CROSS_TMP"
fi
if [ ! -f "$ROOT/ports/gvfs/pkgconfig-static" ]; then
  die "missing gvfs pkgconfig-static script"
fi
cp -f "$ROOT/ports/gvfs/pkgconfig-static" "$PORT/pkgconfig-static"
OPTS=(
 -Dcplayer=true -Dlibmpv=false -Dbuild-date=false -Dtests=false -Dfuzzers=false
 -Dgpl=true -Dcdda=disabled -Dcplugins=disabled -Ddvbin=disabled
 -Ddvdnav=disabled -Diconv=disabled -Djavascript=disabled -Djpeg=disabled
 -Dlcms2=disabled -Dlibarchive=disabled -Dlibavdevice=disabled
 -Dlibbluray=disabled -Dlua=disabled -Drubberband=disabled -Duchardet=disabled
 -Dvapoursynth=disabled -Dzimg=disabled -Dzlib=disabled -Dalsa=enabled
 -Djack=disabled -Doss-audio=disabled -Dpipewire=disabled -Dpulse=disabled
 -Dsdl2-audio=disabled -Dsndio=disabled -Dcaca=disabled -Ddrm=disabled
 -Degl=disabled -Dgbm=disabled -Dgl=disabled -Dgl-x11=disabled
 -Dplain-gl=disabled -Dsdl2-video=disabled -Dvulkan=disabled -Dwayland=disabled
 -Dxv=disabled -Dvaapi=disabled -Dvdpau=disabled -Dx11=enabled
 -Dvector=disabled
)
if [ ! -f "$BUILD/_build/build.ninja" ] || [ "$CROSS" -nt "$BUILD/_build/build.ninja" ]; then
  rm -rf "$BUILD/_build"
  say "configuring"
  meson setup "$BUILD/_build" "$SRC" --cross-file "$CROSS" \
    --prefix=/usr --libdir=/usr/lib/x86_64-pc-samsara --default-library=static \
    "${OPTS[@]}" >"$BUILD/meson.log" 2>&1 \
    || { tail -60 "$BUILD/meson.log" >&2; die "meson setup failed"; }
fi
say "building"
meson compile -C "$BUILD/_build" >"$BUILD/ninja.log" 2>&1 \
  || { tail -60 "$BUILD/ninja.log" >&2; die "compile failed"; }
say "installing"
DESTDIR="$SYSROOT" meson install -C "$BUILD/_build" >"$BUILD/install.log" 2>&1 \
  || { tail -40 "$BUILD/install.log" >&2; die "install failed"; }
[ -x "$USR/bin/mpv" ] || die "mpv was not installed"
mkdir -p "$ROOT/target"
cp -f "$USR/bin/mpv" "$ROOT/target/user-mpv.elf"
say "done"
