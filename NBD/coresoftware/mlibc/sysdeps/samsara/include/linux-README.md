# Vendored Linux UAPI headers

`linux/`, `asm/` and `asm-generic/` here are the kernel's userspace API
headers, copied from a `linux-libc-dev` package unchanged.

## Why they are in the sysdep

The X server is Linux platform software. Its `hw/xfree86/os-support/linux` and
`hw/kdrive/os/linux` directories use the kernel's own interfaces — `ioctl`
numbers, structure layouts, key codes — and include `<linux/fb.h>`,
`<linux/input.h>`, `<linux/kd.h>`, `<linux/keyboard.h>`, `<linux/vt.h>`,
`<linux/major.h>` and `<linux/apm_bios.h>` by name. Without them the build stops
with `file not found`, once per header.

Every distribution solves this the same way, by depending on `linux-libc-dev`.
There is no other answer, and writing the definitions again would produce a
*different* ABI rather than the one the kernel actually implements — which for a
header full of `ioctl` numbers and structure layouts is worse than useless.

## Why they are here rather than fetched

Ports in this tree fetch their upstream at build time and vendor nothing. These
headers are the exception, and the reason is that there is nothing to fetch *as*:
they are not a package with a release and a tag, they are a slice of one
directory in a kernel source tree, and the set that matters changes with what
the consumer needs. A build step that went and found them would be picking a
kernel version at build time and calling that reproducible.

So they are pinned the way everything else is: by content, recorded here.

## Provenance

Copied from `/usr/include` on a machine running Linux 7.1.6, i.e. from the
`linux-libc-dev` package matching that kernel. Each file still carries its
upstream SPDX identifier and its own copyright.

The set is the transitive include closure of the seven headers the server
includes by name, plus `asm/types.h`:

```
linux/        apm_bios.h fb.h i2c.h input-event-codes.h input.h ioctl.h
              keyboard.h major.h posix_types.h stddef.h types.h vesa.h
              vt.h wait.h
asm/          bitsperlong.h ioctl.h posix_types_64.h posix_types.h types.h
asm-generic/  bitsperlong.h int-ll64.h ioctl.h posix_types.h types.h
sys/          kd.h vt.h
```

`sys/kd.h` and `sys/vt.h` are there because the server includes *those* two
names, not the `linux/` ones, from `include/xf86_OSlib.h`. On a glibc system they
are thin wrappers over the same `linux/` headers; here they are copied whole,
because there is nothing to forward to.

Twenty-eight files. Nothing else in `linux/` or `asm-generic/` is included by
any of them.

## What this does *not* give you

The headers describe an interface. Whether the kernel answers is a separate
question, and for most of these the answer here is no:

- `linux/fb.h` — the framebuffer character device **is** implemented, and
  `kernel/src/abi/mod.rs` follows this header field for field. See
  `ports/libxfont2/README.md` and the framebuffer work in the kernel's history.
- `linux/input.h` — there is no evdev device node; input comes from `/dev/kbd0`,
  which the console driver fills in from the PS/2 controller.
- `linux/kd.h`, `linux/keyboard.h` — no console keyboard, so `KDSKBLED` and the
  `KEY_*` codes have nothing to talk to.
- `linux/apm_bios.h` — no power management.
- `linux/vt.h` — no virtual terminals. The server's only use of it is switched
  off by `ports/xserver/patches/0002-*.patch`, which is why that patch exists.

A program that includes one of these and calls into it gets a header and an
`ENOSYS`. That is the honest state, and pretending otherwise would mean writing
headers that claim an interface the kernel does not have.