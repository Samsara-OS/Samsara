#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# xfce-start -- bring up an Xfce session on the display xinit already started.
#
# xinit starts Xfbdev and then runs this as its one client. Everything Xfce
# assumes about the session is here and nowhere else: the display name, the
# D-Bus session bus xfconf and xfce4-session talk over, and the XDG variables
# that decide where settings and caches live.
#
# The bus is started explicitly rather than left to libdbus autolaunch: an
# autolaunched bus lives only as long as the first client that asked for it,
# and xfce4-session asks for it from several processes at once.

export DISPLAY=:0
export LANG=C
export XDG_CURRENT_DESKTOP=XFCE
export XDG_MENU_PREFIX=xfce-
export XDG_SESSION_TYPE=x11
# GTK's AT-SPI bridge tries to activate a second D-Bus daemon. That daemon
# currently exits on Samsara, and GTK reports the activation failure while
# Xfce starts. Accessibility is optional for this initial desktop session;
# skip the bridge until the accessibility bus can run reliably.
export NO_AT_BRIDGE=1
# libdbus treats any warning as fatal by default: a single D-Bus hiccup calls
# _dbus_abort() -> abort(), which on this image ends in an mlibc sigaction trap
# (#UD) instead of a clean exit.  Keep the warning, drop the abort.
export DBUS_FATAL_WARNINGS=0
export HOME="${HOME:-/root}"
export XDG_RUNTIME_DIR=/tmp/runtime-root
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR" 2>/dev/null
export XDG_CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
export XDG_CACHE_HOME="${XDG_CACHE_HOME:-$HOME/.cache}"
export XDG_CONFIG_DIRS=/usr/etc/xdg:/etc/xdg
export XDG_DATA_DIRS=/usr/share:/usr/local/share

# Fontconfig creates its cache below these directories, but does not create
# the parent itself. Create all of its standard cache locations before any
# GTK/Xfce process starts asking it to resolve fonts.
mkdir -p "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME" \
    "$XDG_CACHE_HOME/fontconfig" "$HOME/.fontconfig" \
    /var/cache/fontconfig /tmp/.X11-unix

# The daemon runs as a plain background job (`--nofork`) at an address this
# script picks, rather than `--fork` and reading the address back out of its
# stdout. On this kernel the forked child has no parent left to watch it, and
# the shell's `read` of the address raced the daemon's own writes: the first
# client then connected to an address nobody was listening on. Naming the
# socket here removes both the fork and the parse, and waiting for the socket
# to appear removes the race.
bus_pid=
if [ -z "$DBUS_SESSION_BUS_ADDRESS" ]; then
    bus_socket=/tmp/.samsara-dbus
    rm -f "$bus_socket"
    export DBUS_SESSION_BUS_ADDRESS="unix:path=$bus_socket"
    dbus-daemon --session --nofork --address="$DBUS_SESSION_BUS_ADDRESS" \
        >/tmp/.samsara-dbus.log 2>&1 &
    bus_pid=$!
    tries=0
    while [ ! -e "$bus_socket" ] && [ "$tries" -lt 200000 ]; do
        tries=$((tries + 1))
    done
    if [ ! -e "$bus_socket" ]; then
        echo "xfce-start: the session bus did not come up:" >&2
        cat /tmp/.samsara-dbus.log >&2
        exit 1
    fi
fi

echo "xfce-start: session bus ${DBUS_SESSION_BUS_ADDRESS:-inherited}" >&2

# Seed the user xfconf channels from the shipped system definitions. The
# panel channel is packed into /etc/xdg (not /usr/etc/xdg), so look in both
# config dirs. Without a user channel the panel reads an empty /panels key
# and draws no panels at all.
xfconf_dir="$XDG_CONFIG_HOME/xfce4/xfconf/xfce-perchannel-xml"
mkdir -p "$xfconf_dir"
for channel in xfce4-session xfce4-panel xsettings; do
    [ -f "$xfconf_dir/$channel.xml" ] && continue
    for dir in /etc/xdg /usr/etc/xdg; do
        src="$dir/xfce4/xfconf/xfce-perchannel-xml/$channel.xml"
        if [ -f "$src" ]; then
            cp "$src" "$xfconf_dir/$channel.xml"
            break
        fi
    done
done

# xfconfd is D-Bus-activatable via its service file. The first client that
# asks for org.xfce.Xfconf makes dbus-daemon spawn it; GLib's async bus
# handshake on Samsara is fixed in the glib port, so the daemon now claims
# the name and StartServiceByName() returns normally. No manual launch here:
# activation gives exactly one xfconfd and a valid proxy in every client.

# Paint the root window first.  Without this the server's default background
# is whatever was left in the framebuffer, and only its cursor is visible.
if [ -x /usr/bin/xrootblue ]; then
    /usr/bin/xrootblue >/dev/null 2>&1
fi

# Start the failsafe clients directly. xfce4-session stalls after the WM on
# this kernel, so it is not used. --sm-client-disable makes each client skip
# the ICE session-manager handshake instead of spending ~50s timing out
# against a session manager that is not running. All four clients now link
# the fixed GLib, so their xfconf and D-Bus name ownership work.
# stderr on /dev/console is mirrored to the serial log by the kernel.
for client in xfwm4 xfsettingsd xfce4-panel xfdesktop; do
    "$client" --sm-client-disable >/dev/null 2>/dev/console &
done

wait
status=$?
[ -n "$bus_pid" ] && kill "$bus_pid" 2>/dev/null
exit "$status"
