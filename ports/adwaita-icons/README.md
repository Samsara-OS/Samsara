Adwaita icon theme port
=======================

Adwaita 3.38 is pinned deliberately: later releases replaced their PNG
icons with symbolic SVGs, which this tree cannot render because gdk-pixbuf
has no librsvg loader. The port copies the real PNG icons at 16, 22, 24, 32
and 48 pixels and generates an `index.theme` that lists exactly those
directories, so GTK icon lookups find usable icons rather than
`image-missing`.

    ./ports/adwaita-icons/build.sh
