// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// A minimal <err.h> for the Samsara sysroot.
//
// mlibc's glibc option group is deliberately disabled (see
// NBD/coresoftware/mlibc/samsara.cross-file), which is where mlibc's err.h
// lives -- and netbsd-curses reaches for err()/warn() all over its tools and
// libterminfo. Rather than switch the option group on for one header, this
// port ships the handful of functions itself, as static inline definitions:
// every translation unit that includes this file gets its own private copy,
// so there is nothing to link and nothing added to the shared sysroot.
//
// The behavior is the BSD one: err() prints "program: fmt: strerror(errno)"
// and exits; warn() prints the same and returns; the *x() variants omit the
// strerror. The "program" here is a fixed prefix -- ported library code has
// no portable program name to print, and the message itself says more.

#ifndef _SAMSARA_COMPAT_ERR_H
#define _SAMSARA_COMPAT_ERR_H

#include <errno.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static inline void compat_vwarn(const char* fmt, va_list ap) {
    int e = errno;
    fputs("curses: ", stderr);
    if (fmt && *fmt) {
        vfprintf(stderr, fmt, ap);
        if (e)
            fputs(": ", stderr);
    }
    if (e)
        fputs(strerror(e), stderr);
    fputc('\n', stderr);
    errno = e;
}

static inline void compat_vwarnx(const char* fmt, va_list ap) {
    fputs("curses: ", stderr);
    if (fmt && *fmt)
        vfprintf(stderr, fmt, ap);
    fputc('\n', stderr);
}

static inline void warn(const char* fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    compat_vwarn(fmt, ap);
    va_end(ap);
}

static inline void warnx(const char* fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    compat_vwarnx(fmt, ap);
    va_end(ap);
}

static inline void vwarn(const char* fmt, va_list ap) {
    compat_vwarn(fmt, ap);
}

static inline void vwarnx(const char* fmt, va_list ap) {
    compat_vwarnx(fmt, ap);
}

static inline void err(int eval, const char* fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    compat_vwarn(fmt, ap);
    va_end(ap);
    exit(eval);
}

static inline void errx(int eval, const char* fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    compat_vwarnx(fmt, ap);
    va_end(ap);
    exit(eval);
}

#endif  // _SAMSARA_COMPAT_ERR_H
