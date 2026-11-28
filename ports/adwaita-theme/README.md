Adwaita theme port
==================

GTK 3 compiles the Adwaita theme into its own GResource, so a GTK program can
use it without any files installed. Blaze Desktop also wants the theme on
disk: for GTK lookups that are not satisfied by the built-in resource and for
programs that read a CSS file or asset by path.

This port copies the CSS and PNG assets out of the pinned GTK checkout at
`build/gtk3-src/gtk/theme/Adwaita`, so the theme and the library are the same
revision. Nothing is fetched: the source is already pinned by ports/gtk3.

The PNG filenames upstream uses make paths longer than the 100-byte name field
in the kernel's ustar reader and npkg. `tools/shorten-assets.py` gives each
asset a short deterministic name and rewrites the CSS references to match; an
`assets.txt` records the original names. GTK only ever looks up the name the
CSS gives it, so the installed theme is the same theme.

    ./ports/adwaita-theme/build.sh

The theme is installed at `build/sysroot/usr/share/themes/Adwaita/gtk-3.0`
and staged into `target/blaze-data/usr/share/themes/Adwaita/gtk-3.0` for the
boot image. A minimal `index.theme`, a GTK 3 `settings.ini` selecting Adwaita
and a hicolor `index.theme` are staged alongside it.
