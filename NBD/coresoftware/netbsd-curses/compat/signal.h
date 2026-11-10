// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// A pass-through <signal.h> that adds SIG_HOLD.
//
// mlibc's signal support (abi-bits/signal.h) defines SIG_ERR, SIG_DFL and
// SIG_IGN but not the fourth value POSIX specifies, SIG_HOLD -- the handler
// value meaning "this signal is held". netbsd-curses' tstp.c compares a
// retrieved handler against all four, so the missing one stops the build.
//
// This header is found first (the port compiles with -I$PORT/compat) and
// chains to the real <signal.h> with #include_next, so every declaration
// comes from the sysroot and the only addition is the one macro, guarded, in
// the encoding the other three use.

#ifndef _SAMSARA_COMPAT_SIGNAL_H
#define _SAMSARA_COMPAT_SIGNAL_H

#include_next <signal.h>

#ifndef SIG_HOLD
#define SIG_HOLD ((__sighandler)(void *)(2))
#endif

#endif  // _SAMSARA_COMPAT_SIGNAL_H
