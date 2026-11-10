#!/usr/bin/env bash
#
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Reproducible build of lwIP against the Samsara kernel ABI.
#
# Everything this port needs lives in this directory:
#   build.sh            this script
#   include/lwipopts.h  the lwIP configuration (tunables named in one place)
#   include/arch/cc.h   the arch glue lwIP's core headers reach for
#   port/sys_arch.c     the system port: sems/mutexes/mboxes/threads
#   port/sys_arch.h     the port's own types + the msgcount helper lwipd polls
#   README.md           what was decided and why
#
# No lwIP source is vendored. The script pins one upstream commit, clones it
# into build/ (gitignored), and compiles the core plus the netconn API layer
# into a static archive at -O2 freestanding. Deterministic within the pinned
# commit: the archive is a function of ports/lwip/ and the mlibc sysroot.
#
# There is no `output` key in ports.conf and deliberately so: lwIP installs
# liblwip.a plus its headers into the sysroot, like zlib does. The consumer is
# the network stack daemon (user/lwipd.c), which lives with the other user
# programs because its build is a plain userland link against libc + lwip.
#
#   ./NBD/coresoftware/lwip/build.sh
#
# Optional knobs:
#   SAMSARA_LWIP_SRC    point at an existing checkout to reuse instead of
#                       cloning (still verified against the pinned SHA).
#
# Output (installed into the sysroot):
#   build/sysroot/usr/lib/x86_64-pc-samsara/liblwip.a
#   build/sysroot/usr/include/lwip/*.h
#   build/sysroot/usr/include/{lwipopts.h,arch/cc.h,arch/sys_arch.h}
#   build/sysroot/usr/include/lwip/sys_arch.h (the port's helpers)
#
# Host requirements: git and clang with --target=x86_64-pc-samsara support.

set -euo pipefail

# The one commit this port is ever built from: lwIP 2.2.1.
POINT_OF_TRUTH=77dcd25a72509eb83f72b033d219b1d40cd8eb95
LWIP_REPO="https://git.savannah.gnu.org/git/lwip.git"

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../../.." && pwd)"
SRC="${SAMSARA_LWIP_SRC:-$ROOT/build/lwip-src}"
BUILD="$ROOT/build/lwip-build"
SYSROOT="$ROOT/build/sysroot"
LIBC="$SYSROOT/usr/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include

