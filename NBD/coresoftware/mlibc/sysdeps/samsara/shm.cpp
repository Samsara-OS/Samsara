// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// SysV shared memory, `<sys/shm.h>`.
//
// What is actually served is the MIT-SHM slice: `shmget` with the kernel-
// shared region store underneath (sysv_shmget in kernel/src/memory/user_map.rs),
// `shmat`/`shmdt` as straightforward map/unmap, and `shmctl` for `IPC_RMID`,
// which is the one command the X server and every client in the SYSV attach
// path need. `IPC_STAT` asks for a shmid_ds filled from kernel bookkeeping the
// kernel does not keep, so it reports ENOSYS rather than invent timestamps.
//
// Segment ids are the kernel's shared-region handles: large-positive 32-bit
// values, distinct per region for the whole boot, small enough for `int`.

#include <errno.h>
#include <sys/shm.h>

#include <bits/samsara-abi.h>
#include <bits/syscall.h>
#include <mlibc/all-sysdeps.hpp>

namespace mlibc {

int Sysdeps<Shmget>::operator()(int *shm_id, key_t key, size_t size, int shmflg) {
	long ret = syscall(
	    SYSCALL_SHMGET,
	    static_cast<long>(key),
	    static_cast<long>(size),
	    static_cast<long>(shmflg),
	    0L,
	    0L,
	    0L
	);
	if (ret < 0) {
		return static_cast<int>(-ret);
	}
	*shm_id = static_cast<int>(ret);
	return 0;
}

int Sysdeps<Shmat>::operator()(void **seg_start, int shmid, const void *shmaddr, int shmflg) {
	// The kernel picks the address. A caller's `shmaddr` maps only with
	// flags the kernel does not know about, so anything other than a
	// NULL attach is refused before it can half-happen.
	if (shmaddr != nullptr) {
		return EINVAL;
	}
	if (shmflg & (SHM_REMAP | SHM_RND)) {
		return EINVAL;
	}
	long ret = syscall(
	    SYSCALL_SHMAT,
	    static_cast<long>(shmid),
	    0L,
	    static_cast<long>(shmflg),
	    0L,
	    0L,
	    0L
	);
	if (ret < 0) {
		return static_cast<int>(-ret);
	}
	*seg_start = reinterpret_cast<void *>(ret);
	return 0;
}

int Sysdeps<Shmdt>::operator()(const void *shmaddr) {
	long ret = syscall(
	    SYSCALL_SHMDT,
	    reinterpret_cast<long>(shmaddr),
	    0L,
	    0L,
	    0L,
	    0L,
	    0L
	);
	if (ret < 0) {
		return static_cast<int>(-ret);
	}
	return 0;
}

int Sysdeps<Shmctl>::operator()(int *idx, int shmid, int cmd, struct shmid_ds *buf) {
	(void)buf;
	(void)idx;
	if (cmd != IPC_RMID) {
		return ENOSYS;
	}
	long ret = syscall(
	    SYSCALL_SHMCTL_R,
	    static_cast<long>(shmid),
	    static_cast<long>(cmd),
	    0L,
	    0L,
	    0L,
	    0L
	);
	if (ret < 0) {
		return static_cast<int>(-ret);
	}
	return 0;
}

} // namespace mlibc
