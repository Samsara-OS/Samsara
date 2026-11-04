# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Samsara build orchestration.
#
#   make          - build the kernel image (release)
#   make iso      - produce a bootable GRUB ISO
#   make mlibc    - build the mlibc sysroot port (see ports/mlibc/README)
#   make busybox  - build the busybox port (see ports/busybox/README)
#   make run      - boot the ISO in QEMU with serial on stdio
#   make debug    - QEMU with a GDB stub listening on :1234
#   make clean    - remove all build artifacts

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
#   * boot servers — their own crates under user/servers/ (consoled, inputd).
#     The kernel launches these during boot; each links its own linker script.
#   * the userland — the busybox port (ports/busybox/), which is also what
#     `/bin/sh` is; spawned on demand with an argv and dispatched by argv[0].
#   * system programs — C, linked against the mlibc port (getty, which fronts a
#     terminal, and mkpasswd, which turns a password into a crypt(3) hash). The
#     kernel launches the getty directly, because a login program has to start
#     privileged: it becomes whoever logs in.
#   * example programs — crates under user/nutcracker-rt/examples/ (self-tests
#     and the shell). Nothing here is needed to boot or to be usable: they exist
#     to be run and checked, not to set the system up.
# All are static-position-independent ELFs; the kernel acts as their dynamic
# linker (mapping PT_LOADs + resolving .rela). None of them live in the kernel
# any more: user-bins produces target/user-*.elf, target/rootfs.tar packs them
# (tools/gen-rootfs.py), and the packer's DISTRIBUTION table decides where each
# is installed so the boot unpack and the build cannot drift apart. Their flags
# live in user/.cargo/config.toml (built from `user/`); the kernel's
# code-model=kernel config is scoped to kernel/.cargo/config.toml.
USER_SERVERS   := consoled inputd
USER_EXAMPLES  := sh

.PHONY: all kernel iso run run-fbterm debug clean user-bins fbterm-run
.PHONY: mlibc fbterm busybox

# The root filesystem: every program image packed into one POSIX ustar tar by
# tools/gen-rootfs.py, so the kernel boots from a module instead of carrying
# each binary inside itself. Depends on user-bins (the images) and the kernel,
# in that order, which is what the plan below spells out.
target/rootfs.tar: user-bins
	@python3 tools/gen-rootfs.py

# The ext2 boot disk, for the disk-root boot path. When the kernel is booted
# with `root=ext2` (grub.cfg's second menu entry), ext2 mounts over / and this
# is what actually runs: the tar shadows behind it for every exec, a
# boot-spawn included. Leaving it out of the build meant a disk older than
# the source kept answering execve -- the cleaned-up boot disk still ran a
# pre-cleanup init that respawned fetchtest forever. Rebuilt whenever any
# program image changes. The default boot (ramfs-only) never reads this
# image: it exists so the disk-root entry has a current one to mount.
target/ext2.img: user-bins
	@sh tools/gen-ext2-testimg.sh

all: iso target/ext2.img

# Which ports to build, asked for as capabilities. `make CAPS=terminal` builds
# the terminal and nothing else; `make CAPS=` builds no ports at all.
#
# The list of ports, what each needs, and what each produces lives in
# ports/ports.conf. Naming a capability rather than a port is what lets a port be
# added without editing this file.
#
# `sysinfo` is on by default for the same reason the other two are: the packer
# expects that image, so dropping the capability turns a smaller build into a
# clear failure naming the missing file.
#   x11clock, x11eyes    the two demonstration clients in the window manager's
#                        menu. They are named as capabilities rather than as ports
#                        because they are things a desktop offers, and a build
#                        that wants a terminal and no decorations should not have
#                        to know what the menu is built from.
#   xsession             the X session starter and its helper: xinit and
#                        xrootblue, one port that builds both images.
#   netstack             the userspace TCP/IP stack daemon lwipd links against.
#   about                the GTK 3 about window (ports/about). The temporary
#                        demo boot runs xinit with it as the session client, so
#                        the screen the machine comes up on is the full GTK
#                        stack (see the user/init.c note that starts it).
#   xfce                 the XFCE desktop, pulled in by its session manager:
#                        window manager, panel, desktop, settings daemon and
#                        the libraries they link. The demo boot starts xinit
#                        with `xfce4-session` as the client, which in turn
#                        starts the rest (ports/xfce4-session).
#   x11xkbfile           the keymap file format library. `user-fontdraw` below
#                        builds unconditionally and links that archive, so
#                        the capability is on the default list rather than
#                        left to whoever asks for a keymap-aware build later.
CAPS ?= terminal userland sysinfo x11clock x11eyes x11xkbfile netstack xsession about xfce

