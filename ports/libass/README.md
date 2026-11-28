libass
======

Pinned upstream libass 0.17.5, built statically against mlibc for mpv's
subtitle rendering. One upstream source includes `<memory.h>`, which this
sysroot does not provide; `include/memory.h` supplies it as a thin wrapper
around `<string.h>`.
