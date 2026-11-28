#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream FFmpeg n8.0.3, configured for the requested codecs only.
set -euo pipefail
PORT="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SHA=6136812ea6d4e68bdba27e33c2a94382711cdf4f8602ffef056ff792bd6f9818
TARBALL_URL=https://ffmpeg.org/releases/ffmpeg-8.0.3.tar.xz
SRC="${SAMSARA_FFMPEG_SRC:-$ROOT/build/ffmpeg-src}"
BUILD="$ROOT/build/ffmpeg-build"
SYSROOT="$ROOT/build/sysroot"
USR="$SYSROOT/usr"
LIBC="$USR/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"

say() { printf '\033[1;34m[ffmpeg]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[ffmpeg]\033[0m %s\n' "$*" >&2; exit 1; }

[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot"

mkdir -p "$BUILD"
tarball="$BUILD/ffmpeg-8.0.3.tar.xz"
if [ ! -f "$tarball" ] || \
   [ "$(sha256sum "$tarball" | awk '{print $1}')" != "$SHA" ]; then
  say "downloading FFmpeg source"
  curl -fsSL "$TARBALL_URL" -o "$tarball" || die "download failed"
  [ "$(sha256sum "$tarball" | awk '{print $1}')" = "$SHA" ] || die "checksum mismatch"
fi
rm -rf "$SRC" && mkdir -p "$SRC"
tar -xf "$tarball" -C "$SRC" --strip-components=1 || die "extract failed"

CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include
CLANG_RTLIB=$(clang --target=x86_64-pc-samsara -print-file-name=libclang_rt.builtins-x86_64.a)
[ -f "$CLANG_RTLIB" ] || CLANG_RTLIB="$(clang --print-runtime-dir)/libclang_rt.builtins.a"
CFLAGS="-g0 -O2 -ffreestanding -D__STDC_HOSTED__=1 -D_GNU_SOURCE -D_DEFAULT_SOURCE -fno-stack-protector -fPIC"
CPPFLAGS="-nostdinc -isystem $USR/include -isystem $FREESTND"
LDFLAGS="-nostdlib -static -fuse-ld=lld -Wl,--defsym=syscall=__do_syscall4 \
-Wl,--build-id=none -Wl,--image-base=0x110000 $LIBC/crt1.o $LIBC/libc.a $CLANG_RTLIB"

mkdir -p "$BUILD"
say "configuring"
( cd "$BUILD" && \
  CC="clang --target=x86_64-pc-samsara" \
  AR=llvm-ar NM=llvm-nm RANLIB=llvm-ranlib \
  PKG_CONFIG=false \
  "$SRC/configure" \
    --prefix=/usr --libdir=/usr/lib/x86_64-pc-samsara \
    --cc="clang --target=x86_64-pc-samsara" \
    --ar=llvm-ar --nm=llvm-nm --ranlib=llvm-ranlib \
    --pkg-config=false \
    --enable-cross-compile --arch=x86_64 --target-os=linux \
    --enable-static --disable-shared --disable-autodetect \
    --disable-everything --disable-asm \
    --disable-doc --disable-debug --disable-ffmpeg --disable-ffplay \
    --disable-ffprobe --disable-avdevice --disable-swresample \
    --disable-swscale --disable-avfilter \
    --disable-network --disable-iconv --disable-zlib --disable-bzlib \
    --disable-lzma --disable-sdl2 --disable-libxcb --disable-xlib \
    --disable-pthreads --disable-w32threads --disable-os2threads \
    --disable-runtime-cpudetect \
    --extra-cflags="$CFLAGS $CPPFLAGS" \
    --extra-ldflags="$LDFLAGS" \
    --enable-demuxer=matroska,mov,mp4 \
    --enable-decoder=h264,hevc,vp9,aac,mp3,flac \
    --enable-parser=h264,hevc,vp9,aac,mp3,flac \
    --enable-protocol=file \
  ) >"$BUILD/configure.log" 2>&1 \
  || { tail -60 "$BUILD/configure.log" >&2; die "configure failed"; }

say "building"
make -C "$BUILD" -j"$(nproc)" >"$BUILD/make.log" 2>&1 \
  || { tail -60 "$BUILD/make.log" >&2; die "make failed"; }

say "installing"
make -C "$BUILD" DESTDIR="$SYSROOT" install >"$BUILD/install.log" 2>&1 \
  || { tail -40 "$BUILD/install.log" >&2; die "install failed"; }
for lib in avcodec avformat avutil; do
  [ -f "$LIBC/lib$lib.a" ] || die "lib$lib.a was not installed"
done
say "done"
