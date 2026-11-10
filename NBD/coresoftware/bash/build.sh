#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Build of bash, the Bourne Again SHell, against the Samsara kernel ABI.
#
# Not autoconf. bash ships a generated `configure`, and regenerating it would
# mean building bash's own tooling first to get a `configure` that is the same
# script it already committed. Upstream's is used as-is, driven by the
# environment and the flags below.
#
#   ./NBD/coresoftware/bash/build.sh
#
# Optional knobs:
#   SAMSARA_BASH_SRC   point at an existing checkout to reuse instead of cloning
#                     (still verified against the pinned SHA).
#
# Host requirements: git, clang with --target=x86_64-pc-samsara support, lld, a
# host C compiler (build-machine tools only, see CC_FOR_BUILD below), and a built
# mlibc sysroot (run NBD/coresoftware/mlibc/build.sh first).

set -euo pipefail

# The only commit this port is ever built from.
POINT_OF_TRUTH=9c465866b7d849378369ef700cbe2965aa9691e3
BASH_REPO="https://git.savannah.gnu.org/git/bash.git"
# A mirror of the same history, tried when Savannah 500s. The pin is a SHA, so
# whichever server serves it serves the same tree.
BASH_MIRROR="https://github.com/bminor/bash.git"

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../../.." && pwd)"
SRC="${SAMSARA_BASH_SRC:-$ROOT/build/bash-src}"
BUILD="$ROOT/build/bash-build"
SYSROOT="$ROOT/build/sysroot"
LIBC="$SYSROOT/usr/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"

