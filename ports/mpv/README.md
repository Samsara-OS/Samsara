mpv
===

Pinned upstream mpv 0.40.0, built statically against mlibc and staged as
`target/user-mpv.elf` (installed at `/bin/mpv`). Video output is X11 and
audio output is ALSA; every GPU, Wayland and network-facing backend is
disabled, as are the script and language bindings.

The atomics patch drops C11 `_Atomic` qualifiers and routes the operations
through the compiler's `__atomic_*` builtins, because the sysroot's C library
does not implement the float and pointer atomics mpv declares. The FFmpeg 8
patch restores three `FF_PROFILE_*` constants removed in that release.
