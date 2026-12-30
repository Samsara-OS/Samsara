#!/bin/sh
# SPDX-License-Identifier: MIT
# Add packages to an already bootstrapped rootfs, without reinstalling it.
#
#   tools/rootfs-add.sh luakit [more packages...]
#
# STAGE selects the rootfs (default: the `make test` one).
set -eu
cd "$(dirname "$0")/.."
STAGE=${STAGE:-target/alpine-rootfs-test}
LIST=${LIST:-tools/alpine-packages-test.txt}
IMAGE=${APK_IMAGE:-alpine:edge}

[ "$#" -gt 0 ] || { echo "usage: $0 PACKAGE..." >&2; exit 1; }
[ -f "$STAGE/.installed" ] || { echo "$0: $STAGE is not bootstrapped yet" >&2; exit 1; }

# v3.22 is only there so the pinned gdk-pixbuf stays resolvable.
podman run --rm --pull=missing --security-opt label=disable \
    -v "$PWD/$STAGE:/rootfs" "$IMAGE" \
    apk --root /rootfs --keys-dir /etc/apk/keys \
    --repository http://dl-cdn.alpinelinux.org/alpine/v3.22/main \
    add --no-cache --no-scripts "$@"

# Record the packages so a future full bootstrap includes them too.
for package in "$@"; do
    grep -qxF "$package" "$LIST" || echo "$package" >> "$LIST"
done
# The stage now matches the lists: stop make from reinstalling everything.
touch "$STAGE/.installed"
echo "added to $STAGE: $*"
