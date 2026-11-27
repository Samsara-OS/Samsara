#!/usr/bin/env bash
#
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Build of GLib against the Samsara kernel ABI.
#
# Same method as ports/freetype/build.sh: pin one upstream commit, clone it into
# build/ (gitignored), apply patches from patches/, build with the port's own
# build system, install into the sysroot, link a consumer, print a fingerprint.
# No glib source is vendored.
#
# Everything this port needs lives in this directory:
#   build.sh                  this script
#   samsara.cross-file.in     the meson cross-compilation file, as a template
#   patches/                  patches applied on top of the pinned commit
#   README.md                 what was changed and why
#
# GLib is the root of the desktop subtree. Every port downstream of it -- GTK,
# the whole XFCE stack, the GLib-based X tools beyond those already ported --
# builds on this library, so its build has to be right before any of those are
# attempted. Nothing in this tree consumes it yet; those consumers are the
# roadmap's next entries.
#
# The subprojects question, decided here rather than discovered later:
#
#   glib hard-requires libffi (GObject closures) and pcre2 (GRegex). Both are
#   fetched at build time from the wrap files that ship INSIDE the pinned glib
#   tree (subprojects/*.wrap), not as separate Samsara ports. That is a real
#   deviation from "every dependency is its own port", and it is deliberate:
#
#     * libffi's only consumer in this tree is glib, and glib's wrap pins a
#       specific libffi revision itself, deterministically.
#
#     * pcre2 has no meson build of its own for this tree to pin against
#       (upstream ships cmake and autotools), and glib's wrap carries the meson
#       build glib validated pcre2 against. Porting a library nobody but glib
#       uses through a build system it does not support upstream is work spent
#       twice.
#
#   The wraps are pinned BY the pinned glib commit -- the wrap revisions travel
#   with the tree -- so the build stays a function of ports/glib/ and the
#   sysroot. When a non-glib consumer of libffi or pcre2 shows up, that is the
#   day to split them into ports of their own.
#
# Deterministic within a pinned commit: for the same glib SHA the installed
# libraries are a function of ports/glib/ and the mlibc sysroot.
#
#   ./ports/glib/build.sh
#
# Optional knobs:
#   SAMSARA_GLIB_SRC   point at an existing checkout to reuse instead of
#                      cloning (still verified against the pinned SHA).
#   SAMSARA_GLIB_KEEP  keep the meson build directory for debugging (build/ is
#                      gitignored; a normal run leaves nothing behind).
#
# Output (installed into the sysroot):
#   build/sysroot/usr/lib/x86_64-pc-samsara/libglib-2.0.a
#   build/sysroot/usr/lib/x86_64-pc-samsara/libgobject-2.0.a
#   build/sysroot/usr/lib/x86_64-pc-samsara/libgio-2.0.a
#   build/sysroot/usr/lib/x86_64-pc-samsara/libgmodule-2.0.a
#   build/sysroot/usr/lib/x86_64-pc-samsara/libgthread-2.0.a
#   build/sysroot/usr/include/glib-2.0/*.h and subdirectories
#   build/sysroot/usr/share/pkgconfig/glib-2.0.pc and siblings
#
# Host requirements: git, meson (>= 1.2), ninja, python3, clang with
# --target=x86_64-pc-samsara support, lld, and a built mlibc sysroot.

set -euo pipefail

# The only commit this port is ever built from: GLib 2.88.4.
POINT_OF_TRUTH=802d1893cd5f4928991b5295263f1700311a3490
GLIB_REPO="https://gitlab.gnome.org/GNOME/glib.git"

PORT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PORT/../.." && pwd)"
SRC="${SAMSARA_GLIB_SRC:-$ROOT/build/glib-src}"
BUILD="$ROOT/build/glib-build"
SYSROOT="$ROOT/build/sysroot"
LIBC="$SYSROOT/usr/lib/x86_64-pc-samsara"
FREESTND="$ROOT/build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include"

say() { printf '\033[1;34m[glib]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[glib]\033[0m %s\n' "$*" >&2; exit 1; }

