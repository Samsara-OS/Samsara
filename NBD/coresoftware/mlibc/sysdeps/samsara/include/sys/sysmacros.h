// SPDX-License-Identifier: MIT
// Copyright (C) 2026 Harsh Nikarsa
//
// Device number decomposition.
//
// glibc puts this in `<sys/sysmacros.h>` and Linux declares the same macros in
// `<linux/major.h>`; neither is a POSIX header and both are used by name. The
// X server includes both -- `<linux/major.h>` for the `major`/`minor` family in
// `hw/xfree86/common/xf86Init.c`, and this one there alongside it -- and stops on
// the first that is missing.
//
// The encoding is the one the kernel's `st_dev` and `st_rdev` already use:
//
//     8 bits of minor | 12 bits of major | 12 bits of major, continued
//
// Only the first 20 bits are decoded here. The upper half exists for a device
// number that does not fit, and decoding it means the caller has to distinguish
// that case from a plain one; the only caller here feeds the result to a session
// manager that is not present in this build.
//
// A note on what these return *on this system*: the sysdep's `Stat` leaves
// `st_rdev` at zero, and says why -- it is meaningful only for a device node.
// So `major()` and `minor()` of anything stat'd return zero here. That is the
// correct answer for the values the kernel reports, and it is not the same as
// the kernel not knowing what a device number is.
#ifndef _SYS_SYSMACROS_H
#define _SYS_SYSMACROS_H

#include <sys/types.h>

/// The major number of a device number: bits 8 through 19.
#define major(dev) ((((unsigned int)(dev)) >> 8) & 0xfff)

/// The minor number of a device number: the low eight bits.
#define minor(dev) (((unsigned int)(dev)) & 0xff)

/// Both halves, for the callers that want them adjacent.
#define makedev(maj, min) ((((unsigned int)(maj)) << 8) | ((unsigned int)(min)))

#endif // _SYS_SYSMACROS_H