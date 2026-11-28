#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# i3 session: bring up the session bus and GVfs, then run i3.
#
# i3 itself needs no D-Bus, but Thunar uses GIO, and GIO's volume monitor,
# trash and mounts come from GVfs over the session bus. Start the bus at a
# fixed socket rather than autolaunching: the daemon must be listening before
# gvfsd and Thunar ask for org.gtk.vfs.Daemon.

export DISPLAY=:0
export HOME=/root
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
export XDG_RUNTIME_DIR=/tmp/runtime-root
export XDG_CONFIG_HOME=/root/.config
export XDG_CACHE_HOME=/root/.cache
export XDG_DATA_DIRS=/usr/share:/usr/local/share
export DBUS_FATAL_WARNINGS=0
export NO_AT_BRIDGE=1

mkdir -p "$XDG_RUNTIME_DIR" "$HOME/.config" "$HOME/.cache" \
    /tmp/.X11-unix /var/cache/fontconfig
chmod 700 "$XDG_RUNTIME_DIR" 2>/dev/null

bus_socket=/tmp/.samsara-dbus
rm -f "$bus_socket"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$bus_socket"
dbus-daemon --session --nofork --address="$DBUS_SESSION_BUS_ADDRESS" \
    >/dev/console 2>&1 &
bus_pid=$!

tries=0
while [ ! -S "$bus_socket" ] && [ "$tries" -lt 200000 ]; do
    tries=$((tries + 1))
done
if [ ! -S "$bus_socket" ]; then
    echo "i3-start: session bus did not come up" >&2
    kill "$bus_pid" 2>/dev/null
    exit 1
fi

# GVfs registers org.gtk.vfs.Daemon on the bus; D-Bus can also activate it
# later from /usr/share/dbus-1/services, but starting it here removes the
# first-mount race.
/usr/libexec/gvfsd >/dev/console 2>&1 &
gvfs_pid=$!

exec /bin/i3 -c /etc/i3/config