PORTS_RESOLVE := ./ports-resolve.py
PORT_CAPS    := $(addprefix --cap ,$(CAPS))
PORT_STAMPS  := $(shell $(PORTS_RESOLVE) stamps $(PORT_CAPS) 2>/dev/null)
PORT_NAMES   := $(shell $(PORTS_RESOLVE) stamps $(PORT_CAPS) 2>/dev/null | sed 's|build/\.||; s|\.stamp||')

# A port's own files, so editing a patch rebuilds it. The `*/build/*` exclusion
# matters: each build.sh clones its upstream into ports/<name>/build/, and
# listing a clone's tens of thousands of files makes the dependency set enormous.
PORT_INPUTS = $(shell find ports/$(1) -type f -not -path '*/build/*' 2>/dev/null)

# The manifest is an input to every port, so editing it invalidates them all.
build/.ports.conf.stamp: ports/ports.conf $(PORTS_RESOLVE)
	@mkdir -p build && touch $@

# One stamp rule per port the manifest selected, each depending on the ports it
# needs. Generated because the list comes from the manifest; hand-writing one
# rule per port put the dependency graph in two places, and they disagreed once.
#
# The prerequisites are resolved per port rather than taken from `$(PORT_STAMPS)`.
# `$(PORT_STAMPS)` is the whole selection, so using it here made every port depend
# on every other one: fbterm listed busybox, make saw the pair as a cycle and
# dropped the edges, including the mlibc edge that is the only one load-bearing.
# A port links against the sysroot, so a stamp built before mlibc's is a link
# against headers that are not there yet. Asking the resolver for this one port
# returns it and what it needs, which is the set that was wanted.
define PORT_STAMP_RULE
build/.$1.stamp: $$(call PORT_INPUTS,$1) build/.ports.conf.stamp $$(filter-out build/.$1.stamp,$$(shell $(PORTS_RESOLVE) stamps --port $1))
	./ports/$1/build.sh
	@mkdir -p build && touch $$@
endef

$(foreach p,$(PORT_NAMES),$(eval $(call PORT_STAMP_RULE,$(p))))

# Force a rebuild of one port, ignoring the stamp. For when a build script has to
# change behaviour without its own contents changing, which is exactly the case
# the stamp cannot see.
#
# One rule for every port the manifest names, generated the same way the stamps
# are. The old hand-written trio listed mlibc as a prerequisite of the other two
# and named each port twice, and adding a port meant editing three places.
define PORT_FORCE_RULE
.PHONY: port-$(1) $(1)-force
port-$(1) $(1)-force:
	./ports/$(1)/build.sh
	@mkdir -p build && touch build/.$(1).stamp
endef

$(foreach p,$(PORT_NAMES),$(eval $(call PORT_FORCE_RULE,$(p))))

# The C programs: init, getty, mkpasswd, lwipd and fontdraw. All five link the
# same way against the mlibc sysroot -- freestanding, static-PIE, the raw
# syscall bound with --defsym because mlibc's <unistd.h> does not export the
# raw entry, and the __dso_handle anchor supplied explicitly because a
# freestanding link does not get the anchor a hosted toolchain injects -- so
# the flags live here once. This replaced the per-program build scripts in
# user/ (user/build-*.sh, now deleted): with one place for the flags, the
# per-program knowledge that survives is just each program's sources and
# libraries, and a future package per program carries those two rows.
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
	@echo "user: no mlibc sysroot at $(MLIBC_LIB) -- run 'make' (the default CAPS builds the ports) or 'make mlibc' first" >&2
	@exit 1

build/anchor.c:
	@mkdir -p build
	@printf 'void *__dso_handle = 0;\n' > $@

# init, the first program to run, and the one that writes the system's
# configuration files. It embeds three data blobs as object code: the keyboard
# database, the fontconfig search and system font, and the xkb keymaps -- all
# generated into user/ by user/gen-*.py.
target/user-init.elf: user/init.c user/xkb-data.c user/font-data.c build/anchor.c | $(MLIBC_LIB)/libc.a
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    user/init.c user/xkb-data.c user/font-data.c build/anchor.c \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# The login prompt, and the password hasher that goes with it.
target/user-getty.elf: user/getty.c build/anchor.c | $(MLIBC_LIB)/libc.a
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    user/getty.c build/anchor.c \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

