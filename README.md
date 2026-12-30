<div align="center">

<img src="samsara.svg" width="200" height="200" alt="Samsara logo">

# Samsara

</div>

Samsara is an independent 64-bit operating system for x86-64 computers.
Most of the kernel is written in Rust, with assembly used where the machine
and boot process require it. Samsara is not Linux, and it does not use Linux
kernel source code. It implements a Linux-compatible ABI and userspace
conventions so musl, Alpine programs, and compatible native software can run.

The goal is a practical desktop and server system, while Samsara also remains
an experiment in kernel and operating-system design. It already includes a
real process model, storage and filesystem support, networking, graphics,
audio, virtual terminals, and an Alpine-based installer and userspace.

Driver support is a major area of ongoing work. Samsara maintainers are also
building the **Open Samsara Independent Driver Interface**, or **OSIDI**. It is
a separate, companion project for bringing a wider range of hardware drivers to
Samsara. Its role is to provide the boundary between existing driver code and
the Samsara kernel, so useful drivers can be ported instead of written from
scratch for every device. That includes future work around Linux-derived GPU
and wireless drivers such as AMDGPU, i915, Xe, and iwlwifi. A compatible ABI
does not mean Linux drivers can run unchanged: OSIDI is the adaptation and
porting layer that makes that work possible.

## The system

Samsara uses a monolithic kernel: processes, memory, scheduling, devices,
filesystems, sockets, and IPC are all part of the kernel. It provides virtual
memory, SMP support, ELF loading, signals, pipes, Unix and IPv4 sockets,
virtual filesystems, pseudo-terminals, and virtual terminals. It boots through
GRUB and can run from an initial ramfs or from ext2 storage.

### Storage

Storage is one of Samsara's mature areas. The system supports NVMe and
AHCI/SATA controllers, ATA commands, block devices, and Ext2 read/write access.
The live installer starts from a ramfs, then can install the system to an ext2
root on NVMe or SATA storage.

### Networking

Samsara has a working in-kernel IPv4 stack with ARP, DHCP, UDP, and TCP.
Through the socket interfaces, applications can use networking without relying
on a separate userspace implementation. The networking stack has been tested
with TCP and UDP workloads under QEMU and on physical hardware, and is suitable
for everyday use in the environments where Samsara has device support.

Native PCI networking includes virtio-net and Intel E1000 devices. More NIC
and wireless coverage is intended to arrive through OSIDI and driver ports,
including iwlwifi.

### Graphics and desktop

Samsara provides a framebuffer console and DRM/KMS device support at
`/dev/dri/card0`. It has GEM objects, connectors, encoders, planes, CRTCs,
atomic properties, property blobs, and page-flip events.

Kmscon supplies the virtual-terminal and login console. Weston and Wayland
shared-memory support are also present. Desktop software can be installed from
Alpine repositories rather than being baked into the live ISO.

### Screenshots

<img src="screenshots/Weston.png" width="600" height="500" alt="Samsara Weston">

Weston running in Samsara

<img src="screenshots/SDDM.png" width="600" height="500" alt="Samsara SDDM">

SDDM greeter running graphically in Samsara

<img src="screenshots/About-xfce.png" width="600" height="500" alt="Samsara Xfce">

Xfce About dialog running in Samsara

### Audio and input

The system includes PS/2 keyboard and mouse support, virtual input queues,
AC'97, and Intel HDA audio. The kernel exposes those devices to the userspace
through Linux-style interfaces.

### Userspace

The live ISO is an Alpine-based installer medium containing musl, OpenRC,
APK, Bash, coreutils, kmscon, Plymouth, dialog, ncurses, e2fsprogs, GRUB, and
the Samsara installer. OpenRC manages the boot runlevels and kmscon provides
the interactive console.

The live session starts the installer. After installation, the user can start
Bash or install and launch a desktop environment.

## Building

A Linux host is used for development. The build needs rustup and a nightly
Rust toolchain, Cargo, NASM, Make, Python 3, Podman, GRUB tools, and QEMU.

```
rustup toolchain install nightly
make
```

ENKI 1.1 is Samsara's build configuration tool. It provides a `dialog(1)` interface when available and a built-in ncurses fallback. Run `make enki` (or `tools/enki.py`) to choose the image type, build profile, userspace components such as Weston/Wayland, and extra Alpine packages, and to check for missing host toolchains and tools:

```
make enki
tools/enki.py --ui curses      # force the ncurses interface
tools/enki.py --check          # check tools without opening the TUI
tools/enki.py --version
```

Selections are saved to `enki.config`; ENKI writes `target/enki-config.mk` and `target/enki-extra-packages.txt`, which the Makefile uses for the build target and extra Alpine packages. Enable strict checking to make builds stop when required host tools are missing.

`make` builds the bootable ISO. The build uses Podman to install Alpine packages
into a disposable root, then packs that root and the kernel into an ISO.

Common targets:

- `make kernel` builds the kernel only
- `make iso` builds `samsara-<version>.iso`
- `make test` builds a separate `samsara-test-<version>.iso` with SDDM, Weston, PipeWire/WirePlumber, ALSA, and Firefox
- `make alpine-rootfs` stages the Alpine package root
- `make run` builds and starts the ISO in QEMU
- `make debug` starts QEMU with GDB listening on port 1234
- `make clean` removes build artifacts

QEMU memory, CPU count, and acceleration can be changed with arguments:

```
make run SMP=4 MEM=2048 ACCEL=kvm
```

## Hardware and testing

Samsara has been tested in QEMU and on physical machines. SATA and NVMe storage,
e1000 and virtio networking, graphics, and audio support still depend on the
exact machine and firmware. Real hardware reports differ enough that support
should not be assumed for every model or chipset.

Samsara is actively developed rather than finished. It is useful for kernel
work, testing applications, and expanding hardware support. When testing on a
real machine, use removable or expendable storage and keep backups.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) and
[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) before submitting a merge request.
Small, focused patches are easier to review. Explain hardware assumptions and
test both normal paths and failures.

Samsara began as a closed-source college project in 2023. Open-source
development started in April 2025.

GPL-3.0-or-later. Third-party code remains under its own license.
