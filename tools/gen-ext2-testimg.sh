#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
# This is a basic shell script to make an ext2 image for virtual testing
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

# One debugfs script: directories, then every entry of the manifest
# gen-rootfs.py wrote alongside the tar -- the exact same layout, so the
# disk-root boot path and the ramfs boot cannot drift apart. The manifest is
# the whole contract: "archive-path<TAB>host-file", one entry per line.
SCRIPT=$(mktemp)
trap 'rm -f "$SCRIPT"' EXIT
{
	echo "mkdir /bin"
	echo "mkdir /etc"
	echo "mkdir /etc/fastfetch"
	echo "mkdir /usr"
	echo "mkdir /usr/bin"
	while IFS="	" read -r path host; do
		if [ -f "$host" ]; then
			printf 'write %s %s\n' "$host" "$path"
			printf 'sif %s mode 0100755\n' "$path"
		else
			echo "# missing $host" >&2
		fi
	done < "$TARGET/rootfs-manifest.txt"
} > "$SCRIPT"

debugfs -w -f "$SCRIPT" "$IMG" >/dev/null

echo "gen-ext2: wrote $IMG ($(du -h "$IMG" | cut -f1))"
