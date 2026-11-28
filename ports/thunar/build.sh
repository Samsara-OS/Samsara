#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Build of Thunar, the XFCE file manager, against the Samsara kernel ABI.
# Same method as the other XFCE ports: pin one upstream commit, clone it into
# build/ (gitignored), bootstrap with xdt macros, cross-configure and install
# into the sysroot. No upstream source is vendored here.
#
#   ./ports/thunar/build.sh

set -euo pipefail

POINT_OF_TRUTH=05a586b8a0608b0d855e3153fcb5207b0b091ef5   # thunar-4.20.9
TAG=thunar-4.20.9
REPO=https://gitlab.xfce.org/xfce/thunar.git

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SRC="${SAMSARA_THUNAR_SRC:-$ROOT/build/thunar-src}"
BUILD="$ROOT/build/thunar-build"
SYSROOT="$ROOT/build/sysroot"
USR="$SYSROOT/usr"
LIBC="$USR/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
ACLOCAL_DIR="$ROOT/build/xfce-aclocal/share/aclocal"
XORG_ACLOCAL="$ROOT/build/xorg-aclocal/share/aclocal"

say() { printf '\033[1;34m[thunar]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[thunar]\033[0m %s\n' "$*" >&2; exit 1; }

command -v autoreconf >/dev/null 2>&1 || die "autoreconf not found"
command -v autopoint >/dev/null 2>&1 || die "autopoint not found"
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot -- run ports/mlibc/build.sh first"
[ -d "$ACLOCAL_DIR" ] || die "no XFCE macros -- run ports/xfce4-dev-tools/build.sh first"
for pc in glib-2.0 gio-2.0 gtk+-3.0 gdk-pixbuf-2.0 libxfce4util-1.0 \
          libxfce4ui-2 libxfce4kbd-private-3 libxfconf-0 exo-2 pango x11; do
  [ -f "$USR/share/pkgconfig/$pc.pc" ] || [ -f "$LIBC/pkgconfig/$pc.pc" ] \
    || die "$pc.pc is missing -- build its port first"
done

