#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
# Build the test disk from the exact same rootfs manifest as the boot tar.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
TARGET="$ROOT/target"
IMG="$TARGET/ext2.img"
MANIFEST="$TARGET/rootfs-manifest.txt"

for tool in mkfs.ext2 debugfs; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "gen-ext2: $tool missing" >&2
		exit 1
	fi
done

rm -f "$IMG"
truncate -s 1G "$IMG"
mkfs.ext2 -q -F -b 1024 -I 128 -O '^resize_inode' -N 32768 -m 0 \
	-L samsaratest "$IMG"

SCRIPT=$(mktemp)
trap 'rm -f "$SCRIPT"' EXIT

write_kind() {
	kind=$1
	while IFS="$(printf '\t')" read -r path entry_kind mode data; do
		[ "$entry_kind" = "$kind" ] || continue
		case "$kind" in
			dir)
				printf 'mkdir /%s\n' "$path"
				mode_type=040000
				;;
			symlink)
				printf 'symlink /%s %s\n' "$path" "$data"
				continue
				;;
			file)
				printf 'write %s /%s\n' "$data" "$path"
				mode_type=0100000
				;;
		esac
		full_mode=$(printf '%o' "$((mode_type + 0$mode))")
		printf 'sif /%s mode 0%s\n' "$path" "$full_mode"
	done < "$MANIFEST"
}

{
	write_kind dir
	write_kind symlink
	write_kind file
} > "$SCRIPT"

debugfs -w -f "$SCRIPT" "$IMG" >/dev/null
echo "gen-ext2: wrote $IMG ($(du -h "$IMG" | cut -f1))"
