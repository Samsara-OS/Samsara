#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Build target/ext2.img: an ext2 filesystem carrying the distribution userland,
# for the NVMe + ext2 boot path.
#
# This is the disk the machine boots its userland from: ext2 mounts at /, so
# every exec -- including the kernel's boot spawns -- resolves against this
# image, not against the rootfs tar. A stale image therefore shadows every
# fresh build: after the boot-spawn cleanup, a disk built before it kept
# exec'ing httptest and fetchtest from the detached netproof init it still
# carried, and the pre-setsid getty it had -- there is nothing in the fresh
# tar to notice, because the tar was correct and simply not being read.
#
# Loop mounts want root; debugfs does not. File placements mirror the
# gen-rootfs DISTRIBUTION table (parsed from it, so the image and the tar
# layout cannot drift apart).
#
# Usage: sh tools/gen-ext2-testimg.sh

set -e

ROOT=$(cd "$(dirname "$0")/.." && pwd)
TARGET="$ROOT/target"
IMG="$TARGET/ext2.img"

for tool in mkfs.ext2 debugfs; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "gen-ext2: $tool missing" >&2
		exit 1
	fi
done

rm -f "$IMG"
truncate -s 512M "$IMG"
mkfs.ext2 -q -F -b 1024 -I 128 -O '^resize_inode' -N 512 -m 0 \
	-L samsaratest "$IMG"

# One debugfs script: directories, then each DISTRIBUTION entry as
#   write <host-file> <image-path>
# followed by a mode fixup, because `write` inherits the host file's mode and
# an image the loader cannot exec is a wasted boot.
SCRIPT=$(mktemp)
trap 'rm -f "$SCRIPT"' EXIT
{
	echo "mkdir /bin"
	echo "mkdir /usr"
	echo "mkdir /usr/bin"
	echo "mkdir /test"
	# DISTRIBUTION rows, already shell-quoted fasta pairs: parse with sed.
	grep -oE '\("[^"]+", "[^"]+"\)' "$ROOT/tools/gen-rootfs.py" |
	while IFS= read -r line; do
		path=$(printf '%s' "$line" | cut -d'"' -f2)
		image=$(printf '%s' "$line" | cut -d'"' -f4)
		if [ -f "$TARGET/$image" ]; then
			printf 'write %s %s\n' "$TARGET/$image" "$path"
			printf 'sif %s mode 0100755\n' "$path"
		else
			echo "# missing $image" >&2
		fi
	done
} > "$SCRIPT"

debugfs -w -f "$SCRIPT" "$IMG" >/dev/null

echo "gen-ext2: wrote $IMG ($(du -h "$IMG" | cut -f1))"
