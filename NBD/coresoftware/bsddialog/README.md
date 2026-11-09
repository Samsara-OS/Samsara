# bsddialog port

[bsddialog](https://gitlab.com/alfix/bsddialog) -- the BSD-licensed
`dialog(1)` -- pinned at `c2ab2d8113b596d525cca035c08b830ff9c6bacc`
(1.1.2 line).

A TUI program: menus, checklists, input boxes, gauges, message boxes, from
shell scripts and from C. It is the first consumer of the `netbsd-curses`
port beside this one, and its utility links `libcurses.a` + `libterminfo.a`
out of the sysroot.

## What the port does

- **Does not run upstream's build.** Upstream's Makefiles are BSD make and
  produce `libbsddialog.so`; this system has no dynamic loader, so a shared
  library is not a thing it can use. The port's own `Makefile` compiles the
  pinned sources directly (same shape as the fbterm port's Makefile):
  - `libbsddialog.a` -- the library, installed into the sysroot with its
    three headers (`bsddialog.h`, `bsddialog_theme.h`,
    `bsddialog_progressview.h`), so a future program can link it the way
    this one links libcurses;
  - `bsddialog.elf` -- the utility, a static-PIE image staged as
    `target/user-bsddialog.elf` for the rootfs packer.
- Sources are taken by wildcard (`lib/*.c`, `utility/*.c`), so an upstream
  change that adds a file does not silently drop it from the build.

## Dependencies

- `NBD/coresoftware/mlibc` -- the libc (`build.sh` refuses to run without
  its sysroot).
- `NBD/coresoftware/netbsd-curses` -- `curses.h`, `libcurses.a`,
  `libterminfo.a`. bsddialog includes `<curses.h>`, which is exactly the
  header name netbsd-curses installs.

Build order: mlibc → netbsd-curses → bsddialog.

## Notes

- `patches/` may be absent or empty; `build.sh` tolerates both. At porting
  time the pinned commit compiles against mlibc + netbsd-curses as-is; if a
  porting fix turns out to be needed, it lands here as a named, commented
  patch like the other ports'.
- Upstream's themes directory is data for its own `install` target which
  this port does not invoke; the default theme is compiled into the library.
