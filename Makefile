# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Samsara build orchestration.
#
#   make              - build everything (kernel, userland, ISO, ext2 image)
#   make iso          - produce a bootable GRUB ISO
#   make run          - boot the ISO in QEMU with serial on stdio
#   make debug        - QEMU with a GDB stub listening on :1234
#   make port-<name>  - force-rebuild one core software port, ignoring stamps
#   make clean        - remove all build artifacts

KERNEL_ELF := target/samsara.elf
ISO        := samsara.iso
ISODIR     := isodir

# RAM to give the machine, in megabytes.
#
# QEMU's default is 128 MiB, and that is not enough to run this one. A program
# image is 8 MiB and every `fork` copies the whole user address space, so a
# login prompt costs one copy of fbterm's image plus its own before any command
# runs -- and there are four or five programs resident at once by then.
#
# With 128 MiB the allocator is completely full by the time anyone types
# anything, and every command that needs a child fails. Nothing says the machine
# is too small for what it is doing: `fork` reports ENOMEM, which is true, and
# the frame counts in the log say 32639 of 32639, which is the whole story.
#
# So the machine is given room to work in, which is what a real one has.
MEM       ?= 2048

LLD := ld.lld

# Prefer the rustup-managed toolchain over any distro rustc.
export PATH := $(HOME)/.cargo/bin:$(PATH)

# Ring-3 user programs come from three places:
#   * boot servers — their own crates under NBD/servers/ (consoled, inputd).
#     The kernel launches these during boot; each links its own linker script.
#   * the NBD userland — the busybox port (NBD/coresoftware/busybox), which is
#     also what `/bin/sh` is; spawned on demand with an argv and dispatched by
#     argv[0]. bash (NBD/coresoftware/bash) is the login shell.
#   * system programs — C, linked against the mlibc port (init, getty, mkpasswd,
#     lwipd). The kernel launches init directly; init runs the rest.
#   * example programs — crates under NBD/nutcracker-rt/examples/ (self-tests
#     and the shell). Nothing here is needed to boot or to be usable: they exist
#     to be run and checked, not to set the system up.
# All are static-position-independent ELFs; the kernel acts as their dynamic
# linker (mapping PT_LOADs + resolving .rela). None of them live in the kernel
# any more: user-bins produces target/user-*.elf, target/rootfs.tar packs them
# (tools/gen-rootfs.py, which is dumb: every target/user-*.elf lands in /bin),
# and each port stages its own images. Their flags live in NBD/.cargo/config.toml
# (built from `NBD/`); the kernel's code-model=kernel config is scoped to
# kernel/.cargo/config.toml.
USER_SERVERS   := consoled inputd
USER_EXAMPLES  := sh

.PHONY: all kernel iso run run-fbterm debug clean user-bins

# The core software: the ports this system is built from, living in the NBD
# userland itself (NBD/coresoftware/). Each is a directory with a build.sh that
# pins one upstream commit, clones it into build/ (gitignored), applies its
# patches and builds against the mlibc sysroot. There is no manifest and no
# resolver: the list below *is* the build order, and it is short enough to
# read.
#
#   mlibc          the libc; every other port links against its sysroot
#   netbsd-curses  libcurses + libterminfo; the TUI base layer
#   bsddialog      dialog(1), on netbsd-curses
#   fbterm         the console terminal emulator
#   busybox        the system userland; /bin/ls and its siblings
#   bash           the login shell
#   fastfetch      the system information tool
#   lwip           the TCP/IP stack library lwipd links
#   zlib           gzip compression, npkg's payload format and more
#   openssl        TLS and the hash surface npkg verifies packages with
#   curl           transfers: the fetch half of what npkg will do
#
# A port's stamp depends on its own files and the stamps of the ports it
# needs, so editing a patch or a build script rebuilds exactly that port and
# everything downstream of it. `make port-<name>` forces a rebuild past the
# stamp, for when a build script has to change behaviour without its own
# contents changing.
CORESFTWARE := mlibc netbsd-curses bsddialog fbterm busybox bash fastfetch lwip zlib openssl curl

PORT_STAMPS := $(foreach p,$(CORESFTWARE),build/.$(p).stamp)
PORT_INPUTS  = $(shell find NBD/coresoftware/$(1) -type f -not -path '*/build/*' 2>/dev/null)

define PORT_RULE
build/.$(1).stamp: $$(call PORT_INPUTS,$(1)) $(2)
	./NBD/coresoftware/$(1)/build.sh
	@mkdir -p build && touch $$@

