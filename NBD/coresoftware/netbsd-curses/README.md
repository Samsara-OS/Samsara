# netbsd-curses port

libcurses + libterminfo (and libpanel/libmenu/libform), from
[sabotage-linux/netbsd-curses](https://github.com/sabotage-linux/netbsd-curses),
pinned at `51d179dad861640caeb76674b5908ccd79f04fae`.

This is the TUI base layer of the core software set: it provides `curses.h`
(plus an `ncurses.h` compatibility symlink), `term.h`, and the static archives
`libcurses.a` / `libterminfo.a`, installed into the sysroot's
`usr/lib/x86_64-pc-samsara/` beside `libc.a` so a consumer simply links
`-lcurses -lterminfo`. The terminfo capability database is compiled **into**
`libterminfo.a` upstream (`compiled_terms.c`), so nothing has to be installed
under `/usr/share/terminfo` at run time.

The first consumer is the `bsddialog` port beside this one.

## Why this upstream

It is the curses implementation built for exactly this kind of system: plain
GNU make, no configure step, no dynamic library requirement, a cross-aware
build (`HOSTCC` for the host-side `tic`/`nbperf` tools, `CC` for everything
that runs on the machine), and an `all-static` target. ncurses by contrast
brings a large autotools check suite tuned for hosted systems.

## What the port does

- `make all-static` with the freestanding clang toolchain (`-nostdinc`,
  sysroot includes only, `-fPIE`/`-fPIC`), target tools linked
  `-static-pie` with the same `--image-base`/`--defsym=syscall` flags every
  program image in this tree uses.
- `make install-static` into the sysroot, with `LIBDIR` pointed at
  `usr/lib/x86_64-pc-samsara` so the archives land beside `libc.a`.
- The terminfo tools (`tic`, `tset`/`reset`, `tput`/`clear`, `infocmp`,
  `tabs`) are staged into `target/user-*.elf` for the rootfs packer, which is
  deliberately dumb and packs whatever `target/user-*.elf` it finds.

## Notes

- `patches/` may be absent or empty; `build.sh` tolerates both. The pinned
  commit builds clean against mlibc at the time of porting; if a mlibc
  revision grows a gap (a missing function or header the library reaches
  for), the fix lands here as a patch, named and commented like the other
  ports' patches.
- Wide-character support is left on (upstream's `HAVE_WCHAR` path).
