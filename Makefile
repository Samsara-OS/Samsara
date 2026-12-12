# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Samsara build orchestration.
#
#   make        - build the kernel, in-tree userspace, ISO and ext2 image
#   make kernel - build only the kernel
#   make iso    - produce a bootable GRUB ISO (the full/karma set)
#   make base-system  - samsara-base.iso: openrc, bash, kmscon, coreutils, nano
#   make karma-system - samsara-karma.iso: everything we bootstrap, Weston included
#   make run    - boot the ISO in QEMU with serial on stdio
#   make debug  - QEMU with a GDB stub listening on :1234
#   make clean  - remove build artifacts

KERNEL_ELF := target/samsara.elf
ISO        := samsara.iso
ISODIR     := isodir

# Two images from two package sets: the base system (shell + editor on a
# KMS console) and karma, everything Samsara bootstraps today.
BASE_ISO   := samsara-base.iso
KARMA_ISO  := samsara-karma.iso

# RAM to give the machine, in megabytes.
MEM       ?= 2048

# Guest vCPUs.  Mesa sizes llvmpipe's worker pool from the affinity mask, so
# one vCPU means one software-rasteriser thread no matter how fast the host is.
SMP       ?= 4

# Host acceleration.  KVM is roughly an order of magnitude faster than TCG;
# use TCG only when /dev/kvm is not usable.  Override with ACCEL=tcg or
# ACCEL=kvm if the autodetect guesses wrong.
ACCEL     ?= $(shell test -c /dev/kvm && echo kvm || echo tcg)
ifeq ($(ACCEL),kvm)
QEMU_ACCEL := -enable-kvm
QEMU_CPU   := -cpu host
else
QEMU_ACCEL :=
QEMU_CPU   := -cpu qemu64,+rdseed,+rdrand
endif

LLD := ld.lld

# Prefer the rustup-managed toolchain over any distro rustc.
export PATH := $(HOME)/.cargo/bin:$(PATH)

.PHONY: all kernel iso base-system karma-system run debug clean user-bins \
        alpine-rootfs drm-test-iso weston-test-iso

# Alpine's APK installs the upstream x86_64 packages into a disposable root.
# The APK database, musl runtime, and installed files are carried into rootfs.
APK_IMAGE ?= alpine:edge
APK_PACKAGES_BASE  := tools/alpine-packages-base.txt
APK_PACKAGES_KARMA := tools/alpine-packages.txt

BASE_ROOTFS  := target/alpine-rootfs-base
KARMA_ROOTFS := target/alpine-rootfs-karma

target/alpine-rootfs-base/.installed: tools/bootstrap-alpine-rootfs.py tools/drm-smoke.c tools/drm-flip.c tools/shm-probe.c $(APK_PACKAGES_BASE)
	@python3 tools/bootstrap-alpine-rootfs.py --image "$(APK_IMAGE)" \
	    --packages $(APK_PACKAGES_BASE) --stage $(BASE_ROOTFS)

target/alpine-rootfs-karma/.installed: tools/bootstrap-alpine-rootfs.py tools/drm-smoke.c tools/drm-flip.c tools/shm-probe.c $(APK_PACKAGES_KARMA)
	@python3 tools/bootstrap-alpine-rootfs.py --image "$(APK_IMAGE)" \
	    --packages $(APK_PACKAGES_KARMA) --stage $(KARMA_ROOTFS) --weston

alpine-rootfs: target/alpine-rootfs-karma/.installed

# Build the in-tree boot programs alongside the Alpine package root.
user-bins:
	cd NBD && CARGO_TARGET_DIR="$(CURDIR)/target/user" cargo build --release --target x86_64-unknown-none --examples --bins
	@cp target/user/x86_64-unknown-none/release/consoled target/user-consoled.elf
	@cp target/user/x86_64-unknown-none/release/inputd target/user-inputd.elf
	@cp target/user/x86_64-unknown-none/release/examples/sh target/user-sh.elf

# One tar per package set; gen-rootfs packs whichever root it is pointed at.
target/rootfs-base.tar: user-bins $(BASE_ROOTFS)/.installed tools/gen-rootfs.py
	@python3 tools/gen-rootfs.py --alpine-root $(BASE_ROOTFS) \
	    --output target/rootfs-base.tar \
	    --manifest target/rootfs-base-manifest.txt

