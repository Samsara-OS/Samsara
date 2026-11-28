libplacebo
==========

Pinned upstream libplacebo 6.338.2, built statically against mlibc. mpv uses
it for colorspace conversion; every GPU backend (Vulkan, OpenGL, D3D11) and
the shader compilers are disabled, leaving the colorspace and shader
utilities.

The sysroot's C++ headers have no `<charconv>`, so `tools/convert_samsara.c`
replaces `convert.cc`. Atomic refcounts use the compiler's `__atomic_*`
builtins and the `pl_cache` field is a plain pointer: the C library's
`stdatomic` types do not support the pointer and float atomics upstream uses.