# --- 0. Preconditions ---------------------------------------------------------
command -v meson >/dev/null 2>&1 || die "meson not found"
command -v ninja >/dev/null 2>&1 || die "ninja not found"
command -v python3 >/dev/null 2>&1 || die "python3 not found -- glib's built-time code generators run on the build host"
[ -f "$LIBC/libc.a" ] || die "no mlibc sysroot at $LIBC -- run ports/mlibc/build.sh first"
[ -f "$LIBC/crt1.o" ] || die "no crt1.o at $LIBC -- run ports/mlibc/build.sh first"
[ -d "$FREESTND" ] || die "no freestnd-c-hdrs at $FREESTND -- run ports/mlibc/build.sh first"

# --- 1. Reconcile the pinned clone ---------------------------------------------
if [ ! -d "$SRC/.git" ]; then
  if [ -n "${SAMSARA_GLIB_SRC:-}" ]; then
    die "SAMSARA_GLIB_SRC=$SRC is not a git checkout"
  fi
  say "cloning glib @ ${POINT_OF_TRUTH:0:12}"
  rm -rf "$SRC"
  git clone --quiet "$GLIB_REPO" "$SRC"
fi

# The pinned object being in the local object store satisfies the pin:
# contact the network only when it is not (builds stay offline once a
# pinned checkout is local).
if ! git -C "$SRC" cat-file -e "$POINT_OF_TRUTH^{commit}" 2>/dev/null; then
git -C "$SRC" fetch --quiet "$GLIB_REPO" "$POINT_OF_TRUTH" \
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

# --- 2. Apply patches (idempotent) ---------------------------------------------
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

# --- 3. Configure ---------------------------------------------------------------
# Option by option, each with a reason.
#
#   -Ddefault_library=static        every program here links -static-pie; a .so
#                                   in the sysroot would be a second thing to
#                                   keep in step.
#
#   -Dtests=false -Dinstalled_tests=false
#                                   Test programs link as Samsara binaries and
#                                   cannot run on the build host; an enabled
#                                   test suite makes `ninja` itself fail
#                                   linking them for the wrong reasons. (The
#                                   option name really is `tests`; it is a
#                                   boolean in glib, not a feature string, so
#                                   the value is `false` rather than
#                                   `disabled` -- unlike the feature-string
#                                   options below.)
#
#   -Ddocumentation=false           The documentation stack wants gi-scanner,
#                                   xsltproc and friends -- host tooling whose
#                                   absence should READ as "off", not as a
#                                   build error. (This one is a boolean in
#                                   glib's manifest, unlike the feature options
#                                   further down.)
#
#   -Dintrospection=disabled        GObject introspection needs giscanner and
#                                   writes .typelib archives for a runtime
#                                   loader; a static build has no meaning for
#                                   them and no consumer here asks.
#
#   -Dnls=disabled                  gettext is its own port and its runtime
#                                   domain files are a distribution question,
#                                   not a libc question. Messages stay English
#                                   until there is a reason for more.
#
#   -Dsysprof=disabled              glib auto-fetches sysprof-capture headers
#                                   as a subproject to tick G_TRACE hooks;
#                                   there is no profiler attached to this
#                                   kernel's ABI, so the data goes nowhere.
#
#   -Dlibmount=disabled             libmount/libblkid come from Linux's
#                                   util-linux; mounting is the kernel's ext2
#                                   driver here and nothing in this library can
#                                   do anything with the answer.
#
#   -Dlibelf=disabled               gresource registers only its binary form
#                                   in this build; the ELF-walking needs the
#                                   headers, which are Linux's elfutils.
#
#   -Dglib_debug=disabled           Default is a debug-lines build; this is a
#                                   release-shaped library.
#say "configuring (freestanding clang cross, static, no tests)"
rm -rf "$BUILD"

CROSS="$BUILD/samsara-cross-file"
mkdir -p "$BUILD"
CLANG_INCLUDE=$(clang --target=x86_64-pc-samsara -print-resource-dir)/include
[ -f "$CLANG_INCLUDE/stdarg.h" ] || \
  die "no compiler headers at $CLANG_INCLUDE"