target/rootfs-karma.tar: user-bins $(KARMA_ROOTFS)/.installed tools/gen-rootfs.py
	@python3 tools/gen-rootfs.py --alpine-root $(KARMA_ROOTFS) \
	    --output target/rootfs-karma.tar \
	    --manifest target/rootfs-karma-manifest.txt

# The plain `make iso` image keeps its name and contents: the full set.
target/rootfs.tar: target/rootfs-karma.tar
	@cp target/rootfs-karma.tar target/rootfs.tar

# The ext2 boot disk, for the disk-root boot path. The manifest comes from the
# same rootfs packer, so the disk image and ramfs contain the same files.
target/ext2.img: target/rootfs.tar
	@sh tools/gen-ext2-testimg.sh

all: iso target/ext2.img

kernel:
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

# Each named system has its own ISO directory so the two can be built from one
# make invocation without clobbering each other.
$(BASE_ISO): $(KERNEL_ELF) target/rootfs-base.tar
	rm -rf $(ISODIR)-base
	mkdir -p $(ISODIR)-base/boot/grub
	cp $(KERNEL_ELF) $(ISODIR)-base/boot/samsara.bin
	cp target/rootfs-base.tar $(ISODIR)-base/boot/rootfs.tar
	cp grub/grub.cfg $(ISODIR)-base/boot/grub/grub.cfg
	grub-mkrescue -o $@ $(ISODIR)-base 2>/dev/null
	@echo "created $@"

$(KARMA_ISO): $(KERNEL_ELF) target/rootfs-karma.tar
	rm -rf $(ISODIR)-karma
	mkdir -p $(ISODIR)-karma/boot/grub
	cp $(KERNEL_ELF) $(ISODIR)-karma/boot/samsara.bin
	cp target/rootfs-karma.tar $(ISODIR)-karma/boot/rootfs.tar
	cp grub/grub.cfg $(ISODIR)-karma/boot/grub/grub.cfg
	grub-mkrescue -o $@ $(ISODIR)-karma 2>/dev/null
	@echo "created $@"

# make base-system - kmscon, bash, coreutils and nano only
# make karma-system - the full bootstrap set, Weston included
base-system: $(BASE_ISO)
karma-system: $(KARMA_ISO)

# Bring-up image: run the libdrm/KMS and memfd/wl_shm probes at boot on the
# kernel console, before kmscon can take DRM master, then hold the results on
# screen.  A normal `make iso` still produces the desktop image.
drm-test-iso:
	rm -f $(KARMA_ROOTFS)/.installed
	SAMSARA_DRM_TEST=1 $(MAKE) target/alpine-rootfs-karma/.installed
	rm -f target/rootfs-karma.tar
	$(MAKE) iso

# Weston bring-up image: start the compositor on the DRM backend at boot and
# hold its log on the serial console instead of starting kmscon.
weston-test-iso:
	rm -f $(KARMA_ROOTFS)/.installed
	SAMSARA_WESTON_TEST=1 $(MAKE) target/alpine-rootfs-karma/.installed
	rm -f target/rootfs-karma.tar
	$(MAKE) iso

run: iso
	qemu-system-x86_64 \
	    -cdrom $(ISO) \
	    $(QEMU_ACCEL) \
	    $(QEMU_CPU) \
	    -smp $(SMP) \
	    -m $(MEM) \
	    -serial stdio \
	    -display none \
	    -no-reboot

debug: iso
	qemu-system-x86_64 \
	    -cdrom $(ISO) \
	    $(QEMU_ACCEL) \
	    $(QEMU_CPU) \
	    -smp $(SMP) \
	    -m $(MEM) \
	    -serial stdio \
	    -display none \
	    -no-reboot \
	    -s -S

clean:
	cargo clean 2>/dev/null || true
	rm -rf $(BASE_ROOTFS) $(KARMA_ROOTFS) target/boot.o target/ap_boot.o \
	      $(ISODIR) $(ISODIR)-base $(ISODIR)-karma $(ISO) $(BASE_ISO) $(KARMA_ISO)
	rm -f target/rootfs.tar target/rootfs-base.tar target/rootfs-karma.tar \
	      target/rootfs-manifest.txt target/rootfs-base-manifest.txt \
	      target/rootfs-karma-manifest.txt target/ext2.img \
	      target/user-init.elf \
	      target/user-consoled.elf target/user-inputd.elf target/user-sh.elf \
	      $(KERNEL_ELF)
