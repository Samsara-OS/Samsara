Greybird theme port
===================

Greybird is the GTK 3 theme XFCE ships by default. This port installs the
light variant's PNG assets and compiled stylesheet into
`/usr/share/themes/Greybird`, plus the xfwm4 XPM button/title artwork that
Blaze WM loads with libXpm at startup.

Upstream builds its CSS from SCSS with `sassc`. Samsara's image build has no
Sass toolchain, so the two compiled stylesheets are checked into
`generated/`; `tools/regenerate-css.sh` records how to rebuild them from the
pinned checkout. The rest of the source comes from the pinned commit, so the
CSS and artwork stay at one revision.

    ./ports/greybird-theme/build.sh
