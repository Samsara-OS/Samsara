#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream yajl 2.1.0 for the Samsara sysroot.
set -euo pipefail
PORT="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SYSROOT="$ROOT/build/sysroot"
LIBC="$SYSROOT/usr/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
SRC="$ROOT/build/yajl-src"
BUILD="$ROOT/build/yajl-build"
SHA=3fb73364a5a30efe615046d07e6db9d09fd2b41c763c5f7d3bfb121cd5c5ac5a
say() { printf '\033[1;34m[yajl]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[yajl]\033[0m %s\n' "$*" >&2; exit 1; }
command -v cmake >/dev/null 2>&1 || die "cmake not found"
mkdir -p "$BUILD"
tarball="$BUILD/yajl-2.1.0.tar.gz"
if [ ! -f "$tarball" ] || [ "$(sha256sum "$tarball" | awk '{print $1}')" != "$SHA" ]; then
  say "downloading yajl"
  curl -fsSL https://github.com/lloyd/yajl/archive/refs/tags/2.1.0.tar.gz -o "$tarball" || die "download failed"
  [ "$(sha256sum "$tarball" | awk '{print $1}')" = "$SHA" ] || die "checksum mismatch"
fi
rm -rf "$SRC" && mkdir -p "$SRC"
tar -xf "$tarball" -C "$SRC" --strip-components=1 || die "extract failed"
# Modern CMake refuses the LOCATION property; use the generator expression.
for f in "$SRC"/verify/CMakeLists.txt "$SRC"/reformatter/CMakeLists.txt; do
  [ -f "$f" ] || continue
  sed -i -E 's|GET_TARGET_PROPERTY\(binPath ([A-Za-z_]+) LOCATION\)|set(binPath $<TARGET_FILE:\1>)|' "$f"
done
export YAJL_SYSROOT="$SYSROOT" YAJL_FREESTND="$FREESTND" YAJL_PORT_INCLUDE="$PORT/include"
rm -rf "$BUILD/_build"
cmake -S "$SRC" -B "$BUILD/_build" -G Ninja \
  -DCMAKE_TOOLCHAIN_FILE="$PORT/samsara.toolchain.cmake" \
  -DCMAKE_INSTALL_PREFIX=/usr \
  -DCMAKE_INSTALL_LIBDIR=lib/x86_64-pc-samsara \
  -DBUILD_SHARED_LIBS=OFF -DCMAKE_POLICY_VERSION_MINIMUM=3.5 >"$BUILD/cmake.log" 2>&1 \
  || { tail -40 "$BUILD/cmake.log" >&2; die "cmake failed"; }
cmake --build "$BUILD/_build" --target yajl_s >"$BUILD/build.log" 2>&1 \
  || { tail -40 "$BUILD/build.log" >&2; die "build failed"; }
lib=$(find "$BUILD/_build" -name 'libyajl_s.a' | head -1)
[ -n "$lib" ] || die "libyajl_s.a not built"
mkdir -p "$LIBC" "$SYSROOT/usr/include/yajl" "$LIBC/pkgconfig"
cp -f "$lib" "$LIBC/libyajl.a"
cp -f "$SRC"/src/api/*.h "$SYSROOT/usr/include/yajl/"
generated_version=$(find "$BUILD/_build" -name 'yajl_version.h' | head -1)
[ -n "$generated_version" ] && cp -f "$generated_version" "$SYSROOT/usr/include/yajl/"
cat > "$LIBC/pkgconfig/yajl.pc" <<EOF
prefix=/usr
libdir=/usr/lib/x86_64-pc-samsara
includedir=/usr/include

Name: yajl
Description: Yet Another JSON Library
Version: 2.1.0
Libs: -L\${libdir} -lyajl
Cflags: -I\${includedir}
EOF
say "done"
