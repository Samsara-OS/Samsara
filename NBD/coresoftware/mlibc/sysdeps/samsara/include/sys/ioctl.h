/* SPDX-License-Identifier: GPL-3.0-or-later
 * Copyright (C) 2026 Harsh Nikarsa
 *
 * <sys/ioctl.h> for the Samsara port.
 *
 * mlibc ships this header only as part of its glibc-compatibility option, and
 * that option cannot be enabled here: it also brings in `strverscmp`,
 * `versionsort` and the `_l` locale variants, none of which this port supports.
 * That is a poor trade for one declaration, because `ioctl(3)` is POSIX and not
 * a glibc extension -- a ported terminal, shell or `stty` reaches the terminal
 * almost entirely through it.
 *
 * So the port provides the header itself. The declaration and the request
 * numbers are the same as mlibc's; what is added is the device ioctls a
 * character device on this system actually answers, which are the ones a
 * program needs in order to drive a pty or a terminal.
 *
 * Only request *numbers* live here. Each driver validates the request and
 * derives the argument size from it, so a number that appears below is a
 * promise about encoding, not a promise that any particular device implements
 * it; an unimplemented request still fails with ENOTTY, which is what Linux
 * does.
 */

#ifndef _SYS_IOCTL_H
#define _SYS_IOCTL_H

/* No <bits/ioctls.h> here. mlibc's own header pulls it in for the termios
 * request numbers, but that header is only installed alongside the glibc
 * option and is not part of this port's sysroot. The termios requests are
 * already declared by <termios.h>, which a program including this header for
 * terminal work will have included anyway, so nothing is lost by leaving it
 * out and nothing is gained by depending on an internal header. */

