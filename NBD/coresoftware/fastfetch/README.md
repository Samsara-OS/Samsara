fastfetch on Samsara
====================

What this port is
-----------------
[fastfetch](https://github.com/fastfetch-cli/fastfetch), pinned, patched, and
built against the Samsara kernel ABI through the mlibc port in `ports/mlibc`.
It is this system's `neofetch`: one screen that says what the machine is.

    ./NBD/coresoftware/fastfetch/build.sh

Build and install
-----------------

From the repository root:

    ./NBD/coresoftware/fastfetch/build.sh

The build script applies this port's build rules and installs its output into
the Samsara sysroot or target image. See the port notes for requirements and
port-specific details.

Port notes
----------

### What is here

| | |
|---|---|
| `build.sh` | the build. Pins a commit, applies the patches, configures with CMake, prints a fingerprint. |
| `samsara.toolchain.cmake` | the CMake cross-compilation file. The interesting file. |
| `module-config` | which modules and features are built, and why each omission is omitted. |
| `config.jsonc` | the configuration shipped at `/etc/fastfetch/config.jsonc`. The source of truth for what a `fastfetch` run prints here; see "The shipped configuration". |
| `patches/` | one concern per patch, reasoning in the header of each. |
| `include/` | headers this libc lacks, supplied by the port. |

The method is the one the other three ports use: pin one upstream commit, clone
into `build/` (gitignored), patch, build, fingerprint. No fastfetch source is
vendored.

Unlike fbterm there is no build system to replace. fbterm's port threw away
autotools because upstream commits a *generated* `configure`, and a generated file
is not a reproducible input. fastfetch's CMakeLists.txt is hand-written, so
upstream's build system is used as it stands and driven from here.

### What actually works

With the configuration this system ships, a run looks like this:

                                                  root@samsara
                ▄▄▄▄█████████▄▄▄▄                  ────────────────────────────
            ▄▄▌▌▀▀▀          ▀▀▀▌▌▄              OS            Samsara 0.1.0 x86_64
         ▄▄█▀▀   ▄▄▄▄██████▄▄▄▄▄   ▀▀█▄            Kernel        Samsara 0.1.0
       ▄▌▌▀   ▄█████▀▀    ▀██████▄   ▀▌▌          Uptime        1 min
      ▄█▀  ▄▌▌█▀████▀      █████▀▌▌█▄  ▀█▄        Shell         sh
     ██   █▌▌▀   █▌▌█▄    ▄████   ▀▌▌██   ██       Terminal      xterm-256color
    ██  ▄▌▌▀      ▀▌▌██    █▌▌▀      ▀▌▌▄  ██      Memory        132.54 MiB / 511.50 MiB (26%)

Seven modules with real answers behind them:

- **OS** parses `/etc/os-release`, which `user/init.c` writes at boot. That file
  is user space's to write; see *The os-release file* below.
- **Kernel** comes from `uname(2)`, which is the mlibc sysdep rather than a real
  syscall. It reports `Samsara` as the system name and the build stamp as the
  version.
- **Uptime** comes from `CLOCK_BOOTTIME`, which this kernel answers from the tick
  counter. fastfetch reads `/proc/uptime` first, and this kernel publishes it, so
  the first path is what runs.
- **Shell** and **Terminal** come from the passwd database and `$TERM`.
- **Host** falls back to the kernel's nodename, since there are no DMI tables to
  read a real one from.
- **Memory** parses `/proc/meminfo`.

The terminal *geometry* module works too, through `TIOCGWINSZ`, which the pty
drivers implement. It is not in the shipped configuration, so it does not appear
above.

### The shipped configuration

`config.jsonc` in this directory carries it, and `build.sh` copies it to
`target/fastfetch-config.jsonc`, which gen-rootfs installs at
`/etc/fastfetch/config.jsonc` next to the binary it belongs to. That is the
system-wide location rather than one under `$HOME`, because it describes the
machine and every user should get the same answer.

Six of the modules it names -- `packages`, `de`, `wm`, `cpu`, `gpu` and `disk` --
are not built by this port, and a module that is not built is not in fastfetch's
table. A configuration entry naming one is skipped, and it neither appears nor
warns, so the output above is this configuration rendered rather than this
configuration trimmed. Worth knowing that those six entries are in the file and
produce nothing; removing them would be a change of intent rather than a fix.

### The os-release file

`user/init.c` writes `/etc/os-release` and `/usr/lib/os-release` at boot, and the
kernel's entire involvement is that the image has to exist at `/bin/init` before
any program runs.

That split is the point, and it is not specific to this file. An os-release file is
system *configuration*, and a kernel that hardcodes one is carrying policy in the
layer that should carry none -- and a value compiled into the kernel image cannot
be corrected by anything in user space without reflashing the kernel. It is the
same division the kernel already makes for `busybox --install -s /bin`, where the
kernel puts an image in place and the program decides what the rest of the
namespace looks like.

### The toolchain file

`samsara.toolchain.cmake` is where the port-specific knowledge lives. Three things
in it are worth reading rather than skimming.

**`CMAKE_SYSTEM_NAME` is Linux, and `__linux__` is defined.** They look
contradictory next to a bare-metal `x86_64-pc-samsara` triple, and they are not.
CMake reads the system name to choose which platform's *source files* to compile,
and the Linux ones are the code that reads `/etc/os-release` and calls
`uname(2)`, which is what this port exists to make work. `__linux__` selects the
same code paths from inside those files. The triple is a separate question and has
a different answer.

**`-Wl,-e,main` is absent, and that is load-bearing.** `ports/mlibc/samsara.cross-file`
has it, and copying that file is where it came from. meson needs it for its sanity
checks, which link a bare `main` with no crt at all. On the link of a real program
it makes the ELF entry point `main`, so the kernel jumps straight past
`crt1.o`'s `_start` and `__mlibc_entry` never runs -- no thread block, no
`environ`, no parsed argv. The program then faults on its first `malloc`, about a
kilobyte below zero, and the kernel log shows a correctly loaded image. It reads
like a libc bug.

**The link inputs are named absolutely.** `-nostdlib` plus explicit paths to
`crt1.o` and each archive, because a bare `-lc` or `-lm` would find the *host's*
libraries, which are for a different kernel and would link cleanly.

The three include roots come in through the environment rather than `-D`. CMake
re-reads the toolchain file inside every `try_compile`, and a try_compile is a
fresh project that does not inherit the outer cache, so a `-D` on the outer command
line is simply not there when the file is read again.

### The patches

Fifteen, one concern each.

Most are the same shape: a module whose Linux implementation reads a file or an
interface this kernel does not have, replaced with an entry point that reports
why. `brightness`, `disk`, `keyboard`, `loadavg`, `localip`, `wifi`, `cpu`, and
the WSL2 half of `gpu`. Each is written in the shape upstream already uses for the
platforms it does not support -- `brightness_nosupport.c`, `loadavg_nosupport.c`
and so on -- because CMakeLists.txt names the `_linux.c` file for
`CMAKE_SYSTEM_NAME=Linux` and offers no way to ask for a different one.

`netif_linux.c` and `gpu_linux.c` are replacements rather than fixes for a second
reason: they call into functions defined behind `#if FF_HAVE_DRM`, so with DRM off
those functions do not exist and the files cannot compile at all.

The rest:

- **`libc_linux.c`** reported the libc as `musl`. Upstream's test is
  `__UCLIBC__`, else `__GNU_LIBRARY__`, else a default, and mlibc is neither of the
  first two -- so every build here claimed to be musl. A libc name is the sort of
  thing that ends up pasted into a bug report, and "musl" on a from-scratch libc
  sends the reader looking for a musl bug that cannot exist.
- **`packages.c`** counted directory entries with a raw `getdents64` through
  `syscall(3)`. There is no `syscall(3)` here -- reaching the kernel directly is
  what a libc exists to prevent -- and no `getdents64`: the ABI's `READDIR` takes a
  *path*. Replaced with `opendir`/`readdir`, which route to that.
- **`terminalsize_linux.c`** included `<sys/ioctl.h>` and expected `struct winsize`
  and `TIOCGWINSZ` to arrive with it. mlibc has no `asm/ioctls.h` and no `_IOR`
  macro family, so on this platform those live in `<termios.h>`. One added include,
  and the module works against the real ABI rather than a copy of it.
- **`fastfetch.c`** fell off the end of `main`. C99 says that is `return 0`, and
  clang honours it except under `-ffreestanding`, where `main` is not the hosted
  entry point and carries no such guarantee.
- **`CMakeLists.txt`** added `-Wl,--copy-dt-needed-entries` for a non-dlopen link
  type. That is a GNU ld flag; lld has no equivalent and errors out on it.

### What is not, and why

`module-config` has the full list with a reason each. The rule is the one
`ports/busybox/config` states: a module is off when the kernel has no source for
the data it reads, not because it is inconvenient.

The short version: there is no procfs beyond five files, no sysfs, no PCI, no
DMI, no sockets, no DRM, no display server, no package database and no init
system. Every module that wants one of those is off. fastfetch is unusually well
suited to this, because almost every Linux module answers from a file, and a
system with one filesystem tree answers from almost none of them.

The host-library features are off for a sharper reason. `pkg-config` on the build
host will happily report the *host's* libvulkan, libdrm and libwayland as
available, because the probe asks the build machine what the build machine has.
That is the same failure `ports/busybox/patches/0004` fixes for busybox's own link
tests, and it produces a build that compiles the DRM path and then fails to link --
or worse, links a host shared object into a static Samsara image.

`ENABLE_THREADS` is off because there is one CPU: there is nothing to overlap
*with*. A thread here would be a second context competing for the same core, at
the cost of an mlibc thread block the kernel loader does not lay out.

`ENABLE_LUA` is off because `find_package(Lua)` finds the host's Lua, and a
format string that runs Lua is a feature to want deliberately rather than by
accident.

`HAVE_MALLOC_USABLE_SIZE` is forced to 0. `check_function_exists` links its probe
with no sysroot, so it finds the host's libc and answers yes to a glibc function
mlibc does not have; the port then compiles a call to a symbol absent from
`libc.a`, and the error names a function fastfetch never mentioned.

### What the CPU line would take

The CPU module is the notable omission, because on a normal Linux box it is the
line people look at first. It needs one of two things and this port has neither.

The primary path is `__get_cpuid`, a compiler builtin that issues the instruction
inline and so needs nothing from the kernel. It is unreachable because `cpuid.h`
is a freestanding *compiler* header that mlibc does not carry. The kernel does
use CPUID -- `entropy.rs` reads leaf 0xC to find RDRAND -- so the instruction is
there; it is the header that is not.

The fallback is `/proc/cpuinfo`, which this procfs does not publish. Adding it is
possible and was not done here, because a `/proc/cpuinfo` whose contents are a
re-derivation of what CPUID already answers is the kernel growing a file to serve
a program, and it would then invite every other Linux tool to start reading it.

Carrying `cpuid.h` is the smaller of the two jobs and is the one worth doing.

### Reproducing

```sh
cd ports/mlibc && ./build.sh          # the sysroot; do this first
cd ../fastfetch && ./build.sh         # this port
cd ../.. && make                      # the kernel and the ISO
```

Host requirements: `git`, `cmake`, `ninja`, `clang` with
`--target=x86_64-pc-samsara` support, `lld`, and a built mlibc sysroot.
