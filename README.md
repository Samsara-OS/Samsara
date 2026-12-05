<div align="center">

<img src="samsara.svg" width="200" height="200" alt="Samsara logo">

# Samsara

**A small, fast, POSIX-compliant kernel with a userspace to match.**

</div>

Samsara is a 64-bit, POSIX-compliant, microkernel-inspired monolithic kernel. It is also an author-written reference distro and operating system built around that kernel.

- **Samsara** is the kernel.
- **Nutcracker (NBD)** is the in-tree userspace, implemented in Rust under `NBD/`.

The boot image contains the kernel, first-party boot userspace, and an Alpine package root assembled by Alpine's own APK. The build uses Podman and network access to install the configured upstream packages.

Build with `make`; use `make kernel` to build only the kernel or `make iso` to produce a bootable GRUB image.

---

## Tested on real hardware

Samsara is not only a virtual machine project. NBD is regularly tested on multiple physical machines, not just emulators. That testing is what shakes out the bugs emulators tend to hide, such as odd firmware behavior, timing differences and driver quirks.

That said, hardware is a wide field. If you try Samsara on your own machine and something misbehaves, an issue report with your hardware details is a real contribution.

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

More will follow as time allows. Samsara is worked on whenever Harsh has time for it, which is not often.

---

## Base userspace

The first-party boot programs are built from the in-tree `NBD/` Cargo workspace. The build also installs APK (dynamic and static tools), musl, OpenRC, kmscon, GNU coreutils, Bash, and their Alpine dependencies into `target/alpine-rootfs`; the package files and APK database are copied into the boot image without rebuilding those packages. The bootstrap stages an OpenRC inittab and a default KMS console service. Edit `tools/alpine-packages.txt` to choose the package set.

Alpine packages are built for Linux, so Samsara implements the Linux x86-64 syscall ABI well enough to run them: dynamic ELF loading through `PT_INTERP`, musl, and the syscalls those binaries expect. `/sbin/init` hands off to `openrc-init`, OpenRC starts the default runlevel, and `kmscon` runs as the login console. The in-tree shell remains the fallback if the Alpine root is missing.

The base image targets a VT-style console rather than a framebuffer-only terminal: the kernel provides real Linux virtual terminals (`/dev/tty0`, `/dev/tty1`..`/dev/tty63`) with the `VT_*`/`KD*` ioctls and keyboard modes, and evdev input reaches the console the same way it does on Linux.

---

## Graphics and the desktop

The DRM driver exposes `/dev/dri/card0` as a modesetting KMS device with a GEM pool and atomic modesetting: universal planes, CRTC/connector/plane properties, property blobs, and page-flip events. This is what a modern compositor expects; legacy `drmModeSetCrtc` alone is not enough for Weston 16.

**Weston runs on the DRM backend** (`--backend=drm --renderer=pixman`), launched through `seatd`/libseat, with no D-Bus or logind. Wayland clients share buffers through `memfd` and `wl_shm`, which are implemented in the kernel. `weston-terminal` and its helper processes run on top of it.

---

## Networking

The `drivers/tcpd` crate is a non-blocking IPv4 stack (ARP, UDP, TCP, DHCP). The kernel wraps it as `AF_INET` sockets (`kernel/src/inet.rs`), parking tasks on the stack's readiness the same way the Unix-socket layer does. `AF_NETLINK` supports `NETLINK_KOBJECT_UEVENT` monitors so libudev can start, and the device core generates the `/sys` tree udev enumerates.

---

## Kernel subsystems

Beyond the drivers, this tree includes the pieces a Linux-shaped userspace needs to boot:

- `epoll` — readiness objects behind `epoll_create`/`epoll_ctl`/`epoll_wait`
- `signalfd`, `timerfd`, and process interval timers (`setitimer`/`alarm`)
- `memfd` — sealable anonymous files backing `wl_shm`
- `sysfs` — the `/sys` kobject hierarchy libudev scans
- Linux virtual terminals (`vt`)
- An in-tree package manager, `npkg`, which reads `.npkg` (ustar + manifest) archives and verifies each payload with SHA-256

---

## Building and running

| Target | What it does |
| --- | --- |
| `make` | Build the kernel, in-tree userspace, ISO and ext2 image |
| `make kernel` | Build only the kernel |
| `make iso` | Produce a bootable GRUB ISO |
| `make run` | Boot the ISO in QEMU with serial on stdio |
| `make debug` | QEMU with a GDB stub listening on `:1234` |
| `make drm-test-iso` | Boot image that runs the libdrm/KMS and memfd/`wl_shm` probes before kmscon takes DRM master |
| `make weston-test-iso` | Boot image that starts Weston, `weston-terminal`, and `fastfetch` instead of kmscon |

The bring-up images are self-checking: they run to completion on the serial console and print a `PASS` line, which makes them suitable for headless QEMU verification.

---

## FAQ

**Is Samsara a Linux-based operating system?**
No. Samsara is a fully independent kernel. It implements a Linux-compatible syscall and binary layer so that Linux software can run, but it shares no lineage with Linux.

**What does "microkernel-inspired monolithic" mean?**
Samsara has the isolation and IPC boundaries you would expect from a microkernel, but critical drivers still run in ring 0. Technically that keeps it monolithic.

**What makes this project special?**
Plenty of kernels aim for POSIX compliance, and Samsara is one of them. It also targets speed, reliability, and getting maximum performance out of minimal resources. Samsara puts the software first and the hardware second. At its heart it is a learning and research project that aims to deliver a modern OS experience.

**What is included in the boot image?**
The kernel and first-party boot userspace, plus the configured Alpine package root. The Alpine package contents are installed by APK in a disposable `alpine:edge` container.

**When did development begin?**
The first closed-source version of Samsara started as a college project in 2023. Open-source development began on 2025/4/12.

---

## Contributing

Thank you for considering a contribution. Please follow the [Code of Conduct](CODE_OF_CONDUCT.md). It applies to all spaces related to Samsara and its authors, and it is short enough that reading it first will save everyone from accidental violations.

Samsara values good commenting and documentation above almost everything else. It began as a learning project and exists to teach, both its authors and newcomers. Expect thick comments throughout the codebase, and match that style and tone in your own code and patches.

The full contribution policy is in [CONTRIBUTING](CONTRIBUTING.md).

---

## Maintainers

Samsara was founded by three people who put real effort into getting it into good shape.

- **Harsh Nikarsa**: Author and founder, current copyright holder
- **Michael Flick**: Co-maintainer and co-founder, one of the deciding voices behind each feature, port and update
- **David Dull**: Core contributor, who helped a great deal in the early versions

<div align="center">

[![Made by Human](https://madebyhuman.iamjarl.com/badges/made-black.svg)](https://madebyhuman.iamjarl.com)

</div>

---

## License

GPL-3.0-or-later. Third-party code included in this tree remains under its own respective open-source license.
