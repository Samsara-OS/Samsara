#!/usr/bin/env bash
# Shared cross-build driver for small autotools libraries.
#
# Ports set NAME, REPO, COMMIT and optional DEPS ("pc:port" pairs), then
# source this file. It pins the checkout, bootstraps with autotools,
# configures for the Samsara sysroot, builds static archives and installs
# them into the sysroot. No upstream source is vendored by the consuming
# port.
set -euo pipefail

: "${NAME:?port must set NAME}"
: "${REPO:?port must set REPO}"
: "${COMMIT:?port must set COMMIT}"

PORT="$(cd "$(dirname "${BASH_SOURCE[1]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SYSROOT="$ROOT/build/sysroot"
USR="$SYSROOT/usr"
LIBC="$USR/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
ACLOCAL_DIR="$ROOT/build/xorg-aclocal/share/aclocal"
SRC="$ROOT/build/$NAME-src"
override_name="SAMSARA_$(printf '%s' "$NAME" | tr 'a-z-' 'A-Z_')_SRC"
if [ -n "${!override_name:-}" ]; then SRC="${!override_name}"; fi
BUILD="$ROOT/build/$NAME-build"
EXTRA_CONFIG=${EXTRA_CONFIG:-}
DEPS=${DEPS:-}
MAKE_TARGETS=${MAKE_TARGETS:-}
INSTALL_TARGETS=${INSTALL_TARGETS:-install}

say() { printf '\033[1;34m[%s]\033[0m %s\n' "$NAME" "$*"; }
die() { printf '\033[1;31m[%s]\033[0m %s\n' "$NAME" "$*" >&2; exit 1; }

command -v autoreconf >/dev/null 2>&1 || die "autoreconf not found"
command -v pkg-config >/dev/null 2>&1 || die "pkg-config not found"
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot -- run ports/mlibc/build.sh first"

for spec in $DEPS; do
  pc=${spec%%:*}
  [ -f "$USR/share/pkgconfig/$pc.pc" ] || [ -f "$LIBC/pkgconfig/$pc.pc" ] \
    || die "$pc.pc is missing -- build ${spec#*:} first"
done

export PKG_CONFIG_LIBDIR="$USR/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"

# libtool records installed paths ("/usr/lib/...") in .la files. In a
# sysroot those are metadata, not files this host can open, so a consumer's
# libtool stops at "not a valid libtool archive". Prefix dependency paths
# with the staging sysroot, the way ports/libxcb does.
for la in "$LIBC"/*.la; do
  [ -f "$la" ] || continue
  sed -i "/^dependency_libs=/ { s|\([ =]\)/usr/|\1$SYSROOT/usr/|g }" "$la"
done

if [ -n "${TARBALL_URL:-}" ]; then
  [ -n "${TARBALL_SHA:-}" ] || die "TARBALL_SHA is required for a tarball port"
  tarball="$BUILD/$(basename "$TARBALL_URL")"
  mkdir -p "$BUILD"
  if [ ! -f "$tarball" ] || \
     [ "$(sha256sum "$tarball" | awk '{print $1}')" != "$TARBALL_SHA" ]; then
    say "downloading $NAME source"
    curl -fsSL "$TARBALL_URL" -o "$tarball" || die "download failed"
    [ "$(sha256sum "$tarball" | awk '{print $1}')" = "$TARBALL_SHA" ] \
      || die "checksum mismatch"
  fi
  rm -rf "$SRC"
  mkdir -p "$SRC"
  tar -xf "$tarball" -C "$SRC" --strip-components=1 || die "extract failed"
else
  if [ ! -d "$SRC/.git" ]; then
    say "cloning $NAME @ ${COMMIT:0:12}"
    rm -rf "$SRC"
    git clone --quiet "$REPO" "$SRC" || die "clone failed"
  fi
  if ! git -C "$SRC" cat-file -e "$COMMIT^{commit}" 2>/dev/null; then
    git -C "$SRC" fetch --quiet "$REPO" "$COMMIT" || die "fetch failed"
  fi
  if [ "$(git -C "$SRC" rev-parse HEAD)" != "$COMMIT" ]; then
    git -C "$SRC" checkout --quiet "$COMMIT" || die "checkout failed"
  fi
fi

if [ -n "${POST_CHECKOUT:-}" ]; then
  ( cd "$SRC" && eval "$POST_CHECKOUT" ) || die "post-checkout patch failed"
fi

if [ ! -x "$SRC/configure" ] || [ "${FORCE_AUTORECONF:-0}" = 1 ]; then
  say "bootstrapping"
  [ "${FORCE_AUTORECONF:-0}" = 1 ] && ( cd "$SRC" && libtoolize -f -c ) >/dev/null 2>&1 || true
  aclocal_path="$ACLOCAL_DIR:$ROOT/build/xcb-util-src/m4:/usr/share/aclocal"
  [ "${CLEAR_ACLOCAL:-0}" = 1 ] && aclocal_path="/usr/share/aclocal"
  ( cd "$SRC" && ACLOCAL_PATH="$aclocal_path" NOCONFIGURE=1 autoreconf -fvi ) \
    >"$BUILD.autoreconf.log" 2>&1 \
    || { tail -30 "$BUILD.autoreconf.log" >&2; die "autoreconf failed"; }
fi
[ -x "$SRC/configure" ] || die "no configure script"

rm -rf "$BUILD/_build"
mkdir -p "$BUILD/_build"

CFLAGS="-g0 -O2 -ffreestanding -fno-stack-protector -fPIC ${EXTRA_CFLAGS:-}"
CPPFLAGS="-nostdinc -isystem $USR/include -isystem $FREESTND ${EXTRA_CPPFLAGS:-}"
LDFLAGS="-nostdlib -fuse-ld=lld -Wl,--defsym=syscall=__do_syscall4 \
-Wl,--build-id=none $LIBC/crt1.o $LIBC/libc.a"

say "configuring"
( cd "$BUILD/_build" && \
  CC="clang --target=x86_64-pc-samsara" \
  CFLAGS="$CFLAGS" CPPFLAGS="$CPPFLAGS" LDFLAGS="$LDFLAGS" \
  "$SRC/configure" \
    --build=x86_64-unknown-linux-gnu --host=x86_64-pc-linux-gnu \
    --prefix=/usr --libdir=/usr/lib/x86_64-pc-samsara \
    --disable-shared --enable-static --disable-dependency-tracking \
    $EXTRA_CONFIG ) >"$BUILD.configure.log" 2>&1 \
  || { tail -40 "$BUILD.configure.log" >&2; die "configure failed"; }

say "building"
make -C "$BUILD/_build" -j"$(nproc)" $MAKE_TARGETS >"$BUILD.make.log" 2>&1 \
  || { tail -40 "$BUILD.make.log" >&2; die "make failed"; }

say "installing"
make -C "$BUILD/_build" DESTDIR="$SYSROOT" $INSTALL_TARGETS \
  >"$BUILD.install.log" 2>&1 \
  || { tail -40 "$BUILD.install.log" >&2; die "install failed"; }

if [ -n "${PROVIDES_PC:-}" ]; then
  [ -f "$LIBC/pkgconfig/$PROVIDES_PC.pc" ] || \
    [ -f "$USR/share/pkgconfig/$PROVIDES_PC.pc" ] \
    || die "$PROVIDES_PC.pc was not installed"
fi
if [ -n "${PROVIDES_LIB:-}" ]; then
  [ -f "$LIBC/lib$PROVIDES_LIB.a" ] || die "lib$PROVIDES_LIB.a was not installed"
fi
say "done"
