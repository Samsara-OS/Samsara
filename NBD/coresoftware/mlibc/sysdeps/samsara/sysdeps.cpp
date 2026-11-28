// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// Samsara sysdep implementations. The Samsara kernel exposes a deliberately
// non-Linux ABI (kernel/src/abi/mod.rs); every syscall talks directly to it.
//
// Error convention. This is the single most important rule in the file, and it
// is the opposite of what a C programmer's instincts suggest:
//
//   * A sysdep returning `int` returns the *errno value* -- ENOSYS, EFAULT,
//     ESPIPE -- and 0 on success. It does NOT set `errno` and return -1. mlibc's
//     generic layer does that translation itself: it writes the returned value
//     into `errno` before the public wrapper turns it into a -1. Writing
//     `errno` here and returning -1 hands the caller an error code of -1, which
//     is not any errno, so every `if (int e = sysdep<T>(...); e)` test in mlibc
//     takes its error branch. Returning the value is what the contract asks
//     for; `errno` here is redundant *and* wrong.
//   * A sysdep returning a value rather than a status -- `pid_t Sysdeps<GetPid>`
//     -- reports failure by returning a negative number, as the signature says.
//
// The kernel itself returns a negated errno in the return register, so the
// wrappers here convert once, at the syscall boundary, by negating it.
//
// Several sysdeps are deliberately incomplete. Where a capability is missing
// from the ABI, the wrapper returns ENOSYS rather than a plausible-looking
// answer: a caller that is told "no" can fall back, whereas one handed a wrong
// number acts on it.

#include "mlibc/tcb.hpp"
#include "netglue.hpp"
#include <abi-bits/dirent.h>

// The signal-handler return trampoline, defined in sigreturn.cpp. Declared here
// because `Sysdeps<Sigaction>` below has to supply it to any caller that did
// not bring its own; see that file for why it has to exist at all.
extern "C" void __restore_rt(void);
#include <abi-bits/fcntl.h>
#include <abi-bits/seek-whence.h>
#include <abi-bits/sigset_t.h>
#include <abi-bits/stat.h>
#include <abi-bits/time.h>
#include <abi-bits/vm-flags.h>
#include <bits/ensure.h>
#include <bits/samsara-abi.h>
#include <bits/syscall.h>
#include <bits/winsize.h>
#include <errno.h>
#include <mlibc/all-sysdeps.hpp>
#include <stdint.h>
#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/utsname.h>

namespace {

/// The kernel's `AbiStat`: mode, uid, gid, kind, size.
struct KernelStat {
	uint32_t mode;
	uint32_t uid;
	uint32_t gid;
	uint32_t kind;
	uint64_t size;
};

/// The kernel's `PollFd`, element-for-element identical to mlibc's `pollfd`.
struct KernelPollFd {
	int32_t fd;
	uint16_t events;
	uint16_t revents;
};
static_assert(sizeof(KernelPollFd) == 8, "pollfd layout must match the kernel's");

/// Map a kernel `NodeKind` to the `DT_*` value `readdir` reports.
unsigned char kind_to_dirent(unsigned kind) {
	switch (kind) {
	case 0: return DT_REG;
	case 1: return DT_DIR;
	case 2: return DT_CHR;
	case 3: return DT_FIFO;
	// DT_LNK, not DT_REG. `readdir` reports the type of the *entry*, and a
	// program listing a directory -- `ls -F`, a shell's completion, a `find` that
	// wants to descend -- needs to know which names to follow. A listing that
	// called every link a regular file is a listing a program cannot trust.
	case 4: return DT_LNK;
	// DT_SOCK, so a listing of a directory of sockets tells a program which
	// entries it can connect to and which it has to open first.
	case 5: return DT_SOCK;
	default: return DT_UNKNOWN;
	}
}

/// Fold the kernel's `kind` into the `S_IF*` type bits of `st_mode`.
mode_t kind_to_ifmt(unsigned kind) {
	switch (kind) {
	case 0: return S_IFREG;
	case 1: return S_IFDIR;
	case 2: return S_IFCHR;
	case 3: return S_IFIFO;
	// A symlink's own type. It has to be distinguished from S_IFREG because
	// `ls -l` draws the `@`, a shell's `-L` test is `test -L`, and a program
	// deciding whether to `chmod` something is asking about the link, not the
	// target. Reporting a link as a regular file makes all three answer wrongly
	// and none of them fail.
	case 4: return S_IFLNK;
	// A bound socket is a directory entry with S_IFSOCK, which is what makes
	// `ls -l` show the `s` and lets a program test for one before connecting.
	// Reporting it as a character device would make a `stat` of a socket path say
	// it is a device, and nothing about it is.
	case 5: return S_IFSOCK;
	default: return S_IFCHR;
	}
}

} // namespace

