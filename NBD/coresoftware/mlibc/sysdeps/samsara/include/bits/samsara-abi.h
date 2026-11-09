#ifndef _BITS_SAMSARA_ABI_H
#define _BITS_SAMSARA_ABI_H

/*
 * The Samsara system call ABI (see kernel/src/abi/mod.rs):
 *
 *   syscall nr   -> `rax`
 *   arguments    -> `rdi`, `rsi`, `rdx`, `r10`, `r8`, `r9`
 *   return value -> `rax`, negated errno on failure
 *   clobbered    -> `rcx` (return rip), `r11` (saved rflags)
 *
 * These numbers are Samsara's own and are append-only. They are deliberately
 * *not* Linux's, so nothing here can be reused by a program that talks to the
 * kernel directly; it goes through this libc instead.
 */

#define SYSCALL_DEBUG_WRITE      0
#define SYSCALL_YIELD            1
#define SYSCALL_CLOCK_UPTIME_MS  2
#define SYSCALL_KERNEL_VERSION   3
#define SYSCALL_EXIT             4
#define SYSCALL_OPEN             5
/* Terminate the calling *process*. Distinct from SYSCALL_EXIT above, which
 * halts the machine: a libc exiting one program must not stop the kernel. */
#define SYSCALL_PROC_EXIT       14
#define SYSCALL_CLOSE            6
#define SYSCALL_READ             7
#define SYSCALL_WRITE            8
#define SYSCALL_FORK            23
#define SYSCALL_EXEC            24
#define SYSCALL_WAITPID         25
#define SYSCALL_PIPE            26
#define SYSCALL_STAT            27
#define SYSCALL_CHMOD           28
#define SYSCALL_CHOWN           29
#define SYSCALL_KILL            30
#define SYSCALL_UMASK           49
#define SYSCALL_NANOSLEEP       50
#define SYSCALL_SIGACTION       51
#define SYSCALL_SIGPROCMASK     52
#define SYSCALL_SIGSUSPEND      53
#define SYSCALL_SIGALTSTACK     54
#define SYSCALL_SIGRETURN       55
#define SYSCALL_SIGPENDING      56
#define SYSCALL_GET_PID         57
#define SYSCALL_POLL            58
#define SYSCALL_IOCTL           59
#define SYSCALL_GET_ARGS        63
#define SYSCALL_CHDIR           64
#define SYSCALL_GETCWD          65
#define SYSCALL_READDIR         66
#define SYSCALL_MKDIR           67
#define SYSCALL_GET_ENV         71
#define SYSCALL_SETPGID         72
#define SYSCALL_GETPGRP         73
#define SYSCALL_GETPGID         74
#define SYSCALL_SETSID          75
#define SYSCALL_GETSID          76
#define SYSCALL_UNLINK          78
#define SYSCALL_LSEEK           79
#define SYSCALL_CLOCK_REALTIME 80
#define SYSCALL_SET_TIME       81
#define SYSCALL_FSTAT          82
#define SYSCALL_GETRANDOM      83
#define SYSCALL_MUNMAP         84
#define SYSCALL_MPROTECT       85
#define SYSCALL_DEVICE_MMAP    86
#define SYSCALL_TTYNAME        87
#define SYSCALL_DUP            88
#define SYSCALL_DUP2           89
#define SYSCALL_PSELECT6       90
/* `fcntl(F_DUPFD)`: duplicate onto the lowest free descriptor at or above a
 * floor. `SYSCALL_DUP` is the same operation without the floor, and it returns
 * the lowest free descriptor -- normally 0-2, which is exactly what a shell
 * calling this is trying to move a descriptor away from. */
#define SYSCALL_DUPFD           95
#define SYSCALL_RMDIR           96
#define SYSCALL_RENAME          97
#define SYSCALL_LINK            98
/* `symlink(2)`: the link's contents are the target, stored verbatim. Recorded
 * rather than resolved, because a relative target is meaningless without knowing
 * the directory the link sits in -- resolving at creation time produces a link
 * that breaks the moment it is moved, which is why relative links exist. */
#define SYSCALL_SYMLINK        91
/* `readlink(2)`: the stored target, no NUL appended, so a shell can compose a
 * path from it without stripping anything. */
#define SYSCALL_READLINK       92
/* `lstat(2)`: `stat` that describes the link rather than what it names. A
 * separate number rather than a flag in STAT's unused fourth argument, because
 * STAT's shape is frozen and a program calling a three-argument syscall leaves
 * that register holding whatever it had. */
#define SYSCALL_LSTAT          93
/* `execve(2)`: exec a program *by path*. Without it a file in the filesystem
 * cannot be run at all: EXEC names a program by index in the kernel's embedded
 * table, so a userland would be a binary nobody can start. */
#define SYSCALL_EXECVE         94
#define SYSCALL_GETUID          31
#define SYSCALL_GETGID          32
#define SYSCALL_GETEUID         33
#define SYSCALL_GETEGID         34
#define SYSCALL_GETRESUID       35
#define SYSCALL_GETRESGID       36
#define SYSCALL_SETUID          39
#define SYSCALL_SETGID          40
#define SYSCALL_SETEUID         41
#define SYSCALL_SETEGID         42

/* Sockets. Only AF_UNIX with SOCK_STREAM exists, so the family and type checks
 * are the kernel's to make; the libc forwards the request unchanged. */