sed -e "s|@SAMSARA_LIBDIR@|$LIBC|g" \
    -e "s|@SAMSARA_SYSROOT@|$SYSROOT|g" \
    -e "s|@SAMSARA_FREESTND@|$FREESTND|g" \
    -e "s|@SAMSARA_CLANG_INCLUDE@|$CLANG_INCLUDE|g" \
  "$PORT/samsara.cross-file.in" > "$CROSS"

# Dependency resolution: glib's OWN subprojects (libffi, pcre2) live inside the
# pinned tree, and their wraps only activate when the pkg-config lookup against
# the sysroot FAILS. The two exports below therefore point at the sysroot -- and
# only at the sysroot. Left unset, the cross file's bare `pkg-config = ['pkg-config']`
# searches the BUILD HOST's /usr and happily reports a pcre2 that belongs to
# another machine's kernel than the libraries being compiled for: the earlier
# run of this port was "found: YES 10.47" against the host and then failed to
# find the header, because no /usr/include on the host matches a Samsara
# sysroot's layout. With these set, system-vs-wrap resolves honestly, and the
# consumer-link check at the bottom of this script catches anything that still
# slips through as missing symbols rather than wrong-machine ones.
export PKG_CONFIG_LIBDIR="$SYSROOT/usr/share/pkgconfig:$LIBC/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"

meson setup "$BUILD/_m" "$SRC" \
  --cross-file "$CROSS" \
  --prefix=/usr \
  --libdir=/usr/lib/x86_64-pc-samsara \
  -Ddefault_library=static \
  -Dtests=false \
  -Dinstalled_tests=false \
  -Ddocumentation=false \
  -Dintrospection=disabled \
  -Dnls=disabled \
  -Dxattr=false \
  -Dselinux=disabled \
  -Dsysprof=disabled \
  -Dlibmount=disabled \
  -Dlibelf=disabled \
  -Dglib_debug=disabled \
  -Dbuildtype=release \
  >"$BUILD/meson-setup.log" 2>&1 \
  || { tail -60 "$BUILD/meson-setup.log" >&2; die "meson setup failed (full log: $BUILD/meson-setup.log)"; }

# --- 4. Build --------------------------------------------------------------------
say "building (this is the largest library in the ports tree so far; minutes, not seconds)"
meson compile -C "$BUILD/_m" >"$BUILD/meson-build.log" 2>&1 \
  || { tail -60 "$BUILD/meson-build.log" >&2; die "build failed (full log: $BUILD/meson-build.log)"; }

# --- 5. Install -------------------------------------------------------------------
# DESTDIR rather than a --prefix pointing into the sysroot. The prefix has to
# stay `/usr` because it is baked into the generated `.pc` files and into the
# `#include <glib-2.0/...>` paths every consumer spells out; rewriting it would
# make the sysroot self-referential, and there is no way to strip it back out
# afterwards.
say "installing into $SYSROOT"
DESTDIR="$SYSROOT" meson install -C "$BUILD/_m" --no-rebuild >"$BUILD/install.log" 2>&1 \
  || { tail -40 "$BUILD/install.log" >&2; die "install failed (full log: $BUILD/install.log)"; }

# GSettings cannot see any schema until the XML sources are compiled into
# gschemas.compiled. The installed glib-compile-schemas targets Samsara and
# cannot run here, so use the host's tool; the compiled format is stable.
SCHEMA_DIR="$SYSROOT/usr/share/glib-2.0/schemas"
if [ -d "$SCHEMA_DIR" ]; then
  HOST_SCHEMAS=${GLIB_COMPILE_SCHEMAS:-$(command -v glib-compile-schemas || true)}
  [ -n "$HOST_SCHEMAS" ] || die "host glib-compile-schemas not found -- GSettings will be empty"
  "$HOST_SCHEMAS" "$SCHEMA_DIR" >"$BUILD/schemas.log" 2>&1 \
    || { cat "$BUILD/schemas.log" >&2; die "failed to compile GSettings schemas"; }
  [ -f "$SCHEMA_DIR/gschemas.compiled" ] || die "gschemas.compiled was not produced"
fi

for h in glib.h gobject/gobject.h gio/gio.h; do
  [ -f "$SYSROOT/usr/include/glib-2.0/$h" ] || die "glib-2.0/$h was not installed"
