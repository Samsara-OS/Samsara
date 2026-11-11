<div align="center">

<img src="samsara.svg" width="200" height="200" alt="Samsara logo">

(This is the NBD userspace version of Samsara. a minimal stripped userspace based off the nutcracker userspace. its made to come out the box with minimal resources. it focuses mainly on peformance.)

> **NOTE:** NBD is currently the consumer facing official distro/version of Samsara. Nutcracker itself is more of a dev release where ports and futures are experminted. We strongly suggest you clone and build off this branch. as its the most stable version of the nutcracker userspace.

Nutcracker(NBD)/Samsara is a 64-bit, POSIX-compliant microkernel-inspired monolithic kernel. It's a kernel and an official, author-written reference distro and operating system. Samsara is the kernel. Nutcracker (NBD) is the userspace, which lives in the tree at `NBD/` alongside the core software it's built from.
It does implement some extensions from Linux and BSD. It can run a decent amount of software. it also ships its own TUI installer built on that stack (netbsd ncurses and bsddialog)

![Screenie](screenshots/screenshot2.jpg)<br>
*Running fastfetch on a TTY terminal (FbTerm). 2026/6/24*<br>
![Screenie](screenshots/screenshot1.jpg)<br>
*an X11 session runnning with TWM. alongside xeyes. and xclock. and ST (Suckless Terminal). 2026/8/20*<br>
![Screenie](screenshots/screenshot3.jpg)<br>
*A basic "about" application running with GTK3. 2026/10/27*<br>
## Roadmap (NBD)<br>
~~Implement USB drivers~~<br>
~~Implement NVMe and Ext2 drivers~~<br>
~~Implement a proper DRM driver~~<br>
Implement audio drivers<br>
Port AMDGPU<br>
Port I915<br>
Port iwlwifi<br>
Port Xe<br>


And much more as it goes. This is worked on whenever I (Harsh) have time for it (Which most of the time i dont.)<br>

The core software (mlibc, busybox, bash, fbterm, netbsd-curses, bsddialog, fastfetch, lwip) lives in-tree at `NBD/coresoftware/`. Each port pins one upstream commit, applies its build-time patches and builds against the Samsara ABI. Feel free to step up to maintain ports. Or contribute.

---
## FAQ (Frequently Asked Questions)

**Is Samsara a Linux based operating system ?** Samsara is a fully independant kernel. It does implement (ocasionally) some linux extensions. Thats so it can be able to run software that expect a linux-ish layer. But its not linux.

**What does micro kernel inspired monolithic mean ?** In current context. Micro-Kernel inspired monolithic kernel/operating system means that Samsara has isolation and IPC boundaries of a micro kernel. except that critical drivers still runs on ring 0. Which technically speaking still makes it monolithic.

**What make's this project special ?** A lot of other operating systems and kernels implement posix compliance. Samsara is one of those. BUT it also targets speed. reliability. and working with minmal resources at maximum peformance. Samsara focuses on serving the software. More then the hardware. Samsara is mainly a learning and research project that focuses on giving a modern OS experience.

**Why does NBD nutcracker release have so much minimal ports, And why is it better to be more used if it comes with less software ?** Samsara was mainly developed to be peformance focused. To run on servers and make full usage of its resources. You can say that Samsara serves somewhat same purposes as FreeBSD and BSD systems in general.

**When was Samsara's development has first begun ?** The first closed source version of Samsara started as a collage project in 2023. and opensource development started in 2025/4/12
 
---

## Contributing<br>

First of all. Thanks for considering contributing to Samsara ! Secondly. When contributing. You are asked to follow the [CODE_OF_CONDUCT](CODE_OF_CONDUCT.md) in behavior. If you dont read it you might violate the code of conduct unintentionally. The code of conduct applies to ALL spaces related to Samsara and it's authors.<br>

Samsara prioritizes good commenting and documentation over anything. This started as a learning project. Its here mainly to teach us and other people new stuff. This means that its expected to see thick commenting everywhere. And this also means that your code and patches must follow the same commenting style and tone when contributing.

Full contribution policy at: [CONTRIBUTING](CONTRIBUTING.md)

---
## Maintainers<br>

Samsara is founded by 3 passionate people who had put in effort into making it in the best shape. Each name earned to be here:

Harsh Nikarsa (Author & Founder. The current copyright holder)<br>
Michael flick (Co Maintainer & Co Founder. One of the deciding factor's behind each future. port. and update Samsara gets)<br>
David Dull (Core Contributor. Helped alot in early versions of Samsara)<br>


[![Made by Human](https://madebyhuman.iamjarl.com/badges/made-black.svg)](https://madebyhuman.iamjarl.com)
</div>

## License

GPL-3.0-or-later. Note that any 3rd party involved code still follows its respective open source license.