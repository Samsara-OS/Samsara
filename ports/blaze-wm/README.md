Blaze window manager
====================

What this is
------------

Blaze WM is Samsara's own X11 window manager. It draws decorated frames for
top-level windows, handles move/resize/minimize/maximize/close, keeps four
workspaces, and publishes the EWMH properties the Blaze Desktop panel reads.

There is no upstream to pin: the C sources under `src/` are this port. The
build is still deterministic -- it is a function of this directory and the
Samsara sysroot, with the same cross-compile and static-link rules the other X
clients use.

What it implements
------------------

* ICCCM `WM_STATE`, `WM_PROTOCOLS`/`WM_DELETE_WINDOW`, focus handling.
* EWMH: `_NET_SUPPORTED`, `_NET_SUPPORTING_WM_CHECK`, `_NET_CLIENT_LIST`,
  `_NET_ACTIVE_WINDOW`, `_NET_NUMBER_OF_DESKTOPS`, `_NET_CURRENT_DESKTOP`,
  `_NET_DESKTOP_NAMES`, `_NET_WORKAREA`, `_NET_WM_STATE`, `_NET_WM_DESKTOP`,
  `_NET_WM_WINDOW_TYPE`, `_NET_CLOSE_WINDOW`, `_NET_WM_MOVERESIZE`.
* Decorations: title bar with title and minimize/maximize/close buttons, in
  an Adwaita-inspired dark theme. Windows that set `_NET_WM_WINDOW_TYPE_DOCK`
  (the Blaze Desktop panel) are not decorated and stay above other windows.
* Mouse: drag the title bar to move, click a button to minimize/maximize/close.
* Keyboard: Alt+F4 close, Alt+F7 / Alt+Space move, Alt+F8 resize, Alt+F10
  maximize, Alt+Tab cycle windows, Super+1..4 switch workspace, Alt+Ctrl+L
  minimize.

How it talks to the desktop
---------------------------

The panel does not use D-Bus. It reads root-window properties published by
this WM and sends EWMH `ClientMessage`s to ask it to activate a window or
switch workspace. That keeps both programs independent and avoids the
threading and D-Bus problems complex upstream desktops hit on this kernel.

Building
--------

    ./ports/blaze-wm/build.sh

Prerequisites: a built mlibc sysroot with libX11, libXft, fontconfig,
FreeType and libXrender installed. Output: `target/user-blaze-wm.elf`
(installed at `/bin/blaze-wm` in the image), with a build-visible copy at
`build/sysroot/usr/bin/blaze-wm`.
