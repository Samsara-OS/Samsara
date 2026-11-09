// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! lwIP's Samsara system port: semaphores, mutexes, mailboxes and threads
//! over mlibc pthreads.
//!
//! One deliberate choice shapes everything else here: **timed waits are
//! polling loops, not libc timed waits.** mlibc's `pthread_cond_timedwait`
//! reaches the kernel futex through the Samsara sysdep, and the kernel's
//! futex wait does not honour a deadline. A condition-variable wait with a
//! timeout would therefore block until something signals it — for lwIP's
//! core timers, which fire exactly when nothing else does, that is the
//! difference between a TCP stack and a TCP-shaped object. The polling loops
//! cost a millisecond of scheduler granularity at worst (the tick is
//! 100 Hz), which every timer lwIP actually runs — 250 and 500 ms coarse
//! timers, ARP timeouts measured in seconds — absorbs without noticing.

#include "lwip/opt.h"
#include "lwip/sys.h"
#include "lwip/def.h"
#include "lwip/err.h"

#include <errno.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/random.h>
#include <time.h>

// --- time ---------------------------------------------------------------------

/* The deadline clock: raw milliseconds off the monotonic clock, which is the
 * only clock lwIP's timers assume anything about (they only ever diff it). */
static u32_t samsara_ms(void) {
	struct timespec ts;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (u32_t)(ts.tv_sec * 1000 + ts.tv_nsec / 1000000);
}

u32_t sys_now(void) {
	return samsara_ms();
}

u32_t sys_jiffies(void) {
	return samsara_ms();
}

void sys_init(void) {
}

/* The sleep every wait loop here bottoms out in. One millisecond on the
 * request; the kernel quantizes up to its 10 ms tick. */
static void samsara_msleep(u32_t ms) {
	if (ms == 0) {
		ms = 1;
	}
	struct timespec ts;
	ts.tv_sec  = ms / 1000;
	ts.tv_nsec = (long)(ms % 1000) * 1000000L;
	while (nanosleep(&ts, &ts) == -1 && errno == EINTR) {
	}
}

// --- semaphores ----------------------------------------------------------------
//
// Handle discipline, matching lwIP's own convention (see the unix port): a
// `sys_sem_t` is a pointer to the port struct, and every function takes one
// more star — a slot holding the handle. lwIP copies and nulls those slots
// itself, which is why the *_free/_set_invalid forms accept a slot rather
// than the struct inside it.

err_t sys_sem_new(sys_sem_t *sem, u8_t count) {
	struct sys_sem *s = malloc(sizeof(*s));
	if (!s) {
		return ERR_MEM;
	}
	s->used = 1;
	s->c = count;
	pthread_mutex_init(&s->lock, NULL);
	*sem = s;
	return ERR_OK;
}

void sys_sem_free(sys_sem_t *sem) {
	if (sem == NULL || *sem == NULL) {
		return;
	}
	pthread_mutex_destroy(&(*sem)->lock);
	free(*sem);
	*sem = NULL;
}

void sys_sem_signal(sys_sem_t *sem) {
	if (sem == NULL || *sem == NULL) {
		return;
	}
	pthread_mutex_lock(&(*sem)->lock);
	(*sem)->c++;
	pthread_mutex_unlock(&(*sem)->lock);
}

/** Wait up to `timeout` ms for one token (0 = forever). Post condition is
 * lwIP's: returns SYS_ARCH_TIMEOUT, or the elapsed wait in milliseconds. */
u32_t sys_arch_sem_wait(sys_sem_t *sem, u32_t timeout) {
	if (sem == NULL || *sem == NULL) {
		return SYS_ARCH_TIMEOUT;
	}
	u32_t start = samsara_ms();
	for (;;) {
		pthread_mutex_lock(&(*sem)->lock);
		int ok = (*sem)->c > 0;
		if (ok) {
			(*sem)->c--;
		}
		pthread_mutex_unlock(&(*sem)->lock);
		if (ok) {
			return samsara_ms() - start;
		}
		if (timeout != 0 && (samsara_ms() - start) >= timeout) {
			return SYS_ARCH_TIMEOUT;
		}
		if (!sys_sem_valid(sem)) {
			return SYS_ARCH_TIMEOUT;
		}
		samsara_msleep(1);
	}
}

