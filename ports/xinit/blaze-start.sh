#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# blaze-start -- bring up a Blaze Desktop session on the display xinit started.
#
# xinit starts Xfbdev and then runs this as its one client. The order here
# matters: Blaze WM first, so it owns SubstructureRedirect on the root and can
# publish its EWMH properties, then Blaze Desktop, which reads those properties
# to build the tasklist and pager. Both programs are static images at /bin.
#
# Nothing here needs a D-Bus session bus, an XSETTINGS daemon or a session
# manager: the panel and the WM speak X11 directly. AT-SPI is disabled so GTK
# does not try to start an accessibility bus on its own.

export DISPLAY=:0
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
export LANG=C
# Match the login shell's prompt exactly, so a terminal launched from the
# panel looks the same as the fbterm session behind the display.
export PS1='\[\e[1;32m\]\u\[\e[0m\]@\[\e[1;36m\]\h\[\e[0m\]:\[\e[1;34m\]\w\[\e[0m\]\[\e[1;35m\]\$\[\e[0m\] '
export HOME="${HOME:-/root}"
export XDG_RUNTIME_DIR=/tmp/runtime-root
export XDG_CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
export XDG_CACHE_HOME="${XDG_CACHE_HOME:-$HOME/.cache}"
export XDG_CONFIG_DIRS=/etc/xdg
export XDG_DATA_DIRS=/usr/share:/usr/local/share
export XDG_SESSION_TYPE=x11
export XDG_CURRENT_DESKTOP=Blaze
export GDK_BACKEND=x11
export GTK_THEME=Greybird-dark
# GTK's accessibility bridge tries to activate a second D-Bus daemon. It is
# not part of this session, so keep GTK from reaching for it.
export NO_AT_BRIDGE=1

mkdir -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME" \
    "$XDG_CACHE_HOME/fontconfig" "$HOME/.fontconfig" \
    /var/cache/fontconfig /tmp/.X11-unix
chmod 700 "$XDG_RUNTIME_DIR" 2>/dev/null

wm_pid=
if [ -x /bin/blaze-wm ] || [ -x /usr/bin/blaze-wm ]; then
    wm=/bin/blaze-wm
    [ -x "$wm" ] || wm=/usr/bin/blaze-wm
    "$wm" >/dev/console 2>&1 &
    wm_pid=$!
else
    echo "blaze-start: blaze-wm is not installed" >&2
fi

# The desktop is the session: when it exits, xinit takes the display down.
desktop=/bin/blaze-desktop
[ -x "$desktop" ] || desktop=/usr/bin/blaze-desktop
if [ ! -x "$desktop" ]; then
    echo "blaze-start: blaze-desktop is not installed" >&2
    [ -n "$wm_pid" ] && kill "$wm_pid" 2>/dev/null
    exit 1
fi

"$desktop" >/dev/console 2>&1
status=$?
[ -n "$wm_pid" ] && kill "$wm_pid" 2>/dev/null
exit "$status"
