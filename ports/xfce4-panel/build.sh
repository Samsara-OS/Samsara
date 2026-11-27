#!/usr/bin/env bash
#
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 Harsh Nikarsa
#
# Build of xfce4-panel against the Samsara kernel ABI.
#
# Same method as ports/xfwm4/build.sh: pin one upstream commit, clone it into
# build/ (gitignored), bootstrap with autopoint + autoreconf and the XFCE
# macros, build with the package's own autotools, install into the sysroot.
# No xfce4-panel source is vendored.
#
# xfce4-panel is the desktop's taskbar: the plugin host, the panel window and
# the wrapper that runs a plugin out of process. It links gtk3, libxfce4ui,
# libxfconf, garcon (menu library and its GtkMenu widget), exo, and
# libxfce4windowing -- the last two because a panel must enumerate the screens,
# workspaces and windows of the session it belongs to.
#
#   ./ports/xfce4-panel/build.sh
#
# Output (installed into the sysroot):
#   build/sysroot/usr/bin/xfce4-panel
#   build/sysroot/usr/bin/xfce4-panel-wrapper (plus the plugin wrappers)
#   build/sysroot/usr/lib/x86_64-pc-samsara/libxfce4panel-2.0.a
#   build/sysroot/usr/share/xfce4/panel/plugins/*.desktop
#
# Host requirements: git, autoconf, automake, libtool, autopoint, make,
# pkg-config, clang with --target=x86_64-pc-samsara, lld, and a sysroot with
# mlibc + gtk3 + libxfce4util + libxfce4ui + xfconf + garcon + exo +
# libxfce4windowing + libwnck.

set -euo pipefail
# Resolved before any port prepends the sysroot's bin directory: a Samsara-ABI
# glib-compile-resources dies with SIGILL when run on the build host.
HOST_GLIB_COMPILE_RESOURCES=${GLIB_COMPILE_RESOURCES:-$(command -v glib-compile-resources || true)}
HOST_GLIB_COMPILE_SCHEMAS=$(command -v glib-compile-schemas || true)

# The only commit this port is ever built from: tag xfce4-panel-4.20.8.
POINT_OF_TRUTH=56211a5feb13158447c930c8de2b713a9256c1be
TAG=xfce4-panel-4.20.8
REPO="https://gitlab.xfce.org/xfce/xfce4-panel.git"

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SRC="${SAMSARA_XFCE4_PANEL_SRC:-$ROOT/build/xfce4-panel-src}"
BUILD="$ROOT/build/xfce4-panel-build"
SYSROOT="$ROOT/build/sysroot"
LIBC="$SYSROOT/usr/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"
ACLOCAL_DIR="$ROOT/build/xfce-aclocal/share/aclocal"