// --- mutexes --------------------------------------------------------------------

err_t sys_mutex_new(sys_mutex_t *mutex) {
	struct sys_mutex *m = malloc(sizeof(*m));
	if (!m) {
		return ERR_MEM;
	}
	pthread_mutex_init(&m->lock, NULL);
	*mutex = m;
	return ERR_OK;
}

void sys_mutex_free(sys_mutex_t *mutex) {
	if (mutex == NULL || *mutex == NULL) {
		return;
	}
	pthread_mutex_destroy(&(*mutex)->lock);
	free(*mutex);
	*mutex = NULL;
}

void sys_mutex_lock(sys_mutex_t *mutex) {
	if (mutex == NULL || *mutex == NULL) {
		return;
	}
	pthread_mutex_lock(&(*mutex)->lock);
}

void sys_mutex_unlock(sys_mutex_t *mutex) {
	if (mutex == NULL || *mutex == NULL) {
		return;
	}
	pthread_mutex_unlock(&(*mutex)->lock);
}

// --- mailboxes ------------------------------------------------------------------

err_t sys_mbox_new(sys_mbox_t *mbox, int size) {
	(void)size;
	struct sys_mbox *m = malloc(sizeof(*m));
	if (!m) {
		return ERR_MEM;
	}
	memset(m, 0, sizeof(*m));
	pthread_mutex_init(&m->lock, NULL);
	m->used = 1;
	*mbox = m;
	return ERR_OK;
}

void sys_mbox_free(sys_mbox_t *mbox) {
	if (mbox == NULL || *mbox == NULL) {
		return;
	}
	pthread_mutex_destroy(&(*mbox)->lock);
	free(*mbox);
	*mbox = NULL;
}

void sys_mbox_post(sys_mbox_t *mbox, void *msg) {
	if (mbox == NULL || *mbox == NULL) {
		return;
	}
	for (;;) {
		pthread_mutex_lock(&(*mbox)->lock);
		if ((*mbox)->count < SYS_MBOX_SIZE) {
			(*mbox)->msgs[(*mbox)->next] = msg;
			(*mbox)->next = ((*mbox)->next + 1) % SYS_MBOX_SIZE;
			(*mbox)->count++;
			pthread_mutex_unlock(&(*mbox)->lock);
			return;
		}
		pthread_mutex_unlock(&(*mbox)->lock);
		/* Full. The tcpip thread posts from itself, so this can only be a
		 * burst larger than the window; a one-tick grace beats dropping
		 * protocol messages, and lwIP sizes its windows well under this
		 * mailbox in every configuration above. */
		samsara_msleep(1);
	}
}

err_t sys_mbox_trypost(sys_mbox_t *mbox, void *msg) {
	if (mbox == NULL || *mbox == NULL) {
		return ERR_MEM;
	}
	err_t err = ERR_OK;
	pthread_mutex_lock(&(*mbox)->lock);
	if ((*mbox)->count >= SYS_MBOX_SIZE) {
		err = ERR_MEM;
	} else {
		(*mbox)->msgs[(*mbox)->next] = msg;
		(*mbox)->next = ((*mbox)->next + 1) % SYS_MBOX_SIZE;
		(*mbox)->count++;
	}
	pthread_mutex_unlock(&(*mbox)->lock);
	return err;
}

err_t sys_mbox_trypost_fromisr(sys_mbox_t *mbox, void *msg) {
	return sys_mbox_trypost(mbox, msg);
}

