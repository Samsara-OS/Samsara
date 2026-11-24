<div align="center">

<img src="samsara.svg" width="200" height="200" alt="Samsara logo">

# Samsara

**A small, fast, POSIX-compliant kernel with a userspace to match.**

</div>

Samsara is a 64-bit, POSIX-compliant, microkernel-inspired monolithic kernel. It is also an author-written reference distro and operating system built around that kernel.

- **Samsara** is the kernel.
- **Nutcracker (NBD)** is the userspace. It lives in this tree under `NBD/`, next to the core software it is built from.

NBD is the stripped-down, consumer-facing release of Samsara. It is based on the Nutcracker userspace and is made to run out of the box on minimal resources, with performance as its main goal. Nutcracker itself is the dev release, where ports and new features get tried out first. If you want to clone and build on something, build on this branch. It is the most stable version of the Nutcracker userspace.

Samsara borrows some extensions from Linux and BSD, runs a decent amount of real software, and ships its own TUI installer built on netbsd-curses and bsddialog.

![Fastfetch running on a TTY terminal (FbTerm)](screenshots/screenshot2.jpg)
*Fastfetch on a TTY terminal (FbTerm), 2026/6/24*

![X11 session running TWM with xeyes, xclock and ST](screenshots/screenshot1.jpg)
*An X11 session running TWM, alongside xeyes, xclock and ST (Suckless Terminal), 2026/8/20*

![A basic "about" application running on GTK3](screenshots/screenshot3.jpg)
*A basic "about" application running on GTK3, 2026/10/27*

---

## Tested on real hardware

Samsara is not only a virtual machine project. NBD is regularly tested on multiple physical machines, not just emulators. That testing is what shakes out the bugs emulators tend to hide, such as odd firmware behavior, timing differences and driver quirks.

That said, hardware is a wide field. If you try Samsara on your own machine and something misbehaves, an issue report with your hardware details is a real contribution.

---

## Roadmap

- [x] USB drivers
- [x] NVMe and Ext2 drivers
- [x] A proper DRM driver
- [ ] Audio drivers
- [ ] AMDGPU port
- [ ] I915 port
- [ ] iwlwifi port
- [ ] Xe port

More will follow as time allows. Samsara is worked on whenever Harsh has time for it, which is not often.

---

## Core software and the porting process

The core software lives in-tree at `NBD/coresoftware/`:

| Component | Role |
| --- | --- |
| mlibc | C library |
| busybox | Core utilities |
| bash | Shell |
| fbterm | Framebuffer terminal |
| netbsd-curses | Terminal UI library |
| bsddialog | Dialog library for the installer |
| fastfetch | System information |
| lwip | Networking stack |

Each port pins one upstream commit, applies its build-time patches, and builds against the Samsara ABI. Pinning keeps builds reproducible and makes it clear exactly what we are shipping.

A note on timelines: porting software to a new kernel is slow, careful work, and large ports are the slowest. A big project can pull in hundreds of assumptions about the host system, from syscalls and threading to filesystem behavior and graphics stacks. Every gap has to be filled in the kernel, in mlibc, or in a patch. For complex ports (GTK3 and the X11 stack are good examples), expect the effort to take **several months**, not days or weeks. When a port you want is missing, that is usually the reason, not neglect.

Beyond the core software, Samsara currently has around **100 ports** in its ports tree, and that number keeps growing.

If you would like to maintain a port or help with one, you are very welcome to step up.

---

## Current work

Right now we are deep in some of the biggest work Samsara has seen so far.

We are still porting more software and desktop environments, XFCE included. XFCE is a messy one. It drags in a huge pile of dependencies, and each of them has its own surprises, so getting it running properly could easily take a few months on its own.

Dynamic linking and Mesa are also in progress. Both touch the kernel, mlibc and the ports tree at the same time, which means they take a while before anything is ready to land.

One side effect: you might see the repository go quiet, or activity slow down over the coming months. That is expected. It happens because Samsara is being worked on heavily and the big changes need time to come together. The project is alive and busy.

---

## FAQ

**Is Samsara a Linux-based operating system?**
No. Samsara is a fully independent kernel. It occasionally implements Linux extensions so that software expecting a Linux-like layer can run, but it shares no lineage with Linux.

**What does "microkernel-inspired monolithic" mean?**
Samsara has the isolation and IPC boundaries you would expect from a microkernel, but critical drivers still run in ring 0. Technically that keeps it monolithic.

**What makes this project special?**
Plenty of kernels aim for POSIX compliance, and Samsara is one of them. It also targets speed, reliability, and getting maximum performance out of minimal resources. Samsara puts the software first and the hardware second. At its heart it is a learning and research project that aims to deliver a modern OS experience.

**Why does the NBD release ship so few ports? Why use it if it comes with less software?**
Samsara was built with performance in mind, for servers and other places where you want to use every resource you have. In that sense it fills a role similar to FreeBSD and the BSDs in general. A lean base also means fewer moving parts to maintain, test and trust.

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