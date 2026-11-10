#!/usr/bin/env bash
#
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Reproducible build of mlibc against the Samsara kernel ABI.
#
# Everything this port needs lives in this directory:
#   build.sh                  this script
#   samsara.cross-file        the freestanding clang cross/meson config
#   patches/                  patches applied on top of the pinned mlibc commit
#   sysdeps/samsara/          the Samsara sysdep tag (ABI bits, syscall glue)
#
# No mlibc source is vendored. The script pins one upstream commit, clones it
# into build/ (gitignored), applies the patches, drops the sysdeps tag into the
# tree, then builds + installs a static libc with the freestanding clang
# toolchain declared in samsara.cross-file.
#
# Deterministic within a pinned commit: for the same mlibc SHA the output
# sysroot is a function of ports/mlibc/ only (see the sha256sum printed at the
# end for a quick reproducibility check).
#
#   ./NBD/coresoftware/mlibc/build.sh
#
# Optional knobs:
#   SAMSARA_MLIBC_SRC   point at an existing mlibc checkout to reuse instead of
#                       cloning (still verified against the pinned SHA).
#
# Outputs (installed sysroot):
#   build/sysroot/usr/lib/x86_64-pc-samsara/{libc.a,crt1.o,...}
#   build/sysroot/usr/include/*  (mlibc headers + abi-bits)
#
# Host requirements: git, ninja, meson (>= 1.3.0), clang/clang++ with
# --target=x86_64-pc-samsara support, llvm-ar, lld.

set -euo pipefail

POINT_OF_TRUTH=3bf6b90851b4390ebccf068a316459aa7702d95e
MLIBC_REPO="https://github.com/managarm/mlibc.git"

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../../.." && pwd)"
MLIBC_SRC="${SAMSARA_MLIBC_SRC:-$ROOT/build/mlibc-src}"
MLIBC_BUILD="$ROOT/build/mlibc-build"
SYSROOT="$ROOT/build/sysroot"
# The sysdep's own include tree, which carries this port's headers that meson
# does not install -- the vendored Linux UAPI headers among them. See
# sysdeps/samsara/include/linux-README.md.
SYSDEP_INCLUDE="$PORT/sysdeps/samsara/include"