say() { printf '\033[1;34m[bash]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[bash]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Preconditions --------------------------------------------------------
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot at $LIBC -- run NBD/coresoftware/mlibc/build.sh first"
[ -f "$LIBC/crt1.o" ] || die "no crt1.o at $LIBC -- run NBD/coresoftware/mlibc/build.sh first"
[ -d "$FREESTND" ] || die "no freestnd-c-hdrs at $FREESTND -- run NBD/coresoftware/mlibc/build.sh first"

# --- 1. Reconcile the pinned clone -------------------------------------------
if [ ! -d "$SRC/.git" ]; then
  if [ -n "${SAMSARA_BASH_SRC:-}" ]; then
    die "SAMSARA_BASH_SRC=$SRC is not a git checkout"
  fi
  say "cloning bash @ ${POINT_OF_TRUTH:0:12}"
  rm -rf "$SRC"
  # Shallow: one commit, one tree -- the pin. The full history is upstream's,
  # not ours, and on a slow network it is the difference between minutes and
  # seconds. Savannah 500s often enough that a mirror of the same history is
  # tried beside it (the pin is a SHA, so a mirror that serves it serves the
  # same bytes), and a server that refuses fetch-by-SHA falls back to a full
  # clone of the primary.
  git init -q "$SRC"
  git -C "$SRC" fetch --quiet --depth 1 "$BASH_REPO" "$POINT_OF_TRUTH" \
    || git -C "$SRC" fetch --quiet --depth 1 "$BASH_MIRROR" "$POINT_OF_TRUTH" \
    || git -C "$SRC" fetch --quiet "$BASH_REPO"
fi

# The pinned object being in the local object store satisfies the pin:
# contact the network only when it is not (builds stay offline once a
# pinned checkout is local).
if ! git -C "$SRC" cat-file -e "$POINT_OF_TRUTH^{commit}" 2>/dev/null; then
  git -C "$SRC" fetch --quiet --depth 1 "$BASH_REPO" "$POINT_OF_TRUTH" \
    || git -C "$SRC" fetch --quiet --depth 1 "$BASH_MIRROR" "$POINT_OF_TRUTH" \
    || git -C "$SRC" fetch --quiet "$BASH_REPO"
fi
if [ "$(git -C "$SRC" rev-parse HEAD)" != "$POINT_OF_TRUTH" ]; then
  say "checking out pinned commit"
  git -C "$SRC" checkout --quiet "$POINT_OF_TRUTH"
fi

if ! git -C "$SRC" diff --quiet HEAD; then
  say "restoring pristine tree (state left by a previous run)"
  git -C "$SRC" reset --hard "$POINT_OF_TRUTH"
  git -C "$SRC" clean -qfd
fi
dirty="$(git -C "$SRC" status --porcelain || true)"
if [ -n "$dirty" ]; then
  die "bash tree is not byte-identical to the pinned commit — refusing to build:
$dirty"
fi

# --- 2. Apply patches (idempotent) -------------------------------------------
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

# --- 3. Configure ------------------------------------------------------------
# Six of these are answers to questions autoconf cannot answer by running a
# program, because there is no Samsara binary the build machine can execute.
# Each one is an assertion about this system rather than a way past a test, and
# each is argued below, because an unanswered question in a shell's configure is
# a silently different shell.
#
#   ac_cv_prog_cc_c23=''       bash asks whether the compiler needs a flag to
#                              enable C23 and, finding that `-std=gnu23` makes
#                              its feature test pass, appends that flag to $CC.
#                              The test passing under C23 does not mean the shell
#                              should be C23: what it detects is that `bool` is a
#                              keyword, which is why the same compiler was asked
#                              and said no a moment earlier. Left alone, bash
#                              compiles as gnu23 and picks up C23 semantics --
#                              `()` meaning `(void)`, `bool` as a reserved word
#                              -- across twenty thousand lines of code written
#                              for none of it. The empty answer means "no flag
#                              needed", and the default standard is used.
#
#   bash_cv_getcwd_malloc=yes  asks whether getcwd(0, 0) returns a malloc'd
#                              buffer. Autoconf cannot run the test when cross
#                              compiling and answers *no*, and a wrong answer
#                              here is not a warning: `config-bot.h` then does
#
#                                  #if defined (HAVE_GETCWD) && defined (GETCWD_BROKEN)
#                                  #  undef HAVE_GETCWD
#                                  #endif
#
#                              bash builds its own getcwd replacement, and
#                              `lib/intl/dcigettext.c` -- the bundled gettext --
#                              answers the now-undefined HAVE_GETCWD by falling
#                              back to `getwd(3)`:
#
#                                  ld.lld: error: undefined symbol: getwd
#                                  >>> referenced by dcigettext.c
#
#                              So the answer is yes, and it is yes because it is
#                              true: mlibc's getcwd(NULL, 0) mallocs PATH_MAX and
#                              returns it. See options/posix/generic/unistd.cpp.
#
#   CC_FOR_BUILD, CFLAGS_FOR_BUILD
#                              the compiler and flags for the programs bash runs
#                              *at build time* -- mkbuiltins, mkversion, psize --
#                              which run on this machine, not on Samsara. Under
#                              a cross build bash already defaults these to `gcc`
#                              and `-g`; the flags are stated because a host
#                              compiler that defaults to C23 cannot build one of
#                              them. Under CROSS_COMPILING, `mkbuiltins.c`
#                              includes the conservative `buildconf.h` rather
#                              than config.h, and that file says nothing about
#                              stdbool.h, so `bashansi.h` does:
#
#                                  typedef unsigned char bool;
#
#                              which is an error wherever `bool` is a keyword:
#
#                                  error: 'bool' cannot be defined via 'typedef'
#                                  note: 'bool' is a keyword with '-std=c23' onwards
#
#                              -std=gnu17 is what that code was written for.
#
#   -D__linux__               bash's own readline defines `PC`, `BC` and `UP`
#                              itself on any system that is not Linux, because
#                              there it expects the curses library to have defined
#                              them first:
#
#                                  #if !defined (__linux__) && !defined (__gnu_hurd__)
#                                    && !defined (NCURSES_VERSION)
#                                  char PC, *BC, *UP;
#                                  #endif
#
#                              bash's bundled termcap defines all three too, and
#                              both objects end up in one link, so with the macro
#                              absent the final link fails:
#
#                                  ld.lld: error: duplicate symbol: PC
#                                  >>> defined at terminal.c
#                                  >>>            terminal.o:(PC) in archive lib/readline/libreadline.a
#                                  >>> defined at termcap.c
#                                  >>>            termcap.o:(.bss+0x8) in archive lib/termcap/libtermcap.a
#
#                              The macro is a statement about which termcap
#                              provides those symbols, and the statement is true:
#                              this is the Linux syscall ABI, which is what the
#                              condition selects for. The same macro is what
#                              ports/libpciaccess defines and why.
#
#   --without-bash-malloc     bash ships two mallocs. Its own is a debugging
#                              allocator that fills freed memory with a pattern,
#                              which is what you want under a debugger and not
#                              what you want as the system allocator.
#                              mlibc's is used instead.
#
#   --without-curses          bash's --with-curses would substitute the curses
#                              library for its own termcap. There is no curses
#                              library here and no need for one: bash's termcap
#                              is self-contained and the shell's prompt is not
#                              doing cursor addressing through it.
#
# readline is *not* passed as a switch, because bash has no --without-readline:
# `--enable-readline` turns it on, and what it finds is decided by whether the
# sysroot has the library. It does not, so bash builds the readline it carries,
# which is the one this shell actually uses. `--with-installed-readline` would
# ask for the system one and fail.
say "configuring (cross, static-pie, no curses, libc malloc)"
rm -rf "$BUILD"
mkdir -p "$BUILD/_build"

CROSS_CFLAGS="-ffreestanding -fno-stack-protector -fPIC"
# -fPIC for the reason ports/libxcb gives: every program here links -static-pie,
# so every object pulled into one has to be position independent.
#
# -static-pie and --image-base for the reasons ports/twm and user/build-init.sh
# give. Without -static-pie the link produces a PIE carrying the *build
# machine's* interpreter:
#
#     ELF 64-bit LSB pie executable, x86-64, dynamically linked,
#     interpreter /lib64/ld-linux-x86-64.so.2
#
# which is an image for a system with a dynamic loader that this one does not
# have. --image-base lifts the load address clear of the first page, which the
# kernel's loader rejects.
#
# crt1.o and libc.a in LDFLAGS rather than LIBS: see ports/libxdmcp.
CROSS_LDFLAGS="-static-pie -nostdlib -fuse-ld=lld -Wl,--defsym=syscall=__do_syscall4 -Wl,--build-id=none -Wl,--image-base=0x110000 $LIBC/crt1.o $LIBC/libc.a"

(
  cd "$BUILD/_build" && \
  CC="clang --target=x86_64-pc-samsara" \
  CFLAGS="$CROSS_CFLAGS" \
  CPPFLAGS="-D__linux__ -nostdinc -isystem $SYSROOT/usr/include -isystem $FREESTND" \
  LDFLAGS="$CROSS_LDFLAGS" \
  CC_FOR_BUILD=gcc \
  CFLAGS_FOR_BUILD="-std=gnu17 -g" \
  ac_cv_prog_cc_c23= \
  bash_cv_getcwd_malloc=yes \
  "$SRC/configure" \
    --build=x86_64-unknown-linux-gnu \
    --host=x86_64-pc-samsara \
    --prefix=/usr \
    --without-bash-malloc \
    --without-curses \
) >"$BUILD/configure.log" 2>&1 \
  || { tail -60 "$BUILD/configure.log" >&2; die "configure failed (full log: $BUILD/configure.log)"; }

# The three answers above, read back out of what configure decided rather than
# assumed, because a configure that ignored one of them does not say so -- it
# produces a shell.
CONF="$BUILD/_build/config.h"
[ -f "$CONF" ] || die "expected $CONF from configure; it is not there"

check_defined() {
  grep -q "^#define $1 1\$" "$CONF" \
    || die "configure did not decide that $1 -- the shell this produced is not the one the port describes:
$(grep -n "$1" "$CONF" || true)"
}
check_absent() {
  grep -qE "^/\* #undef $1 \*/\$" "$CONF" \
    || die "configure decided $1, which this port's answers were meant to prevent:
$(grep -n "$1" "$CONF" || true)"
}
check_defined HAVE_UNISTD_H
check_defined HAVE_SYS_WAIT_H
check_absent GETCWD_BROKEN
# `bash_cv_getcwd_malloc=yes` has to have taken effect, and the way it shows is
# through GETCWD_BROKEN, which is the macro that would otherwise be set and
# which config-bot.h turns back into an undefined HAVE_GETCWD.
say "answers verified: HAVE_UNISTD_H set, GETCWD_BROKEN unset"

# --- 4. Build ------------------------------------------------------------------
say "building"
make -C "$BUILD/_build" -j"$(nproc)" >"$BUILD/build.log" 2>&1 \
  || { tail -40 "$BUILD/build.log" >&2; die "make failed (full log: $BUILD/build.log)"; }

BASH_BIN="$BUILD/_build/bash"
[ -f "$BASH_BIN" ] || die "make produced no bash at $BASH_BIN"

# A link that produced a binary for the build machine is not a link that
# failed, so the shape of the result is checked rather than assumed. The error
# is specific about which half is wrong.
case "$(file -b "$BASH_BIN")" in
  *"interpreter"*)
    die "bash linked against the build machine's dynamic loader:
