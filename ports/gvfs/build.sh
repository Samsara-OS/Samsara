#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
# Pinned upstream gvfs 1.58.5: core daemon + local/trash backends only.
set -euo pipefail
PORT="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
COMMIT=d871ae97ece1168701fa3e650efcdc552aea80a0
REPO=https://gitlab.gnome.org/GNOME/gvfs.git
SYSROOT="$ROOT/build/sysroot"
USR="$SYSROOT/usr"
LIBC="$USR/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
SRC="$ROOT/build/gvfs-src"
BUILD="$ROOT/build/gvfs-build"
say() { printf '\033[1;34m[gvfs]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[gvfs]\033[0m %s\n' "$*" >&2; exit 1; }
command -v meson >/dev/null 2>&1 || die "meson not found"
for pc in gio-2.0 gio-unix-2.0 glib-2.0 gobject-2.0 dbus-1 gsettings-desktop-schemas; do
  [ -f "$USR/share/pkgconfig/$pc.pc" ] || [ -f "$LIBC/pkgconfig/$pc.pc" ] || die "$pc.pc missing"
done
if [ ! -d "$SRC/.git" ]; then
  say "cloning gvfs @ ${COMMIT:0:12}"
  rm -rf "$SRC"
  git clone --quiet "$REPO" "$SRC" || die "clone failed"
fi
if [ "$(git -C "$SRC" rev-parse HEAD)" != "$COMMIT" ]; then
  git -C "$SRC" checkout --quiet "$COMMIT" || die "checkout failed"
fi
# The cross probe cannot link a statfs() test, but Samsara's signature is
# the POSIX two-argument one.
sed -i "s/error('unable to determine number of arguments to statfs()')/config_h.set('STATFS_ARGS', 2)/" \
  "$SRC/meson.build"
# This system has no dynamic loader for shared libraries. Build gvfs's
# internal libraries and backends as archives; the daemon links them in.
find "$SRC" -name meson.build -type f -exec \
  sed -i 's/shared_library(/static_library(/g; s/shared_module(/static_library(/g' {} +
export PKG_CONFIG_LIBDIR="$USR/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"
CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include
CLANG_RTLIB=$(clang --target=x86_64-pc-samsara -print-file-name=libclang_rt.builtins-x86_64.a)
[ -f "$CLANG_RTLIB" ] || CLANG_RTLIB="$(clang --print-runtime-dir)/libclang_rt.builtins.a"
# crt1.o is in the cross file's link args for executables; when meson reuses
# those args for shared libraries it leaves `main` undefined. A weak main
# satisfies those links without overriding an executable's real main.
clang --target=x86_64-pc-samsara -c -o "$BUILD/weakmain.o" \
  "$PORT/weakmain.c" || die "weak main compile failed"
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
sed -i "s|'$LIBC/crt1.o'|'$BUILD/weakmain.o', '$LIBC/crt1.o'|g" "$CROSS"
OPTS=(
  -Dsystemduserunitdir=no -Dtmpfilesdir=no
  -Dadmin=false -Dafc=false -Dafp=false -Darchive=false -Dburn=false
  -Dcdda=false -Ddnssd=false -Dgoa=false -Dgoogle=false -Dgphoto2=false
  -Dhttp=false -Dmtp=false -Dnfs=false -Donedrive=false -Dsftp=false
  -Dsmb=false -Dudisks2=false -Dwsdd=false
  -Dbluray=false -Dfuse=false -Dgcr=false -Dgcrypt=false -Dgudev=false
  -Dkeyring=false -Dlogind=false -Dlibusb=false
  -Dman=false -Dunit_tests=false -Dinstalled_tests=false
  -Ddevel_utils=false -Ddeprecated_apis=false
)
rm -rf "$BUILD/_build"
say "configuring"
meson setup "$BUILD/_build" "$SRC" --cross-file "$CROSS" \
  --prefix=/usr --libdir=/usr/lib/x86_64-pc-samsara --default-library=static \
  "${OPTS[@]}" >"$BUILD/meson.log" 2>&1 \
  || { tail -50 "$BUILD/meson.log" >&2; die "meson setup failed"; }
say "building"
meson compile -C "$BUILD/_build" >"$BUILD/ninja.log" 2>&1 \
  || { tail -50 "$BUILD/ninja.log" >&2; die "compile failed"; }
say "installing"
DESTDIR="$SYSROOT" meson install -C "$BUILD/_build" >"$BUILD/install.log" 2>&1 \
  || { tail -40 "$BUILD/install.log" >&2; die "install failed"; }
# meson's dbus service install_dir resolves empty in this cross sysroot;
# copy the generated activation file explicitly.
mkdir -p "$USR/share/dbus-1/services"
find "$BUILD/_build" -name '*.service' -type f -exec \
  cp -f {} "$USR/share/dbus-1/services/" \;
[ -f "$USR/share/dbus-1/services/org.gtk.vfs.Daemon.service" ] || \
  die "gvfs D-Bus activation file was not installed"
say "done"