say() { printf '\033[1;34m[mlibc]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[mlibc]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Reconcile the pinned clone -----------------------------------------
if [ ! -d "$MLIBC_SRC/.git" ]; then
  if [ -n "${SAMSARA_MLIBC_SRC:-}" ]; then
    die "SAMSARA_MLIBC_SRC=$MLIBC_SRC is not a git checkout"
  fi
  say "cloning mlibc @ ${POINT_OF_TRUTH:0:12}"
  rm -rf "$MLIBC_SRC"
  # Shallow: one commit, one tree -- the pin. The full history is upstream's,
  # not ours, and on a slow network it is the difference between minutes and
  # seconds. A server that refuses fetch-by-SHA falls back to a full fetch.
  git init -q "$MLIBC_SRC"
  git -C "$MLIBC_SRC" fetch --quiet --depth 1 "$MLIBC_REPO" "$POINT_OF_TRUTH" \
    || git -C "$MLIBC_SRC" fetch --quiet "$MLIBC_REPO"
fi

# The pinned object being in the local object store satisfies the pin:
# contact the network only when it is not (builds stay offline once a
# pinned checkout is local).
if ! git -C "$MLIBC_SRC" cat-file -e "$POINT_OF_TRUTH^{commit}" 2>/dev/null; then
  git -C "$MLIBC_SRC" fetch --quiet --depth 1 "$MLIBC_REPO" "$POINT_OF_TRUTH" \
    || git -C "$MLIBC_SRC" fetch --quiet "$MLIBC_REPO"
fi
if [ "$(git -C "$MLIBC_SRC" rev-parse HEAD)" != "$POINT_OF_TRUTH" ]; then
  say "checking out pinned commit"
  git -C "$MLIBC_SRC" checkout --quiet "$POINT_OF_TRUTH"
fi

# Roll back any residue from a previous run (idempotent re-runs), then fail
# on anything the port doesn't own. The copied sysdeps/ and an applied patch
# are expected after a prior build; anything else means the tree was tampered
# with and would silently produce a different libc.
if ! git -C "$MLIBC_SRC" diff --quiet HEAD; then
  say "restoring pristine tree (state left by a previous run)"
  git -C "$MLIBC_SRC" reset --hard "$POINT_OF_TRUTH"
fi
dirty="$(git -C "$MLIBC_SRC" status --porcelain | grep -v '^?? sysdeps/samsara/$' || true)"
if [ -n "$dirty" ]; then
  die "mlibc tree is not byte-identical to the pinned commit — refusing to build:
$dirty"
fi

# --- 1. Apply Samsara patches (idempotent) ---------------------------------
# Three cases, not two. `apply --check` fails both when the patch is already
# applied and when it does not apply at all -- and for reasons that have nothing
# to do with each other, such as the patch file being unreadable. Reporting both
# as "already applied" is how a patch stops being applied without anyone finding
# out: the build succeeds, and the tree is quietly missing the fix. That is not
# hypothetical here; it is exactly what happened to the second runtime-linker
# patch, whose absence then presented as a page fault in symbol resolution a
# long way from the patch that should have prevented it.
for patch in "$PORT"/patches/*.patch; do
  [ -e "$patch" ] || continue
  if git -C "$MLIBC_SRC" apply --check "$patch" 2>/dev/null; then
    say "applying $(basename "$patch")"
    git -C "$MLIBC_SRC" apply "$patch"
  elif git -C "$MLIBC_SRC" apply --reverse --check "$patch" 2>/dev/null; then
    say "skipping already-applied $(basename "$patch")"
  else
    die "$(basename "$patch") does not apply cleanly to ${POINT_OF_TRUTH:0:12}
The pinned commit and this port's patches have drifted apart."
  fi
done

# --- 2. Copy the Samsara sysdeps into the tree ------------------------------
say "syncing sysdeps/samsara"
rm -rf "$MLIBC_SRC/sysdeps/samsara"
cp -r "$PORT/sysdeps/samsara" "$MLIBC_SRC/sysdeps/samsara"

# --- 3. Configure meson ------------------------------------------------------
# The sysroot is removed, but *only this port's share of it*, and which paths
# those are is recorded by the previous run rather than guessed here. That
# matters because the sysroot is shared: the protocol and font ports install
# their headers and archives into the same tree, and a wipe of the whole thing
# destroys them. The damage is silent -- the ports that owned those files are
# not in every capability selection, so `make iso` does not rebuild them, the
# build reports success, and the next link fails on a missing libz.a that says
# nothing about a sysroot emptied twenty minutes earlier.
#
# So the manifest is the answer to "what did this port put here", and a wipe
# that cannot name its victims is not a wipe, it is a deletion.
# Recorded per run rather than derived from the install plan, because the plan
# is meson's and would have to be reproduced exactly to be worth anything. The
# list is a *difference*: what is in the sysroot now that was not there, or was
# different, before this run's install.
#
# A plain "list everything under usr" would be simpler and wrong. The sysroot is
# shared, so that list grows by one entry per file every other port installs,
# and the next run takes those files out again -- which is the same deletion,
# one run later and much harder to attribute.
MANIFEST="$ROOT/build/.mlibc-sysroot-manifest"
if [ -f "$MANIFEST" ]; then
  say "removing $(wc -l < "$MANIFEST" | tr -d ' ') paths this port installed last time"
  while read -r path; do
    [ -n "$path" ] && rm -f "$SYSROOT/$path"
  done < "$MANIFEST"
  # Directories left behind and now empty, deepest first. `sort -r` on a path
  # list puts children before parents because a child path always has its
  # parent's as a prefix and more characters after it, so one reverse sort is
  # enough to clear a whole tree without a second pass.
  cut -d/ -f1-9 "$MANIFEST" | sort -ur | while read -r dir; do
    [ -d "$SYSROOT/$dir" ] && rmdir "$SYSROOT/$dir" 2>/dev/null || true
  done
  rm -f "$MANIFEST"
fi
rm -rf "$MLIBC_BUILD"
say "meson setup (freestanding clang, static lib)"

# Stamp the build into the libc as SAMSARA_BUILD, which the port's `uname`
# reports in the version field. A bug report that pastes `uname` output then
# identifies the build it came from, which is the whole reason that field exists.
# ISO 8601 UTC, so it sorts and parses.
#
# The date is the *pinned commit's*, not the wall clock's, and that is not a
# detail. The stamp is compiled into `libc.a`, so a clock reading makes the
# library different on every build and the fingerprint printed at the end of this
# script different with it -- which makes the fingerprint useless for the one
# thing a fingerprint is for. The claim this script makes is that a fresh clone
# builds the same bytes, and a timestamp in the artifact is exactly the kind of
# thing that quietly makes that false.
#
# The commit's own date is also the more useful half of the answer to "which build
# is this?". "When did someone run build.sh" is a property of the machine;
# "which mlibc" is a property of the bug. The commit is what is pinned, so the
# date follows from it and needs no separate bookkeeping.
if ! SAMSARA_BUILD="$(git -C "$MLIBC_SRC" log -1 --format=%cI "$POINT_OF_TRUTH" 2>/dev/null)"; then
  die "cannot read the commit date of $POINT_OF_TRUTH"
fi
# `%cI` is an offset-bearing ISO 8601 date ("2026-09-13T17:43:55+02:00"). Trim it
# to the UTC `Z` form so it matches what a reader expects from a build stamp.
SAMSARA_BUILD="$(date -u -d "$SAMSARA_BUILD" +%Y-%m-%dT%H:%M:%SZ)"
say "build stamp: $SAMSARA_BUILD (from mlibc ${POINT_OF_TRUTH:0:12})"

# The stamp has to survive two layers of shell and meson's argument splitting,
# and a `:` in a `-D` value is read as a meson key separator, so the value is
# passed through the environment and the port's meson.build reads it from there.
# `yy-mm-ddTHH:MM:SSZ` stays unambiguous; the colons are inside a single-quoted
# meson string.
SAMSARA_BUILD="$SAMSARA_BUILD" meson setup "$MLIBC_BUILD" "$MLIBC_SRC" \
  --cross-file="$PORT/samsara.cross-file" \
  --prefix=/usr \
  --libdir=lib/x86_64-pc-samsara \
  -Ddefault_library=static \
  -Dlibgcc_dependency=false \
  -Duse_freestnd_hdrs=enabled \
  -Dbuild_tests=false \
  -Dheaders_only=false \
  -Dwerror=false \
  -Dcpp_std=gnu++23

# --- 4. Build ---------------------------------------------------------------
say "ninja"
ninja -C "$MLIBC_BUILD"

# --- 5. Install a sysroot ----------------------------------------------------
say "installing sysroot"

# What is already in the tree, hashed, so the difference after installing can be
# attributed to this port. Taken from the sysroot rather than from a saved copy
# because the sysroot is shared and may have been written to since the last run.
BEFORE=$(mktemp)
trap 'rm -f "${BEFORE:-/nonexistent}"' EXIT
if [ -d "$SYSROOT" ]; then
  ( cd "$SYSROOT" && find usr -type f -print0 | sort -z | xargs -0 -r sha256sum ) > "$BEFORE"
fi

DESTDIR="$SYSROOT" ninja -C "$MLIBC_BUILD" install

# The vendored Linux UAPI headers, installed alongside meson's.
#
# The sysdep's own include directory is on the *compile* path but meson only
# installs the headers it has been told about, so a header dropped there is
# visible while building the library and absent from the sysroot afterwards --
# which is exactly the wrong way round, because the consumers are the programs
# that need them and they read the sysroot.
#
# Copied rather than listed one by one in meson.build because the sysdep's
# include tree is not a meson subdirectory: it is a directory this port owns,
# and a file added to it should be installed by adding a file to it.
#
# See sysdeps/samsara/include/linux-README.md for what these are and which of
# the interfaces they describe the kernel actually implements.
say "installing the vendored Linux UAPI headers"
for dir in linux asm asm-generic; do
  [ -d "$SYSDEP_INCLUDE/$dir" ] || continue
  mkdir -p "$SYSROOT/usr/include/$dir"
  cp -a "$SYSDEP_INCLUDE/$dir/." "$SYSROOT/usr/include/$dir/"
done
# The headers this port adds to `sys/`, named one by one rather than by copying
# the directory. `sys/` is not this port's alone -- meson installs mlibc's own
# headers there, and a wholesale copy would be sweeping up files that belong to
# the option headers and happen to share a name.
#
# `sysmacros.h` is glibc's name for `major` and `minor`; `kd.h` and `vt.h` are
# the two the X server includes under that spelling rather than `linux/`. All
# three are for the same reason and with the same consequence: a program names a
# header that does not exist here and the build stops on the name rather than on
# anything the port could have anticipated.
for h in sysmacros.h kd.h vt.h; do
  if [ -f "$SYSDEP_INCLUDE/sys/$h" ]; then
    mkdir -p "$SYSROOT/usr/include/sys"
    cp -a "$SYSDEP_INCLUDE/sys/$h" "$SYSROOT/usr/include/sys/"
  fi
done
# The two ABI headers user programs compile against: `bits/syscall.h` is the
# syscall plumbing (the `__do_syscallN` family and the `syscall` overloads),
# `bits/samsara-abi.h` is the number table both sides of the exit agree on.
# They live in the sysdep's include tree because the library builds with them
# by that path; bits/ is mlibc's own namespace and meson installs nothing
# there, so these are named one by one like the sys/ files above rather than
# copied wholesale, which would be sweeping up whatever mlibc puts in bits/
# later.
for h in samsara-abi.h syscall.h; do
  if [ -f "$SYSDEP_INCLUDE/bits/$h" ]; then
    mkdir -p "$SYSROOT/usr/include/bits"
    cp -a "$SYSDEP_INCLUDE/bits/$h" "$SYSROOT/usr/include/bits/"
  fi
done
say "  $(find "$SYSROOT/usr/include/linux" "$SYSROOT/usr/include/asm" \
            "$SYSROOT/usr/include/asm-generic" -name '*.h' 2>/dev/null | wc -l | tr -d ' ') kernel headers, and sys/{$(cd "$SYSDEP_INCLUDE/sys" && ls *.h 2>/dev/null | tr '\n' ' ')}"

# Record what landed, relative to the sysroot, so the next run can take exactly
# this back out.
#
# Compared by content hash rather than by name, because a name that was already
# there does not mean this port does not own it: mlibc overwrites its own
# headers on every rebuild, and those must be removable too, while a header
# another port installed under a name mlibc never uses must not be.
python3 - "$SYSROOT" "$BEFORE" "$MANIFEST" <<'PYEOF'
import hashlib
import pathlib
import sys

sysroot, before_path, out_path = (pathlib.Path(x) for x in sys.argv[1:4])

before = {}
if before_path.exists():
    for line in before_path.read_text().splitlines():
        digest, _, name = line.partition("  ")
        before[name] = digest

owned = []
for f in sorted(sysroot.glob("usr/**/*")):
    if not f.is_file():
        continue
    name = str(f.relative_to(sysroot))
    digest = hashlib.sha256(f.read_bytes()).hexdigest()
    if before.get(name) != digest:
        owned.append(name)

out_path.write_text("".join(n + "\n" for n in owned))
print("recorded %d installed paths in %s" % (len(owned), out_path.name))
PYEOF

# --- 6. Report ---------------------------------------------------------------
say "done; pinned ${POINT_OF_TRUTH} at $MLIBC_SRC"
ls -l "$SYSROOT/usr/lib/x86_64-pc-samsara/" | sed 's/^/  /'
say "reproducibility fingerprints:"
sha256sum \
  "$SYSROOT/usr/lib/x86_64-pc-samsara/libc.a" \
  "$SYSROOT/usr/lib/x86_64-pc-samsara/crt1.o" | sed 's/^/  /'