$(file -b "$BASH_BIN")" ;;
  *x86-64*) ;;
  *) die "bash is not an x86-64 object:
$(file -b "$BASH_BIN")" ;;
esac
[ "$(readelf -h "$BASH_BIN" | awk '/Type:/ {print $2}')" = "DYN" ] \
  || die "bash is not a position-independent executable; the kernel's loader wants one"
say "image: $(file -b "$BASH_BIN" | sed 's/, with debug_info.*//')"

# --- 5. Install ---------------------------------------------------------------
# Only the two programs. Not `make install`, which also installs 19 translated
# catalogues, an info manual, and two man pages -- none of which anything here
# reads, and the catalogues are built for locales this kernel does not have.
say "installing into $SYSROOT"
install -Dm755 "$BASH_BIN" "$SYSROOT/usr/bin/bash"
if [ -f "$BUILD/_build/bashbug" ]; then
  install -Dm755 "$BUILD/_build/bashbug" "$SYSROOT/usr/bin/bashbug"
fi

# --- 6. Report -----------------------------------------------------------------
# Not "bash --version": that would execute the binary this build just produced,
# on the machine that cannot execute it. The version string is read out of the
# image instead, which is a better answer than the source tree would give --
# this is the version the shell will actually report when it runs.
VERSION="$(strings -a "$BASH_BIN" | sed -n 's/^@(#)Bash version \(.*\) GNU$/\1/p' | head -1)"
[ -n "$VERSION" ] || die "no version string in the built image"
say "version: $VERSION"
say "done; pinned ${POINT_OF_TRUTH} at $SRC"
say "reproducibility fingerprint:"
sha256sum "$BASH_BIN" | sed 's/^/  /'