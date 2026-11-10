#!/usr/bin/env bash
#
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Reproducible build of netbsd-curses (libcurses + libterminfo) against the
# Samsara kernel ABI.
#
# This is the same method NBD/coresoftware/mlibc/build.sh uses: pin one
# upstream commit, clone it into build/ (gitignored), apply patches from
# patches/, build with the upstream rules, and print a fingerprint. No source
# is vendored.
#
# Everything this port needs lives in this directory:
#   build.sh              this script
#   patches/              patches applied on top of the pinned commit (may be
#                         empty; the loop below tolerates an absent directory)
#   README.md             what was changed and why
#
# Upstream's GNUmakefile is cross-aware (HOSTCC builds the host-side tic and
# nbperf tools, CC builds everything that runs on the machine) and has an
# `all-static` target, which is the one this port wants: there is no dynamic
# loader on this system, so everything is a static archive. The terminfo
# database is compiled INTO libterminfo.a (compiled_terms.c), so nothing has
# to be installed to /usr/share/terminfo at run time.
# - mlibc's glibc option group is off, so the sysroot has no <err.h>; the
#   port ships one in `compat/err.h` and every compile reaches it through
#   `-I$PORT/compat`. See that file's header for what it covers.
#
# Build-machine vars go through the environment (so upstream's own `+=`
# additions survive) and install locations go on the command line (so they
# override upstream's PREFIX defaults). The libs are installed into the same
# directory mlibc uses -- usr/lib/x86_64-pc-samsara -- so a consumer links
# -lcurses -lterminfo out of the one directory that already holds libc.a.
#
# Outputs:
#   build/sysroot/usr/include/{curses.h,ncurses.h,term.h,unctrl.h,termcap.h}
#   build/sysroot/usr/include/{panel.h,menu.h,eti.h,form.h}
#   build/sysroot/usr/lib/x86_64-pc-samsara/{libcurses.a,libterminfo.a,...}
#   build/sysroot/usr/bin/{tic,tset,reset,tput,clear,infocmp,tabs}
#   target/user-{tic,tset,reset,tput,clear,infocmp,tabs}.elf
#
# Host requirements: git, clang with --target=x86_64-pc-samsara support,
# llvm-ar/llvm-ranlib, a built mlibc sysroot (run NBD/coresoftware/mlibc/build.sh
# first).
#
# Consumers: NBD/coresoftware/bsddialog (and any future TUI program) link
# -lcurses -lterminfo from this sysroot.

set -euo pipefail

POINT_OF_TRUTH=51d179dad861640caeb76674b5908ccd79f04fae
REPO="https://github.com/sabotage-linux/netbsd-curses.git"

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../../.." && pwd)"
SRC="${SAMSARA_CURSES_SRC:-$ROOT/build/netbsd-curses-src}"
SYSROOT="$ROOT/build/sysroot"
LIBC="$SYSROOT/usr/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"