#ifdef __cplusplus
extern "C" {
#endif

/* Modem line control. `TIOCMSET` sets the whole line at once; the other two
 * are the older interface that reads the current value, changes one bit, and
 * writes it back. A terminal program that sets DTR to stop a flow of output --
 * which is what the X server does with its `ClearDTR` option -- needs the
 * first, and it is the only one of the three that was missing. */

#ifndef __MLIBC_ABI_ONLY

// --- building a request number ------------------------------------------------
//
// Every number in this header is a fixed, named request. These are the other
// half: the macros that *build* a request number from a direction, a
// driver-specific type and number, and a payload size.
//
// Without them a program cannot talk to a driver that defines its own requests,
// which is most drivers: an evdev client asking for its capabilities encodes
// `_IOR('E', 0x01, int)`, and there is no way to write that as a literal
// without hard-coding the encoding -- which then breaks the moment the payload
// type changes, and silently, because the result is still a valid number.
//
// This is the kernel's own encoding, from `asm-generic/ioctl.h`, and it is ABI:
// the driver and the client have to agree on it, so it is stated here rather
// than derived from anything. The field widths below are what fix it -- the
// direction is two bits at the top, the size fourteen, the driver type eight,
// and the per-driver number eight.
//
// `_IOC_TYPECHECK` is `sizeof(type)`, which is what the kernel headers use so
// that the macro can be used in a prototype where the type is incomplete. It
// does not evaluate its argument more than once, which matters for a macro.
#define _IOC_NRBITS	8
#define _IOC_TYPEBITS	8
#define _IOC_SIZEBITS	14

#define _IOC_NRSHIFT	0
#define _IOC_TYPESHIFT	(_IOC_NRSHIFT + _IOC_NRBITS)
#define _IOC_SIZESHIFT	(_IOC_TYPESHIFT + _IOC_TYPEBITS)
#define _IOC_DIRSHIFT	(_IOC_SIZESHIFT + _IOC_SIZEBITS)

#define _IOC_NONE	0U
#define _IOC_WRITE	1U
#define _IOC_READ	2U
#define _IOC_READ_WRITE	(_IOC_READ | _IOC_WRITE)

#define _IOC(dir, type, nr, size) (((dir) << _IOC_DIRSHIFT) | ((type) << _IOC_TYPESHIFT) | ((nr) << _IOC_NRSHIFT) | ((size) << _IOC_SIZESHIFT))

#define _IOC_TYPECHECK(t)	sizeof(t)

#define _IOW(type, nr, size)	_IOC(_IOC_WRITE, (type), (nr), _IOC_TYPECHECK(size))
#define _IOWR(type, nr, size)	_IOC(_IOC_READ_WRITE, (type), (nr), _IOC_TYPECHECK(size))
#define _IOR(type, nr, size)	_IOC(_IOC_READ, (type), (nr), _IOC_TYPECHECK(size))
#define _IO(type, nr)		_IOC(_IOC_NONE, (type), (nr), 0)
#define _IOW_NONE(type, nr)	_IOC(_IOC_NONE, (type), (nr), 0)
#define _IOR_NONE(type, nr)	_IOC(_IOC_NONE, (type), (nr), 0)


/**
 * Perform a device-specific control request.
 *
 * The third argument is always an `int *`, even for requests that return
 * nothing -- the kernel writes its result through it -- which is what makes
 * the request number, not the call site, the thing that determines the
 * argument's size and meaning. That convention is why a wrong request number
 * is a crash rather than an error, and why the numbers here are spelled out
 * rather than left to a program to guess.
 */
int ioctl(int __fd, unsigned long __request, ...);

#endif /* !__MLIBC_ABI_ONLY */

/* --- Terminal line discipline and window size ----------------------------- */

/* Already provided by <termios.h> on this port: TCGETS, TCSETS, TIOCGWINSZ,
 * TIOCSWINSZ, TIOCGPGRP, TIOCSPGRP, TIOCGSID, TCXONC, TCFLSH. */

/* How many bytes can be read from this descriptor without blocking.
 *
 * Not a termios request, and deliberately not taken from <termios.h>. An earlier
 * version of this header listed FIONREAD among the numbers <termios.h> provides;
 * it does not, and nothing in the sysroot defined it at all. It went unnoticed
 * because every program that used it here also included <termios.h> for other
 * reasons -- or included this header and did not need the number.
 *
 * The X11 transport layer is the case that found it. `Xtranssock.c` calls
 *
 *     ioctl(ciptr->fd, FIONREAD, (char *)pend)
 *
 * from `TRANS(SocketBytesReadable)`, which is how an X client decides whether a
 * reply has arrived without blocking on it. It includes <sys/ioctl.h> and
 * <sys/socket.h> and nothing else, because none of that is terminal work, and the
 * build stopped at
 *
 *     Xtranssock.c:1991:30: error: use of undeclared identifier 'FIONREAD'
 *
 * So the number lives here, where a program that includes this header for the
 * reason the header exists will find it. The kernel accepts it on terminals,
 * pipes and sockets alike, which is what POSIX asks: any descriptor that can
 * answer "how much is buffered" should.
 */
#define FIONREAD 0x541B
#define TIOCINQ FIONREAD

/* Which pair a pty master drives. This is the one that matters most here: it
 * is how a program tells pair 0's master (`/dev/ptmx0`, slave `/dev/pts0`) from
 * an allocating multiplexer (`/dev/ptmx`, which hands out a brand-new pair on
 * every open). Conflating the two is not a subtle bug -- it sends every
 * keystroke to a terminal nobody is reading, and nothing reports an error. */
#define TIOCGPTN 0x80045430

/* Lock/unlock a pty master's slave, as Linux does. Accepted so a program that
 * calls it works; this port does not require the lock, so it always succeeds. */
#define TIOCSPTLCK 0x40045431

/* --- Modem line control (present for completeness; no serial driver uses
 * these yet) ------------------------------------------------------------- */

#define TIOCMSET 0x5414
#define TIOCMGET 0x5415
#define TIOCMBIS 0x5416
#define TIOCMBIC 0x5417

#define FIONBIO 0x5421
#define FIONCLEX 0x5450
#define FIOCLEX 0x5451

/* --- Network interface queries --------------------------------------------
 * Present because a program may reference them when compiled for Linux. There are
 * no network interfaces on this system -- sockets are AF_UNIX only -- so every one
 * of these fails with ENOTTY rather than pretending to succeed. That is the same
 * answer a Linux host gives for a request its interfaces do not implement, and it
 * is what `isatty` and `tcgetattr` rely on being able to distinguish. */

#define SIOCGIFNAME 0x8910
#define SIOCGIFCONF 0x8912
#define SIOCGIFFLAGS 0x8913
#define SIOCSIFFLAGS 0x8914
#define SIOCGIFMTU 0x8921
#define SIOCSIFMTU 0x8922
#define SIOCGIFINDEX 0x8933

#define SIOCPROTOPRIVATE 0x89E0
#define SIOCDEVPRIVATE 0x89F0

#ifdef __cplusplus
}
#endif

#endif /* _SYS_IOCTL_H */
