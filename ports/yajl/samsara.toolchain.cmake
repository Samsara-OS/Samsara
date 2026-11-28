# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Harsh Nikarsa
#
# CMake toolchain file for the Samsara yajl port.
#
# yajl builds with CMake, and this is the cross-compilation file that
# points it at the Samsara ABI. The method is the one ports/mlibc uses for
# meson: declare the target, the compilers, and the flags, and let the port's
# own build.sh drive the configure.
#
# Two things here are not obvious.
#
#   CMAKE_SYSTEM_NAME is Linux, deliberately, and the target triple is the bare
#   metal `x86_64-pc-samsara`. Those are not contradictory. CMake reads
#   CMAKE_SYSTEM_NAME to pick which platform's *source files* yajl compiles
#   -- and the Linux sources are the ones to compile, because that is the code
#   path that reads /etc/os-release and uname(2), which is what this port is for.
#   The triple is what tells clang there is no hosted libc to assume, which is a
#   separate question and has a different answer.
#
#   __linux__ is defined. yajl guards most of its code with `#if __linux__`,
#   and those guards select the implementations rather than merely documenting
#   them, so leaving it undefined compiles a yajl that reports nothing even
#   where this kernel does have the answer -- os-release parsing above all, which
#   is the module this port exists to make work. It is a statement about which
#   code path is wanted, not a claim that the host kernel is Linux.
#
# The three include roots are read from the environment rather than from -D.
#
# That is not a stylistic preference. CMake re-reads this toolchain file inside
# every try_compile, and a try_compile is a fresh project that does not inherit
# the cache -- so a `-DYAJL_SYSROOT=...` on the outer command line is simply not
# there when the file is read again, and the check fails with an error naming a
# variable the caller did set. The environment does propagate, because
# try_compile runs a subprocess. This is the documented reason CMake added
# CMAKE_TRY_COMPILE_PLATFORM_VARIABLES, and using it here would be the tidier
# fix; the environment is used because it works without every caller having to
# remember the list.
foreach(YAJL_VAR YAJL_SYSROOT YAJL_FREESTND YAJL_PORT_INCLUDE)
    if(NOT DEFINED ${YAJL_VAR} AND DEFINED ENV{${YAJL_VAR}})
        set(${YAJL_VAR} "$ENV{${YAJL_VAR}}")
    endif()
    if(NOT DEFINED ${YAJL_VAR})
        message(FATAL_ERROR "${YAJL_VAR} must be set in the environment by ports/yajl/build.sh")
    endif()
endforeach()

set(CMAKE_SYSTEM_NAME Linux)
set(CMAKE_SYSTEM_PROCESSOR x86_64)

set(CMAKE_C_COMPILER clang)
set(CMAKE_C_COMPILER_TARGET x86_64-pc-samsara)

# The freestanding C headers (stdint.h, stdarg.h, ...) live in the mlibc
# checkout rather than in the sysroot, so they are a third -isystem and not
# folded into the second. Same arrangement as ports/busybox/toolchain/cc.
#
# -nostdinc with the sysroot spelled out is load-bearing rather than tidy: it is
# what stops a host <stdio.h> from being found. A header that compiles against
# the build machine and fails to link, or worse, links against something the
# kernel does not implement, is the failure mode this exists to prevent.
set(CMAKE_C_FLAGS_INIT "-ffreestanding -fno-builtin -fno-stack-protector -fno-asynchronous-unwind-tables -fno-unwind-tables -nostdinc -isystem ${YAJL_SYSROOT}/usr/include -isystem ${YAJL_FREESTND} -isystem ${YAJL_PORT_INCLUDE} -D_GNU_SOURCE -D__linux__=1")

# A freestanding target has no crt files and no dynamic linker for a link test to
# use, so every CMake check that would link a program is answered by compiling
# instead. build.sh passes CMAKE_TRY_COMPILE_TARGET_TYPE as well; this is the
# belt to that pair of braces, and is what makes the configure work when the
# file is used on its own.
set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)