say() { printf '\033[1;34m[netbsd-curses]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[netbsd-curses]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Preconditions --------------------------------------------------------
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot at $LIBC -- run NBD/coresoftware/mlibc/build.sh first"
[ -d "$FREESTND" ] || die "no freestanding C headers at $FREESTND -- run NBD/coresoftware/mlibc/build.sh first"

# --- 1. Reconcile the pinned clone -------------------------------------------
if [ ! -d "$SRC/.git" ]; then
  if [ -n "${SAMSARA_CURSES_SRC:-}" ]; then
    die "SAMSARA_CURSES_SRC=$SRC is not a git checkout"
  fi
  say "cloning netbsd-curses @ ${POINT_OF_TRUTH:0:12}"
  rm -rf "$SRC"
  # Shallow: one commit, one tree -- the pin. The full history is upstream's,
  # not ours, and on a slow network it is the difference between minutes and
  # seconds. A server that refuses fetch-by-SHA falls back to a full fetch.
  git init -q "$SRC"
  git -C "$SRC" fetch --quiet --depth 1 "$REPO" "$POINT_OF_TRUTH" \
    || git -C "$SRC" fetch --quiet "$REPO"
fi

# The pinned object being in the local object store satisfies the pin:
# contact the network only when it is not (builds stay offline once a
# pinned checkout is local).
if ! git -C "$SRC" cat-file -e "$POINT_OF_TRUTH^{commit}" 2>/dev/null; then
  git -C "$SRC" fetch --quiet --depth 1 "$REPO" "$POINT_OF_TRUTH" \
    || git -C "$SRC" fetch --quiet "$REPO"
fi
if [ "$(git -C "$SRC" rev-parse HEAD)" != "$POINT_OF_TRUTH" ]; then
  say "checking out pinned commit"
  git -C "$SRC" checkout --quiet "$POINT_OF_TRUTH"
fi

# Roll back residue from a previous run so re-running is idempotent.
if ! git -C "$SRC" diff --quiet HEAD; then
  say "restoring pristine tree (state left by a previous run)"
  git -C "$SRC" reset --hard "$POINT_OF_TRUTH"
  git -C "$SRC" clean -qfd
fi
dirty="$(git -C "$SRC" status --porcelain || true)"
if [ -n "$dirty" ]; then
  die "netbsd-curses tree is not byte-identical to the pinned commit -- refusing to build:
$dirty"
fi

# --- 2. Apply patches (idempotent) --------------------------------------------
mkdir -p "$PORT/patches"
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

# --- 3. Build ------------------------------------------------------------------
# The flags stay in step with the rest of the tree: -nostdinc plus explicit
# -isystem so no host header leaks in, -fPIE so the objects fit the
# static-PIE links, -fPIC because the same objects build the static archives.
# `-static-pie` in LDFLAGS is also what flips upstream's STATIC_BINS logic, so
# the target tools link the static libterminfo archive.
CC="clang --target=x86_64-pc-samsara"
COMMON="-ffreestanding -nostdinc -fno-builtin -fPIE -fPIC -D_GNU_SOURCE -O2 \
  -isystem $SYSROOT/usr/include -isystem $FREESTND \
  -I$PORT/compat"
LINK="-nostdlib -static-pie -Wl,--image-base=0x110000 \
  -Wl,--defsym=syscall=__do_syscall4 -Wl,--build-id=none"

# The freestanding-link __dso_handle anchor every program image in this tree
# links explicitly (see the top-level Makefile's build/anchor.c). The compat
# hsearch implementation goes beside it: mlibc declares <search.h> but does
# not implement it, and tic needs it (see compat/hsearch.c).
ANCHOR="$(mktemp -d)/anchor.c"
printf 'void *__dso_handle = 0;\n' > "$ANCHOR"
clang --target=x86_64-pc-samsara -ffreestanding -nostdinc -fno-builtin \
  -c -o "$SRC/anchor.o" "$ANCHOR"
clang --target=x86_64-pc-samsara -ffreestanding -nostdinc -fno-builtin -fPIE -O2 \
  -isystem "$SYSROOT/usr/include" -isystem "$FREESTND" -I"$PORT/compat" \
  -c -o "$SRC/hsearch.o" "$PORT/compat/hsearch.c"
clang --target=x86_64-pc-samsara -ffreestanding -nostdinc -fno-builtin -fPIE -O2 \
  -isystem "$SYSROOT/usr/include" -isystem "$FREESTND" -I"$PORT/compat" \
  -c -o "$SRC/mkstemp.o" "$PORT/compat/mkstemp.c"

say "building (all-static, freestanding clang)"
# A stale `tic/host_tic` -- the native branch's symlink to the target binary,
# left by an earlier interrupted run -- survives make's up-to-date check (its
# mtime is newer than its prerequisites) and then SIGILLs the host when
# genterms runs it. This cross build always relinks the host tool.
rm -f "$SRC/tic/host_tic"

# The variables are named once: every make invocation carries the same
# toolchain, because the branches they select must not drift. install-static
# regenerates compiled_terms.c and re-runs the host_tic rules -- and a make
# invocation without CC/HOSTCC evaluates HOSTCC ?= $(CC) with CC defaulting
# to cc, flips CROSSCOMPILING to 0, and replaces the host tool with a symlink
# to the target binary, which the host then executes (SIGILL). They travel in
# a bash array so the CC value's spaces stay inside one make argument.
MAKE_ARGS=(
  "CC=$CC $COMMON"
  "HOSTCC=cc"
  "AR=llvm-ar"
  "RANLIB=llvm-ranlib"
  "CFLAGS=-O2"
  "LDFLAGS=$LINK $LIBC/crt1.o $LIBC/libc.a $SRC/anchor.o $SRC/hsearch.o $SRC/mkstemp.o"
)
make -C "$SRC" all-static \
  "${MAKE_ARGS[@]}" \
  --no-print-directory

# --- 4. Install into the sysroot ----------------------------------------------
say "installing into the sysroot"
make -C "$SRC" install-static \
  "${MAKE_ARGS[@]}" \
  DESTDIR="$SYSROOT" \
  PREFIX=/usr \
  LIBDIR=/usr/lib/x86_64-pc-samsara \
  INCDIR=/usr/include \
  BINDIR=/usr/bin \
  MANDIR=/usr/share/man \
  --no-print-directory

# --- 5. Stage the machine programs ----------------------------------------------
# The rootfs packer is dumb on purpose: it packs every target/user-*.elf it
# finds, so each port stages its own images. The terminfo tools are what a TUI
# program's user needs at run time (and `clear` is a script shipped beside
# tput); the libraries and headers stay in the sysroot for consumers.
for prog in tic tset reset tput clear infocmp tabs; do
  if [ -f "$SYSROOT/usr/bin/$prog" ]; then
    cp "$SYSROOT/usr/bin/$prog" "$ROOT/target/user-$prog.elf"
  else
    say "note: $prog was not installed (skipping)"
  fi
done

# --- 6. Report -------------------------------------------------------------------
say "done; pinned ${POINT_OF_TRUTH} at $SRC"
ls -l "$LIBC"/libcurses.a "$LIBC"/libterminfo.a | sed 's/^/  /'
say "reproducibility fingerprints:"
sha256sum "$LIBC/libcurses.a" "$LIBC/libterminfo.a" | sed 's/^/  /'