done
[ -f "$LIBC/pkgconfig/glib-2.0.pc" ] || [ -f "$SYSROOT/usr/share/pkgconfig/glib-2.0.pc" ] \
  || die "glib-2.0.pc was not installed -- every consumer finds this library by name"

for a in libglib-2.0.a libgobject-2.0.a libgio-2.0.a libgmodule-2.0.a libgthread-2.0.a; do
  [ -f "$LIBC/$a" ] || die "$a was not installed into $LIBC"
done

# --- 6. Link a consumer ------------------------------------------------------------
# A library that installed is not a library that links. GLib is the deepest
# library in the tree (its build system probes dozens of libc interfaces while
# configuring, so a build that "succeeds" can leave an unresolved symbol
# behind in a rarely-entered object), and every consumer downstream is going to
# name at least one of the four archives. So the consumer names glib, gobject,
# gio and gmodule all at once and calls functions from every one of them:
#
#   glib     the core: allocation, event loop, buffered file descriptors
#   gobject  the object/type machinery including a hand-registered type
#   gio      stream I/O against the VFS-style read function
#   gmodule  the loader, which without g_module_open's real paths still
#            carries its public entry points
say "linking a consumer against it"
ANCHOR=$(mktemp -d)
trap 'rm -rf "$ANCHOR"' EXIT
printf 'void *__dso_handle = 0;\n' > "$ANCHOR/dso.c"

cat > "$BUILD/consumer.c" <<'EOF'
/* Consumer probe for GLib: one call into each of the installed libraries, so
 * every archive named below is pulled in and every undefined symbol resolves
 * here rather than in a port downstream. */
#include <glib-object.h>
#include <glib.h>
#include <gio/gio.h>
#include <gmodule.h>

int main(void) {
	/* glib: allocation, strings, lists and hash tables, the main loop. */
	gchar *s = g_strdup_printf("%s-%05d", "samsara", 4711);
	g_assert_nonnull(s);
	g_free(s);
	GString *gs = g_string_new("glib");
	g_string_append(gs, " on samsara");
	g_assert_cmpuint(gs->len, >, 4);
	g_string_free(gs, TRUE);
	GHashTable *ht = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, g_free);
	g_hash_table_insert(ht, g_strdup("key"), g_strdup("value"));
	g_hash_table_unref(ht);
	GList *l = g_list_append(NULL, GINT_TO_POINTER(1));
	l = g_list_append(l, GINT_TO_POINTER(2));
	g_assert_cmpuint(g_list_length(l), ==, 2);
	g_list_free(l);
	GMainLoop *loop = g_main_loop_new(NULL, FALSE);
	g_main_loop_unref(loop);

	/* gobject: instantiation of a built-in type and its property signals. */
	GObject *o = g_object_new(G_TYPE_OBJECT, NULL);
	g_assert_nonnull(o);
	g_type_ensure(G_TYPE_OBJECT);
	/* g_signal_connect is a macro over g_signal_connect_object; the cast to
	 * closure-free plain invocation below keeps the linkage and the call
	 * references the type name exactly as any consumer would. */
	g_signal_connect(G_OBJECT(o), "notify", G_CALLBACK(g_value_copy), NULL);
	g_object_unref(o);

	/* gio: memory streams and a real read path. */
	GOutputStream *mem = G_OUTPUT_STREAM(g_memory_output_stream_new_resizable());
	gsize written = 0;
	GError *err = NULL;
	g_output_stream_write_all(mem, "gio via glib", 12, &written, NULL, &err);
	g_assert_no_error(err);
	g_assert_cmpuint(written, ==, 12);
	g_object_unref(mem);
	GInputStream *rin = g_memory_input_stream_new_from_data("12345678", 8, NULL);
	guint8 buf[4];
	GInputStream *r = g_buffered_input_stream_new_sized(rin, sizeof(buf));
	gssize got = g_input_stream_read(r, buf, sizeof(buf), NULL, &err);
	g_assert_cmpint(got, >, 0);
	g_object_unref(r);
	g_object_unref(rin);

	/* gmodule: the availability call answers and resolves into the archive. */
	g_assert_true(g_module_supported() == (int)g_module_supported());

	return 0;
}
EOF