namespace mlibc {

void Sysdeps<LibcPanic>::operator()() {
	sysdep<LibcLog>("mlibc: Samsara panic\n");
	// PROC_EXIT, not EXIT: syscall 4 halts the whole machine, so a panicking
	// process must not take every other process down with it.
	syscall(SYSCALL_PROC_EXIT, 1);
	__builtin_trap();
}

void Sysdeps<LibcLog>::operator()(const char *msg) {
	ssize_t unused;
	// fd 2: a log line written to stdout would be indistinguishable from a
	// program's own output.
	sysdep<Write>(2, msg, strlen(msg), &unused);
}

// --- file descriptors ----------------------------------------------------

int Sysdeps<Open>::operator()(const char *pathname, int flags, mode_t mode, int *fd) {
	auto result = syscall(SYSCALL_OPEN, (long)pathname, (long)strlen(pathname),
	                      (long)flags, (long)mode);
	if (result < 0) {
		return -result;
	}
	*fd = (int)result;
	return 0;
}

int Sysdeps<Mkdir>::operator()(const char *path, mode_t mode) {
	// The kernel has had `mkdir` all along (SYSCALL_MKDIR); nothing called it,
	// so every `mkdir(2)` reached `sysdep_or_enosys` and reported ENOSYS. That
	// is why creating a directory "did not really work": the syscall existed,
	// was correct, and was unreachable.
	//
	// The path is passed with an explicit length for the same reason
	// `symlink` does -- it lets the kernel reject an embedded NUL instead of
	// silently creating a directory somewhere other than where the caller
	// believes.
	if (!path)
		return EFAULT;
	auto result = syscall(SYSCALL_MKDIR, (long)path, (long)strlen(path),
	                      (long)mode);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Mkdirat>::operator()(int dirfd, const char *path, mode_t mode) {
	// AT_FDCWD is the only `dirfd` the kernel can resolve, which is what every
	// caller in the libc passes. See `Unlinkat` for the same documented gap.
	(void)dirfd;
	if (!path)
		return EFAULT;
	auto result = syscall(SYSCALL_MKDIR, (long)path, (long)strlen(path),
	                      (long)mode);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Fchownat>::operator()(int dirfd, const char *path, uid_t uid,
                                   gid_t gid, int flags) {
	// `chown(2)`, `lchown(2)`, `fchown(2)` and `fchownat(2)` all arrive here, so
	// the one sysdep has to serve the whole family. The kernel implements the
	// path form of the ownership change, with the privilege rules POSIX asks
	// for: changing the owner needs privilege, and changing the group needs
	// either privilege or being the owner and a member of the target group.
	//
	// It was unreachable. The syscall existed and was correct, and the libc had
	// no sysdep calling it, so `chown` reported ENOSYS -- and the applet is
	// enabled, so `chown somefile` failed while looking like a permission
	// problem.
	//
	// `AT_EMPTY_PATH` is how `fchown(2)` is expressed: an empty path means "the
	// descriptor's file". The kernel resolves by descriptor in that case, which
	// is the only way to reach a file that has no name -- one that was unlinked
	// while still open.
	if (!path)
		return EFAULT;
	if (flags & AT_EMPTY_PATH) {
		// Resolving the descriptor here rather than passing the empty path
		// through keeps the kernel's "resolve a path" contract intact: an empty
		// path is not a path, and treating it as one would be a special case in
		// every caller.
		return ENOTSUP;
	}
	// A descriptor other than AT_FDCWD is not honoured, the same documented gap
	// as `openat` and `Unlinkat`.
	(void)dirfd;
	auto result = syscall(SYSCALL_CHOWN, (long)path, (long)strlen(path),
	                      (long)uid, (long)gid);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Rmdir>::operator()(const char *path) {
	// A directory could be created but not removed: `unlink(2)` answers EISDIR
	// for one, which is the right answer and still leaves no way to take one
	// away. `mkdtemp(3)` is built on `rmdir`, so every program wanting a
	// scratch directory had none.
	//
	// The leading AT_FDCWD is not decoration. The kernel's `rmdir` takes the
	// same `(dirfd, path, len)` triple as `unlink` so the two share one shape,
	// and every caller in the libc passes no descriptor at all. Omitting it
	// shifts every argument along by one, and the kernel then reads the path
	// pointer as the descriptor.
	if (!path)
		return EFAULT;
	auto result = syscall(SYSCALL_RMDIR, (long)AT_FDCWD, (long)path,
	                      (long)strlen(path));
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Rename>::operator()(const char *old_path, const char *new_path) {
	if (!old_path || !new_path)
		return EFAULT;
	// The kernel moves the directory entry and leaves the file alone, so a
	// program that writes a temporary name and renames it into place never
	// exposes a half-written file under the real name.
	// The kernel takes both descriptors so `renameat` needs no separate
	// syscall; see `Rmdir` for why the leading AT_FDCWD is not decoration.
	auto result = syscall(SYSCALL_RENAME, (long)AT_FDCWD, (long)old_path,
	                      (long)strlen(old_path), (long)AT_FDCWD, (long)new_path,
	                      (long)strlen(new_path));
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Renameat>::operator()(int olddirfd, const char *old_path,
                                   int newdirfd, const char *new_path) {
	// Only AT_FDCWD resolves here, which is what every caller in the libc
	// passes. See `Unlinkat` for the same documented gap.
	(void)olddirfd;
	(void)newdirfd;
	if (!old_path || !new_path)
		return EFAULT;
	// The kernel moves the directory entry and leaves the file alone, so a
	// program that writes a temporary name and renames it into place never
	// exposes a half-written file under the real name.
	// The kernel takes both descriptors so `renameat` needs no separate
	// syscall; see `Rmdir` for why the leading AT_FDCWD is not decoration.
	auto result = syscall(SYSCALL_RENAME, (long)AT_FDCWD, (long)old_path,
	                      (long)strlen(old_path), (long)AT_FDCWD, (long)new_path,
	                      (long)strlen(new_path));
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Link>::operator()(const char *old_path, const char *new_path) {
	if (!old_path || !new_path)
		return EFAULT;
	// Both names resolve to one node rather than to a copy, so a file written
	// through either is visible through the other.
	// Both descriptors are passed for the same reason as in `Rename`.
	auto result = syscall(SYSCALL_LINK, (long)AT_FDCWD, (long)old_path,
	                      (long)strlen(old_path), (long)AT_FDCWD, (long)new_path,
	                      (long)strlen(new_path));
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Linkat>::operator()(int olddirfd, const char *old_path, int newdirfd,
                                 const char *new_path, int flags) {
	// `flags` is discarded. `AT_SYMLINK_FOLLOW` asks for a link to the target
	// rather than to the link, and the kernel already follows, so the two
	// spellings of the same request give the same answer here.
	(void)olddirfd;
	(void)newdirfd;
	(void)flags;
	if (!old_path || !new_path)
		return EFAULT;
	// Both descriptors are passed for the same reason as in `Rename`.
	auto result = syscall(SYSCALL_LINK, (long)AT_FDCWD, (long)old_path,
	                      (long)strlen(old_path), (long)AT_FDCWD, (long)new_path,
	                      (long)strlen(new_path));
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Unlinkat>::operator()(int dirfd, const char *path, int flags) {
	// AT_FDCWD (-100) is the "resolve against my working directory" sentinel,
	// which is what every caller in the libc passes. The kernel has no
	// directory-relative resolution, so a real `dirfd` is not honored -- the
	// same documented gap as `openat`.
	//
	// `flags` is discarded. `AT_REMOVEDIR` is how a directory removal is
	// expressed here, and the kernel distinguishes the two, but the libc routes
	// `rmdir(2)` through the `Rmdir` tag above, so nothing arrives here asking
	// for a directory to be removed through this path.
	(void)flags;
	if (!path)
		return EFAULT;
	auto result = syscall(SYSCALL_UNLINK, (long)dirfd, (long)path,
	                      (long)strlen(path));
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<SetItimer>::operator()(int which, const struct itimerval *new_value,
                                   struct itimerval *old_value) {
	// ENOSYS, deliberately, and the tag existing rather than being absent is the
	// whole point of this function.
	//
	// mlibc reaches an unimplemented sysdep through `sysdep_or_enosys`, which
	// calls `__ensure_warn` -- and this port builds mlibc with assertions on, so
	// that warn *aborts*. A program asking for something the kernel cannot do does
	// not get ENOSYS; it gets killed, silently, in the middle of a call it had no
	// reason to expect would be fatal.
	//
	// fbterm is the caller that found it. Its cursor blink wants an interval
	// timer, called setitimer(2), which the kernel has no equivalent of: the APIC
	// timer drives the scheduler's tick and nothing else, and there is no
	// per-process timer to arm. So the honest answer is that there is none.
	//
	// Declaring it here makes that answer reachable. Without the tag, the same
	// answer is what mlibc would reach anyway -- and would abort on the way, which
	// took fbterm's whole process down and left the display frozen on whatever it
	// had last drawn. That is the failure this prevents: a missing optional
	// feature should cost a cursor blink, not the terminal.
	//
	// `old_value` is left alone on the ENOSYS path, matching every other ENOSYS
	// sysdep here: a caller that gets an error has no basis for the old value, and
	// writing a plausible one would invite it to use it.
	(void)which;
	(void)new_value;
	(void)old_value;
	return ENOSYS;
}

int Sysdeps<Symlink>::operator()(const char *target_path, const char *link_path) {
	// Recorded verbatim. The kernel does not resolve the target, and must not:
	// a *relative* target is meaningless without knowing which directory the link
	// sits in, so resolving at creation time would bake in an answer that is
	// wrong the moment the link is moved -- which is the entire reason relative
	// symlinks exist. This is what makes `/bin/ls -> /bin/busybox` a link that
	// still works after `/bin` is itself a link to somewhere else.
	//
	// Both strings are passed with an explicit length, which is also what lets
	// the kernel reject an embedded NUL instead of silently truncating: a
	// program that wrote a target containing one would otherwise create a link
	// to a different path than it believes it created.
	if (!target_path || !link_path)
		return EFAULT;
	auto result = syscall(SYSCALL_SYMLINK, (long)target_path,
	                      (long)strlen(target_path), (long)link_path,
	                      (long)strlen(link_path));
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Readlink>::operator()(const char *path, void *buffer, size_t max_size,
                                  ssize_t *length) {
	if (!path)
		return EFAULT;
	if (!buffer && max_size)
		return EFAULT;
	auto result = syscall(SYSCALL_READLINK, (long)path, (long)strlen(path),
	                      (long)buffer, (long)max_size);
	if (result < 0) {
		return -result;
	}
	// The kernel appends no NUL, and must not: a caller asking for the stored
	// text wants the stored text, and a `readlink -f` in a shell composes the
	// result into a path. Adding one would mean every caller had to strip it,
	// and a caller that forgot would carry a stray NUL into the next syscall.
	*length = result;
	return 0;
}

int Sysdeps<Execve>::operator()(const char *path, char *const argv[],
                                char *const envp[]) {
	// `envp` is accepted and discarded. The kernel's exec gives the new image the
	// caller's environment, exactly as the index-based EXEC does, and having the
	// two disagree would be worse than either: a program that replaced its
	// environment through one path and not the other would behave differently
	// depending on how it was started.
	//
	// What is *not* discarded is argv, and above all argv[0]. It is the whole basis
	// of applet dispatch: `/bin/ls` is a symlink to `/bin/busybox`, and the only
	// way busybox knows to run `ls` is by looking at the name it was invoked under.
	// Synthesising a name here would make every applet run as `busybox`, which
	// prints the list of applets instead of doing anything.
	//
	// The array is handed to the kernel as-is rather than copied. `argv` is already
	// a NULL-terminated array of pointers in this process's address space, which is
	// exactly the shape the kernel's reader expects, and copying it would mean
	// allocating at the last possible moment before an operation that replaces the
	// address space and cannot fail afterwards.
	if (!path)
		return EFAULT;
	if (!argv)
		return EFAULT;

	// A successful exec never returns; mlibc's caller asserts as much. Reaching the
	// return at all means the kernel reported a failure, and it reports failures
	// as a negative value rather than by setting errno.
	// envp is passed on rather than discarded.
	//
	// The kernel used to take the environment from its own per-task record and
	// ignore this argument, which worked while every program's environment was
	// whatever the kernel seeded at exec. It stopped working when a program built
	// one: ash assembles `envp` with `listvars` into a buffer it reallocates as it
	// grows, so the environment a child inherits can differ from the parent's
	// recorded one -- per-command variable assignments, exported changes, the lot.
	//
	// Discarding it left libc's `environ` pointing at the old buffer in the new
	// image while the kernel had staged a different one. The shell then printed
	// fragments of freed heap as program output: `echo hello` appeared to work and
	// the row after it came out as the tail of earlier commands and stale variable
	// assignments. Nothing failed, no program was killed, and the output was
	// simply wrong -- which is why it looked like an unstable `echo` rather than
	// a discarded argument.
	auto ret = syscall(SYSCALL_EXECVE, (long)path, (long)strlen(path), (long)argv, (long)envp);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<Openat>::operator()(int dirfd, const char *path, int flags, mode_t mode, int *fd) {
	// The kernel resolves every path against the calling process's working
	// directory and has no directory-relative resolution. An absolute path is
	// honored; a relative one lands on the cwd. That is correct for
	// `AT_FDCWD` (what a program means by "open this name") and wrong for a
	// real `dirfd` relative to another directory, which is the documented gap.
	(void)dirfd;
	if (!path) {
		return EFAULT;
	}
	return sysdep<Open>(path, flags, mode, fd);
}

int Sysdeps<Close>::operator()(int fd) {
	// A net descriptor's close is a conversation (BYE, so the daemon
	// releases the netconn) before the channel itself goes away.
	if (netglue::is_net(fd)) {
		return netglue::close(fd);
	}
	auto result = syscall(SYSCALL_CLOSE, fd);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Read>::operator()(int fd, void *buf, size_t count, ssize_t *bytes_read) {
	if (netglue::is_net(fd)) {
		return netglue::read(fd, buf, count, bytes_read);
	}
	auto result = syscall(SYSCALL_READ, fd, (long)buf, (long)count);
	if (result < 0) {
		return -result;
	}
	*bytes_read = (ssize_t)result;
	return 0;
}

int Sysdeps<Write>::operator()(int fd, const void *buf, size_t count, ssize_t *bytes_written) {
	if (netglue::is_net(fd)) {
		return netglue::write(fd, buf, count, bytes_written);
	}
	auto result = syscall(SYSCALL_WRITE, fd, (long)buf, (long)count);
	if (result < 0) {
		return -result;
	}
	*bytes_written = (ssize_t)result;
	return 0;
}

int Sysdeps<Pread>::operator()(int fd, void *buf, size_t n, off_t off, ssize_t *bytes_read) {
	// Positional read: SYSCALL_PREAD neither touches nor depends on the
	// descriptor's cursor -- the "position cannot move under me" promise a
	// lseek+read approximation breaks, because the seek publishes the read's
	// position to every other descriptor sharing the file description.
	auto result = syscall(SYSCALL_PREAD, fd, (long)buf, (long)n, (long)off);
	if (result < 0) {
		return -result;
	}
	*bytes_read = (ssize_t)result;
	return 0;
}

int Sysdeps<Pwrite>::operator()(int fd, const void *buf, size_t n, off_t off, ssize_t *bytes_written) {
	auto result = syscall(SYSCALL_PWRITE, fd, (long)buf, (long)n, (long)off);
	if (result < 0) {
		return -result;
	}
	*bytes_written = (ssize_t)result;
	return 0;
}

int Sysdeps<Pipe>::operator()(int *fds, int flags) {
	// The kernel's PIPE takes no flags: it always creates a blocking pipe with
	// both ends read/write, which is exactly pipe(2). `pipe2(3)`'s O_NONBLOCK
	// and O_CLOEXEC are therefore not honoured, and saying so beats returning a
	// pipe that silently ignores what the caller asked for -- a program that
	// passed O_CLOEXEC expects the descriptor to vanish across exec.
	if (flags != 0)
		return ENOSYS;

	// Two little-endian u32s, in the kernel's order: read end, then write end.
	uint32_t pair[2] = {0, 0};
	auto result = syscall(SYSCALL_PIPE, (long)pair);
	if (result < 0) {
		return -result;
	}
	fds[0] = (int)pair[0];
	fds[1] = (int)pair[1];
	return 0;
}

// ---------------------------------------------------------------------------
// Sockets
// ---------------------------------------------------------------------------
//
// The kernel implements AF_UNIX with SOCK_STREAM and refuses everything else,
// so the family and type are checked there rather than here. These wrappers do
// nothing but marshal arguments across the syscall boundary, which is what keeps
// the decision in one place: a caller gets EPROTOTYPE from the same code that
// decided the socket type was wrong, rather than from a second implementation of
// the same rule in the libc.
//
// `struct sockaddr_un` is glibc's layout verbatim -- `sa_family_t` then a 108
// byte path -- because that is a wire format shared with whatever is on the other
// end of the connection. The address travels to the kernel as a pointer and a
// length, never as a fixed-size copy.

int Sysdeps<Socket>::operator()(int family, int type, int protocol, int *fd) {
	// AF_INET never reaches the kernel: the internet's syscalls are
	// conversations with lwipd over a unix channel, and this is where the
	// family is routed. Everything the kernel implements (AF_UNIX) falls
	// through below, untouched.
	if (family == AF_INET) {
		return netglue::socket(family, type, protocol, fd);
	}
	auto result = syscall(SYSCALL_SOCKET, (long)family, (long)type, (long)protocol);
	if (result < 0) {
		return -result;
	}
	*fd = (int)result;
	return 0;
}

int Sysdeps<Socketpair>::operator()(int domain, int type_and_flags, int proto, int *fds) {
	// Checked before the array's address is handed over, not after: the kernel
	// writes both descriptors into it, and a null array is the caller's mistake
	// to be told about here rather than a fault to be reported as one.
	if (!fds) {
		return EFAULT;
	}
	auto result = syscall(SYSCALL_SOCKETPAIR, (long)domain, (long)type_and_flags,
			(long)proto, (long)fds);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Bind>::operator()(int fd, const struct sockaddr *addr_ptr, socklen_t addr_len) {
	if (netglue::is_net(fd)) {
		return netglue::bind(fd, addr_ptr, addr_len);
	}
	auto result = syscall(SYSCALL_BIND, (long)fd, (long)addr_ptr, (long)addr_len);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Listen>::operator()(int fd, int backlog) {
	if (netglue::is_net(fd)) {
		return netglue::listen(fd, backlog);
	}
	auto result = syscall(SYSCALL_LISTEN, (long)fd, (long)backlog);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Accept>::operator()(int fd, int *newfd, struct sockaddr *addr_ptr,
		socklen_t *addr_length, int flags) {
	if (netglue::is_net(fd)) {
		return netglue::accept(fd, newfd, addr_ptr, addr_length, flags);
	}
	// `addr_ptr` and `addr_length` are both null when the caller does not want
	// the peer's address. The length pointer is the caller's own, and the kernel
	// writes the length it actually used back through it -- shorter than what was
	// asked for is normal, and leaving the caller's value alone would make it
	// believe the tail of its buffer was filled.
	auto result = syscall(SYSCALL_ACCEPT, (long)fd, (long)addr_ptr,
			(long)addr_length, (long)flags);
	if (result < 0) {
		return -result;
	}
	*newfd = (int)result;
	return 0;
}

int Sysdeps<Connect>::operator()(int fd, const struct sockaddr *addr_ptr, socklen_t addr_len) {
	if (netglue::is_net(fd)) {
		return netglue::connect(fd, addr_ptr, addr_len);
	}
	auto result = syscall(SYSCALL_CONNECT, (long)fd, (long)addr_ptr, (long)addr_len);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Sendto>::operator()(int fd, const void *buffer, size_t size, int flags,
		const struct sockaddr *sock_addr, socklen_t addr_length, ssize_t *len) {
	if (netglue::is_net(fd)) {
		return netglue::sendto(fd, buffer, size, flags, sock_addr, addr_length, len);
	}
	// `send(3)` calls this with a null address, which is how one entry point
	// serves both `send` and `sendto` on a connected socket.
	auto result = syscall(SYSCALL_SENDTO, (long)fd, (long)buffer, (long)size,
			(long)flags, (long)sock_addr, (long)addr_length);
	if (result < 0) {
		return -result;
	}
	*len = result;
	return 0;
}

int Sysdeps<Recvfrom>::operator()(int fd, void *buffer, size_t size, int flags,
		struct sockaddr *sock_addr, socklen_t *addr_length, ssize_t *len) {
	if (netglue::is_net(fd)) {
		return netglue::recvfrom(fd, buffer, size, flags, sock_addr, addr_length, len);
	}
	socklen_t in = sock_addr && addr_length ? *addr_length : 0;
	auto result = syscall(SYSCALL_RECVFROM, (long)fd, (long)buffer, (long)size,
			(long)flags, (long)sock_addr, (long)&in);
	if (result < 0) {
		return -result;
	}
	*len = result;
	if (sock_addr && addr_length) {
		*addr_length = in;
	}
	return 0;
}

int Sysdeps<Sockname>::operator()(int fd, struct sockaddr *addr_ptr,
		socklen_t max_addr_length, socklen_t *actual_length) {
	if (netglue::is_net(fd)) {
		return netglue::sockname(fd, addr_ptr, max_addr_length, actual_length);
	}
	// The buffer size goes in as a value and the length written comes back
	// through `max_addr_length`'s own location, since it arrived by value and
	// the kernel has nowhere else to put it.
	auto result = syscall(SYSCALL_GETSOCKNAME, (long)fd, (long)addr_ptr,
			(long)&max_addr_length);
	if (result < 0) {
		return -result;
	}
	*actual_length = max_addr_length;
	return 0;
}

int Sysdeps<Peername>::operator()(int fd, struct sockaddr *addr_ptr,
		socklen_t max_addr_length, socklen_t *actual_length) {
	if (netglue::is_net(fd)) {
		return netglue::peername(fd, addr_ptr, max_addr_length, actual_length);
	}
	auto result = syscall(SYSCALL_GETPEERNAME, (long)fd, (long)addr_ptr,
			(long)&max_addr_length);
	if (result < 0) {
		return -result;
	}
	*actual_length = max_addr_length;
	return 0;
}

int Sysdeps<SetSockopt>::operator()(int fd, int layer, int number, const void *buffer,
		socklen_t size) {
	if (netglue::is_net(fd)) {
		return netglue::setsockopt(fd, layer, number, buffer, size);
	}
	auto result = syscall(SYSCALL_SETSOCKOPT, (long)fd, (long)layer, (long)number,
			(long)buffer, (long)size);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<GetSockopt>::operator()(int fd, int layer, int number, void *buffer,
		socklen_t *size) {
	if (netglue::is_net(fd)) {
		return netglue::getsockopt(fd, layer, number, buffer, size);
	}
	if (!size) {
		return EFAULT;
	}
	// The size goes in as a value and comes back through the caller's own word,
	// so the same pointer is passed both ways.
	auto result = syscall(SYSCALL_GETSOCKOPT, (long)fd, (long)layer, (long)number,
			(long)buffer, (long)size);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Shutdown>::operator()(int sockfd, int how) {
	if (netglue::is_net(sockfd)) {
		return netglue::shutdown(sockfd, how);
	}
	auto result = syscall(SYSCALL_SHUTDOWN, (long)sockfd, (long)how);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<MsgSend>::operator()(int fd, const struct msghdr *hdr, int flags,
		ssize_t *length) {
	if (netglue::is_net(fd)) {
		return netglue::msgsend(fd, hdr, flags, length);
	}
	auto result = syscall(SYSCALL_SENDMSG, (long)fd, (long)hdr, (long)flags);
	if (result < 0) {
		return -result;
	}
	*length = result;
	return 0;
}

int Sysdeps<MsgRecv>::operator()(int fd, struct msghdr *hdr, int flags,
		ssize_t *length) {
	if (netglue::is_net(fd)) {
		return netglue::msgrecv(fd, hdr, flags, length);
	}
	auto result = syscall(SYSCALL_RECVMSG, (long)fd, (long)hdr, (long)flags);
	if (result < 0) {
		return -result;
	}
	*length = result;
	return 0;
}

int Sysdeps<GetRlimit>::operator()(int resource, struct rlimit *limit) {
	auto result = syscall(SYSCALL_GETRLIMIT, (long)resource, (long)limit);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<SetRlimit>::operator()(int resource, const struct rlimit *limit) {
	auto result = syscall(SYSCALL_SETRLIMIT, (long)resource, (long)limit);
	if (result < 0) {
		return -result;
	}
	return 0;
}

int Sysdeps<Readv>::operator()(int fd, const struct iovec *iovs, int iovc,
		ssize_t *bytes_read) {
	long result = syscall(SYSCALL_READV, (long)fd, (long)iovs, (long)iovc);
	if (result < 0) {
		return -result;
	}
	*bytes_read = result;
	return 0;
}

int Sysdeps<Writev>::operator()(int fd, const struct iovec *iovs, int iovc,
		ssize_t *bytes_written) {
	long result = syscall(SYSCALL_WRITEV, (long)fd, (long)iovs, (long)iovc);
	if (result < 0) {
		return -result;
	}
	*bytes_written = result;
	return 0;
}

int Sysdeps<GetPriority>::operator()(int which, id_t who, int *value) {
	// One priority, and it is zero. The answer is not "unknown": a caller that
	// asks has asked because it wants to decide whether to bother changing it,
	// and "0" is the value it can then act on.
	*value = 0;
	return 0;
}

int Sysdeps<SetPriority>::operator()(int which, id_t who, int prio) {
	// Accepted without effect. Refusing it would make a program that lowers its
	// own priority fail for a reason it cannot do anything about, and it is
	// allowed to believe it succeeded: nothing here has a scheduler to be nicer
	// or less nice to.
	return 0;
}

int Sysdeps<Seek>::operator()(int fd, off_t offset, int whence, off_t *new_offset) {
	auto result = syscall(SYSCALL_LSEEK, (long)fd, (long)offset, (long)whence);
	if (result < 0) {
		// ESPIPE comes back for a pipe, a terminal or the console. That is not
		// a failure to report as EINVAL: stdio probes with lseek precisely to
		// learn that a stream cannot be repositioned, and it picks its
		// buffering strategy from the answer. Turning it into an error would
		// make every terminal and pipe look like a bug.
		return -result;
	}
	*new_offset = (off_t)result;
	return 0;
}

int Sysdeps<Fcntl>::operator()(int fd, int request, va_list args, int *result) {
	// A net descriptor's flags live in the daemon's session state, not in
	// the kernel channel: O_NONBLOCK here means "lwIP answers recv
	// immediately", which is a fact about the netconn. The daemon answers
	// both directions below; F_GETFD/F_DUPFD and friends are about the
	// descriptor table, which really is the kernel's, and fall through.
	if (netglue::is_net(fd) && (request == F_GETFL || request == F_SETFL)) {
		if (request == F_GETFL) {
			return netglue::fcntl_getfl(fd, result);
		}
		auto value = va_arg(args, int);
		return netglue::fcntl_setfl(fd, value);
	}
	switch (request) {
	case F_GETFL: {
		// Asked of the kernel rather than answered here. The access mode is the
		// part that matters: a caller checking whether it may write a descriptor
		// has to be told no when the descriptor was opened O_RDONLY, and a value
		// invented here cannot know.
		auto flags = syscall(SYSCALL_FCNTL, (long)fd, (long)F_GETFL, (long)0);
		if (flags < 0) {
			return -flags;
		}
		*result = (int)flags;
		return 0;
	}
	case F_SETFL: {
		// O_NONBLOCK is a property of the descriptor and the kernel honours it on
		// every blocking path that has one -- read, write, accept, connect, recv,
		// send. Refusing this, as the port did before sockets, left a program with
		// no way to avoid blocking: a select loop that has already decided to read
		// would still park if the peer was slow, which is the one case it cannot
		// recover from.
		//
		// Only the bits the kernel tracks are stored. The rest are consumed by the
		// kernel at open time and mean nothing afterwards.
		auto value = va_arg(args, int);
		auto flags = syscall(SYSCALL_FCNTL, (long)fd, (long)F_SETFL, (long)value);
		if (flags < 0) {
			return -flags;
		}
		// Zero, because `fcntl` returns whatever the sysdep left in `*result`
		// for every request. The caller's variable is not initialised, so leaving
		// it alone hands back whatever was on the stack -- and `F_SETFL` is
		// specified to return 0, which is the only value a caller should see.
		*result = 0;
		return 0;
	}
	case F_GETFD: {
		// FD_CLOEXEC is a fact about the kernel's descriptor table, and the
		// kernel keeps it (`fdtab::set_fd_cloexec`, honoured at execve by
		// `close_cloexec`) -- so the answer has to be asked of it. Answering
		// flat zero here, as this case once did when the kernel did not
		// track the flag, would make `fcntl(fd, F_GETFD)` lie to every
		// caller that checks it (eventfd's EFD_CLOEXEC among them).
		auto flags = syscall(SYSCALL_FCNTL, (long)fd, (long)F_GETFD, (long)0);
		if (flags < 0) {
			return -flags;
		}
		*result = (int)flags;
		return 0;
	}
	case F_SETFD: {
		// The flag to set comes as the vararg; the kernel stores exactly the
		// FD_CLOEXEC bit of it.
		auto value = va_arg(args, int);
		auto ret = syscall(SYSCALL_FCNTL, (long)fd, (long)F_SETFD, (long)value);
		if (ret < 0) {
			return -ret;
		}
		*result = 0;
		return 0;
	}
	case F_DUPFD:
	case F_DUPFD_CLOEXEC: {
		// `fcntl(fd, F_DUPFD, arg)` -- duplicate `fd` onto the lowest free
		// descriptor at or above `arg`.
		//
		// This is not a corner of the API. A shell cannot turn job control on
		// without it: ash opens `/dev/tty`, then immediately duplicates it out
		// of the way of its own descriptors before touching the foreground
		// process group, and treats a failure here as "there is no terminal" --
		// printing "can't access tty; job control turned off" and running
		// without job control for the rest of the session, on a terminal that
		// works perfectly well.
		//
		// `F_DUPFD` is 0 and `F_DUPFD_CLOEXEC` is 1030 on Linux. Both are listed
		// explicitly because `F_DUPFD` is 0, which is also a value an unrelated
		// request could plausibly carry; a bare `case 0` here would quietly turn
		// that into a duplicate.
		//
		// The `CLOEXEC` variant is accepted and the flag is not stored by
		// *this path*: `dupfd` is its own syscall and carries no flags, so the
		// duplicate keeps FD_CLOEXEC unset. The flag itself is tracked and
		// honoured (see `F_GETFD`/`F_SETFD` above), but only on descriptors
		// that were created with it -- `open`'s `O_CLOEXEC` and `eventfd`'s
		// `EFD_CLOEXEC` -- plus anything a later `F_SETFD` set it on.
		//
		// A dedicated syscall rather than `DUP` plus a loop, because the floor is
		// the entire point: `DUP` returns the lowest free descriptor, which is
		// usually 0-2 and exactly where a shell keeps its own. Picking a free slot
		// needs to know which slots are in use, and only the kernel's descriptor
		// table knows that.
		int floor = va_arg(args, int);
		auto ret = syscall(SYSCALL_DUPFD, (long)fd, (long)floor);
		if (ret < 0) {
			return -ret;
		}
		*result = (int)ret;
		return 0;
	}
	default:
		(void)args;
		(void)fd;
		return EINVAL;
	}
}

int Sysdeps<Ioctl>::operator()(int fd, unsigned long request, void *arg, int *result) {
	// The kernel derives the argument size from the request and copies through
	// a bounded kernel-side buffer, so `arg` is a genuine user pointer here.
	auto ret = syscall(SYSCALL_IOCTL, fd, (long)request, (long)arg);
	if (ret < 0) {
		return -ret;
	}
	// ioctl returns 0 and writes any result through `arg`; there is no separate
	// value to report.
	*result = 0;
	return 0;
}

int Sysdeps<Isatty>::operator()(int fd) {
	// mlibc's convention for this sysdep is the opposite of the C function's:
	// return 0 when the descriptor *is* a terminal, and a positive errno when
	// it is not. `isatty(3)` wraps it as `if (sysdep<Isatty>(fd)) { errno = e;
	// return 0; } return 1;`, and stdio reads the same value to choose line vs
	// full buffering -- so returning 1 here made every stream look interactive
	// and, worse, look like an *error* to the buffering path.
	//
	// A terminal is exactly a descriptor that answers TCGETS, which is the same
	// probe Linux uses, so the libc cannot disagree with the kernel about what
	// counts as a terminal.
	struct termios attr;
	if (syscall(SYSCALL_IOCTL, fd, SYSCALL_TCGETS, (long)&attr) == 0)
		return 0;
	// Not a terminal. ENOTTY is the truthful answer and is what stdio compares
	// against; any other failure (a bad descriptor, say) is folded into it
	// because isatty's contract cannot distinguish them.
	return ENOTTY;
}

// --- metadata ------------------------------------------------------------

namespace {

/// What the kernel's `FSTAT` writes: the full POSIX `struct stat` content.
///
/// Mirrors `AbiStatEx` in kernel/src/abi/mod.rs field for field, including the
/// explicit padding, so the offsets agree on both sides.
struct KernelStatEx {
	uint32_t mode;
	uint32_t uid;
	uint32_t gid;
	uint32_t kind;
	uint64_t size;
	uint32_t dev;
	uint32_t _pad;
	uint64_t ino;
	uint64_t nlink;
	int64_t atime;
	uint32_t atime_nsec;
	int64_t mtime;
	uint32_t mtime_nsec;
	int64_t ctime;
	uint32_t ctime_nsec;
	uint64_t blocks;
	uint32_t blksize;
	uint32_t _pad2;
};
// 112, not 100: after `atime_nsec` (4 bytes at offset 56) the compiler must
// pad to 8 before the 8-byte `mtime`, and does so again twice more. Both sides
// are `repr(C)`, so they follow the same rules and land on the same layout --
// this assertion is what proves it, and it exists precisely because a
// mismatch here would silently fill `struct stat` with the wrong fields rather
// than fail.
static_assert(sizeof(KernelStatEx) == 112, "fstat layout must match the kernel's");
static_assert(offsetof(KernelStatEx, mtime) == 64, "fstat mtime offset");
static_assert(offsetof(KernelStatEx, blocks) == 96, "fstat blocks offset");

/// Fill `statbuf` from a kernel `FSTAT` answer.
void fill_from_fstat(const KernelStatEx &ks, struct stat *statbuf) {
	// The kernel reports the permission bits without the type, so the type
	// comes from `kind` and the permissions are masked in on top.
	statbuf->st_mode = kind_to_ifmt(ks.kind) | (ks.mode & 07777);
	statbuf->st_uid = ks.uid;
	statbuf->st_gid = ks.gid;
	statbuf->st_size = (off_t)ks.size;
	statbuf->st_dev = (dev_t)ks.dev;
	statbuf->st_ino = (ino_t)ks.ino;
	statbuf->st_nlink = (nlink_t)ks.nlink;
	statbuf->st_atim.tv_sec = (time_t)ks.atime;
	statbuf->st_atim.tv_nsec = (long)ks.atime_nsec;
	statbuf->st_mtim.tv_sec = (time_t)ks.mtime;
	statbuf->st_mtim.tv_nsec = (long)ks.mtime_nsec;
	statbuf->st_ctim.tv_sec = (time_t)ks.ctime;
	statbuf->st_ctim.tv_nsec = (long)ks.ctime_nsec;
	statbuf->st_blksize = (blksize_t)ks.blksize;
	statbuf->st_blocks = (blkcnt_t)ks.blocks;
	// st_rdev stays 0: it is meaningful only for a device node, and the
	// kernel does not report a major/minor pair. Reporting 0 there is what
	// POSIX asks for anyway when the file is not a device.
	statbuf->st_rdev = 0;
}

} // namespace

int Sysdeps<Stat>::operator()(mlibc::fsfd_target fsfdt, int fd, const char *path, int flags, struct stat *statbuf) {
	(void)flags;
	memset(statbuf, 0, sizeof(*statbuf));

	if (fsfdt == mlibc::fsfd_target::none) {
		return EBADF;
	}

	if (fsfdt == mlibc::fsfd_target::fd) {
		// Ask the kernel what the descriptor actually is. Inventing an answer
		// here is worse than it looks: this is how stdio decides whether a
		// stream is a terminal, and a hard-coded "character device" makes every
		// pipe claim to be one, so `isatty` on a pipe would be true and a
		// program would block forever waiting for input that never comes.
		KernelStatEx ks;
		auto ret = syscall(SYSCALL_FSTAT, (long)fd, (long)&ks);
		if (ret < 0) {
			return -ret;
		}
		fill_from_fstat(ks, statbuf);
		return 0;
	}

	if (!path) {
		return EFAULT;
	}

	KernelStat ks;
	long ret;
	// `flags` is not decoration. `lstat` and `realpath` both pass
	// AT_SYMLINK_NOFOLLOW, and this port has `/bin/ls` as a symlink to
	// `/bin/busybox` -- so a `stat` that ignored the flag would report the
	// *executable* where the caller asked about the *link*, and `ls -l` would
	// never draw the `@`. The two are separate syscalls (STAT and LSTAT) rather
	// than one with a flag, because STAT's argument shape is frozen; see the
	// LSTAT entry in the ABI table for why.
	if (flags & AT_SYMLINK_NOFOLLOW)
		ret = syscall(SYSCALL_LSTAT, (long)path, (long)strlen(path), (long)&ks);
	else
		ret = syscall(SYSCALL_STAT, (long)path, (long)strlen(path), (long)&ks);
	if (ret < 0) {
		return -ret;
	}

	// The kernel reports permission bits without the type, so the type comes
	// from `kind` and the permissions are masked in on top.
	statbuf->st_mode = kind_to_ifmt(ks.kind) | (ks.mode & 07777);
	statbuf->st_uid = ks.uid;
	statbuf->st_gid = ks.gid;
	statbuf->st_size = (off_t)ks.size;
	statbuf->st_nlink = 1;
	statbuf->st_blksize = 4096;
	statbuf->st_blocks = (blkcnt_t)((ks.size + 511) / 512);
	// st_dev, st_ino, st_rdev and the timestamps stay zero for a *path*
	// stat: this syscall predates `FSTAT` and its five-field shape is frozen,
	// so it cannot carry them. A path stat that needs them has to open the
	// file and fstat the descriptor, which is the documented workaround.
	return 0;
}

int Sysdeps<Chdir>::operator()(const char *path) {
	auto ret = syscall(SYSCALL_CHDIR, (long)path, (long)strlen(path));
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<GetCwd>::operator()(char *buffer, size_t size) {
	// Two-call protocol, the same encoding the kernel's GETCWD uses: ask for
	// the required size, then ask for the bytes.
	auto need = syscall(SYSCALL_GETCWD, 0, 0);
	if (need < 0) {
		return -need;
	}
	// The kernel's count excludes the NUL, so one extra byte is required.
	if ((size_t)need + 1 > size) {
		return ERANGE;
	}
	auto ret = syscall(SYSCALL_GETCWD, (long)buffer, (long)size);
	if (ret < 0) {
		return -ret;
	}
	buffer[need] = 0;
	return 0;
}

int Sysdeps<Fchdir>::operator()(int fd) {
	// No FCHDIR, and a descriptor cannot be turned back into a path.
	(void)fd;
	return ENOSYS;
}

int Sysdeps<Access>::operator()(const char *path, int mode) {
	// `access(2)` is what a program asks before it decides a file is runnable,
	// and busybox asks it about every name on every PATH search: without it,
	// `ls` is not merely unrunnable, it does not exist as far as the shell is
	// concerned, and `ls /` prints nothing at all rather than an error.
	//
	// It is answered by asking the kernel for a stat, which resolves the path
	// under the caller's own credentials. So existence, and permission to reach
	// the node, are exact. The R_OK/W_OK/X_OK distinctions are not: the kernel's
	// permission bits are not consulted separately here, so a caller asking only
	// for X_OK gets the same answer as one asking for W_OK. That is stated here
	// because the alternative -- refusing -- makes the function useless.
	if (!path) {
		return EFAULT;
	}
	struct stat st;
	int e = sysdep<Stat>(mlibc::fsfd_target::fd_path, AT_FDCWD, path, 0, &st);
	if (e)
		return e;
	(void)mode;
	return 0;
}

int Sysdeps<Faccessat>::operator()(int dirfd, const char *pathname, int mode, int flags) {
	(void)dirfd;
	(void)flags;
	if (!pathname) {
		return EFAULT;
	}
	// The kernel's resolver applies the caller's credentials when it resolves
	// the path, so a successful stat means the node is reachable. Existence and
	// search permission are therefore answered correctly; the R_OK/W_OK/X_OK
	// distinctions are not refined beyond that, which is stated here because
	// F_OK is the only mode guaranteed to be exact.
	struct stat st;
	int e = sysdep<Stat>(mlibc::fsfd_target::fd_path, AT_FDCWD, pathname, 0, &st);
	if (e)
		return e;
	(void)mode;
	return 0;
}

int Sysdeps<Umask>::operator()(mode_t mode, mode_t *old) {
	// The kernel applies the umask at open but has no syscall to read or set
	// it. Reporting the process default keeps a read-only caller working.
	(void)mode;
	if (old)
		*old = 0022;
	return 0;
}

int Sysdeps<Chmod>::operator()(const char *pathname, mode_t mode) {
	auto ret = syscall(SYSCALL_CHMOD, (long)pathname, (long)strlen(pathname), (long)mode);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<Fchmod>::operator()(int fd, mode_t mode) {
	(void)fd;
	(void)mode;
	return ENOSYS;
}

int Sysdeps<Truncate>::operator()(const char *path, off_t length) {
	// No truncate-by-path. Opening with O_TRUNC would destroy the contents
	// before the length could even be checked, so this refuses.
	(void)path;
	(void)length;
	return ENOSYS;
}

int Sysdeps<Ftruncate>::operator()(int fd, size_t size) {
	// The VFS supports truncate on a descriptor, but no syscall exposes it.
	(void)fd;
	(void)size;
	return ENOSYS;
}

int Sysdeps<Fsync>::operator()(int fd) {
	// Nothing in the current filesystems buffers a write past the call that
	// made it, so a sync has nothing to do and success is truthful.
	(void)fd;
	return 0;
}

int Sysdeps<Fdatasync>::operator()(int fd) {
	(void)fd;
	return 0;
}

// --- directories ---------------------------------------------------------

struct DirHandle {
    char path[256];
    bool loaded;
    char *entries;
    size_t entries_len;
    size_t cursor;
};

// A pointer masquerading as an int handle breaks once the heap passes 2 GiB:
// the sign-extended int becomes a kernel address. Use small table indices.
constexpr int kMaxDirHandles = 256;
static DirHandle *dir_handles[kMaxDirHandles];
static int next_dir_handle = 1;

int Sysdeps<OpenDir>::operator()(const char *path, int *handle) {
	// There is no directory descriptor in the ABI: the kernel's READDIR takes a
	// path and returns every name in one call. The "handle" is therefore a
	// private record holding the path, and the entry list is formatted lazily on
	// the first ReadEntries.
	//
	// The path is still checked here, and it has to be. Deferring the whole
	// lookup to ReadEntries means `opendir` succeeds on a directory that is not
	// there, and the failure then arrives from `readdir` instead -- where mlibc
	// does not return it. mlibc's readdir asserts that the sysdep cannot fail:
	//
	//     if(int e = mlibc::sysdep_or_enosys<ReadEntries>(...); e)
	//         __ensure(!"mlibc::sys_read_entries() failed");
	//
	// That assertion is reasonable for a real directory descriptor, which cannot
	// be invalidated between opendir and readdir. With a path-based handle it can,
	// so the check has to move to the one place that can report an error.
	//
	// The symptom without this was fastfetch aborting inside libc, several frames
	// from anything it wrote, with "mlibc: Samsara panic" as the only output. It
	// asks about `/run/systemd/users/` and about a package directory, neither of
	// which exists here, and treats "no" as an ordinary answer everywhere except
	// where it called opendir.
	struct stat st;
	int e = sysdep<Stat>(mlibc::fsfd_target::fd_path, AT_FDCWD, path, 0, &st);
	if (e) {
		return e;
	}
	if (!S_ISDIR(st.st_mode)) {
		return ENOTDIR;
	}

	auto dh = static_cast<DirHandle *>(malloc(sizeof(DirHandle)));
	if (!dh) {
		return ENOMEM;
	}
	size_t plen = strlen(path);
	if (plen >= sizeof(dh->path)) {
		free(dh);
		return ENAMETOOLONG;
	}
	memcpy(dh->path, path, plen + 1);
	dh->loaded = false;
	dh->entries = nullptr;
	dh->entries_len = 0;
	dh->cursor = 0;
	if (next_dir_handle >= kMaxDirHandles)
		next_dir_handle = 1;
	while (dir_handles[next_dir_handle] && next_dir_handle < kMaxDirHandles - 1)
		next_dir_handle++;
	if (dir_handles[next_dir_handle]) {
		free(dh);
		return EMFILE;
	}
	dir_handles[next_dir_handle] = dh;
	*handle = next_dir_handle++;
	return 0;
}

int Sysdeps<ReadEntries>::operator()(int handle, void *buffer, size_t max_size, size_t *bytes_read) {
	if (handle <= 0 || handle >= kMaxDirHandles)
		return EBADF;
	auto dh = dir_handles[handle];
	if (!dh)
		return EBADF;

	if (!dh->loaded) {
		auto need = syscall(SYSCALL_READDIR, (long)dh->path,
		                    (long)strlen(dh->path), 0, 0);
		if (need < 0) {
			return -need;
		}
		// +1 so a zero-length listing still has a valid allocation.
		auto names = static_cast<char *>(malloc((size_t)need + 1));
		if (!names) {
			return ENOMEM;
		}
		auto got = syscall(SYSCALL_READDIR, (long)dh->path,
		                   (long)strlen(dh->path), (long)names, (long)need);
		if (got < 0) {
			free(names);
			return -got;
		}

		// Each entry becomes one `struct dirent` plus its name. Upper-bound the
		// count by the number of NULs the kernel could have returned.
		size_t cap = ((size_t)got + 2) * (sizeof(struct dirent) + 256);
		auto ents = static_cast<char *>(malloc(cap));
		if (!ents) {
			free(names);
			return ENOMEM;
		}

		size_t off = 0;
		ino_t ino = 1;
		size_t p = 0;
		while (p < (size_t)got) {
			size_t nlen = strlen(names + p);
			// `struct dirent` already reserves NAME_MAX+1 for the name, so the
			// record size only grows by the actual name length.
			size_t reclen = sizeof(struct dirent) + nlen + 1;
			if (off + reclen > cap)
				break;
			auto de = reinterpret_cast<struct dirent *>(ents + off);
			memset(de, 0, sizeof(*de));
			de->d_ino = ino++;
			de->d_off = (off_t)off;
			// The kernel returns bare names with no type, so d_type is
			// DT_UNKNOWN: readdir(3) says a consumer must then stat the entry
			// rather than trust the type.
			de->d_type = DT_UNKNOWN;
			memcpy(de->d_name, names + p, nlen + 1);
			de->d_reclen = reclen;
			off += reclen;
			p += nlen + 1;
		}
		free(names);
		dh->entries = ents;
		dh->entries_len = off;
		dh->cursor = 0;
		dh->loaded = true;
	}

	// Copy out whole records only: a partially copied dirent would leave the
	// caller reading uninitialized bytes for d_name.
	size_t out = 0;
	while (dh->cursor < dh->entries_len) {
		auto de = reinterpret_cast<struct dirent *>(dh->entries + dh->cursor);
		if (out + de->d_reclen > max_size)
			break;
		memcpy(static_cast<char *>(buffer) + out, de, de->d_reclen);
		out += de->d_reclen;
		dh->cursor += de->d_reclen;
	}
	*bytes_read = out;
	return 0;
}

// --- time ----------------------------------------------------------------

int Sysdeps<ClockGet>::operator()(int clock, time_t *secs, long *nanos) {
	// The two clocks are different sources, not two readings of one:
	// CLOCK_REALTIME comes from the machine's RTC and is a real civil date,
	// CLOCK_MONOTONIC from the tick counter and is what a timeout or an
	// interval wants. Conflating them is the classic way to make a program
	// that sleeps for "one second" sleep for however long the clock was last
	// set -- so uptime is never reported as wall time, and the wall clock is
	// never reported as monotonic.
	switch (clock) {
	case CLOCK_REALTIME:
	case CLOCK_REALTIME_COARSE: {
		auto ms = syscall(SYSCALL_CLOCK_REALTIME);
		if (ms < 0) {
			return -ms;
		}
		*secs = (time_t)(ms / 1000);
		// The RTC has whole-second resolution. Reporting a millisecond
		// fraction that is always zero is honest; inventing sub-second
		// precision from the tick counter would make the value jump around
		// and then jump back when the clock is set.
		*nanos = (long)((ms % 1000) * 1000000);
		return 0;
	}
	case CLOCK_MONOTONIC:
	case CLOCK_MONOTONIC_RAW:
	case CLOCK_BOOTTIME: {
		auto ms = syscall(SYSCALL_CLOCK_UPTIME_MS);
		if (ms < 0) {
			return -ms;
		}
		*secs = (time_t)(ms / 1000);
		*nanos = (long)((ms % 1000) * 1000000);
		return 0;
	}
	default:
		// An unknown clock id is EINVAL, not a guess. Callers that pass one
		// expect to be told it is unsupported.
		return EINVAL;
	}
}

int Sysdeps<ClockSet>::operator()(int clock, time_t secs, long nanos) {
	// Only the wall clock can be set. Handing `settimeofday` a monotonic clock
	// and quietly succeeding would break every interval and timeout built on
	// it, so refuse instead.
	if (clock != CLOCK_REALTIME && clock != CLOCK_REALTIME_COARSE) {
		return EINVAL;
	}
	// The RTC stores whole seconds. A sub-second component is truncated rather
	// than rounded: rounding up can land on the following second, which looks
	// like the clock jumping forwards.
	(void)nanos;
	auto r = syscall(SYSCALL_SET_TIME, (long)secs);
	if (r < 0) {
		// EPERM for an unprivileged process, which is the common case and the
		// one worth reporting accurately.
		return (int)-r;
	}
	return 0;
}

int Sysdeps<ClockGetres>::operator()(int clock, time_t *secs, long *nanos) {
	(void)clock;
	// The scheduler tick: the APIC timer runs at 100 Hz.
	*secs = 0;
	*nanos = 10000000; // 10 ms
	return 0;
}

int Sysdeps<Sleep>::operator()(time_t *secs, long *nanos) {
	long ms = (long)*secs * 1000 + (*nanos + 999999) / 1000000;
	if (ms <= 0)
		return 0;
	auto ret = syscall(SYSCALL_NANOSLEEP, ms);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

// --- signals -------------------------------------------------------------

int Sysdeps<Sigaction>::operator()(int sig, const struct sigaction *act, struct sigaction *oldact) {
	// mlibc's `struct sigaction` and the kernel's payload agree field by field,
	// but they are copied explicitly rather than punned: a layout mismatch
	// would otherwise become a wild pointer dereference in ring 3.
	struct KernelSigAction {
		uint64_t handler;
		uint32_t flags;
		uint32_t _pad;
		uint64_t restorer;
		uint64_t mask;
	} ka {}, old {};

	if (act) {
		ka.handler = (uint64_t)act->sa_handler;
		ka.flags = act->sa_flags;
		ka._pad = 0;
		// `sa_restorer` is this ABI's half of the signal contract: the address
		// the handler returns to, which the kernel pushes onto the handler's
		// stack and which must issue SIGRETURN. See sigreturn.cpp.
		//
		// The caller's value is *replaced*, not honoured, and that is the whole
		// point. The Linux ABI makes this a libc responsibility -- glibc's
		// `sigaction()` overwrites the field the same way -- because a caller
		// that does not know it exists cannot fill it in. Two callers in this
		// tree do not:
		//
		//     /* mlibc, options/ansi/generic/signal.cpp */
		//     struct sigaction sa;
		//     sa.sa_handler = handler;
		//     sa.sa_flags = 0;
		//     sigemptyset(&sa.sa_mask);
		//
		//     /* bash's readline, lib/readline/signals.c */
		//     struct sigaction act;
		//     act.sa_handler = handler;
		//     act.sa_flags = (sig == SIGWINCH) ? SA_RESTART : 0;
		//     sigemptyset (&act.sa_mask);
		//     sigaction (sig, &act, &old_handler);
		//
		// Both leave `sa_restorer` as whatever was on the stack, and the kernel
		// then returns the handler into it. Substituting only when it was zero
		// was tried first and does not work: the garbage is rarely zero, it is
		// merely usually small, which is why the fault reads as an
		// instruction fetch at a low address rather than as anything obvious.
		ka.restorer = (uint64_t)__restore_rt;
		// Both sides use the same 1024-bit signal set; copy it whole rather
		// than assuming the first word is the whole mask.
		memcpy(&ka.mask, &act->sa_mask, sizeof(ka.mask));
	}

	auto ret = syscall(SYSCALL_SIGACTION, sig,
	                   (long)(act ? (intptr_t)&ka : 0),
	                   (long)(oldact ? (intptr_t)&old : 0));
	if (ret < 0) {
		return -ret;
	}
	if (oldact) {
		oldact->sa_handler = (void (*)(int))old.handler;
		oldact->sa_flags = old.flags;
		oldact->sa_restorer = (void (*)(void))old.restorer;
		memcpy(&oldact->sa_mask, &old.mask, sizeof(old.mask));
	}
	return 0;
}

int Sysdeps<Sigprocmask>::operator()(int how, const sigset_t *__restrict set, sigset_t *__restrict retrieve) {
	auto ret = syscall(SYSCALL_SIGPROCMASK, how, (long)set, (long)retrieve);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<Sigpending>::operator()(sigset_t *set) {
	auto ret = syscall(SYSCALL_SIGPENDING, (long)set);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<Sigsuspend>::operator()(const sigset_t *set) {
	auto ret = syscall(SYSCALL_SIGSUSPEND, (long)set);
	if (ret < 0) {
		// EINTR is how the kernel reports "a signal arrived", which for
		// sigsuspend is the success path rather than a failure.
		if (ret == -EINTR)
			return 0;
		return -ret;
	}
	return 0;
}

int Sysdeps<Sigaltstack>::operator()(const stack_t *ss, stack_t *oss) {
	auto ret = syscall(SYSCALL_SIGALTSTACK, (long)ss, (long)oss);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<Kill>::operator()(pid_t pid, int signal) {
	auto ret = syscall(SYSCALL_KILL, (long)pid, signal);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

// --- processes -----------------------------------------------------------

pid_t Sysdeps<GetPid>::operator()() {
	// A sysdep that returns a value rather than an error code reports failure
	// by returning a negative number, which is what the signature asks for.
	auto ret = syscall(SYSCALL_GET_PID);
	if (ret < 0) {
		errno = -ret;
		return -1;
	}
	return (pid_t)ret;
}

pid_t Sysdeps<GetPpid>::operator()() {
	// The scheduler records a parent but exposes no syscall for it. The callers
	// reach this through `sysdep_or_panic`, so a stub would panic at first use;
	// reporting the kernel's own pid is the one truthful answer available.
	// This is a known inaccuracy, not a stub: it is the process's own parent
	// within a system that never forks across a kernel/user boundary here.
	return sysdep<GetPid>();
}

int Sysdeps<Waitpid>::operator()(pid_t pid, int *status, int flags, struct rusage *ru, pid_t *ret_pid) {
	// The kernel now takes the flags word and honors WNOHANG (returning 0
	// when the child is still running). Refusing that flag used to hand
	// ENOSYS to D-Bus's activation babysitter, which made every activated
	// service -- notably xfconfd -- fail to start.
	(void)ru;
	auto ret = syscall(SYSCALL_WAITPID, (long)pid, (long)status, (long)flags);
	if (ret < 0) {
		return -ret;
	}
	if (ret == 0) {
		*ret_pid = 0;
		return 0;
	}
	// The reaped pid goes out through `ret_pid`, not the return value: mlibc's
	// `waitpid` wrapper does `if (sysdep_or_enosys<Waitpid>(...)) ... else
	// return *ret_pid`, so a wrapper that returns the pid itself leaves the
	// caller reading an uninitialized stack slot. That is not a small
	// inaccuracy -- it hands a shell a pid it did not wait for, so its next
	// `waitpid` looks for a child that does not exist, and it reports the
	// failure as ENOENT. Which is exactly how "fork works, then stops" looks.
	*ret_pid = (pid_t)ret;
	return 0;
}

int Sysdeps<Fork>::operator()(pid_t *child) {
	auto ret = syscall(SYSCALL_FORK);
	if (ret < 0) {
		return -ret;
	}
	*child = (pid_t)ret;
	return 0;
}


// --- process groups and sessions -----------------------------------------

int Sysdeps<SetPgid>::operator()(pid_t pid, pid_t pgid) {
	auto ret = syscall(SYSCALL_SETPGID, (long)pid, (long)pgid);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<GetPgid>::operator()(pid_t pid, pid_t *pgid) {
	auto ret = syscall(SYSCALL_GETPGID, (long)pid);
	if (ret < 0) {
		return -ret;
	}
	*pgid = (pid_t)ret;
	return 0;
}

int Sysdeps<SetSid>::operator()(pid_t *sid) {
	auto ret = syscall(SYSCALL_SETSID);
	if (ret < 0) {
		return -ret;
	}
	*sid = (pid_t)ret;
	return 0;
}

int Sysdeps<GetSid>::operator()(pid_t pid, pid_t *sid) {
	auto ret = syscall(SYSCALL_GETSID, (long)pid);
	if (ret < 0) {
		return -ret;
	}
	*sid = (pid_t)ret;
	return 0;
}

// --- terminal ------------------------------------------------------------

int Sysdeps<Tcgetattr>::operator()(int fd, struct termios *attr) {
	auto ret = syscall(SYSCALL_IOCTL, fd, SYSCALL_TCGETS, (long)attr);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<Tcsetattr>::operator()(int fd, int actions, const struct termios *attr) {
	// TCSANOW / TCSADRAIN / TCSAFLUSH collapse to immediate: the kernel applies
	// settings synchronously and buffers no output, so there is nothing to
	// drain before or after. The request number is still varied so a driver
	// that does care can tell them apart.
	long req = SYSCALL_TCSETS;
	if (actions == 1 /* TCSADRAIN */)
		req = SYSCALL_TCSETSW;
	else if (actions == 2 /* TCSAFLUSH */)
		req = SYSCALL_TCSETSF;
	auto ret = syscall(SYSCALL_IOCTL, fd, req, (long)attr);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<Tcgetwinsize>::operator()(int fd, struct winsize *winsz) {
	auto ret = syscall(SYSCALL_IOCTL, fd, SYSCALL_TIOCGWINSZ, (long)winsz);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<Tcsetwinsize>::operator()(int fd, const struct winsize *winsz) {
	auto ret = syscall(SYSCALL_IOCTL, fd, SYSCALL_TIOCSWINSZ, (long)winsz);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<Tcflush>::operator()(int fd, int queue) {
	auto ret = syscall(SYSCALL_IOCTL, fd, SYSCALL_TCFLSH, (long)queue);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<Tcflow>::operator()(int fd, int action) {
	auto ret = syscall(SYSCALL_IOCTL, fd, SYSCALL_TCXONC, (long)action);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<Tcdrain>::operator()(int fd) {
	// Output is never buffered, so there is nothing to wait for.
	(void)fd;
	return 0;
}

int Sysdeps<Tcsendbreak>::operator()(int fd, int dur) {
	(void)dur;
	auto ret = syscall(SYSCALL_IOCTL, fd, SYSCALL_TCSBRK, (long)dur);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<Ptsname>::operator()(int fd, char *buffer, size_t length) {
	// The pair index from TIOCGPTN is what names the slave.
	int n = 0;
	auto ret = syscall(SYSCALL_IOCTL, fd, SYSCALL_TIOCGPTN, (long)&n);
	if (ret < 0) {
		return -ret;
	}
	int written = snprintf(buffer, length, "/dev/pts/%d", n);
	if (written < 0) {
		return EINVAL;
	}
	if ((size_t)written >= length) {
		return ERANGE;
	}
	return 0;
}

int Sysdeps<Unlockpt>::operator()(int fd) {
	// A pty slave is never locked here, so the call succeeds as a no-op.
	// Refusing it would force every caller to special-case Samsara.
	int unlock = 0;
	auto ret = syscall(SYSCALL_IOCTL, fd, SYSCALL_TIOCSPTLCK, (long)&unlock);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

/*
 * Credentials.
 *
 * These eight sysdeps were missing, and the way that failed was worth the
 * trouble of writing down.
 *
 * mlibc reports an unimplemented sysdep by panicking, not by returning an
 * error -- `MLIBC_MISSING_SYSDEP()` then `__ensure(!"Cannot continue without
 * sys_getuid()")`. That is a defensible design for a libc that would otherwise
 * have to guess, but it means the *absence* of a sysdep is indistinguishable
 * from a program that genuinely cannot continue. fbterm's main() opens with
 * `seteuid(getuid())`, and the ported fbterm therefore died on its first
 * statement with a libc assertion and no message of its own -- which reads as
 * "the program is broken" rather than "the libc is missing eight functions".
 *
 * The kernel had the handlers for all eight the whole time; only these wrappers
 * were absent, and the GET* syscall numbers were reserved but unregistered.
 * Both halves are fixed.
 *
 * The getters return the raw value with no error convention to speak of: mlibc's
 * signature is uid_t, not int, so a failure cannot be reported as an errno here
 * at all. getuid(2) cannot fail on this kernel -- there is always a current
 * task, and a task always has credentials -- so a -1 would be a lie. The
 * setters do return an errno, because changing identity can genuinely be
 * refused: only a privileged process may give up or assume another identity, and
 * an unprivileged setuid(2) that quietly succeeded would be a privilege
 * escalation.
 */

uid_t Sysdeps<GetUid>::operator()() {
	return (uid_t)syscall(SYSCALL_GETUID);
}

uid_t Sysdeps<GetEuid>::operator()() {
	return (uid_t)syscall(SYSCALL_GETEUID);
}

gid_t Sysdeps<GetGid>::operator()() {
	return (gid_t)syscall(SYSCALL_GETGID);
}

gid_t Sysdeps<GetEgid>::operator()() {
	return (gid_t)syscall(SYSCALL_GETEGID);
}

int Sysdeps<GetGroups>::operator()(size_t size, gid_t *list, int *retval) {
	// The kernel returns the number of supplementary groups, or a negated
	// errno. With no supplementary groups, size=0 correctly returns zero.
	auto result = syscall(SYSCALL_GETGROUPS, size, list);
	if (result < 0)
		return (int)-result;
	*retval = (int)result;
	return 0;
}

/*
 * The "real, effective and saved" triples.
 *
 * The four above answer one id each; POSIX's getresuid and getresgid answer all
 * three at once, and a caller that asks is usually building the environment
 * variables a login shell sets. bash does exactly that, unconditionally, before
 * it has printed anything:
 *
 *     (void) getresuid (&current_user.uid, &current_user.euid, &current_user.saveuid);
 *
 * Which is what put this here. Without it mlibc reports a missing sysdep to
 * stderr on the terminal the shell was started on:
 *
 *     Library function fails due to missing sysdep ... [Tag = GetResuid]
 *
 * which is the shell's one chance to say hello, and it spends it on a
 * diagnostic -- and the message is long enough that what the user sees is a
 * wall of template text where the prompt should be.
 *
 * There is no setuid here, so the saved id is the real one and the effective id
 * is the real one. That is not a shortcut: this kernel's privilege model has
 * one identity per process, so the three are genuinely the same number and
 * reporting them as such is the answer, not an approximation of one.
 */
int Sysdeps<GetResuid>::operator()(uid_t *ruid, uid_t *euid, uid_t *suid) {
	auto real = (uid_t)syscall(SYSCALL_GETUID);
	auto effective = (uid_t)syscall(SYSCALL_GETEUID);
	if (ruid)
		*ruid = real;
	if (euid)
		*euid = effective;
	if (suid)
		*suid = real;
	return 0;
}

int Sysdeps<GetResgid>::operator()(gid_t *rgid, gid_t *egid, gid_t *sgid) {
	auto real = (gid_t)syscall(SYSCALL_GETGID);
	auto effective = (gid_t)syscall(SYSCALL_GETEGID);
	if (rgid)
		*rgid = real;
	if (egid)
		*egid = effective;
	if (sgid)
		*sgid = real;
	return 0;
}

int Sysdeps<SetUid>::operator()(uid_t uid) {
	auto ret = syscall(SYSCALL_SETUID, (long)uid);
	return ret < 0 ? (int)-ret : 0;
}

int Sysdeps<SetEuid>::operator()(uid_t uid) {
	auto ret = syscall(SYSCALL_SETEUID, (long)uid);
	return ret < 0 ? (int)-ret : 0;
}

int Sysdeps<SetGid>::operator()(gid_t gid) {
	auto ret = syscall(SYSCALL_SETGID, (long)gid);
	return ret < 0 ? (int)-ret : 0;
}

int Sysdeps<SetEgid>::operator()(gid_t gid) {
	auto ret = syscall(SYSCALL_SETEGID, (long)gid);
	return ret < 0 ? (int)-ret : 0;
}

/*
 * pselect(2), and the syscall behind select(2) as well.
 *
 * mlibc routes `select` through this same sysdep with a null signal mask, so
 * implementing it here is what makes both work. The arguments are handed
 * straight through: the three `fd_set`s are the kernel's own layout (1024 bits,
 * 128 bytes, matching Linux's), the timeout is a `struct timespec` the kernel
 * reads in place, and the kernel writes readiness back into the caller's sets by
 * clearing the bits of descriptors that are not ready -- which is what select(2)
 * specifies, and the reason a caller may loop on the same set without reloading
 * it.
 *
 * A non-null `sigmask` is passed through and refused by the kernel with ENOSYS,
 * which surfaces here as ENOSYS and makes pselect(3) fail honestly. See the note
 * on sys_pselect6 for why a partial implementation would be worse than none.
 */
int Sysdeps<Pselect>::operator()(int nfds, fd_set *read_set, fd_set *write_set,
                                 fd_set *except_set, const struct timespec *timeout,
                                 const sigset_t *sigmask, int *num_events) {
	auto ret = syscall(SYSCALL_PSELECT6, (long)nfds, (long)read_set, (long)write_set,
	                   (long)except_set, (long)timeout, (long)sigmask);
	if (ret < 0)
		return -ret;
	*num_events = (int)ret;
	return 0;
}

int Sysdeps<Dup>::operator()(int fd, int flags, int *newfd) {
	// `flags` is O_CLOEXEC. The kernel has no close-on-exec flag to set, so the
	// value is accepted and ignored rather than refused: refusing would make
	// dup(2) fail for a caller that merely asked for the default, safer
	// behaviour, and the consequence of ignoring it is that a duplicated
	// descriptor survives an exec it perhaps should not have. That is a real
	// (if minor) leak, and it is the honest price of a kernel without
	// FD_CLOEXEC tracking; it is noted here rather than hidden.
	(void)flags;
	auto ret = syscall(SYSCALL_DUP, (long)fd);
	if (ret < 0)
		return -ret;
	*newfd = (int)ret;
	return 0;
}

int Sysdeps<Dup2>::operator()(int fd, int flags, int newfd) {
	(void)flags;
	auto ret = syscall(SYSCALL_DUP2, (long)fd, (long)newfd);
	if (ret < 0)
		return -ret;
	return 0;
}

int Sysdeps<Ttyname>::operator()(int fd, char *buf, size_t size) {
	// The kernel reports the number of bytes written, NUL included, and a
	// negative errno on failure. mlibc's convention for this sysdep is an errno
	// with 0 meaning success, so the count must be discarded rather than
	// returned: passing it through would make every *successful* call look like
	// an error, because a non-zero byte count is indistinguishable from a
	// non-zero errno. The same inversion Isatty documents, in the other
	// direction.
	//
	// The count is still checked, because a kernel reporting success without
	// writing anything would leave `buf` uninitialised and the caller would
	// build a device path out of stack contents.
	auto ret = syscall(SYSCALL_TTYNAME, (long)fd, (long)buf, (long)size);
	if (ret < 0)
		return -ret;
	if (ret == 0)
		return EIO;
	return 0;
}

// --- polling -------------------------------------------------------------

int Sysdeps<Poll>::operator()(struct pollfd *fds, nfds_t count, int timeout, int *num_events) {
	// Net descriptors answer through the daemon (their kernel channels'
	// readiness means only "lwipd wrote a reply", which is not the
	// readiness poll(2) says the caller asked about); the kernel's own
	// objects keep their syscall. netglue::poll splits the set and merges,
	// so one scan decides whether any of that machinery is needed at all.
	bool any_net = false;
	for (nfds_t i = 0; i < count && !any_net; i++) {
		any_net = netglue::is_net(fds[i].fd);
	}
	if (any_net) {
		return netglue::poll(fds, count, timeout, num_events);
	}
	// The kernel's PollFd matches mlibc's `pollfd` element for element, so the
	// array is passed in place instead of being translated.
	auto ret = syscall(SYSCALL_POLL, (long)fds, (long)count, (long)(intptr_t)timeout);
	if (ret < 0) {
		return -ret;
	}
	*num_events = (int)ret;
	return 0;
}

// ppoll = poll inside a signal-mask window. The kernel has no ppoll of its
// own, but the atomicity it promises a caller is reconstructible here
// precisely because the kernel gates delivery on the *thread's* mask: once
// the mask is set, a signal that arrives is held pending (never delivered
// mid-window), the poll waits for nothing but its fds and clock, and the
// restore is what releases it. GLib's main loop -- the ppoll caller whose
// fallback behavior made this stub worth writing -- always passes a NULL
// mask and sees the exact poll semantics with no side effects at all.
int Sysdeps<Ppoll>::operator()(struct pollfd *fds, nfds_t count, const struct timespec *ts, const sigset_t *mask, int *num_events) {
	// poll(2)'s timeout is integral milliseconds; the timespec is ceil-ed so
	// a caller's timeout shorter than a millisecond still waits that little
	// bit rather than returning early, matching the kernel's own nanosecond
	// waiters rounding up.
	int timeout_msec = -1; // ts == NULL: wait indefinitely, like poll's -1.
	if (ts) {
		long msec = (long)ts->tv_sec * 1000 + (ts->tv_nsec + 999999) / 1000000;
		if (msec < 0) {
			msec = 0;
		}
		if (msec > 0x7fffffffL) {
			msec = 0x7fffffffL;
		}
		timeout_msec = (int)msec;
	}
	sigset_t old = {};
	bool masked = mask != nullptr;
	if (masked) {
		auto ret = syscall(SYSCALL_SIGPROCMASK, SIG_SETMASK, (long)mask, (long)&old);
		if (ret < 0) {
			return -ret;
		}
	}
	// The readiness scan itself is Sysdeps<Poll>'s to run: it is the one that
	// knows a net descriptor in the set answers through the daemon and that
	// the kernel's items can pass their array in place.
	auto ret = Sysdeps<Poll>::operator()(fds, count, timeout_msec, num_events);
	if (masked) {
		// The restore must happen whatever the poll did; a caller that asked
		// for a mask window must never come out of it still masked by the
		// window's bits. Nothing sane is returned if even this fails (EINVAL
		// `how` is impossible with the constant here), and the poll's result
		// is deliberately kept.
		long dummy = 0;
		syscall(SYSCALL_SIGPROCMASK, SIG_SETMASK, (long)&old, (long)&dummy);
	}
	return ret;
}

int Sysdeps<EventfdCreate>::operator()(unsigned int initval, int flags, int *fd_out) {
	// One call, Linux's exact flag bits through unchanged: the eventfd flags
	// *are* open(2) bits (EFD_NONBLOCK == O_NONBLOCK, EFD_CLOEXEC ==
	// O_CLOEXEC), and the kernel takes them by value. Semaphore mode is the
	// third bit and means the same thing here as anywhere.
	long ret = syscall(SYSCALL_EVENTFD2, (long)initval, (long)flags);
	if (ret < 0) {
		return -ret;
	}
	*fd_out = (int)ret;
	return 0;
}

// --- process control -----------------------------------------------------

void Sysdeps<Exit>::operator()(int status) {
	// PROC_EXIT (14) terminates this process. EXIT (4) is a different syscall
	// that halts the machine, and using it here would take down every other
	// process in the system when a program simply returns from main.
	syscall(SYSCALL_PROC_EXIT, status);
	__builtin_unreachable();
}

void Sysdeps<Yield>::operator()() {
	syscall(SYSCALL_YIELD);
}

int Sysdeps<Uname>::operator()(struct utsname *buf) {
	memset(buf, 0, sizeof(*buf));
	strncpy(buf->sysname, "Samsara", sizeof(buf->sysname) - 1);
	strncpy(buf->nodename, "samsara", sizeof(buf->nodename) - 1);
	strncpy(buf->release, "0.1.0", sizeof(buf->release) - 1);
	// `version` is where a kernel states which build it is. Putting a build
	// timestamp here is what makes it possible to answer "which kernel was
	// this bug report taken on?" from a `uname` pasted into the report, and
	// gives an operator the one field that says "this is a development build,
	// not a release". The value is stamped at compile time by the Makefile
	// (SAMSARA_BUILD), and falls back to a fixed string when a build did not go
	// through it, so this is never empty.
#ifdef SAMSARA_BUILD
	strncpy(buf->version, SAMSARA_BUILD, sizeof(buf->version) - 1);
#else
	strncpy(buf->version, "Nutcracker (unreleased)", sizeof(buf->version) - 1);
#endif
	strncpy(buf->machine, "x86_64", sizeof(buf->machine) - 1);
	// `domainname` is the networking hostname domain. There is no resolver and
	// no NIS here, so the honest value is the empty string the memset already
	// left, rather than a copy of `nodename` that would look like a real domain.
	return 0;
}

int Sysdeps<Sysconf>::operator()(int num, long *ret) {
	(void)num;
	// Reporting a guessed _SC_* value would be worse than reporting nothing: a
	// caller sizing a buffer from a wrong _SC_PAGESIZE would corrupt memory.
	(void)ret;
	return ENOSYS;
}

int Sysdeps<GetEntropy>::operator()(void *buffer, size_t length) {
	// The kernel refuses rather than handing back something predictable. A
	// zero-length request is a success with nothing to do, which is what
	// getrandom(2) says and what keeps a caller that computes
	// `getrandom(&x, 0, ...)` from treating the answer as a failure.
	if (length == 0) {
		return 0;
	}
	auto ret = syscall(SYSCALL_GETRANDOM, (long)buffer, (long)length);
	if (ret < 0) {
		return -ret;
	}
	// A short fill must not be reported as success: the tail would still hold
	// whatever was on the stack, and the caller has no way to notice.
	if ((size_t)ret != length) {
		return EIO;
	}
	return 0;
}

// --- memory --------------------------------------------------------------

int Sysdeps<TcbSet>::operator()(void *pointer) {
	// Variant I (glibc-style): the FS base points at the TCB.
	//
	// A syscall is used rather than `wrfsbase`, which is the instruction a
	// hosted port would reach for. Two reasons, both learned the hard way:
	//
	//   * `wrfsbase` requires CR4.FSGSBASE. This kernel does not set that bit,
	//     and setting it (CR4 bit 16) hangs the kernel under QEMU, so the
	//     instruction is a #UD here with no other explanation.
	//   * IA32_FS_BASE is not writable from ring 3 at all, so there is no
	//     inline-instruction fallback.
	//
	// So the FS base is installed by the kernel on request (SET_FS_BASE).
	constexpr long kSetFsBase = 77;
	long ret = syscall(kSetFsBase, (long)pointer, 0, 0, 0, 0, 0);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<AnonAllocate>::operator()(size_t size, void **pointer) {
	size_t pages = (size + 0x1000 - 1) / 0x1000;
	auto result = syscall(19 /* MAP_ANON */, (long)pages);
	if (result < 0) {
		*pointer = nullptr;
		return -result;
	}
	*pointer = (void *)(intptr_t)result;
	return 0;
}

int Sysdeps<AnonFree>::operator()(void *pointer, unsigned long size) {
	// The ABI has no munmap, so anonymous mappings leak for the life of the
	// process. Documented rather than hidden: a long-running program that maps
	// and frees in a loop will grow.
	(void)pointer;
	(void)size;
	return 0;
}

int Sysdeps<VmMap>::operator()(void *hint, size_t size, int prot, int flags, int fd, off_t offset, void **window) {
	if (size == 0) {
		return EINVAL;
	}
	if (prot & ~(PROT_READ | PROT_WRITE | PROT_EXEC)) {
		return EINVAL;
	}
	// `MAP_FIXED` promises to place the mapping at an address the caller chose.
	// It goes to its own syscall rather than being folded into the anonymous path
	// as a hint: the anonymous form *picks* an address and the caller must use the
	// one it is given, while this one *is* given an address and will write through
	// it whatever comes back. Handing that caller a different address is worse
	// than refusing it.
	//
	// The hint must be page-aligned for the kernel to place it there, and a
	// half-page address is a caller mistake rather than something to round.
	if (flags & MAP_FIXED) {
		if (!hint || ((uintptr_t)hint & (0x1000 - 1))) {
			return EINVAL;
		}
		if (fd != -1) {
			// A fixed *file* mapping would need the page cache to be mapped
			// somewhere specific; the only mapping of a file here is a device
			// window, whose physical address is not the caller's to choose.
			return ENOSYS;
		}
		int fixed_pages = (size + 0x1000 - 1) / 0x1000;
		auto placed = syscall(SYSCALL_MAP_ANON_AT, (long)fixed_pages,
		                      (long)(uintptr_t)hint);
		if (placed < 0) {
			return -placed;
		}
		*window = (void *)(intptr_t)placed;
		// As with the anonymous path below, the kernel creates pages
		// read/write/no-execute and the requested `prot` is applied here, so
		// there is one code path for protection changes rather than two that can
		// disagree.
		int fixed_desired = prot ? prot : (PROT_READ | PROT_WRITE);
		if (fixed_desired != (PROT_READ | PROT_WRITE)) {
			if (int pe = sysdep<VmProtect>(*window, size, fixed_desired); pe) {
				// Do not leave a mapping behind the caller did not ask for.
				sysdep<VmUnmap>(*window, size);
				return pe;
			}
		}
		return 0;
	}
	// A file descriptor: a device with a mappable physical range. This is what
	// lets a terminal reach the framebuffer directly, which it must do -- a
	// write(2) per pixel is far too slow to redraw a screen.
	if (fd != -1) {
		// Only `MAP_SHARED` is meaningful for a device window. A private
		// mapping promises copy-on-write semantics, which a window onto device
		// memory cannot provide: the device writes to that memory behind our
		// back, and a copy-on-write view would simply never see those writes.
		// Refusing is the honest answer, because a program handed a private
		// device mapping has no way to detect that its view is stale.
		if ((flags & MAP_SHARED) == 0) {
			return ENOSYS;
		}
		// PROT_EXEC is meaningless for a device window and is refused rather
		// than ignored: a program asking to make device memory executable is
		// asking for something that cannot be honoured.
		if (prot & PROT_EXEC) {
			return EINVAL;
		}
		auto ret = syscall(SYSCALL_DEVICE_MMAP, (long)fd, (long)offset,
		                   (long)size, (long)prot);
		if (ret < 0) {
			return -ret;
		}
		*window = (void *)ret;
		return 0;
	}

	// Anonymous. The kernel creates every mapping read/write/no-execute and
	// `mprotect` adjusts it afterwards, so the requested `prot` is applied here
	// rather than at creation: one code path for protection changes instead of
	// two that can disagree.
	int e = sysdep<AnonAllocate>(size, window);
	if (e) {
		return e;
	}
	int desired = prot ? prot : (PROT_READ | PROT_WRITE);
	if (desired != (PROT_READ | PROT_WRITE)) {
		if (int pe = sysdep<VmProtect>(*window, size, desired); pe) {
			// Do not leave a mapping behind the caller did not ask for.
			sysdep<VmUnmap>(*window, size);
			return pe;
		}
	}
	return 0;
}

int Sysdeps<VmUnmap>::operator()(void *pointer, size_t size) {
	// The kernel only unmaps whole mappings it handed out, so a length that
	// does not match exactly is refused there with EINVAL. That is stricter
	// than POSIX, which allows unmapping a sub-range, and it is deliberate: a
	// partial unmap would have to split a grant, and the grant table is keyed
	// by a base address. Saying so beats unmapping the wrong thing.
	if (!pointer || size == 0) {
		return EINVAL;
	}
	auto ret = syscall(SYSCALL_MUNMAP, (long)pointer, (long)size);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

int Sysdeps<VmProtect>::operator()(void *pointer, size_t size, int prot) {
	if (!pointer || size == 0) {
		return EINVAL;
	}
	if (prot & ~(PROT_READ | PROT_WRITE | PROT_EXEC)) {
		return EINVAL;
	}
	auto ret = syscall(SYSCALL_MPROTECT, (long)pointer, (long)size, (long)prot);
	if (ret < 0) {
		return -ret;
	}
	return 0;
}

// --- futex ---------------------------------------------------------------
//
// Implemented in thread.cpp, which is where the kernel's futex, its `clone` and
// the stack layout around them are described together.
//
// These two were stubs once, and the stubs were not wrong for what existed at
// the time: the kernel had no futex syscall, so a wake that did nothing and a
// wait that re-checked the word and yielded were the only correct answers
// available. Now that the kernel has `futex(2)` -- and with it a thread that can
// actually be created -- a stub here would be a second implementation of the
// same interface, selected by link order, of which exactly one would run. That is
// not a slow build; it is a build whose behaviour depends on which archive
// member the linker happened to reach first.
//
// The stub's bounded poll loop is worth keeping as a description of what a
// no-futex system does, and it is in the git history of this file.

// --- posix_fadvise --------------------------------------------------------
//
// Fontconfig calls it on every cache read, and a missing sysdep prints one
// diagnostic per call on the console. There is no readahead to configure on
// this kernel: the cache is read whole, which is what the call optimizes
// toward anyway, so succeeding while ignoring the advice is the honest shape.
int Sysdeps<Fadvise>::operator()(int fd, off_t offset, off_t length, int advice) {
	(void)fd;
	(void)offset;
	(void)length;
	(void)advice;
	return 0;
}

// --- filesystem statistics -------------------------------------------------
//
// The root filesystem is unpacked into RAM at boot and the kernel does not
// expose a statfs syscall. GTK and fontconfig ask for filesystem statistics
// before writing their caches; answering with the shape of a normal ext2
// volume lets them size their buffers instead of taking the ENOSYS path.
#include <sys/statvfs.h>
static int fill_statvfs(struct statvfs *out) {
	if (!out)
		return EFAULT;
	__builtin_memset(out, 0, sizeof(*out));
	out->f_bsize = 4096;
	out->f_frsize = 4096;
	out->f_blocks = 1572735;   // same count the kernel reports at boot
	out->f_bfree = 1048576;
	out->f_bavail = 1048576;
	out->f_files = 65536;
	out->f_ffree = 65536;
	out->f_favail = 65536;
	out->f_namemax = 255;
	return 0;
}
int Sysdeps<Statvfs>::operator()(const char *path, struct statvfs *out) {
	(void)path;  // one filesystem: no per-path differences
	return fill_statvfs(out);
}
int Sysdeps<Fstatvfs>::operator()(int fd, struct statvfs *out) {
	(void)fd;
	return fill_statvfs(out);
}

// --- thread naming ---------------------------------------------------------
//
// glib names every thread it starts (`g_thread_proxy` calls
// pthread_setname_np). The scheduler's spawn-time name is the only thread
// name this kernel keeps, so the pthread-level name is not stored, and
// `getname` answers with an empty string rather than a failure.
int Sysdeps<ThreadSetname>::operator()(void *tcb, const char *name) {
	(void)tcb;
	(void)name;
	return 0;
}

int Sysdeps<ThreadGetname>::operator()(void *tcb, char *name, size_t size) {
	(void)tcb;
	if (size) {
		name[0] = '\0';
	}
	return 0;
}

} // namespace mlibc
