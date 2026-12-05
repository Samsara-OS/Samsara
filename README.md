<div align="center">

<img src="samsara.svg" width="200" height="200" alt="Samsara logo">

# Samsara

A small, fast, POSIX-compliant kernel with a userspace to match.

</div>

Samsara is a 64-bit POSIX-compliant kernel. It is monolithic, but it keeps
the isolation and IPC boundaries you would find in a microkernel. What lives in
this tree is the kernel plus a small Linux-shaped distro around it.

- **Samsara** is the kernel.
- **Nutcracker (NBD)** is the in-tree userspace, in Rust under `NBD/`.

The boot image contains the kernel, the first-party boot programs and an Alpine
package root put together with Alpine's own APK. The build uses Podman and needs
network access to fetch the upstream packages.

`make` builds everything. `make kernel` builds only the kernel; `make iso`
produces a bootable GRUB image.

---

## Tested on real hardware

Samsara is not a virtual machine project. NBD gets run on several physical
machines, not just emulators, and that is where the interesting bugs show up:
firmware that does odd things, timing that differs, drivers with quirks an
emulator never reproduces.

Hardware is a wide field though, and a machine we have never seen will find
things we did not. If Samsara misbehaves on yours, an issue with the hardware
details is a real contribution.

---

## Roadmap