say() { printf '\033[1;34m[lwip]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[lwip]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Preconditions ---------------------------------------------------------
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot at $LIBC -- run NBD/coresoftware/mlibc/build.sh first"
[ -d "$FREESTND" ] || die "no freestnd-c-hdrs at $FREESTND -- run NBD/coresoftware/mlibc/build.sh first"

# --- 1. Reconcile the pinned clone ---------------------------------------------
if [ ! -d "$SRC/.git" ]; then
	if [ -n "${SAMSARA_LWIP_SRC:-}" ]; then
		die "SAMSARA_LWIP_SRC=$SRC is not a git checkout"
	fi
	say "cloning lwip @ ${POINT_OF_TRUTH:0:12}"
	rm -rf "$SRC"
	# Shallow: one commit, one tree -- the pin. The full history is upstream's,
	# not ours, and on a slow network it is the difference between minutes and
	# seconds. A server that refuses fetch-by-SHA falls back to a full fetch.
	git init -q "$SRC"
	git -C "$SRC" fetch --quiet --depth 1 "$LWIP_REPO" "$POINT_OF_TRUTH" \
		|| git -C "$SRC" fetch --quiet "$LWIP_REPO"
fi

# The pinned object being in the local object store satisfies the pin:
# contact the network only when it is not (builds stay offline once a
# pinned checkout is local).
if ! git -C "$SRC" cat-file -e "$POINT_OF_TRUTH^{commit}" 2>/dev/null; then
	git -C "$SRC" fetch --quiet --depth 1 "$LWIP_REPO" "$POINT_OF_TRUTH" \
		|| git -C "$SRC" fetch --quiet "$LWIP_REPO"
fi
if [ "$(git -C "$SRC" rev-parse HEAD)" != "$POINT_OF_TRUTH" ]; then
	say "checking out pinned commit"
	git -C "$SRC" checkout --quiet "$POINT_OF_TRUTH"
fi

if ! git -C "$SRC" diff --quiet HEAD \
	|| [ -n "$(git -C "$SRC" ls-files --others --exclude-standard)" ]; then
	say "restoring pristine tree (state left by a previous run)"
	git -C "$SRC" reset --hard "$POINT_OF_TRUTH" >/dev/null
	git -C "$SRC" clean -qfdx
fi

# --- 2. What gets compiled ----------------------------------------------------
#
# The TCP/IP core and its IPv4 protocols, and the netconn API layer -- that
# last one is not optional: the caller (the userspace network daemon) drives
# lwIP through netconn, and POSIX semantics arrive nowhere without it.
# IPv6 sources are deliberately absent: the configuration turns lwIP's
# families off, so the v6 trees would be empty translations at best.
#
# From src/netif only ethernet.c compiles: it defines the ethernet_input and
# ethernet_output the etharp bridge knit to the netif. The other netif trees
# (slipif, ppp, bridge) are drivers for hardware this daemon does not have.
#
# Also absent: the app layer (no httpd, no tftp daemons -- programs run in
# Samsara, not inside the stack). The BSD socket shim in src/api *is*
# compiled because LWIP_SOCKET builds it, but nothing outside links against
# it: the POSIX face lives in the sysdeps glue.

say "collecting source lists"
CORE_SOURCES=$(find "$SRC/src/core" -maxdepth 1 -name '*.c' | sort)
IPV4_SOURCES=$(find "$SRC/src/core/ipv4" -name '*.c' | sort)
API_SOURCES=$(find "$SRC/src/api" -name '*.c' | sort)
NETIF_SOURCES="$SRC/src/netif/ethernet.c"
ALL_SOURCES=$(printf '%s\n%s\n%s\n%s\n' "$CORE_SOURCES" "$IPV4_SOURCES" "$API_SOURCES" \
	"$NETIF_SOURCES" | sort -u)
COUNT=$(echo "$ALL_SOURCES" | wc -l)
say "building $COUNT sources (some translate to empty unions on this config)"

# --- 3. Compile ---------------------------------------------------------------
CFLAGS="-O2 -g -ffreestanding -fno-stack-protector -fPIC -nostdlibinc \
	-I$CLANG_INCLUDE -I$PORT/include -I$PORT/port -I$PORT/include/arch \
	-I$SYSROOT/usr/include -I$FREESTND \
	-I$SRC/src/include -Wall -Wno-unused-function -D_GNU_SOURCE \
	-DLWIP_ERRNO_STDINCLUDE"

rm -rf "$BUILD"
mkdir -p "$BUILD"

# The options headers are installed before the compile, not after: the
# compile must read THIS tree's lwipopts.h, not whatever a past install left
# in the sysroot (a config change would otherwise ship one build late, and
# the present run's options only reach the next run).
say "installing options headers ahead of the compile"
# The `arch/` directory is this port's, not anything a sysroot already
# carries: a fresh mlibc install creates no such directory, and cp into
# `.../arch/` needs it to exist before it will put a file inside.
mkdir -p "$SYSROOT/usr/include/arch"
cp "$PORT/include/lwipopts.h" "$SYSROOT/usr/include/"
cp "$PORT/include/arch/cc.h" "$SYSROOT/usr/include/arch/"
cp "$PORT/include/arch/sys_arch.h" "$SYSROOT/usr/include/arch/"

say "compiling lwip core + netconn API"
OBJS=""
for f in $ALL_SOURCES; do
	obj="$BUILD/$(basename "$f" .c).o"
	clang --target=x86_64-pc-samsara -c "$f" -o "$obj" $CFLAGS \
		|| die "compile failed for $f"
	OBJS="$OBJS $obj"
done

say "compiling sys_arch port"
clang --target=x86_64-pc-samsara -c "$PORT/port/sys_arch.c" \
	-o "$BUILD/sys_arch.o" $CFLAGS || die "sys_arch port failed to compile"
OBJS="$OBJS $BUILD/sys_arch.o"

say "archiving liblwip.a"
llvm-ar rcs "$BUILD/liblwip.a" $OBJS

# --- 4. Install into the sysroot ----------------------------------------------
say "installing into the sysroot"
mkdir -p "$LIBC" "$SYSROOT/usr/include"
cp "$BUILD/liblwip.a" "$LIBC/liblwip.a"
# Headers the compiled-in code needs get installed as a set rather than
# searched for one by one; everything under src/include/lwip is either used by
# lwipd or needed to expand a dependency chain, so pruning is more likely to
# break a consumer than to save a directory entry.
cp -r "$SRC/src/include/lwip" "$SYSROOT/usr/include/"
# The config the headers were compiled with — lwipopts.h and arch/cc.h have to
# be visible wherever a consumer re-expands lwip's own headers, because lwip
# header includes pick them up by path. Without them, any consumer compile
# that includes lwip/api.h dies before it gets to its own code.
mkdir -p "$SYSROOT/usr/include/arch"
cp "$PORT/include/lwipopts.h" "$SYSROOT/usr/include/"
cp "$PORT/include/arch/cc.h" "$SYSROOT/usr/include/arch/"
# netif/ethernet.h declares ethernet_input, which lwipd passes to
# netifapi_netif_add as the netif's input function.
cp -r "$SRC/src/include/netif" "$SYSROOT/usr/include/"
# The port's own helper declarations (sys_mbox_msgcount; see README). lwIP's
# sys.h expects it exactly here: arch/sys_arch.h.
ls "$SYSROOT/usr/include/arch" >/dev/null
cp "$PORT/include/arch/sys_arch.h" "$SYSROOT/usr/include/arch/"

# --- 5. The surface a consumer must find ---------------------------------------
say "checking the exported surface"
llvm-nm --defined-only --extern-only "$LIBC/liblwip.a" 2>/dev/null \
	| awk '$2 == "T" { print $3 }' | sort -u > "$BUILD/lwip-syms.txt"
for sym in netconn_new_with_proto_and_callback netconn_delete netconn_bind netconn_connect \
	netconn_listen_with_backlog netconn_accept netconn_recv netconn_send \
	netconn_write_partly netconn_close netconn_shutdown \
	netconn_getaddr tcpip_init sys_thread_new sys_now dhcp_start dhcp_supplied_address dns_getserver; do
	grep -qx "$sym" "$BUILD/lwip-syms.txt" \
		|| die "liblwip.a does not define $sym -- the build is incomplete"
done

exported=$(wc -l < "$BUILD/lwip-syms.txt")
say "exported surface: $exported functions"

say "fingerprint:"
sha256sum "$LIBC/liblwip.a" | sed 's/^/  /'
