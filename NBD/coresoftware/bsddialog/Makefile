# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# Static build of bsddialog for Samsara.
#
# Upstream's Makefiles are BSD make and link a shared libbsddialog.so; this
# system has no dynamic loader, so the port supplies its own rules instead --
# the same shape as the fbterm port's Makefile. Upstream's own build is not
# invoked at all; the sources are compiled straight out of the pinned clone.
#
# Invoked by build.sh, which passes BSDDIALOG_SRC / BSDDIALOG_BUILD /
# SYSROOT / LIBC.

SYSROOT      ?= ../build/sysroot
LIBC         ?= $(SYSROOT)/usr/lib/x86_64-pc-samsara
BSDDIALOG_SRC ?= ../build/bsddialog-src
BSDDIALOG_BUILD?= ../build/bsddialog-build

TARGET := x86_64-pc-samsara

# The freestanding C headers live in the mlibc checkout rather than the
# sysroot, so they are addressed relative to SYSROOT. This must stay in step
# with NBD/coresoftware/mlibc/build.sh.
FREESTND := $(SYSROOT)/../mlibc-src/subprojects/freestnd-c-hdrs/x86_64/include

# Compile flags, in step with the rest of the tree: -nostdinc + explicit
# -isystem so no host header leaks in; -fPIE because every program image is a
# static-PIE link. bsddialog is C99 (`-std=gnu99` upstream) and wants
# _XOPEN_SOURCE_EXTENDED for the wide-curses API.
CC      := clang --target=$(TARGET)
CFLAGS  := --target=$(TARGET) -ffreestanding -nostdinc -fno-builtin -fPIE \
           -D_GNU_SOURCE -D_XOPEN_SOURCE_EXTENDED -std=gnu99 -O2 \
           -isystem $(SYSROOT)/usr/include \
           -isystem $(FREESTND) \
           -I$(BSDDIALOG_SRC)/lib

# Link flags, in step with the top-level Makefile's C programs. The kernel
# loader rejects an image that starts at or below the first page, which is why
# the link carries --image-base; --defsym=syscall=__do_syscall4 binds libc's
# syscall(2) to the kernel's dispatcher.
LDFLAGS := --target=$(TARGET) -ffreestanding -nostdlib -static-pie \
           -nostdinc -fno-builtin -D_GNU_SOURCE \
           -Wl,--image-base=0x110000 -Wl,--defsym=syscall=__do_syscall4 \
           -Wl,--build-id=none
LIBS    := $(LIBC)/crt1.o $(LIBC)/libc.a

# The curses stack this port sits on, from the netbsd-curses port's sysroot
# install. --start-group/--end-group because libcurses and libterminfo refer
# to each other.
CURSES  := -Wl,--start-group \
           $(LIBC)/libcurses.a $(LIBC)/libterminfo.a \
           -Wl,--end-group

LIB_SRCS  := $(wildcard $(BSDDIALOG_SRC)/lib/*.c)
LIB_OBJS  := $(patsubst $(BSDDIALOG_SRC)/lib/%.c,$(BSDDIALOG_BUILD)/lib-%.o,$(LIB_SRCS))
UTL_SRCS  := $(wildcard $(BSDDIALOG_SRC)/utility/*.c)
UTL_OBJS  := $(patsubst $(BSDDIALOG_SRC)/utility/%.c,$(BSDDIALOG_BUILD)/utl-%.o,$(UTL_SRCS))
HEADERS   := bsddialog.h bsddialog_theme.h bsddialog_progressview.h

all: $(BSDDIALOG_BUILD)/bsddialog.elf

$(BSDDIALOG_BUILD)/lib-%.o: $(BSDDIALOG_SRC)/lib/%.c
	@mkdir -p $(BSDDIALOG_BUILD)
	$(CC) $(CFLAGS) -c -o $@ $<

$(BSDDIALOG_BUILD)/utl-%.o: $(BSDDIALOG_SRC)/utility/%.c
	@mkdir -p $(BSDDIALOG_BUILD)
	$(CC) $(CFLAGS) -c -o $@ $<

$(BSDDIALOG_BUILD)/libbsddialog.a: $(LIB_OBJS)
	llvm-ar cr $@ $^
	llvm-ranlib $@

# The static-PIE link: the utility's objects, the port's own archive, the
# curses stack, then crt1.o and libc -- with a group over the archives, since
# curses and terminfo reference each other. mlibc's static-PIE startup
# references __dso_handle, which the compiler driver would normally supply
# through crtbegin; with -nostdlib nothing does, so a freestanding anchor
# definition is generated and linked last (see the top-level Makefile's
# build/anchor.c).
$(BSDDIALOG_BUILD)/bsddialog.elf: $(UTL_OBJS) $(BSDDIALOG_BUILD)/libbsddialog.a \
                                  $(BSDDIALOG_BUILD)/anchor.c
	$(CC) $(LDFLAGS) -o $@ \
	    $(UTL_OBJS) $(BSDDIALOG_BUILD)/libbsddialog.a \
	    $(CURSES) $(LIBS) $(BSDDIALOG_BUILD)/anchor.c

$(BSDDIALOG_BUILD)/anchor.c:
	@mkdir -p $(BSDDIALOG_BUILD)
	printf 'void *__dso_handle = 0;\n' > $@

# Headers and the archive into the sysroot, so a future TUI program can link
# libbsddialog.a the way this one links libcurses.a.
install: $(BSDDIALOG_BUILD)/libbsddialog.a
	@mkdir -p $(SYSROOT)/usr/include
	for h in $(HEADERS); do \
	    cp "$(BSDDIALOG_SRC)/lib/$$h" $(SYSROOT)/usr/include/; \
	done
	cp $(BSDDIALOG_BUILD)/libbsddialog.a $(LIBC)/libbsddialog.a

.PHONY: all install