#define SYSCALL_SOCKET         99
#define SYSCALL_SOCKETPAIR     100
#define SYSCALL_BIND           101
#define SYSCALL_LISTEN         102
#define SYSCALL_ACCEPT         103
#define SYSCALL_CONNECT        104
#define SYSCALL_SENDTO         105
#define SYSCALL_RECVFROM       106
#define SYSCALL_GETSOCKNAME    107
#define SYSCALL_GETPEERNAME    108
#define SYSCALL_SETSOCKOPT     109
#define SYSCALL_GETSOCKOPT     110
#define SYSCALL_SHUTDOWN       111
/* `fcntl(F_GETFL)`/`fcntl(F_SETFL)`: the descriptor's access mode and its
 * O_NONBLOCK bit. `F_DUPFD` is answered by the libc and never reaches here. */
#define SYSCALL_FCNTL          112
/* An anonymous mapping at an address the caller chose, which is `MAP_FIXED`.
 *
 * Separate from `SYSCALL_DEVICE_MMAP` and from the anonymous path because the
 * difference is not optional: the anonymous form *picks* an address and the caller
 * must use the one it is given, while this one *is* given an address and the caller
 * will write through it whatever this returns. A caller that asked for the second
 * and got the first back would not find out. */
#define SYSCALL_MAP_ANON_AT    113
/* `sendmsg(2)`/`recvmsg(2)`. The scatter/gather forms rather than the flat
 * ones, because a program that reads a connection protocol through `recvmsg`
 * -- which is what the display server does with every byte a client sends it --
 * has no other way in: mlibc's `recvmsg` has no fallback the way `recvfrom`
 * does. */
#define SYSCALL_SENDMSG        114
#define SYSCALL_RECVMSG        115
/* `getrlimit(2)`/`setrlimit(2)`. */
/* \`readv(2)\`/\`writev(2)\`. Present because their absence is not a fallback but a
 * change of behaviour: without them mlibc splits a vectored write into separate
 * \`write\` calls and says so, once per call, on every call. On a machine whose
 * console is a serial line that message alone is enough to outrun the line and
 * stall the kernel in the middle of printing it. */
#define SYSCALL_READV          118
#define SYSCALL_WRITEV         119
#define SYSCALL_GETRLIMIT      116
#define SYSCALL_SETRLIMIT      117

/*
 * Terminal ioctl requests. These *are* Linux's, so a program that computes a
 * request from its own <termios.h> lands on the same value the kernel expects.
 */
#define SYSCALL_TCGETS        0x5401
#define SYSCALL_TCSETS        0x5402
#define SYSCALL_TCSETSW       0x5403
#define SYSCALL_TCSETSF       0x5404
#define SYSCALL_TCGETA        0x5405
#define SYSCALL_TCSETA        0x5406
#define SYSCALL_TCSETAW       0x5407
#define SYSCALL_TCSETAF       0x5408
#define SYSCALL_TCSBRK        0x5409
#define SYSCALL_TCXONC        0x540A
#define SYSCALL_TCFLSH        0x540B
#define SYSCALL_TIOCGPGRP     0x540F
#define SYSCALL_TIOCSPGRP     0x5410
#define SYSCALL_TIOCGWINSZ    0x5413
#define SYSCALL_TIOCSWINSZ    0x5414
#define SYSCALL_FIONREAD      0x541B
#define SYSCALL_TIOCGSID      0x5429
/* `gethostname(2)`. The machine has no name for itself, so the answer is
 * "localhost" -- see sys_gethostname in kernel/src/abi/mod.rs, which also
 * explains why that is a real answer and not a refusal. */
#define SYSCALL_GETHOSTNAME      201

/* `clone(2)`, which is what `pthread_create` is built on: the child starts on a
 * stack the caller supplies rather than on a copy of the parent's, and its
 * thread pointer can be named from outside. See kernel/src/abi/mod.rs's
 * `sys_clone`, which refuses the flags this kernel cannot honour rather than
 * ignoring them. */
#define SYSCALL_CLONE          120
/* Positional file I/O: read/write at an explicit offset without the shared
 * cursor ever moving. The kernel keeps the descriptor's cursor untouched, so
 * pread/pwrite promises survive a concurrent reader or writer. */
#define SYSCALL_PWRITE         121
#define SYSCALL_PREAD          122
/* `futex(2)`: the wait side is a yield here rather than a sleep, because a waiter
 * is waiting for another task in this kernel and the scheduler is what makes it
 * run. See kernel/src/abi/mod.rs's `sys_futex`. */
#define SYSCALL_FUTEX          202
/* SysV shared memory (`<sys/shm.h>`, for MIT-SHM and cairo's Xlib shm). The
 * kernel layers these over the same region store the SHM_CREATE/SHM_MAP/
 * SHM_DESTROY syscalls use; see kernel/src/memory/user_map.rs's SysV section.
 * `SHMCTL_R` carries only `IPC_RMID` (Linux's value, 0); other commands are
 * unimplemented and return ENOSYS. */
#define SYSCALL_SHMGET         203
#define SYSCALL_SHMAT          204
#define SYSCALL_SHMDT          205
#define SYSCALL_SHMCTL_R       206
/* `eventfd(2)`, flags form (the bare `eventfd` shape is Linux's, not a
 * separate ABI number). The kernel's file is row-for-row Linux's: the
 * counter, the semaphore flag, `O_NONBLOCK` and the eight-byte protocol all
 * behave the way `sys/eventfd.h` promises. */
#define SYSCALL_EVENTFD2       207
#define SYSCALL_TIOCGPTN      0x80045430
#define SYSCALL_TIOCSPTLCK    0x40045431

#endif
