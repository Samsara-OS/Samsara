i3 window manager
=================

i3 is a pinned upstream X11 tiling window manager (release 4.25.1). This
port fetches it at build time, cross-compiles it with meson using the same
static sysroot as the rest of the tree, and stages `target/user-i3.elf`,
which the rootfs installs at `/bin/i3`.

`config` is the default configuration shipped to `/etc/i3/config`: Mod4
returns a terminal, switches workspace and kills/ reloads the WM.

Dependencies
------------

i3 declares more dependencies than this tree has ports for yet: xcb-util,
xcb-keysyms, xcb-icccm, xcb-cursor, xcb-xrm, xkbcommon, xkbcommon-x11,
yajl, startup-notification, pcre2, cairo and pango/glib. `build.sh` checks
for every `.pc` file before it fetches source and names the missing ones,
so a build stops as a dependency problem rather than a compiler error.
