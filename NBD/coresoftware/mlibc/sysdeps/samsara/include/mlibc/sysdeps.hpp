// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// Samsara sysdep dispatch.
//
// A tag must be listed here for `Sysdeps<Tag>` to resolve to a real
// implementation; anything absent falls back to `NoImpl`, and defining a
// sysdep for an unlisted tag fails to compile. The list below is the set this
// port actually implements in sysdeps.cpp -- nothing is declared speculatively,
// so a sysdep that compiles is one that will be called.

// The list below is the set this port actually implements in sysdeps.cpp --
// nothing is declared speculatively, so a sysdep that compiles is one that will
// be called.
#pragma once

#include <mlibc/sysdep-signatures.hpp>

namespace mlibc {

struct SamsaraSysdepTags :
	// Diagnostics and process teardown.
	LibcPanic,
	LibcLog,
	Exit,
	// File descriptors.
	Open,
	Openat,
	Pipe,
	Unlinkat,
	Close,
	Read,
	Write,
	Pread,
	Pwrite,
	Seek,
	Fcntl,
	Ioctl,
	Isatty,
	Fsync,
	Fdatasync,
	// Metadata.
	Stat,
	Chdir,
	GetCwd,
	Fchdir,
	Access,
	Faccessat,
	Umask,
	Chmod,
	Fchmod,
	// Ownership. See Sysdeps<Fchownat> in sysdeps.cpp: the kernel has always
	// implemented the ownership change with the POSIX privilege rules, and
	// nothing called it, so `chown` reported ENOSYS.
	Fchownat,
	Truncate,
	Ftruncate,
	// Directories.
	OpenDir,
	ReadEntries,
	Mkdir,
	Mkdirat,
	// Directory removal, renaming and hard links. See Sysdeps<Rmdir> in
	// sysdeps.cpp: without these a directory could be created but never
	// removed, `mkdtemp` had nothing to build on, and a program that writes a
	// temporary file and renames it into place -- the safe way to replace a
	// file -- could not.
	Rmdir,
	Rename,
	Renameat,
	Link,
	Linkat,
	// Time.
	ClockGet,
	ClockSet,
	ClockGetres,
	Sleep,
	// Signals.
	Sigaction,
	Sigprocmask,
	Sigpending,
	Sigsuspend,
	Sigaltstack,
	Kill,
	// Processes.
	GetPid,
	GetPpid,
	Waitpid,
	Fork,
	Yield,
	// Process groups and sessions.
	SetPgid,
	GetPgid,
	SetSid,
	GetSid,
	// Terminal.
	Tcgetattr,
	Tcsetattr,
	Tcgetwinsize,
	Tcsetwinsize,
	Tcflush,
	Tcflow,
	Tcdrain,
	Tcsendbreak,
	Ptsname,
	Unlockpt,
	Ttyname,
	// Multiplexing.
	Poll,
	Ppoll,
	// The eventfd surface (`<sys/eventfd.h>`), which Linux event loops
	// coordinate their wakeups through -- GLib's `GWakeup` is the near-in fan
	// of this list's inclusion. The kernel answer is one `SYS eventfd2` call;
	// see the `Sysdeps<EventfdCreate>` in sysdeps.cpp.
	EventfdCreate,
	// Environment.
	Uname,
	Sysconf,
	GetEntropy,
	// Memory.
	TcbSet,
	AnonAllocate,
	AnonFree,
	VmMap,
	VmUnmap,
	VmProtect,
	// The machine's name. A display server asks for one while setting up its
	// sockets, and mlibc reports an absent sysdep with a panic rather than a
	// failed call, so a program that merely asked what it was called died.
	GetHostname,
	// `getaddrinfo(3)` with `AI_ADDRCONFIG` asks which address families the
	// machine has any configuration for. It is here because libxcb asks it --
	// for a display on a filesystem socket, before it has looked at the path --
	// and mlibc answers an absent sysdep with `ENOSYS` rather than a guess, so a
	// client that never touches a network still could not resolve a local
	// display without it.
	InetConfigured,
	// Futex, and the three that make a thread: `pthread_create` is a stack, a
	// `clone`, and a way to end one. See thread.cpp for what a thread is on this
	// system -- it is worth reading before assuming a shared address space.
	FutexWake,
	FutexWait,
	PrepareStack,
	Clone,
	ThreadExit,
	// Credential getters and setters. See Sysdeps<GetUid> in sysdeps.cpp: these
	// were absent, and mlibc reports an absent sysdep with a panic rather than a
	// failed call, so a program that merely asked "who am I?" died.
	GetUid,
	GetEuid,
	GetGid,
	GetEgid,
	// Supplementary groups. GLib's D-Bus error reporting asks for these;
	// an absent tag triggers mlibc's fatal ensure instead of a recoverable
	// ENOSYS, aborting the desktop while it handles a D-Bus error.
	GetGroups,
	// The "real, effective and saved" triples. See Sysdeps<GetResuid> in
	// sysdeps.cpp: bash calls getresuid(3) unconditionally at start-up, to
	// build `$UID` and `$EUID`, and with this pair missing mlibc spent the
	// shell's first line of output on a diagnostic about them.
	GetResuid,
	GetResgid,
	SetUid,
	SetEuid,
	SetGid,
	SetEgid,
	Dup,
	Dup2,
	Pselect,
	// Symbolic links. See Sysdeps<Symlink> in sysdeps.cpp: these are what let
	// `/bin/ls` *be* the busybox image, which is how applet dispatch works on a
	// system with one binary.
	//
	// The `Symlink`/`Readlink` pair and not `Symlinkat`/`Readlinkat`, because only
	// these two are reachable without a directory descriptor here. mlibc's
	// `symlinkat` and `readlinkat` ask for the `at` tags, which stay unimplemented
	// and therefore answer ENOSYS through `sysdep_or_enosys` rather than
	// panicking. That is the better failure: a dirfd-relative symlink has no
	// meaning on a filesystem reached by path, and honouring one would mean
	// openat's resolution becoming a full path walk of its own.
	Symlink,
	Readlink,
	// Interval timers, which this kernel does not have. See
	// Sysdeps<SetItimer> in sysdeps.cpp: the tag existing is the point, not
	// the capability, because mlibc aborts on *reaching* a missing sysdep.
	SetItimer,
	// Exec by path. See Sysdeps<Execve> in sysdeps.cpp: this is what makes a
	// file in the filesystem runnable, and therefore what makes /bin a thing
	// rather than a directory of decoration.
	//
	// `Execve` and not `Execveat`: there is no directory-relative exec to
	// honour, for the same reason there is no `Symlinkat`.
	Execve,
	// Sockets. `AF_UNIX` with `SOCK_STREAM` only, and the family and type are
	// checked in the kernel rather than here -- a caller must get EPROTOTYPE from
	// the code that decided the type was wrong, not from a second copy of the
	// same rule.
	//
	// `Sendto` and `Recvfrom` rather than `MsgSend` and `MsgRecv`: the former
	// serve `send`/`recv` as well as `sendto`/`recvfrom` for a stream socket,
	// while the latter would make every stream call go through `msghdr` to arrive
	// in the same place.
	Socket,
	Socketpair,
	Bind,
	Listen,
	Accept,
	Connect,
	Sendto,
	Recvfrom,
	Sockname,
	Peername,
	SetSockopt,
	GetSockopt,
	Shutdown,
	// `sendmsg(2)`/`recvmsg(2)`.
	//
	// mlibc's `recvfrom` has a fallback -- it builds a one-segment `msghdr` and
	// calls `recvmsg` -- so a libc with only `Recvfrom` can still read a socket.
	// There is no such way in the other direction, and that is the whole reason
	// these are here: a program that calls `recvmsg` directly has no other way
	// to read a connection, and without this mlibc answers `ENOSYS` from inside
	// the libc with a warning naming the missing sysdep. The display server
	// reads every client connection this way.
	MsgSend,
	MsgRecv,
	// `getrlimit(2)`/`setrlimit(2)`.
	//
	// A program sizes an array or a connection pool from `RLIMIT_NOFILE`, and
	// gets a failure it cannot act on when the answer is `ENOSYS`. Reporting the
	// ceiling the kernel actually enforces is the useful answer; see
	// `sys_getrlimit` in the kernel for what it is.
	GetRlimit,
	SetRlimit,
	// `getpriority(2)`/`setpriority(2)`.
	//
	// Every task runs at one priority and nothing on this machine changes it,
	// so the honest answers are "0" and "yes, and it made no difference". Saying
	// so is better than `ENOSYS`, which a caller cannot distinguish from a
	// permission failure.
	GetPriority,
	SetPriority,
	// `readv(2)`/`writev(2)`.
	//
	// mlibc can do without these -- it splits a vectored call into one call per
	// segment -- but it says so, on every call, from inside the library. On a
	// machine whose console is a serial line, a program that writes through a
	// vector a few hundred times a second fills the log, and the kernel stops
	// where it was because the line is full. The split is also not the same
	// operation: a writev that is interrupted part-way through has written a
	// partial message, where the split can write two halves a thousand bytes
	// apart in time.
	Readv,
	Writev,
	// SysV shared memory (`<sys/shm.h>`): `shmget`, `shmat`, `shmdt` and the
	// `IPC_RMID` command of `shmctl`. This is what cairo's Xlib shm and the X
	// server's MIT-SHM extension are made of; GTK reports the four as missing
	// sysdeps from inside libc without them. See shm.cpp for the slice that is
	// served, and the SysV section of kernel/src/memory/user_map.rs for where
	// the segments live.
	Shmget,
	Shmat,
	Shmdt,
	Shmctl,
	// `posix_fadvise(2)`. Fontconfig calls it on every cache read; the answer
	// this kernel gives is "read the whole file", which is what the call
	// optimizes toward anyway, so succeeding while ignoring advice is the
	// honest shape. See shm.cpp's neighbouring comment about `IPC_STAT`.
	Fadvise,
	// Filesystem statistics. Samsara's root is a kernel-owned in-memory
	// filesystem, so the answer is a fixed description of a single ext2-like
	// volume rather than a query the kernel answers.
	Statvfs,
	Fstatvfs,
	// Thread naming. glib names every thread it starts (`g_thread_proxy`
	// calls pthread_setname_np), and mlibc reports an absent sysdep the same
	// way it reports ENOSYS -- one diagnostic per call, on the console. The
	// kernel keeps no name table for threads beyond the scheduler's own
	// spawn-time name, so the name is not stored and `getname` answers
	// ENOSYS-style emptiness.
	ThreadSetname,
	ThreadGetname
{};

template<typename Tag>
using Sysdeps = SysdepOf<SamsaraSysdepTags, Tag>;

struct SysdepTraits {
	static constexpr bool usesRtNetlink = false;
};

} // namespace mlibc
