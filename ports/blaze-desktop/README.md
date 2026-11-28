Blaze Desktop
=============

What this is
------------

Blaze Desktop is Samsara's own desktop shell, written for this tree rather
than ported from upstream. One GTK 3 program provides:

* a bottom panel with an applications menu, launchers, a tasklist, a four
  workspace pager, a clock and a logout button;
* a wallpaper manager with three shipped images and a runtime-drawn default,
  selected from the applications menu and remembered across logouts;
* all WM interaction through X11 EWMH root properties and ClientMessages, so
  no D-Bus session bus or GLib async work is needed to see the desktop.

It is built to run with `blaze-wm` (ports/blaze-wm). The panel declares
`_NET_WM_WINDOW_TYPE_DOCK` and a bottom `_NET_WM_STRUT`; the WM leaves docks
undecorated and keeps them above managed windows.

Panel behaviour
---------------

The tasklist reads `_NET_CLIENT_LIST` and `_NET_ACTIVE_WINDOW` from the root
window, so every window the WM manages appears as a button; clicking one sends
`_NET_ACTIVE_WINDOW` back to the WM. The pager reads `_NET_CURRENT_DESKTOP`
and sends `_NET_CURRENT_DESKTOP` to switch workspace. A 350 ms poll keeps both
in sync without any subscription or callback from the WM.

Icons
-----

Panel buttons, menu items and task buttons use the installed Adwaita PNG
icon theme, loaded through GTK's icon-theme API with the theme name forced
at startup. The Applications button uses `/usr/share/about/samsara.png`.
No generated placeholder icons are shipped.

Wallpaper manager
-----------------

On startup the shell uses, in order:

1. `BLAZE_WALLPAPER` from the environment,
2. the path saved in `~/.config/blaze/wallpaper`,
3. a cairo-drawn default.

The applications menu lists the images under `/usr/share/backgrounds/blaze`
and the drawn default. Choosing one repaints the root window, updates
`_XROOTPMAP_ID`/`ESETROOT_PMAP_ID` so the server repaints uncovered areas,
and saves the choice. Images are generated deterministically by
`tools/gen-wallpapers.py`; there is no external artwork or licence to carry.

Building
--------

    ./ports/blaze-desktop/build.sh

Prerequisites: a built mlibc sysroot with GTK 3 installed. Output:
`target/user-blaze-desktop.elf` (installed at `/bin/blaze-desktop`), a build
copy in `build/sysroot/usr/bin/`, and runtime data staged in
`target/blaze-data/` for the image.