say() { printf '\033[1;34m[xfce4-panel]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[xfce4-panel]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Preconditions --------------------------------------------------------
command -v autoreconf >/dev/null 2>&1 || die "autoreconf not found"
command -v autopoint >/dev/null 2>&1 || die "autopoint not found (gettext)"
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot at $LIBC -- run ports/mlibc/build.sh first"
[ -f "$LIBC/crt1.o" ] || die "no crt1.o at $LIBC -- run ports/mlibc/build.sh first"
[ -d "$FREESTND" ] || die "no freestnd-c-hdrs at $FREESTND -- run ports/mlibc/build.sh first"
[ -f "$ACLOCAL_DIR/xdt-depends.m4" ] || \
  die "no XFCE autoconf macros at $ACLOCAL_DIR -- run ports/xfce4-dev-tools/build.sh first"

check_pc() {
  [ -f "$SYSROOT/usr/share/pkgconfig/$1" ] \
    || [ -f "$LIBC/pkgconfig/$1" ] \
    || die "$1 is not in the sysroot -- run ports/$2/build.sh first"
}
for pc in glib-2.0 gio-2.0 gio-unix-2.0 gmodule-2.0 gtk+-3.0 cairo \
          gdk-x11-3.0 gtk+-x11-3.0 x11 xext libwnck-3.0 \
          libxfce4util-1.0 libxfce4ui-2 libxfconf-0 \
          garcon-1 garcon-gtk3-1 exo-2 \
          libxfce4windowing-0 libxfce4windowingui-0 \
          libxfce4windowing-x11-0; do
  check_pc "$pc.pc" "its port"
done

# --- 1. Reconcile the pinned clone -------------------------------------------
if [ ! -d "$SRC/.git" ]; then
  if [ -n "${SAMSARA_XFCE4_PANEL_SRC:-}" ]; then
    die "SAMSARA_XFCE4_PANEL_SRC=$SRC is not a git checkout"
  fi
  say "cloning xfce4-panel @ ${POINT_OF_TRUTH:0:12}"
  rm -rf "$SRC"
  git clone --quiet --depth 1 --branch "$TAG" "$REPO" "$SRC"
fi
if ! git -C "$SRC" cat-file -e "$POINT_OF_TRUTH^{commit}" 2>/dev/null; then
  git -C "$SRC" fetch --quiet "$REPO" "$POINT_OF_TRUTH" \
    || git -C "$SRC" fetch --quiet origin
fi
if [ "$(git -C "$SRC" rev-parse HEAD)" != "$POINT_OF_TRUTH" ]; then
  say "checking out pinned commit"
  git -C "$SRC" checkout --quiet "$POINT_OF_TRUTH"
fi
if ! git -C "$SRC" diff --quiet HEAD \
   || [ -n "$(git -C "$SRC" ls-files --others --exclude-standard)" ]; then
  say "restoring pristine tree (state left by a previous run)"
  git -C "$SRC" reset --hard "$POINT_OF_TRUTH" >/dev/null
  git -C "$SRC" clean -qfdx
fi

# --- 2. Apply patches (idempotent) -------------------------------------------
for patch in "$PORT"/patches/*.patch; do
  [ -e "$patch" ] || continue
  if git -C "$SRC" apply --check "$patch" 2>/dev/null; then
    say "applying $(basename "$patch")"
    git -C "$SRC" apply "$patch"
  elif git -C "$SRC" apply --reverse --check "$patch" 2>/dev/null; then
    say "skipping already-applied $(basename "$patch")"
  else
    die "$(basename "$patch") does not apply cleanly to ${POINT_OF_TRUTH:0:12}
The pinned commit and this port's patches have drifted apart."
  fi
done

# --- 3. Bootstrap ------------------------------------------------------------
say "bootstrapping (autopoint + autoreconf)"
mkdir -p "$BUILD"
( cd "$SRC" && autopoint -f ) >"$BUILD/autopoint.log" 2>&1 \
  || { tail -20 "$BUILD/autopoint.log" >&2; die "autopoint failed (full log: $BUILD/autopoint.log)"; }
# docs/*/Makefile.am include $(top_srcdir)/gtk-doc.make, which automake wants
# present even when the documentation build is switched off.
GTK_DOC_MAKE="$ROOT/build/xfce-aclocal/share/gtk-doc.make"
[ -f "$GTK_DOC_MAKE" ] || \
  die "no gtk-doc.make at $GTK_DOC_MAKE -- re-run ports/xfce4-dev-tools/build.sh"
cp "$GTK_DOC_MAKE" "$SRC/gtk-doc.make"
( cd "$SRC" && ACLOCAL_PATH="$ACLOCAL_DIR:/usr/share/gettext/m4" NOCONFIGURE=1 autoreconf -fvi ) \
  >"$BUILD/autoreconf.log" 2>&1 \
  || { tail -40 "$BUILD/autoreconf.log" >&2; die "autoreconf failed (full log: $BUILD/autoreconf.log)"; }
[ -x "$SRC/configure" ] || die "autoreconf produced no configure script"

# XDT's visibility probe appends -fvisibility=hidden to every XFCE compile.
# That makes the panel's own helpers (panel_debug, panel_utils_*, ...) local,
# so a dlopen()ed plugin cannot bind them against the running panel even with
# --export-dynamic. The plugins share this process; nothing needs them hidden.
sed -i 's/^  CFLAGS="$CFLAGS -fvisibility=hidden"$/  CFLAGS="$CFLAGS -fvisibility=default"/' \
  "$SRC/configure"

# --- 4. Configure ------------------------------------------------------------
say "configuring (cross, static)"
# In-tree, like the other XFCE autotools ports: generated headers land next to
# the sources that include them by bare name.

CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include
CLANG_RTLIB=$(clang --target=x86_64-pc-samsara -print-file-name=libclang_rt.builtins-x86_64.a)
[ -f "$CLANG_RTLIB" ] || \
  CLANG_RTLIB="$(dirname "$CLANG_INCLUDE")/lib/linux/libclang_rt.builtins-x86_64.a"
if [ ! -f "$CLANG_RTLIB" ]; then
  CLANG_RTLIB="$(clang --print-runtime-dir)/libclang_rt.builtins.a"
fi
[ -f "$CLANG_RTLIB" ] || die "no compiler builtins archive found"

# -ffreestanding makes clang's <limits.h> skip the system header (it gates the
# include_next on __STDC_HOSTED__), which hides mlibc's PATH_MAX and friends.
# The panel is a hosted program over mlibc, so the macro is set back.
# -g0: these are the desktop's programs and they are packed into the boot
# image through tools/gen-rootfs.py, which the kernel unpacks into RAM.
# Unstripped they are 32 MB each, and twenty of them is a rootfs larger than the
# machine; the debug info stays out of the sysroot the same way.
CROSS_CFLAGS="-g0 -ffreestanding -D__STDC_HOSTED__=1 -Wno-builtin-macro-redefined \
  -fno-stack-protector -fPIC"
CROSS_CPPFLAGS="-nostdinc -I$CLANG_INCLUDE -isystem $SYSROOT/usr/include -isystem $FREESTND"
# Plugins are dlopen()ed into the panel and bind their undefined symbols
# against the panel's exported dynamic symbols (mlibc's rtld searches the main
# executable). The linker keeps only archive members something in the panel
# itself references, so the panels' GUI library helpers, garcon, exo and the
# pager/window-menu widgets would all be dropped. Force those symbols in with
# -u (before the archives on the link line) and add the archives they live in
# at the end. This is exactly the set of symbols the shipped plugin .so files
# import from outside the toolkit; keeping it explicit avoids whole-archiving
# hundreds of megabytes of unrelated objects into the panel image.
PLUGIN_IMPORTED_SYMS="\
  _panel_utils_weak_notify \
  exo_execute_preferred_application_on_screen exo_gdk_pixbuf_lucent \
  exo_icon_chooser_dialog_get_icon exo_icon_chooser_dialog_new \
  exo_icon_chooser_dialog_set_icon \
  garcon_gtk_menu_get_desktop_actions_menu \
  garcon_gtk_menu_get_show_generic_names garcon_gtk_menu_get_show_menu_icons \
  garcon_gtk_menu_get_show_tooltips garcon_gtk_menu_get_type \
  garcon_gtk_menu_new garcon_gtk_menu_set_menu \
  garcon_gtk_menu_set_show_generic_names garcon_gtk_menu_set_show_menu_icons \
  garcon_gtk_menu_set_show_tooltips garcon_menu_element_get_visible \
  garcon_menu_get_items garcon_menu_get_menus garcon_menu_get_type \
  garcon_menu_item_get_actions garcon_menu_item_get_command \
  garcon_menu_item_get_comment garcon_menu_item_get_desktop_id \
  garcon_menu_item_get_file garcon_menu_item_get_icon_name \
  garcon_menu_item_get_name garcon_menu_item_get_path \
  garcon_menu_item_get_type garcon_menu_item_get_uri garcon_menu_item_new \
  garcon_menu_item_new_for_uri garcon_menu_item_reload \
  garcon_menu_item_requires_terminal \
  garcon_menu_item_supports_startup_notification garcon_menu_load \
  garcon_menu_new_applications garcon_menu_new_for_path \
  garcon_set_environment_xdg \
  panel_debug panel_debug_filtered panel_properties_bind \
  panel_properties_get_channel panel_utils_builder_new \
  panel_utils_compare_xfw_gdk_monitors panel_utils_destroy_later \
  panel_utils_device_grab panel_utils_get_active_workspace_for_monitor \
  panel_utils_get_monitor_at_widget \
  panel_utils_get_workspace_count_for_monitor \
  panel_utils_get_workspace_number_for_monitor \
  panel_utils_gtk_dialog_find_label_by_text \
  panel_utils_list_workspace_groups_for_monitor \
  panel_utils_list_workspaces_for_monitor panel_utils_set_atk_info \
  wnck_pager_new_with_handle wnck_pager_set_display_mode \
  wnck_pager_set_n_rows wnck_pager_set_orientation \
  xfce_arrow_button_get_arrow_type xfce_arrow_button_get_blinking \
  xfce_arrow_button_new xfce_arrow_button_set_arrow_type \
  xfce_arrow_button_set_blinking xfw_window_action_menu_get_type \
  xfw_window_action_menu_new \
  XDrawRectangle"
# Archives that own the forced symbols, ordered so each library's dependencies
# come after it. libxfce4panel is repeated deliberately: the panel already
# links it, but only the members it references directly were pulled, and the
# arrow-button widgets (used by plugins, not by the panel) live in members
# nothing else asks for. lld keeps a single copy of an archive member.
PLUGIN_EXTRA_ARCHIVES=""
for lib in garcon-gtk3-1 garcon-1 exo-2 xfce4windowingui-0 \
           xfce4windowing-0 display-info wnck-3 xfce4panel-2.0; do
  [ -f "$LIBC/lib$lib.a" ] || die "plugin archive lib$lib.a is missing"
  PLUGIN_EXTRA_ARCHIVES="$PLUGIN_EXTRA_ARCHIVES $LIBC/lib$lib.a"
done

# -Wl,--no-dynamic-linker decides the shape: libtool drops -static from the
# link line (its link_static_flag probe fails for this target) and the clang
# driver then points lld at the host's dynamic loader, leaving a PT_INTERP in
# an otherwise static image. This system has no loader to honour it.
# --export-dynamic publishes the panel's symbols so a plugin loaded with
# dlopen() can resolve against the executable (mlibc's rtld searches it).
CROSS_LDFLAGS="-static-pie -nostdlib -fuse-ld=lld -Wl,--no-dynamic-linker \
  -Wl,--export-dynamic -Wl,--image-base=0x400000 \
  -L$LIBC -Wl,--defsym=syscall=__do_syscall4 -Wl,--build-id=none \
  $LIBC/crt1.o $LIBC/libc.a $CLANG_RTLIB"

export PKG_CONFIG_LIBDIR="$SYSROOT/usr/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"

# The panel generates its enum types, marshal code and D-Bus proxies during
# the build, so it needs glib-mkenums, glib-genmarshal and gdbus-codegen at run
# time. GLib ships all three as python scripts and the sysroot carries them;
# the host has none of them. They are linked into a tools directory of their
# own rather than putting $SYSROOT/usr/bin on PATH: the compiled Samsara
# binaries that live there are not runnable on the host, and the host's
# glib-compile-resources picks its glycin loaders off PATH as well.
HOST_TOOLS="$BUILD/host-tools"
mkdir -p "$HOST_TOOLS"
for tool in glib-mkenums glib-genmarshal gdbus-codegen; do
  [ -f "$SYSROOT/usr/bin/$tool" ] || \
    die "$SYSROOT/usr/bin/$tool is missing -- run ports/glib/build.sh first"
  ln -sf "$SYSROOT/usr/bin/$tool" "$HOST_TOOLS/$tool"
done

CONFIGURE_PATH="$HOST_TOOLS:$ROOT/build/xfce-tools/bin:$SYSROOT/usr/bin:$PATH"
BUILD_PATH="$HOST_TOOLS:$ROOT/build/xfce-tools/bin:$PATH"

( cd "$SRC" && \
  PATH="$CONFIGURE_PATH" \
  CC="clang --target=x86_64-pc-samsara" \
  GLIB_COMPILE_RESOURCES=$HOST_GLIB_COMPILE_RESOURCES \
  GLIB_COMPILE_SCHEMAS=$HOST_GLIB_COMPILE_SCHEMAS \
  CFLAGS="$CROSS_CFLAGS" \
  CPPFLAGS="$CROSS_CPPFLAGS" \
  LDFLAGS="$CROSS_LDFLAGS" \
  "$SRC/configure" \
  --build=x86_64-unknown-linux-gnu \
  --host=x86_64-pc-linux-gnu \
  --prefix=/usr \
  --libdir=/usr/lib/x86_64-pc-samsara \
  --libexecdir=/usr/libexec \
  --with-helper-path-prefix=/usr/libexec \
  --disable-shared \
  --enable-static \
  --disable-dependency-tracking \
  --enable-maintainer-mode \
  --enable-x11 \
  --disable-wayland \
  --disable-gtk-layer-shell \
  --disable-dbusmenu \
  --disable-gtk-doc \
  --disable-introspection \
  --disable-vala \
  --disable-debug \
  ) >"$BUILD/configure.log" 2>&1 \
  || { tail -50 "$BUILD/configure.log" >&2; die "configure failed (full log: $BUILD/configure.log)"; }

# libtool resolves the compiler once at configure time and reuses its answer.
say "pinning libtool's linker to lld"
sed -i "s|^#.*CC=\".*\"$|CC=\"clang --target=x86_64-pc-samsara\"|; \
        s|^#.*CFLAGS=\".*\"$|CFLAGS=\"$CROSS_CFLAGS\"|; \
        s|^#.*CPPFLAGS=\".*\"$|CPPFLAGS=\"$CROSS_CPPFLAGS\"|; \
        s|^#.*LDFLAGS=\".*\"$|LDFLAGS=\"$CROSS_LDFLAGS\"|; \
        s|^#.*LD=.*$|LD=\"lld\"|; \
        s|^#.*NM=.*$|NM=\"llvm-nm\"|; \
        s|^#.*AR=.*$|AR=\"llvm-ar\"|; \
        s|^#.*RANLIB=.*$|RANLIB=\"llvm-ranlib\"|" \
  "$SRC"/libtool 2>/dev/null || true

# The external wrapper links the panel's own library through its .la, and a
# member of that library calls xfce_dialog_confirm -- which lives in
# libxfce4ui-2, a library the wrapper's Makefile.am does not list under
# LDADD. configure already generates the variable in the Makefile, so the
# LDADD gains it here instead of carrying a Makefile.am patch.
sed -i 's|^\t\$(LIBXFCE4UTIL_LIBS)$|\$(LIBXFCE4UTIL_LIBS) \\\n\t\$(LIBXFCE4UI_LIBS)|' \
  "$SRC/wrapper/Makefile"

# Only the panel binary dlopen()s plugins; the other programs this tree builds
# (migrate, the wrapper) must not see these archives or they fail with symbols
# from libraries they never link. Extend the panel's LDADD alone, after every
# normal archive, with -u definitions followed by the archives that satisfy
# them. Nothing else in the tree gets extra inputs.
{
  printf '\n# Panel plugins are dlopen()ed from this binary (Samsara).\n'
  printf 'xfce4_panel_LDADD +='
  for sym in $PLUGIN_IMPORTED_SYMS; do printf ' -u %s' "$sym"; done
  printf ' %s\n' "$PLUGIN_EXTRA_ARCHIVES"
} >>"$SRC/panel/Makefile"

# The GResource C file is generated by glib-compile-resources, which is not
# available for the host on this build machine (the sysroot copy is a Samsara
# image and cannot run here). Ship the generated file for the pinned commit and
# install it after configure, so the Makefile sees a target newer than its
# prerequisites and never tries to invoke the tool itself.
cp "$PORT/generated/xfce4-panel-resources.c" "$SRC/common/xfce4-panel-resources.c"

# --- 5. Build and install ----------------------------------------------------
# Every *_LIBS variable is replaced with the archives it names. libtool would
# otherwise expand the sysroot's .la files, whose dependency_libs point at
# paths inside the sysroot that do not exist on the build host.
to_archives() {
  pkg-config --libs --static "$@" \
    | tr ' ' '\n' \
    | awk -v libdir="$LIBC" '
        /^-latomic$/ { next }
        /^-pthread$/ { next }
        /^-L/ { next }
        /^\// { print; next }
        /^-l/ { printf "%s/lib%s.a\n", libdir, substr($0, 3) }' \
    | awk '!seen[$0]++' | tr '\n' ' '
}

# The GResource-constructor archive must travel inside one -Wl token: flags
# and archive stay coupled, and no tool between this shell and lld may
# separate them again.
wrap1() {
  set -- $1
  printf -- "-Wl,--whole-archive,%s,--no-whole-archive %s" "$1" "${*:2}"
}

GTK_LIBS=$(to_archives gtk+-3.0)
GLIB_LIBS=$(to_archives glib-2.0)
GIO_LIBS=$(to_archives gio-2.0)
GIO_UNIX_LIBS=$(to_archives gio-unix-2.0)
GMODULE_LIBS=$(to_archives gmodule-2.0)
CAIRO_LIBS=$(to_archives cairo)
LIBXFCE4UTIL_LIBS=$(to_archives libxfce4util-1.0)
# libxfce4ui's own patch names libxfce4ui_get_resource() from the dialog code,
# which keeps the GResource member in a static link on its own. Do NOT
# whole-archive this library: it embeds an old GIO object that defines
# g_bus_get(), which would shadow the fixed archive and break async D-Bus
# name ownership in the panel.
LIBXFCE4UI_LIBS="$(to_archives libxfce4ui-2) $(to_archives libxfconf-0) $(to_archives sm ice)"
XFCONF_LIBS=$(to_archives libxfconf-0)
GARCON_LIBS=$(to_archives garcon-1)
GARCON_GTK3_LIBS=$(to_archives garcon-gtk3-1)
EXO_LIBS=$(to_archives exo-2)
LIBXFCE4WINDOWING_LIBS=$(to_archives libxfce4windowing-0)
LIBXFCE4WINDOWINGUI_LIBS=$(to_archives libxfce4windowingui-0)
LIBX11_LIBS=$(to_archives x11)
LIBXEXT_LIBS=$(to_archives xext)
# Whole-archive for the same resource-constructor reason as libxfce4ui.
LIBWNCK_LIBS="$(wrap1 "$(to_archives libwnck-3.0)")"

say "building"
PATH="$BUILD_PATH" make -C "$SRC" -j"$(nproc)" \
  GTK_LIBS="$GTK_LIBS" GLIB_LIBS="$GLIB_LIBS" \
  GIO_LIBS="$GIO_LIBS" GIO_UNIX_LIBS="$GIO_UNIX_LIBS" \
  GMODULE_LIBS="$GMODULE_LIBS" CAIRO_LIBS="$CAIRO_LIBS" \
  LIBXFCE4UTIL_LIBS="$LIBXFCE4UTIL_LIBS" \
  LIBXFCE4UI_LIBS="$LIBXFCE4UI_LIBS" \
  XFCONF_LIBS="$XFCONF_LIBS" \
  GARCON_LIBS="$GARCON_LIBS" GARCON_GTK3_LIBS="$GARCON_GTK3_LIBS" \
  EXO_LIBS="$EXO_LIBS" \
  LIBXFCE4WINDOWING_LIBS="$LIBXFCE4WINDOWING_LIBS" \
  LIBXFCE4WINDOWINGUI_LIBS="$LIBXFCE4WINDOWINGUI_LIBS" \
  LIBX11_LIBS="$LIBX11_LIBS" LIBXEXT_LIBS="$LIBXEXT_LIBS" \
  LIBWNCK_LIBS="$LIBWNCK_LIBS" \
  GTK_LAYER_SHELL_LIBS="" DBUSMENU_LIBS="" WAYLAND_CLIENT_LIBS="" \
  >"$BUILD/make.log" 2>&1 \
  || { tail -60 "$BUILD/make.log" >&2; die "make failed (full log: $BUILD/make.log)"; }

say "installing into $SYSROOT"
DESTDIR="$SYSROOT" make -C "$SRC" install >"$BUILD/install.log" 2>&1 \
  || { tail -40 "$BUILD/install.log" >&2; die "make install failed (full log: $BUILD/install.log)"; }

[ -x "$SYSROOT/usr/bin/xfce4-panel" ] || die "xfce4-panel was not installed"

# Build loadable plugin modules. libtool was configured static (the XFCE
# configure passes --disable-shared), so it only produced .a archives. mlibc's
# rtld is linked into libc.a, and the panel is linked with --export-dynamic,
# so a dlopen()ed .so binds its toolkit/XFCE symbols against the running panel.
# memcpy/memset/memmove/strlen are hidden inside libc.a and cannot be exported
# by the panel, so each module carries the small private copies in
# plugin-libc-stubs.c. No GTK/XFCE library is linked here: those all resolve
# from the panel, which keeps one GType per class in the process. Linking a
# whole libc.a instead made every module multi-megabyte and put needless mmap
# pressure on the kernel.
PLUGINDIR="$SYSROOT/usr/lib/x86_64-pc-samsara/xfce4/panel/plugins"
mkdir -p "$PLUGINDIR"
STUB_OBJ="$BUILD/plugin-libc-stubs.o"
clang --target=x86_64-pc-samsara -c -fPIC -ffreestanding -fno-builtin \
  -O2 -o "$STUB_OBJ" "$PORT/plugin-libc-stubs.c" \
  || die "failed to compile plugin libc stubs"
for srcdir in "$SRC"/plugins/*/; do
  name=$(basename "$srcdir")
  objs=$(ls "$srcdir"/*.o 2>/dev/null || true)
  [ -z "$objs" ] && continue
  clang --target=x86_64-pc-samsara -shared -nostdlib -fuse-ld=lld \
    -o "$PLUGINDIR/lib$name.so" $objs "$STUB_OBJ" \
    || die "failed to build lib$name.so"
  say "built lib$name.so"
done
# The shape is checked rather than assumed: an image with an interpreter is an
# image the kernel cannot start (there is no dynamic loader on this system).
readelf -l "$SYSROOT/usr/bin/xfce4-panel" | grep -q INTERP \
  && die "xfce4-panel has an INTERP segment -- it is dynamically linked."
[ -f "$LIBC/libxfce4panel-2.0.a" ] || die "libxfce4panel-2.0.a was not installed"
[ -d "$SYSROOT/usr/share/xfce4/panel/plugins" ] || die "the panel plugin data was not installed"

say "installed $(du -h "$SYSROOT/usr/bin/xfce4-panel" | cut -f1) xfce4-panel"
say "done; pinned ${POINT_OF_TRUTH:0:12} at $SRC"