/** Non-blocking fetch: 0 with `*msg` set, or SYS_MBOX_EMPTY. */
u32_t sys_arch_mbox_tryfetch(sys_mbox_t *mbox, void **msg) {
	if (mbox == NULL || *mbox == NULL) {
		return SYS_MBOX_EMPTY;
	}
	int have = 0;
	void *m = NULL;
	pthread_mutex_lock(&(*mbox)->lock);
	if ((*mbox)->count > 0) {
		m = (*mbox)->msgs[(*mbox)->first];
		(*mbox)->first = ((*mbox)->first + 1) % SYS_MBOX_SIZE;
		(*mbox)->count--;
		have = 1;
	}
	pthread_mutex_unlock(&(*mbox)->lock);
	if (!have) {
		return SYS_MBOX_EMPTY;
	}
	if (msg != NULL) {
		*msg = m;
	}
	return 0;
}

/** Fetch with deadline: SYS_ARCH_TIMEOUT, or the elapsed wait in ms. */
u32_t sys_arch_mbox_fetch(sys_mbox_t *mbox, void **msg, u32_t timeout) {
	u32_t start = samsara_ms();
	for (;;) {
		if (sys_arch_mbox_tryfetch(mbox, msg) == 0) {
			return samsara_ms() - start;
		}
		if (timeout != 0 && (samsara_ms() - start) >= timeout) {
			return SYS_ARCH_TIMEOUT;
		}
		if (!sys_mbox_valid(mbox)) {
			return SYS_ARCH_TIMEOUT;
		}
		samsara_msleep(1);
	}
}

u32_t sys_mbox_msgcount(sys_mbox_t *mbox) {
	if (mbox == NULL || *mbox == NULL) {
		return 0;
	}
	u32_t n;
	pthread_mutex_lock(&(*mbox)->lock);
	n = (u32_t)(*mbox)->count;
	pthread_mutex_unlock(&(*mbox)->lock);
	return n;
}

// --- threads --------------------------------------------------------------------

struct samsara_thread_package {
	lwip_thread_fn entry;
	void *arg;
};

static void *samsara_thread_start(void *ap) {
	struct samsara_thread_package *p = ap;
	lwip_thread_fn entry = p->entry;
	void *arg = p->arg;
	free(p);
	entry(arg);
	return NULL;
}

sys_thread_t sys_thread_new(const char *name, lwip_thread_fn thread, void *arg,
		int stacksize, int prio) {
	(void)name;
	(void)stacksize;
	(void)prio;
	struct samsara_thread_package *p = malloc(sizeof(*p));
	if (!p) {
		return (sys_thread_t)0;
	}
	p->entry = thread;
	p->arg = arg;
	pthread_t t;
	if (pthread_create(&t, NULL, samsara_thread_start, p) != 0) {
		free(p);
		return (sys_thread_t)0;
	}
	pthread_detach(t);
	return t;
}

// --- protection -----------------------------------------------------------------
//
// SYS_LIGHTWEIGHT_PROT is off in this configuration, so lwIP compiles its
// macros out. The definitions stay because the option is one lwipopts edit
// away, and a port missing one of these two functions is a compile failure of
// the worst kind: the kind that only appears after someone flips the switch.

sys_prot_t sys_arch_protect(void) {
	return 0;
}

void sys_arch_unprotect(sys_prot_t p) {
	(void)p;
}

// --- randomness ------------------------------------------------------------------
//
// lwipopts.h names this as LWIP_RAND: the transaction ids DNS picks and the
// seed material lwIP asks for elsewhere. getrandom(2) is the source, with a
// clocked fallback for the (never expected) failure — a transaction id that
// repeats twice is survivable, one that is clock-predictable is the reason
// getrandom exists, so the fallback mixes the monotonic clock and stack
// garbage rather than trusting a single counter.

uint32_t lwip_samsara_rand(void) {
	uint32_t r = 0;
	if (getrandom(&r, sizeof(r), 0) != (ssize_t)sizeof(r)) {
		// Clock and stack address mix (splitmix-style finalizer); the
		// caller only needs unpredictable transaction ids.
		struct timespec ts;
		clock_gettime(CLOCK_MONOTONIC, &ts);
		r = (uint32_t)ts.tv_nsec ^ (uint32_t)(uintptr_t)&r;
		r *= 2654435761u;
		r ^= r >> 15;
	}
	return r;
}
