// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! sys_arch surface for lwIP on Samsara.
//!
//! lwIP reaches the primitives it needs — semaphores, mutexes, mailboxes,
//! threads — through these types and the `sys_arch_*` functions in
//! `port/sys_arch.c`. Handles are pointers to the port's own structs, held
//! behind one more level of indirection (a `sys_sem_t` field inside a netconn
//! is a `struct sys_sem *` slot that lwIP copies and nulls itself) — the
//! same handle discipline every upstream port follows, including the unix
//! port. See that file for why the timed waits are polling loops rather than
//! libc timed waits.

#ifndef SAMSA_SYS_ARCH_H
#define SAMSA_SYS_ARCH_H

#include <pthread.h>
#include "lwip/opt.h"

#define SYS_MBOX_SIZE 64

#define SYS_MBOX_NULL NULL
#define SYS_SEM_NULL  NULL

/* The struct bodies live here rather than in sys_arch.c because lwIP embeds
 * the handle types by value inside its own structs (a netconn carries
 * `sys_mbox_t recvmbox` — under this typedef, a pointer slot), which makes
 * the shapes ABI for every consumer of lwip/api.h. */

struct sys_sem {
	pthread_mutex_t lock;
	/** Token count. Zero means "empty"; lwIP never overcounts. */
	int c;
	int used;
};

struct sys_mutex {
	pthread_mutex_t lock;
};

struct sys_mbox {
	pthread_mutex_t lock;
	void *msgs[SYS_MBOX_SIZE];
	int first;
	int next;
	int count;
	int used;
};

struct sys_sem;
struct sys_mutex;
struct sys_mbox;
typedef struct sys_sem *sys_sem_t;
typedef struct sys_mutex *sys_mutex_t;
typedef struct sys_mbox *sys_mbox_t;
typedef pthread_t sys_thread_t;

typedef u32_t sys_prot_t;

/* Validity checks, answered from the structs rather than a policy: lwIP
 * frees entries it wants folded back to "invalid". */
#define sys_sem_valid(sem)          ((sem) != NULL && (*(sem)) != NULL && (*(sem))->used)
#define sys_sem_valid_val(sem)      ((sem) != NULL && (sem)->used)
#define sys_sem_set_invalid(sem)    do { if ((sem) != NULL) { *(sem) = NULL; } } while (0)
#define sys_sem_set_invalid_val(sem) do { (sem) = NULL; } while (0)

#define sys_mutex_valid(mutex)         sys_sem_valid(mutex)
#define sys_mutex_set_invalid(mutex)   sys_sem_set_invalid(mutex)

#define sys_mbox_valid(mbox)           sys_sem_valid(mbox)
#define sys_mbox_valid_val(mbox)       sys_sem_valid_val(mbox)
#define sys_mbox_set_invalid(mbox)     sys_sem_set_invalid(mbox)
#define sys_mbox_set_invalid_val(mbox) sys_sem_set_invalid_val(mbox)

/* How many messages sit in a mailbox right now. lwipd polls netconn
 * receive/accept mboxes to answer POSIX poll(); the counter is guarded by
 * the same mutex the mailbox itself uses, so the read reaches the truth
 * under whatever the tcpip thread is posting. */
u32_t sys_mbox_msgcount(sys_mbox_t *mbox);

#endif /* SAMSA_SYS_ARCH_H */