# -nostdlib because there is no hosted startup and no crt files the compiler
# driver could find on its own. That means this line must supply the whole
# startup story by hand, which is the same shape as ports/fbterm/Makefile's
# LDFLAGS and ports/busybox's LINK_BASE:
#
#   crt1.o   mlibc's entry point. It is named here as a path rather than -lc
#            because nothing references _start, so no linker would pull it out
#            of an archive.
#   libc.a   the target libc. -nostdlib above is what stops the driver adding
#            the *host's* libc, which is the whole point of naming this one.
#   libm.a   named for the same reason -lm would otherwise find the host's.
#   libdl.a  dlopen and friends. yajl links -ldl because it dlopens optional
#            libraries at run time; mlibc has a static libdl.a, so the
#            capability survives being a static image. See module-config on
#            ENABLE_LUA for the one place it would otherwise be a problem.
#   libpthread.a
#            empty on this port, but listed so the link line names every input
#            it depends on. mlibc's threading is a stub: see module-config on
#            ENABLE_THREADS for why nothing here uses it.
#
# `__dso_handle` is the static-PIE anchor, and it is not in any of those
# archives: a static binary still references it and nothing defines it. That is
# why the toolchain file compiles it from a generated source rather than
# expecting a library to provide it -- see below.
#
# Where the generated __dso_handle anchor goes. build.sh creates the directory;
# the file itself is written by the C compiler at link time, because a linker
# cannot synthesise a data definition and no archive has one to give.
#
# It cannot go in the source tree: the port refuses to build a yajl
# checkout with untracked files in it, so anything generated there would fail
# that check on the next run. It cannot go in the sysroot either, which is
# mlibc's output and belongs to ports/mlibc. The build directory is the only
# place left that is this port's own.
set(YAJL_DSO_ANCHOR "${CMAKE_CURRENT_BINARY_DIR}/yajl-dso.o")

# CMAKE_CURRENT_BINARY_DIR is only meaningful inside a project(), which this
# toolchain file is not -- it is read once per try_compile from a scratch
# directory that has since been deleted. YAJL_BUILD_DIR comes from build.sh for
# exactly that reason: the anchor has to land in the real build directory, not in
# whichever scratch tree a probe happened to use.
if(DEFINED ENV{YAJL_BUILD_DIR})
    set(YAJL_DSO_ANCHOR "$ENV{YAJL_BUILD_DIR}/yajl-dso.o")
endif()

# -Wl,-e,main is deliberately absent, and its absence is load-bearing.
#
# ports/mlibc/samsara.cross-file has it, and copying that file is where it came
# from. It is right there and wrong here. meson uses `c_link_args` for its sanity
# checks, which link a bare `main` with no crt at all, so naming `main` as the
# entry point is what lets those links succeed. It has no business on the link of
# a real program.
#
# For a real program the entry point is `_start`, which lives in crt1.o -- the
# object named first on the link line below. `main` is not it. Pointing the ELF
# header at `main` means the kernel jumps straight past the C runtime, so
# `__mlibc_entry` never runs: no thread block, no `environ`, no parsed argument
# vector.
#
# The symptom is a process that starts, enters `main`, and faults on its first
# `malloc`. mlibc's allocator lives in a `__thread` variable, and the self-pointer
# at the bottom of the thread block is written by `__mlibc_entry` and by nothing
# else, so the first read of the thread pointer returns 0 and the allocation
# dereferences a wild address a kilobyte below zero. Nothing in the program is
# wrong, the loader is right about what the header says, and the kernel log shows
# a correctly loaded image -- so it reads as a libc bug rather than a link flag.
set(CMAKE_EXE_LINKER_FLAGS_INIT "-ffreestanding -nostdlib -static-pie -fuse-ld=lld -Wl,--image-base=0x110000 -Wl,--defsym=syscall=__do_syscall4 -Wl,--build-id=none -L${YAJL_SYSROOT}/usr/lib/x86_64-pc-samsara ${YAJL_SYSROOT}/usr/lib/x86_64-pc-samsara/crt1.o ${YAJL_SYSROOT}/usr/lib/x86_64-pc-samsara/libc.a ${YAJL_SYSROOT}/usr/lib/x86_64-pc-samsara/libm.a ${YAJL_SYSROOT}/usr/lib/x86_64-pc-samsara/libdl.a ${YAJL_SYSROOT}/usr/lib/x86_64-pc-samsara/libpthread.a ${YAJL_DSO_ANCHOR}")