/* SPDX-License-Identifier: GPL-3.0-or-later
 * Copyright (C) 2026 Harsh Nikarsa
 *
 * <linux/version.h> for the Samsara fastfetch port.
 *
 * fastfetch's CMakeLists.txt refuses to configure without this header:
 *
 *     CHECK_INCLUDE_FILE("linux/version.h" HAVE_LINUX_VERSION_H)
 *     if(NOT HAVE_LINUX_VERSION_H)
 *         message(FATAL_ERROR "Linux headers (linux/version.h) not found! ...")
 *     endif()
 *
 * So the check is a configure-time gate, not a use of the header's contents.
 * The only thing fastfetch reads out of it is LINUX_VERSION_MAJOR / _PATCHLEVEL
 * / _SUBLEVEL, in one place -- the string `ffListFeatures()` prints under
 * "linux-headers" so `--version` can say which headers it was built against.
 *
 * Reporting a version that is not Linux's would make that line a lie about this
 * port's own inputs, and `uname -v` already carries the string that actually
 * identifies the build. Zeros say "there is no upstream Linux header set here",
 * which is true and is the answer worth printing.
 *
 * The check exists because fastfetch wants the Linux UAPI headers, and this port
 * supplies the handful it genuinely compiles against in include/ instead: the
 * ones that describe an interface the kernel implements. This file is not one
 * of them. It is here to get past a gate.
 */

#pragma once

/* Linux 0.0.0: Also see the comment above. Not a claim about any real release. :D */
#define LINUX_VERSION_MAJOR 0
#define LINUX_VERSION_PATCHLEVEL 0
#define LINUX_VERSION_SUBLEVEL 0
#define LINUX_VERSION_CODE 0