target/user-mkpasswd.elf: user/mkpasswd.c build/anchor.c | $(MLIBC_LIB)/libc.a
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    user/mkpasswd.c build/anchor.c \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# The wakeup-counter self-check: eventfd is what event loops call, so its
# correctness is proven the same way a login prompt is -- by running on the
# machine and counting its own checks (see user/eventfdtest.c for the list).
target/user-eventfdtest.elf: user/eventfdtest.c build/anchor.c | $(MLIBC_LIB)/libc.a
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    user/eventfdtest.c build/anchor.c \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# The DRM self-check: same shape as eventfdtest, over the card UAPI -- the
# ioctl words are composed here in C from the _IOC algebra, so every check is
# also an agreement test between the userland headers' view and the kernel's
# (see user/drmtest.c for the list).
target/user-drmtest.elf: user/drmtest.c build/anchor.c | $(MLIBC_LIB)/libc.a
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    user/drmtest.c build/anchor.c \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# lwipd, the userspace network stack daemon, linked against the lwip port's
# archive. Its POSIX face is mlibc's socket layer over that archive; the
# archive is what the netstack capability builds. The order-only prerequisite
# is the lwip port's own stamp set, because a parallel make schedules this
# link against the ports that produce what it names -- without it, a clean
# tree links `liblwip.a` before the lwip port has written it.
target/user-lwipd.elf: user/lwipd.c build/anchor.c | $(MLIBC_LIB)/libc.a $(shell $(PORTS_RESOLVE) stamps --port lwip)
	$(MLIBC_CC) -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    user/lwipd.c build/anchor.c \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/liblwip.a $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# The face of the shipped fonts, drawn for eyeballing font work rather than
# for any run of the machine. The -D_DEFAULT_SOURCE and freetype2 include come
# straight from what the program includes; the X stack it links is what the
# xsession and font ports put in the sysroot. The order-only prerequisites
# are the stamps of every port behind an archive in that link, for the same
# reason lwipd's are: in a parallel build on a clean tree, the link must wait
# until the ports it names have written what it includes. fontconfig is listed
# by hand because libxft's needs in the manifest do not carry it, and the
# link names libfontconfig.a directly.
target/user-fontdraw.elf: user/fontdraw.c build/anchor.c | $(MLIBC_LIB)/libc.a $(shell $(PORTS_RESOLVE) stamps --port libxft --port fontconfig --port libxkbfile)
	$(MLIBC_CC) -D_DEFAULT_SOURCE -isystem $(SYSROOT_USR)/include/freetype2 \
	    -isystem $(SYSROOT_USR)/include -isystem $(MLIBC_HDRS) -o $@ \
	    user/fontdraw.c build/anchor.c \
	    -Wl,--start-group \
	    $(MLIBC_LIB)/libXft.a $(MLIBC_LIB)/libfontconfig.a \
	    $(MLIBC_LIB)/libfreetype.a $(MLIBC_LIB)/libz.a \
	    $(MLIBC_LIB)/libexpat.a $(MLIBC_LIB)/libXrender.a \
	    $(MLIBC_LIB)/libX11.a $(MLIBC_LIB)/libxcb.a \
	    $(MLIBC_LIB)/libXau.a $(MLIBC_LIB)/libXdmcp.a \
	    $(MLIBC_LIB)/libxkbfile.a \
	    $(MLIBC_LIB)/libm.a \
	    -Wl,--end-group \
	    $(MLIBC_LIB)/crt1.o $(MLIBC_LIB)/libc.a $(MLIBC_LINK)

# xrootblue and xinit are built by ports/xinit (two images from one build.sh),
# fastfetch and its configuration by ports/fastfetch; their images are already
# in target/ by the time user-bins runs, because $(PORT_STAMPS) lists them.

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