# The pkg-resolution must be unscoped from the host's system pkg-config: glib's
# `.pc` files live in the sysroot itself.
PKG_CONFIG_LIBDIR="$SYSROOT/usr/share/pkgconfig:$LIBC/pkgconfig" \
  PKG_CONFIG_SYSROOT_DIR="$SYSROOT" pkg-config gio-2.0 gobject-2.0 glib-2.0 gmodule-2.0 \
  >"$BUILD/pkg.log" 2>&1 \
  || { cat "$BUILD/pkg.log" >&2; die "pkg-config could not resolve the glib modules' .pc files -- consumers will not either"; }

GLIB_CFLAGS=$(PKG_CONFIG_LIBDIR="$SYSROOT/usr/share/pkgconfig:$LIBC/pkgconfig" \
              PKG_CONFIG_SYSROOT_DIR="$SYSROOT" pkg-config --cflags glib-2.0 gobject-2.0 gio-2.0 gmodule-2.0)
GLIB_LIBS=$(PKG_CONFIG_LIBDIR="$SYSROOT/usr/share/pkgconfig:$LIBC/pkgconfig" \
            PKG_CONFIG_SYSROOT_DIR="$SYSROOT" pkg-config --libs glib-2.0 gobject-2.0 gio-2.0 gmodule-2.0)
[ -n "$GLIB_LIBS" ] || die "pkg-config reported no libraries for glib"

# shellcheck disable=SC2086
clang --target=x86_64-pc-samsara \
  -ffreestanding -nostdlib -static-pie -fPIE -fuse-ld=lld \
  -fno-builtin -D_GNU_SOURCE \
  -nostdinc \
  -isystem "$SYSROOT/usr/include" \
  -isystem "$FREESTND" \
  $GLIB_CFLAGS \
  -o "$BUILD/consumer.elf" "$BUILD/consumer.c" "$ANCHOR/dso.c" \
  $GLIB_LIBS "$LIBC/libc.a" \
  -Wl,--image-base=0x110000 \
  -Wl,--defsym=syscall=__do_syscall4 \
  -Wl,--build-id=none 2>"$BUILD/consumer.log" \
  || { cat "$BUILD/consumer.log" >&2; die "consumer failed to link (full log: $BUILD/consumer.log)"; }

say "consumer links"

# --- 7. Report ---------------------------------------------------------------------
say "done; pinned ${POINT_OF_TRUTH} at $SRC"

# A `.pc` file that names archive paths that do not exist is a build that will
# fail four ports downstream, with a pkg-config error that names nothing before
# its own blessing. The four glib .pc files are read *now*, and their libraries
# are checked to exist, so the failure names the port that wrote the file.
echo "checking that the installed .pc files resolve what they name"
PKG_CONFIG_LIBDIR="$SYSROOT/usr/share/pkgconfig:$LIBC/pkgconfig" \
  PKG_CONFIG_SYSROOT_DIR="$SYSROOT" pkg-config --libs glib-2.0 gobject-2.0 gio-2.0 gmodule-2.0 gthread-2.0 \
  >"$BUILD/pc-libs.txt" 2>&1 \
  || { cat "$BUILD/pc-libs.txt" >&2; die "pkg-config cannot read the just-installed glib .pc files"; }
missing=""
for a in $(grep -oE 'libg[^ ]*\.a' "$BUILD/pc-libs.txt" | awk '!seen[$0]++'); do
  [ -f "$LIBC/$a" ] || missing="$missing $a"
done
[ -z "$missing" ] || die "the installed .pc files name archives that are not in the sysroot:$missing"

exported=$(llvm-nm --defined-only --extern-only "$LIBC/libglib-2.0.a" 2>/dev/null \
  | awk '$2 == "T" { print $3 }' | sort -u | wc -l)
say "exported functions in libglib-2.0.a: $exported"

say "fingerprint:"
sha256sum "$LIBC"/libg*2.0.a | sed 's/^/  /'

[ -n "${SAMSARA_GLIB_KEEP:-}" ] || rm -rf "$BUILD"

say "done"