- [x] USB drivers
- [x] NVMe and Ext2 drivers
- [x] A proper DRM driver
- [x] Audio drivers (AC'97 and Intel HDA)
- [ ] AMDGPU port
- [ ] I915 port
- [ ] iwlwifi port
- [ ] Xe port

More will follow as time allows. Samsara is worked on whenever Harsh can find
the time, which is not often.

---

## Base userspace

The first-party boot programs are built from the in-tree `NBD/` Cargo
workspace. The build also installs APK (both the dynamic and static tools),
musl, OpenRC, kmscon, GNU coreutils, Bash, nano and their Alpine dependencies.
The package files and the APK database are copied into the boot image as they
come; nothing in the root is rebuilt locally. The bootstrap also stages an
OpenRC inittab, a default KMS console service and a couple of shell profiles.

Which packages go in is a text file. There are two of them:

- `tools/alpine-packages-base.txt`, the small set: OpenRC, Bash, kmscon,
  coreutils, nano and what they need.
- `tools/alpine-packages.txt`, the full set Samsara bootstraps today,
  Weston included.

Alpine packages are built for Linux, so Samsara implements the Linux x86-64
syscall ABI well enough to run them: dynamic ELF loading through `PT_INTERP`,
musl, and the syscalls those binaries expect. `/sbin/init` hands off to
`openrc-init`, OpenRC starts the default runlevel, and `kmscon` comes up as the
login console. The in-tree shell is still the fallback if the Alpine root is
missing.

The base image aims at a VT-style console rather than a framebuffer-only
terminal. The kernel provides the real Linux virtual terminals (`/dev/tty0`,
`/dev/tty1` through `/dev/tty63`) with the `VT_*`/`KD*` ioctls and keyboard
modes, and evdev input reaches the console the same way it does on Linux.

---

## Graphics and the desktop

The DRM driver exposes `/dev/dri/card0` as a modesetting KMS device with a GEM
pool and atomic modesetting: universal planes, CRTC/connector/plane properties,
property blobs and page-flip events. That is what a modern compositor wants to
see. Legacy `drmModeSetCrtc` alone is not enough for Weston 16.

**Weston runs on the DRM backend** (`--backend=drm --renderer=pixman`), started
through `seatd`/libseat, with no D-Bus and no logind. Wayland clients share
buffers through `memfd` and `wl_shm`, both implemented in the kernel.
`weston-terminal` and the processes it starts run on top of that.

---

## Networking

`drivers/tcpd` is a non-blocking IPv4 stack with ARP, UDP, TCP and DHCP. The
kernel wraps it as `AF_INET` sockets (`kernel/src/inet.rs`), parking tasks on
the stack's readiness the same way the Unix-socket layer does. `AF_NETLINK`
supports `NETLINK_KOBJECT_UEVENT` monitors so libudev can start, and the device
core builds the `/sys` tree udev reads.

---

## Kernel subsystems

Beyond the drivers, the tree has the pieces a Linux-shaped userspace needs to
get to a prompt:

- `epoll`: readiness objects behind `epoll_create`/`epoll_ctl`/`epoll_wait`
- `signalfd`, `timerfd` and process interval timers (`setitimer`/`alarm`)
- `memfd`: sealable anonymous files, the backing store for `wl_shm`
- `sysfs`: the `/sys` kobject tree libudev scans
- Linux virtual terminals (`vt`)
- an in-tree package manager, `npkg`, which reads `.npkg` archives (ustar plus a
  manifest) and checks every payload with SHA-256

---

## Building and running

| Target | What it does |
| --- | --- |
| `make` | Kernel, in-tree userspace, ISO and ext2 image |
| `make kernel` | Kernel only |
| `make iso` | Bootable GRUB ISO (`samsara.iso`) |
| `make base-system` | `samsara-base.iso`: OpenRC, Bash, kmscon, coreutils and nano |
| `make karma-system` | `samsara-karma.iso`: the full bootstrap set, Weston included |
| `make run` | Boot the ISO in QEMU, serial on stdio |
| `make debug` | QEMU with a GDB stub on `:1234` |
| `make drm-test-iso` | Image that runs the libdrm/KMS and `memfd`/`wl_shm` probes before kmscon takes DRM master |
| `make weston-test-iso` | Image that starts Weston and `weston-terminal` instead of kmscon |

The two bring-up images check themselves. They run to the end on the serial
console and print a `PASS` line, so they work well for headless QEMU runs.

---

## FAQ

**Is this Linux?**

No. Samsara is an independent kernel. It implements a Linux-compatible syscall
and binary layer so Linux software can run on it, but it shares no code or
history with Linux.

**What does "microkernel-inspired monolithic" mean?**

Samsara has the isolation and IPC boundaries you would expect from a
microkernel, but critical drivers still run in ring 0. That keeps it
technically monolithic.

**What makes it special?**

Lots of kernels aim for POSIX compliance; Samsara is one of them. What it also
goes after is speed, reliability and getting the most out of small machines. It
puts the software first and the hardware second. Underneath it all this is a
learning and research project that wants to deliver a modern OS experience.

**What is in the boot image?**

The kernel and the first-party boot programs, plus the configured Alpine
package root. Those packages are installed by APK inside a throwaway
`alpine:edge` container.

**When did it start?**

The first closed-source version of Samsara was a college project in 2023.
Open-source development started on 2025/4/12.

---

## Contributing

Thanks for thinking about contributing. Please read the
[Code of Conduct](CODE_OF_CONDUCT.md) first. It covers every space around
Samsara and its authors, it is short, and reading it saves everyone an
accidental violation.

Samsara values good comments and documentation above almost everything else.
This started as a learning project and still exists to teach, both its authors
and newcomers. Expect thick comments through the codebase, and match that
style and tone in your own code and patches.

The full policy is in [CONTRIBUTING](CONTRIBUTING.md).

---

## Maintainers

Three people founded Samsara and put real work into getting it into shape.

- **Harsh Nikarsa**: author and founder, current copyright holder
- **Michael Flick**: co-maintainer and co-founder, one of the deciding voices
  behind each feature, port and update
- **David Dull**: core contributor, who helped a great deal in the early
  versions

<div align="center">

[![Made by Human](https://madebyhuman.iamjarl.com/badges/made-black.svg)](https://madebyhuman.iamjarl.com)

</div>

---

## License

GPL-3.0-or-later. Third-party code in this tree stays under its own respective
open-source license.
