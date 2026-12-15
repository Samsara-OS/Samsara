# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Samsara build orchestration.
#
#   make        - build the kernel, minimal userspace and versioned ISO
#   make test   - build a separate desktop/audio/browser test ISO
#   make kernel - build only the kernel
#   make iso    - produce the bootable installer ISO
#   make run    - boot the ISO in QEMU with serial on stdio
#   make debug  - QEMU with a GDB stub listening on :1234
#   make clean  - remove build artifacts
#
# The ISO is deliberately small: apk, kmscon, coreutils and bash, with
# Plymouth and the installer.  Everything else (Weston, SDDM, ALSA, editors,
# ...) is selected in the installer and fetched from Alpine's repositories.

KERNEL_ELF := target/samsara.elf
VERSION    := $(shell sed -n 's/^version = "\(.*\)"/\1/p' kernel/Cargo.toml | head -n 1)
ISO        := samsara-$(VERSION).iso
ISODIR     := isodir-samsara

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

.PHONY: all kernel iso test run debug clean alpine-rootfs

# Alpine's APK installs the upstream x86_64 packages into a disposable root.
# The APK database, musl runtime, and installed files are carried into rootfs.
APK_IMAGE ?= alpine:edge
APK_PACKAGES := tools/alpine-packages-samsara.txt
ROOTFS       := target/alpine-rootfs-samsara
ROOTFS_TAR   := target/rootfs-samsara.tar
TEST_ROOTFS  := target/alpine-rootfs-test
TEST_ROOTFS_TAR := target/rootfs-test.tar
TEST_ISO     := samsara-test-$(VERSION).iso
TEST_ISODIR  := isodir-samsara-test

INSTALLER_FILES := $(wildcard NBD/installer/*)
PLYMOUTH_FILES  := $(wildcard NBD/plymouth/samsara/*)
TEST_APK_PACKAGES := tools/alpine-packages-test.txt

$(ROOTFS)/.installed: $(APK_PACKAGES)
	@python3 tools/bootstrap-alpine-rootfs.py --image "$(APK_IMAGE)" \
	    --packages $(APK_PACKAGES) --stage $(ROOTFS) --version "$(VERSION)" \
	    --no-legacy-repository

$(ROOTFS)/.configured: $(ROOTFS)/.installed tools/bootstrap-alpine-rootfs.py \
					   kernel/Cargo.toml $(INSTALLER_FILES) $(PLYMOUTH_FILES)
	@python3 tools/bootstrap-alpine-rootfs.py --refresh --stage $(ROOTFS) \
	    --version "$(VERSION)" --no-legacy-repository
	@touch $@

alpine-rootfs: $(ROOTFS)/.configured

target/rootfs.tar: $(ROOTFS)/.configured $(KERNEL_ELF) tools/gen-rootfs.py
	@python3 tools/gen-rootfs.py --alpine-root $(ROOTFS) \
	    --output target/rootfs.tar \
	    --manifest target/rootfs-manifest.txt \
	    --kernel $(KERNEL_ELF) \
	    --grub-config grub/installed-grub.cfg

$(TEST_ROOTFS)/.installed: $(APK_PACKAGES) $(TEST_APK_PACKAGES) tools/bootstrap-alpine-rootfs.py
	@python3 tools/bootstrap-alpine-rootfs.py --image "$(APK_IMAGE)" \
	    --packages $(APK_PACKAGES) --extra-packages $(TEST_APK_PACKAGES) \
	    --stage $(TEST_ROOTFS) --version "$(VERSION)" --test-profile \
	    --no-legacy-repository --no-testing-repository

$(TEST_ROOTFS)/.configured: $(TEST_ROOTFS)/.installed tools/bootstrap-alpine-rootfs.py \
	                              kernel/Cargo.toml $(TEST_APK_PACKAGES)
	@python3 tools/bootstrap-alpine-rootfs.py --refresh --stage $(TEST_ROOTFS) \
	    --version "$(VERSION)" --test-profile --no-legacy-repository \
	    --no-testing-repository
	@touch $@

$(TEST_ROOTFS_TAR): $(TEST_ROOTFS)/.configured $(KERNEL_ELF) tools/gen-rootfs.py
	@python3 tools/gen-rootfs.py --alpine-root $(TEST_ROOTFS) \
	    --output $(TEST_ROOTFS_TAR) \
	    --manifest target/rootfs-test-manifest.txt \
	    --kernel $(KERNEL_ELF) \
	    --grub-config grub/installed-grub.cfg

all: iso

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

test: $(KERNEL_ELF) $(TEST_ROOTFS_TAR) grub/test-grub.cfg
	rm -rf $(TEST_ISODIR)
	mkdir -p $(TEST_ISODIR)/boot/grub
	cp $(KERNEL_ELF) $(TEST_ISODIR)/boot/samsara.bin
	cp $(TEST_ROOTFS_TAR) $(TEST_ISODIR)/boot/rootfs.tar
	cp grub/test-grub.cfg $(TEST_ISODIR)/boot/grub/grub.cfg
	grub-mkrescue -o $(TEST_ISO) $(TEST_ISODIR) 2>/dev/null
	@echo "created $(TEST_ISO)"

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
	rm -rf $(ROOTFS) $(TEST_ROOTFS) target/boot.o target/ap_boot.o $(ISODIR) $(TEST_ISODIR)
	rm -f $(ISO) $(TEST_ISO) samsara.iso samsara-base.iso samsara-karma.iso \
	      isodir isodir-base isodir-karma \
	      target/rootfs.tar target/rootfs-samsara.tar $(TEST_ROOTFS_TAR) target/rootfs-base.tar \
	      target/rootfs-karma.tar target/rootfs-manifest.txt \
	      target/rootfs-base-manifest.txt target/rootfs-karma-manifest.txt \
	      target/rootfs-test-manifest.txt \
	      target/ext2.img target/user-consoled.elf target/user-inputd.elf \
	      target/user-sh.elf $(KERNEL_ELF)