# libtool .la files record installed paths; a consumer's libtool cannot open
# those on the build host. Prefix dependency paths with the staging sysroot.
for la in "$LIBC"/*.la; do
  [ -f "$la" ] || continue
  sed -i "/^dependency_libs=/ { s|\([ =]\)/usr/|\1$SYSROOT/usr/|g }" "$la"
done

if [ ! -d "$SRC/.git" ]; then
  say "cloning Thunar @ ${POINT_OF_TRUTH:0:12}"
  rm -rf "$SRC"
  git clone --quiet --depth 1 --branch "$TAG" "$REPO" "$SRC" || die "clone failed"
fi
if ! git -C "$SRC" cat-file -e "$POINT_OF_TRUTH^{commit}" 2>/dev/null; then
  git -C "$SRC" fetch --quiet "$REPO" "$POINT_OF_TRUTH" || die "fetch failed"
fi
if [ "$(git -C "$SRC" rev-parse HEAD)" != "$POINT_OF_TRUTH" ]; then
  git -C "$SRC" checkout --quiet "$POINT_OF_TRUTH" || die "checkout failed"
fi
if ! git -C "$SRC" diff --quiet HEAD || \
   [ -n "$(git -C "$SRC" ls-files --others --exclude-standard)" ]; then
  git -C "$SRC" reset --hard "$POINT_OF_TRUTH" >/dev/null
  git -C "$SRC" clean -qfdx
fi

# Manpages need docbook XSL tooling this image does not carry. Drop the
# docs/examples subtrees from the source list before generating Makefiles.
python3 - "$SRC/Makefile.am" <<'PY'
import sys
from pathlib import Path
p = Path(sys.argv[1])
lines = [line for line in p.read_text().splitlines(keepends=True)
         if line.strip().split()[:1] not in (['docs'], ['examples'])]
p.write_text(''.join(lines))
PY

say "bootstrapping"
mkdir -p "$BUILD"
( cd "$SRC" && autopoint -f ) >"$BUILD/autopoint.log" 2>&1 \
  || { tail -20 "$BUILD/autopoint.log" >&2; die "autopoint failed"; }
cp "$ROOT/build/xfce-aclocal/share/gtk-doc.make" "$SRC/gtk-doc.make"
( cd "$SRC" && \
  ACLOCAL_PATH="$ACLOCAL_DIR:$XORG_ACLOCAL:/usr/share/gettext/m4" \
  NOCONFIGURE=1 autoreconf -fvi ) >"$BUILD/autoreconf.log" 2>&1 \
  || { tail -40 "$BUILD/autoreconf.log" >&2; die "autoreconf failed"; }
[ -x "$SRC/configure" ] || die "no configure script"

# Host-side generators: the sysroot copies of these tools are Samsara ELFs
# and cannot run on the build host.
HOST_TOOLS="$BUILD/host-tools"
mkdir -p "$HOST_TOOLS"
for tool in glib-compile-resources glib-compile-schemas gdbus-codegen \
            glib-mkenums glib-genmarshal; do
  host=$(command -v "$tool" || true)
  [ -n "$host" ] || die "host $tool not found"
  ln -sf "$host" "$HOST_TOOLS/$tool"
done

CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include
CLANG_RTLIB=$(clang --target=x86_64-pc-samsara -print-file-name=libclang_rt.builtins-x86_64.a)
[ -f "$CLANG_RTLIB" ] || \
  CLANG_RTLIB="$(dirname "$CLANG_INCLUDE")/lib/linux/libclang_rt.builtins-x86_64.a"
[ -f "$CLANG_RTLIB" ] || \
  CLANG_RTLIB="$(clang --print-runtime-dir)/libclang_rt.builtins.a"
[ -f "$CLANG_RTLIB" ] || die "no compiler builtins archive found"

CROSS_CFLAGS="-g0 -ffreestanding -D__STDC_HOSTED__=1 \
-Wno-builtin-macro-redefined -fno-stack-protector -fPIC"
CROSS_CPPFLAGS="-nostdinc -I$CLANG_INCLUDE -isystem $USR/include -isystem $FREESTND"
CROSS_LDFLAGS="-static-pie -nostdlib -fuse-ld=lld -Wl,--no-dynamic-linker \
  -Wl,--image-base=0x400000 -L$LIBC \
  -lepoxy -lXi -lXext -lXcursor -lXrandr -lXfixes -lXdamage -lXcomposite \
  -latk-bridge-2.0 -latspi -ldbus-1 -lpangoft2-1.0 -lharfbuzz -lpng16 \
  -Wl,--defsym=syscall=__do_syscall4 -Wl,--build-id=none \
  $LIBC/crt1.o $LIBC/libc.a $CLANG_RTLIB"

export PKG_CONFIG_LIBDIR="$USR/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"

rm -rf "$BUILD/_build"
mkdir -p "$BUILD/_build"
say "configuring"
( cd "$BUILD/_build" && \
  PATH="$HOST_TOOLS:$ROOT/build/xfce-tools/bin:$PATH" \
  CC="clang --target=x86_64-pc-samsara" \
  GLIB_COMPILE_RESOURCES="$HOST_TOOLS/glib-compile-resources" \
  GLIB_COMPILE_SCHEMAS="$HOST_TOOLS/glib-compile-schemas" \
  GDBUS_CODEGEN="$HOST_TOOLS/gdbus-codegen" \
  GLIB_MKENUMS="$HOST_TOOLS/glib-mkenums" \
  GLIB_GENMARSHAL="$HOST_TOOLS/glib-genmarshal" \
  CFLAGS="$CROSS_CFLAGS" CPPFLAGS="$CROSS_CPPFLAGS" LDFLAGS="$CROSS_LDFLAGS" \
  "$SRC/configure" \
    --build=x86_64-unknown-linux-gnu --host=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib/x86_64-pc-samsara \
    --libexecdir=/usr/libexec \
    --x-includes="$USR/include" --x-libraries="$LIBC" \
    --disable-shared --enable-static --disable-dependency-tracking \
    --enable-maintainer-mode \
    --disable-gtk-doc --disable-introspection --disable-debug \
  ) >"$BUILD/configure.log" 2>&1 \
  || { tail -50 "$BUILD/configure.log" >&2; die "configure failed"; }

# Manpages need docbook XSL tooling that this image does not carry. Drop the
# docs/examples subtrees from the generated top-level Makefile; the program
# and its plugins are built and installed normally.
python3 - "$BUILD/_build/Makefile" <<'PY'
import sys
from pathlib import Path
p = Path(sys.argv[1])
s = p.read_text()
lines = [line for line in s.splitlines(keepends=True)
         if line.strip().split()[:1] not in (['docs'], ['examples'])]
s = ''.join(lines)
p.write_text(s)
PY

say "building"
make -C "$BUILD/_build" -j"$(nproc)" \
  PATH="$HOST_TOOLS:$ROOT/build/xfce-tools/bin:$PATH" \
  GLIB_COMPILE_RESOURCES="$HOST_TOOLS/glib-compile-resources" \
  GLIB_COMPILE_SCHEMAS="$HOST_TOOLS/glib-compile-schemas" \
  GDBUS_CODEGEN="$HOST_TOOLS/gdbus-codegen" \
  GLIB_MKENUMS="$HOST_TOOLS/glib-mkenums" \
  GLIB_GENMARSHAL="$HOST_TOOLS/glib-genmarshal" \
  >"$BUILD/make.log" 2>&1 \
  || { tail -60 "$BUILD/make.log" >&2; die "make failed"; }

say "installing"
make -C "$BUILD/_build" DESTDIR="$SYSROOT" install >"$BUILD/install.log" 2>&1 \
  || { tail -40 "$BUILD/install.log" >&2; die "install failed"; }

bin="$USR/bin/thunar"
[ -x "$bin" ] || die "thunar was not installed"
readelf -l "$bin" | grep -q INTERP && die "thunar has an INTERP segment"
mkdir -p "$ROOT/target"
cp -f "$bin" "$ROOT/target/user-thunar.elf"
say "built $ROOT/target/user-thunar.elf ($(du -h "$ROOT/target/user-thunar.elf" | cut -f1))"