.PHONY: port-$(1) $(1)-force
port-$(1) $(1)-force:
	./NBD/coresoftware/$(1)/build.sh
	@mkdir -p build && touch build/.$(1).stamp
endef

$(eval $(call PORT_RULE,mlibc,))
$(eval $(call PORT_RULE,netbsd-curses,build/.mlibc.stamp))
$(eval $(call PORT_RULE,bsddialog,build/.netbsd-curses.stamp))
$(eval $(call PORT_RULE,fbterm,build/.mlibc.stamp))
$(eval $(call PORT_RULE,busybox,build/.mlibc.stamp))
$(eval $(call PORT_RULE,bash,build/.mlibc.stamp))
$(eval $(call PORT_RULE,fastfetch,build/.mlibc.stamp))
$(eval $(call PORT_RULE,lwip,build/.mlibc.stamp))
$(eval $(call PORT_RULE,zlib,build/.mlibc.stamp))
$(eval $(call PORT_RULE,openssl,build/.mlibc.stamp))
# curl links the openssl and zlib archives, so its stamp is downstream of
# theirs: an openssl patch change is a curl rebuild, not a stale curl.
$(eval $(call PORT_RULE,curl,build/.openssl.stamp build/.zlib.stamp))

# xinit and xrootblue are built by ports/xinit/build.sh, not by the
# NBD/coresoftware rules above. A stamp makes the source the trigger: editing
# xinit.c (the session path, for example) must rebuild the image's xinit,
# otherwise the rootfs keeps booting the previous session script.
XINIT_INPUTS := $(wildcard ports/xinit/*.c ports/xinit/*.h ports/xinit/*.sh \
                          ports/xinit/*.py)
build/.xinit.stamp: $(XINIT_INPUTS) build/.mlibc.stamp
	./ports/xinit/build.sh
	@mkdir -p build && touch $@

.PHONY: port-xinit
port-xinit:
	./ports/xinit/build.sh
	@mkdir -p build && touch build/.xinit.stamp

# about and st are also port-built programs that the desktop launches by
# name. Without stamps here the image kept carrying whatever target/user-*
# images an earlier build happened to leave behind.
build/.about.stamp: $(wildcard ports/about/*) build/.mlibc.stamp
	./ports/about/build.sh
	@mkdir -p build && touch $@

build/.st.stamp: $(wildcard ports/st/*) build/.mlibc.stamp
	./ports/st/build.sh
	@mkdir -p build && touch $@

.PHONY: port-about port-st
port-about:
	./ports/about/build.sh
	@mkdir -p build && touch build/.about.stamp
port-st:
	./ports/st/build.sh
	@mkdir -p build && touch build/.st.stamp

# i3 is a fetched, pinned upstream window manager. Its build script stages
# target/user-i3.elf; the runtime package set below carries the X server and
# the data programs read at boot. mpv and its dependencies follow: ffmpeg and
# alsa-lib above are shared with the rest of the desktop, while libass,
# libplacebo and the two X11 libraries exist only for the player. mpv stages
# target/user-mpv.elf and is packed as /bin/mpv by the runtime packer.
.PHONY: i3
i3:
	./ports/ffmpeg/build.sh
	./ports/alsa-lib/build.sh
	./ports/feh/build.sh
	./ports/xclock/build.sh
	./ports/xeyes/build.sh
	./ports/gsettings-desktop-schemas/build.sh
	./ports/gvfs/build.sh
	./ports/dmenu/build.sh
	./ports/thunar/build.sh
	./ports/i3/build.sh
	./ports/libass/build.sh
	./ports/libplacebo/build.sh
	./ports/libxscrnsaver/build.sh
	./ports/libxpresent/build.sh
	./ports/mpv/build.sh

.PHONY: i3-npkgs
i3-npkgs: i3 user-bins
	@python3 .central/make-i3-npkgs.py

# Xfce stays buildable, but its packages are no longer part of the image. The
# target is kept so `make xfce-npkgs` still assembles a set for anyone who
# wants to boot it explicitly; nothing in `all` depends on it.
.PHONY: xfce-npkgs
xfce-npkgs:
	@python3 .central/patch-wnohang.py
	@python3 .central/patch-wnck-icon.py
	@python3 .central/patch-wnck-resource.py
	@python3 .central/make-xfce-npkgs.py

# The root filesystem: every program image packed into one POSIX ustar tar by
# tools/gen-rootfs.py, so the kernel boots from a module instead of carrying
# each binary inside itself. Depends on user-bins, the base package set and
# the freshly generated i3 runtime set. Xfce's package set is deliberately
# not a dependency: Xfce remains buildable but ships in no image.
target/rootfs.tar: user-bins target/npkgs/.built i3-npkgs
	@python3 tools/gen-rootfs.py

# The ext2 boot disk, for the disk-root boot path. When the kernel is booted
# with `root=ext2` (grub.cfg's menu entry), ext2 mounts over / and this
# is what actually runs: the tar shadows behind it for every exec, a
# boot-spawn included. Leaving it out of the build meant a disk older than
# the source kept answering execve -- the cleaned-up boot disk still ran a
# pre-cleanup init that respawned fetchtest forever. Rebuilt whenever the
# rootfs changes -- gen-rootfs.py emits the manifest the debugfs step
# populates the disk from, so the disk must build after it (a -j race here
# produced an empty /bin). The default boot (ramfs-only) never reads this
# image: it exists so the disk-root entry has a current one to mount.
target/ext2.img: target/rootfs.tar
	@sh tools/gen-ext2-testimg.sh

# The packages: every port that ships runtime files, packed into .npkg files
# by tools/gen-npkg.py from the images user-bins staged. Depends on user-bins
# because the packer packs exactly what was staged, no more, no less. The
# stamp marks "packed and current"; a port rebuild changes its images, which
# changes user-bins, which repacks.
target/npkgs/.built: user-bins
	@python3 tools/gen-npkg.py
	@touch $@

all: iso target/ext2.img

# The C programs: init, getty, mkpasswd, lwipd and the two self-checks. All
# link the same way against the mlibc sysroot -- freestanding, static-PIE, the
# raw syscall bound with --defsym because mlibc's <unistd.h> does not export
# the raw entry, and the __dso_handle anchor supplied explicitly because a
# freestanding link does not get the anchor a hosted toolchain injects -- so
# the flags live here once. This replaced the per-program build scripts in
# NBD/ (NBD/build-*.sh, long deleted): with one place for the flags, the
# per-program knowledge that survives is just each program's sources and
# libraries.
SYSROOT_USR := build/sysroot/usr
MLIBC_LIB   := $(SYSROOT_USR)/lib/x86_64-pc-samsara
MLIBC_HDRS  := build/mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include
MLIBC_CC    := clang --target=x86_64-pc-samsara \
               -ffreestanding -nostdlib -static-pie -fPIE \
               -fno-builtin -D_GNU_SOURCE -O2 -nostdinc
MLIBC_LINK  := -Wl,--image-base=0x110000 -Wl,--defsym=syscall=__do_syscall4 -Wl,--build-id=none

# The kernel loader rejects an image that starts at or below the first page,
# which is why every link below carries the same --image-base.

# Loud failure for the one prerequisite every rule here needs. When the sysroot
# is there make sees the file and skips this; when it is not, this says what is
# missing instead of a compiler error hollowly naming libc.a.
$(MLIBC_LIB)/libc.a:
	@echo "user: no mlibc sysroot at $(MLIBC_LIB) -- run 'make port-mlibc' first" >&2
	@exit 1

build/anchor.c:
	@mkdir -p build
	@printf 'void *__dso_handle = 0;\n' > $@

# init, the first program to run, and the one that writes the system's
# configuration files. It reads /etc/init.conf (shipped from NBD/init.conf by
# the rootfs packer) for the values a system wants to set: the message of the
# day, the keymap, the login shell, the console terminal, the daemons to start.
target/user-init.elf: NBD/init.c build/anchor.c | $(MLIBC_LIB)/libc.a build/.mlibc.stamp
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    NBD/init.c build/anchor.c \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# The login prompt, and the password hasher that goes with it.
target/user-getty.elf: NBD/getty.c build/anchor.c | $(MLIBC_LIB)/libc.a build/.mlibc.stamp
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    NBD/getty.c build/anchor.c \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

target/user-mkpasswd.elf: NBD/mkpasswd.c build/anchor.c | $(MLIBC_LIB)/libc.a build/.mlibc.stamp
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    NBD/mkpasswd.c build/anchor.c \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# The TUI installer: bsddialog over netbsd-curses, the first consumer of the
# TUI stack the ports build. It writes /etc, which -- with the disk mounted
# over / by the default boot -- is the install. The archives go before
# crt1.o/libc.a so the linker resolves bsddialog's curses references from the
# sysroot's own directories, with a group over curses/terminfo since the two
# refer to each other.
# The archives are real prerequisites, not order-only: when a port's patch
# changes, its archive changes, and a program linked against it must relink.
# Order-only stamps only guarantee existence, which once left a stale
# installer running against a broken libcurses.
target/user-installer.elf: NBD/installer.c build/anchor.c \
        $(MLIBC_LIB)/libbsddialog.a $(MLIBC_LIB)/libcurses.a $(MLIBC_LIB)/libterminfo.a \
        | $(MLIBC_LIB)/libc.a build/.mlibc.stamp build/.bsddialog.stamp
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    NBD/installer.c build/anchor.c \
	    $(MLIBC_LIB)/libbsddialog.a \
	    -Wl,--start-group $(MLIBC_LIB)/libcurses.a $(MLIBC_LIB)/libterminfo.a -Wl,--end-group \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# The wakeup-counter self-check: eventfd is what event loops call, so its
# correctness is proven the same way a login prompt is -- by running on the
# machine and counting its own checks (see NBD/eventfdtest.c for the list).
target/user-eventfdtest.elf: NBD/eventfdtest.c build/anchor.c | $(MLIBC_LIB)/libc.a build/.mlibc.stamp
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    NBD/eventfdtest.c build/anchor.c \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# The DRM self-check: same shape as eventfdtest, over the card UAPI -- the
# ioctl words are composed here in C from the _IOC algebra, so every check is
# also an agreement test between the userland headers' view and the kernel's
# (see NBD/drmtest.c for the list).
target/user-drmtest.elf: NBD/drmtest.c build/anchor.c | $(MLIBC_LIB)/libc.a build/.mlibc.stamp
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    NBD/drmtest.c build/anchor.c \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# lwipd, the userspace network stack daemon, linked against the lwip port's
# archive. Its POSIX face is mlibc's socket layer over that archive; the
# archive is what the lwip port builds. The order-only prerequisite is the
# lwip port's stamp, because a parallel make schedules this link against the
# ports that produce what it names -- without it, a clean tree links
# `liblwip.a` before the lwip port has written it.
target/user-lwipd.elf: NBD/lwipd.c build/anchor.c | $(MLIBC_LIB)/libc.a build/.mlibc.stamp build/.lwip.stamp
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    NBD/lwipd.c build/anchor.c \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/liblwip.a $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# npkg, the Numeric Package Manager. Its sources live in NBD/npkg/ (one file
# per part of the format, per the header there); the hash it verifies every
# payload with is libcrypto's, from the openssl port -- which is the reason
# that port exists. The libcrypto prerequisite is real, not order-only: a
# rehashed libcrypto.a is a different npkg, byte for byte.
NPKG_SRCS := $(wildcard NBD/npkg/*.c)
target/user-npkg.elf: $(NPKG_SRCS) build/anchor.c \
        $(MLIBC_LIB)/libcrypto.a | $(MLIBC_LIB)/libc.a build/.mlibc.stamp build/.openssl.stamp
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    $(NPKG_SRCS) build/anchor.c \
	    $(MLIBC_LIB)/libcrypto.a \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# Build fbterm into a standalone ISO without disturbing the default build.
# Kept for bisecting: a boot that misbehaves with fbterm can be compared
# against one that only has the kernel console.
fbterm-run: build/.fbterm.stamp   # bisecting against a kernel-console-only boot
	@mkdir -p target/fbterm
	cp build/fbterm-build/fbterm.elf target/user-fbterm.elf
	cd kernel && CARGO_TARGET_DIR="$(CURDIR)/target/fbterm" cargo build --release
	nasm -f elf64 -g -F dwarf boot/boot.s -o target/fbterm/boot.o
	$(LLD) -nostdlib -static --gc-sections --no-dynamic-linker \
	       -z noexecstack -T kernel/linker.ld \
	       target/fbterm/boot.o \
	       target/fbterm/x86_64-unknown-none/release/libsamsara.a \
	       -o target/fbterm/kernel.elf
	rm -rf $(ISODIR)
	mkdir -p $(ISODIR)/boot/grub
	cp target/fbterm/kernel.elf $(ISODIR)/boot/samsara.bin
	cp grub/grub.cfg $(ISODIR)/boot/grub/grub.cfg
	grub-mkrescue -o samsara-fbterm.iso $(ISODIR) 2>/dev/null
	@echo "created samsara-fbterm.iso"
	@echo "run it with: make run-fbterm"

# Build the NBD user images (the shell and the servers) as static-PIE ELFs for
# the rootfs packer. Every program the packer finds is expected to exist: the
# packer is dumb -- it packs every target/user-*.elf -- so a missing image is
# a rootfs without it, not a build failure. Which images a configuration
# produces is decided here and in the ports, and the listing below is where a
# missing one is diagnosed.
C_PROGRAMS := target/user-init.elf target/user-getty.elf \
              target/user-mkpasswd.elf target/user-lwipd.elf \
              target/user-eventfdtest.elf target/user-drmtest.elf \
              target/user-installer.elf \
              target/user-npkg.elf
user-bins: $(PORT_STAMPS) build/.xinit.stamp build/.about.stamp \
           build/.st.stamp $(C_PROGRAMS)
	cd NBD && CARGO_TARGET_DIR="$(CURDIR)/target/user" cargo build --release --target x86_64-unknown-none --examples --bins
	@for b in $(USER_EXAMPLES); do cp \
	    target/user/x86_64-unknown-none/release/examples/$$b target/user-$$b.elf; done
	@for b in $(USER_SERVERS); do cp \
	    target/user/x86_64-unknown-none/release/$$b target/user-$$b.elf; done
	@# The Rust programs cannot be written this way because they do not link
	@# mlibc at all; the C programs have their rules above, near the port
	@# stamps. fbterm is a ported C++ program built by
	@# NBD/coresoftware/fbterm against the mlibc sysroot, not a cargo target,
	@# so it is copied into place here. The kernel starts it as the system
	@# terminal, and the packer expects it.
	@cp build/fbterm-build/fbterm.elf target/user-fbterm.elf
	@# busybox likewise is a ported program built by its own script, packed as
	@# the system userland. It has to be *the* image under
	@# /bin: /bin/ls and its siblings are symlinks to /bin/busybox, and busybox
	@# picks the applet from argv[0]. A stale copy here would be a userland that
	@# disagrees with the port that is supposed to have built it.
	@cp target/busybox.elf target/user-busybox.elf
	@# bash is installed into the sysroot by its port; the login shell has to
	@# reach the machine like everything else does, under the one name the
	@# packer packs.
	@cp build/sysroot/usr/bin/bash target/user-bash.elf
	@ls -l target/user-*.elf

kernel: user-bins
	cd kernel && CARGO_TARGET_DIR="$(CURDIR)/target" cargo build --release
	nasm -f elf64 -g -F dwarf boot/boot.s -o target/boot.o
	nasm -f elf64 -g -F dwarf boot/ap_boot.s -o target/ap_boot.o

$(KERNEL_ELF): kernel
	@mkdir -p target
	$(LLD) -nostdlib -static --gc-sections --no-dynamic-linker \
	       -z noexecstack -T kernel/linker.ld \
	       target/boot.o \
	       target/ap_boot.o \
	       target/x86_64-unknown-none/release/libsamsara.a \
	       -o $(KERNEL_ELF)

iso: $(KERNEL_ELF) target/rootfs.tar
	rm -rf $(ISODIR)
	mkdir -p $(ISODIR)/boot/grub
	cp $(KERNEL_ELF) $(ISODIR)/boot/samsara.bin
	cp target/rootfs.tar $(ISODIR)/boot/rootfs.tar
	cp grub/grub.cfg $(ISODIR)/boot/grub/grub.cfg
	grub-mkrescue -o $(ISO) $(ISODIR) 2>/dev/null
	@echo "created $(ISO)"

run: iso# `+rdseed,+rdrand` asks QEMU to present the hardware entropy instructions the
# host CPU has. The kernel probes for them (entropy.rs) and prefers them over the
# timing-jitter fallback, which is measurably weaker; without this flag `make run`
# boots with the fallback and `getrandom` still works, just less well.
	qemu-system-x86_64 \
	    -cdrom $(ISO) \
	    -cpu qemu64,+rdseed,+rdrand \
	    -m $(MEM) \
	    -serial stdio \
	    -display none \
	    -no-reboot

# Boot the ISO built by `make fbterm-run`, whose userland carries the ported fbterm.
run-fbterm:
	qemu-system-x86_64 \
	    -cdrom samsara-fbterm.iso \
	    -cpu qemu64,+rdseed,+rdrand \
	    -m $(MEM) \
	    -serial stdio \
	    -display none \
	    -no-reboot

debug: iso
	qemu-system-x86_64 \
	    -cdrom $(ISO) \
	    -cpu qemu64,+rdseed,+rdrand \
	    -m $(MEM) \
	    -serial stdio \
	    -display none \
	    -no-reboot \
	    -s -S

clean:
	cargo clean 2>/dev/null || true
	rm -rf target/boot.o target/ap_boot.o $(ISODIR) $(ISO) $(KERNEL_ELF)