# Build the Nutcracker user images (the session shell and the servers) as
# static-PIE ELFs for the rootfs packer. Every program the packer lists is
# expected, so a missing user-*.elf is a build failure, not a skipped step.
# The libc and the terminal are prerequisites, not optional extras: the packer
# expects fbterm's image unconditionally, so a `make` that skipped the ports
# would fail only at gen-rootfs.py. Ordering them here means a
# clean tree still builds with one command, at the cost of needing git, meson,
# ninja and a freestanding clang -- which the mlibc port already required.
# $(PORT_STAMPS) is
# the resolved set, so a configuration that asks for fewer ports builds fewer.
# The C-program rules below it are listed too: they build the C images here
# rather than in a script, and listing them makes a source edit rebuild its
# image as part of the same pass.
C_PROGRAMS := target/user-init.elf target/user-getty.elf \
              target/user-mkpasswd.elf target/user-lwipd.elf \
              target/user-fontdraw.elf target/user-eventfdtest.elf \
              target/user-drmtest.elf
user-bins: $(PORT_STAMPS) $(C_PROGRAMS)
	cd user && CARGO_TARGET_DIR="$(CURDIR)/target/user" cargo build --release --target x86_64-unknown-none --examples --bins
	@# The data tables the C programs embed: the fonts and the xkb keymaps.
	@# Both are generated by the user/gen-*.py scripts from the checked-in
	@# sources of truth (font/, ports/xkbcomp keymaps), so they are build
	@# outputs and not tree state -- .gitignore carries them, and a build
	@# regenerates rather than requires them. Every script is silent and
	@# fails loud, so a broken generator stops the build at the same line a
	@# missing file would have. The twm configuration data moved to
	@# ports/xinit, whose build.sh generates and embeds it.
	@python3 user/gen-font-data.py
	@python3 user/gen-xkb-data.py
	@for b in $(USER_EXAMPLES); do cp \
	    target/user/x86_64-unknown-none/release/examples/$$b target/user-$$b.elf; done
	@for b in $(USER_SERVERS); do cp \
	    target/user/x86_64-unknown-none/release/$$b target/user-$$b.elf; done
	@# The Rust programs cannot be written this way because they do not link
	@# mlibc at all; the C programs have their rules above, near the port
	@# stamps, and xinit/xrootblue/fastfetch are outputs of their ports.
	@# fbterm is a ported C++ program built by ports/fbterm/build.sh against the
	@# mlibc sysroot, not a cargo target, so it is copied into place here. The
	@# kernel starts it as the system terminal, and the packer expects it.
	@cp build/fbterm-build/fbterm.elf target/user-fbterm.elf
	@# busybox likewise is a ported program built by its own script, packed as
	@# the system userland. It has to be *the* image under
	@# /bin: /bin/ls and its siblings are symlinks to /bin/busybox, and busybox
	@# picks the applet from argv[0]. A stale copy here would be a userland that
	@# disagrees with the port that is supposed to have built it.
	@cp target/busybox.elf target/user-busybox.elf
	@# The X server, likewise a ported program built by its own script. getty's
	@# session can start it, so the copy has to be in place before the archive
	@# is packed rather than after.
	@if [ -x build/sysroot/usr/bin/xkbcomp ]; then \
	    cp build/sysroot/usr/bin/xkbcomp target/user-xkbcomp.elf; \
	 else \
	    echo "note: xkbcomp is not built, so the rootfs will not have a keymap compiler."; \
	    echo "      Run ports/xkbcomp/build.sh to get one."; \
	 fi
	@if [ -x build/sysroot/usr/bin/Xfbdev ]; then \
	    cp build/sysroot/usr/bin/Xfbdev target/user-xserver.elf; \
	 else \
	    echo "note: Xfbdev is not built, so the rootfs will not have an X server."; \
	    echo "      Run ports/xserver/build.sh to get one."; \
	 fi
	@# The X clients, one line each, from a single list rather than a block per
	@# program. Two of these are also `output` lines in ports.conf; the ones that
	@# are not -- st among them -- are copied here anyway, because the rule is not
	@# "what the manifest declares" but "what is installed and usable", and a port
	@# that is built but not declared should reach the machine rather than be
	@# silently dropped.
	@for prog in twm st xclock xeyes fontdraw bash feh; do \
	    if [ -x build/sysroot/usr/bin/$$prog ]; then \
	        cp build/sysroot/usr/bin/$$prog target/user-$$prog.elf; \
	    else \
	        echo "note: $$prog is not built, so the rootfs will not have it."; \
	        echo "      Run ports/$$prog/build.sh to build it."; \
	    fi; \
	 done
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
