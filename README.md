<div align="center">

<img src="samsara.svg" width="200" height="200" alt="Samsara logo">

Samsara/Nutcracker is a 64-bit, POSIX-compliant microkernel-inspired monolithic kernel. It's a kernel and an official, author-written reference distro and operating system. Samsara is the kernel. Nutcracker is the userspace + ports tree.
It does implement some extensions from Linux and BSD. It can run a decent amount of software. it can also run other cool stuff like X11 ported to it with very minimal to no patching at all. 

![Screenie](screenshots/screenshot2.jpg)<br>
*Running fastfetch on a TTY terminal (FbTerm)*<br>
![Screenie](screenshots/screenshot1.jpg)<br>
*an X11 session runnning with TWM. alongside xeyes. and xclock. and ST (Suckless Terminal)*<br>
## Roadmap<br>
~~Improve and finish implementing Fbdev-like framebuffer~~<br>
~~Port some X11 demo's<br>~~
~~Port Suckless Terminal (st)<br>~~
~~Port Bash<br>~~
Port llvmpipe for a proper 3D rendering stack (and some demo's)<br>
Implement a proper DRM fully<br>
port mesa's libdrm<br>
~~Port FreeType<br>~~
Port HarfBuzz<br>
~~Port Fontconfig<br>~~
Port Pango<br>
~~Port Expat<br>~~
Port Cairo<br>
Port Glib<br>
Port GTK3/4<br>
Port and run XFCE and GNOME<br>

And much more as it goes. This is worked on whenever I (Harsh) have time for it.<br>

Port's tree can be found [here](https://gitlab.com/monderasdor/samsara-ports). It contains all of Samsara's ports and all the build time patches needed for each port to run on the Nutcracker userspace. Feel free to step up to maintain packages. Or contribute. 

---
## FAQ (Frequently Asked Questions)

**Is Samsara a Linux based operating system ?** Absolutely not ! Samsara is a fully independant kernel. It does implement (ocasionally) some linux extensions. thats so it can be able to run software that expect a linux-ish layer.

**What does micro kernel inspired monolithic mean ?** In current context. Micro-Kernel inspired monolithic kernel/operating system means that Samsara has isolation and IPC boundaries of a micro kernel. except that critical drivers still runs on ring 0. Which technically speaking still makes it monolithic.

**What make's this project special ?** A lot of other operating systems and kernels implement posix compliance. Samsara is one of those. BUT it also targets speed. reliability. and working with minmal resources at maximum peformance. Samsara focuses on serving the software. More then the hardware
 
---

## Contributing<br>

First of all. Thanks for considering contributing to Samsara ! Secondly. When contributing. You are asked to follow the [CODE_OF_CONDUCT](CODE_OF_CONDUCT.md) in behavior. If you dont read it you might violate the code of conduct unintentionally. The code of conduct applies to ALL spaces related to Samsara and it's authors.<br>

When contributing to Samsara. We demand quality in code and safe code whenever is possible. Samsara is currently within active development and is not stable yet. so its very likely for issue's to appear. if you want to help. then this is the chance. We also demand that when using AI in contributions. You are hereby fully responsible to the code you open a merge request for. opening a merge request automatically means that if your code was written with the help of an agentic tool. You are also hereby required to be direct about usage of LLM's. And it's your responsibility that the code you submit be correct in all ways that matter. We want Samsara to be a clean non toxic workspace where everyone debates and argues as peers. Not as rivals or opponents. Samsara is maintained by only 3 passionate members. We dont want conflicts to destroy our care and passion for this project. If you want to be none-constructive. Toxic. Or act in bad faith. or chat around and try to "socialize" then please keep it away from this repo and project. chatting should only be done through official channels where its allowed. not in discussions. not in merge requests. Not anywhere else. the burden of maintaining this project alone is heavy enough. we are not looking for people who make it worse. breaking the code of conduct. Using ai without clear disclosure and (optionally but preferably) exact model name. would result in the person getting black listed from the project. Samsara is an opinionated project. Thanks for your understanding..<br>

Samsara prioritizes good commenting and documentation over anything. This started as a learning project. Its here mainly to teach us and other people new stuff. This means that its expected to see thick commenting everywhere. And this also means that your code and patches must follow the same commenting style and tone when contributing.

And remember:
"AI is a tool. tools don't submit garbage. lazy fucks do"
- Harsh Nikarsa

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