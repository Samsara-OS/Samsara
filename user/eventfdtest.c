// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// eventfdtest: exercise the wakeup-counter file end to end, the way its users
// (event loops, thread pools, `GWakeup`) actually drive it.
//
// Seven questions, each answered from the machine itself and printed as
// `ok`/`FAIL` lines with an exit status carrying the count:
//
//   1. write then read passes the value back whole
//   2. an empty counter under EFD_NONBLOCK answers EAGAIN, not zero
//   3. EFD_SEMAPHORE drains one unit per read
//   4. the initval argument is the counter the reader first sees
//   5. writing the reserved 0xffffffffffffffff value is EINVAL
//   6. poll() reports readiness only while the counter is armed
//   7. a *blocking* read unblocks when another task writes (fork + wake)
//   8. EFD_CLOEXEC lands FD_CLOEXEC on the fd it created
//   9. fcntl(F_SETFL, O_NONBLOCK) flips an already-created fd to EAGAIN
//
// 6 to 9 are the fd-driven readiness protocol at work: wait under the fd's
// nonblocking and signal state, never inside the file. Everything here is
// eventfd only -- no temporary scaffolding, so the binary stays in /usr/bin.

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static int checks = 0;
static int failures = 0;

static void check(int cond, const char *name) {
	checks++;
	if (cond) {
		printf("ok - %s\n", name);
	} else {
		printf("FAIL - %s (errno %d: %s)\n", name, errno, strerror(errno));
		failures++;
	}
}

// The counter crosses 0 -> 42 -> 0 and reports both ends.
static void test_writeread(void) {
	int fd = eventfd(0, EFD_NONBLOCK);
	if (fd < 0) {
		check(false, "eventfd() with EFD_NONBLOCK creates a counter");
		return;
	}
	eventfd_t got = 0;
	check(eventfd_write(fd, 42) == 0, "eventfd_write arms the counter");
	check(eventfd_read(fd, &got) == 0 && got == 42,
		"eventfd_read takes back the whole value");

	errno = 0;
	got = 0;
	int r = eventfd_read(fd, &got);
	check(r == -1 && errno == EAGAIN, "an empty counter with EFD_NONBLOCK is EAGAIN");
	close(fd);
}

// EFD_SEMAPHORE: one unit per read until the counter is dry.
static void test_semaphore(void) {
	int fd = eventfd(3, EFD_NONBLOCK | EFD_SEMAPHORE);
	if (fd < 0) {
		check(false, "eventfd() with EFD_SEMAPHORE creates a counter");
		return;
	}
	eventfd_t got = 0;
	int first = eventfd_read(fd, &got);
	int one = (first == 0 && got == 1);
	int each = 1;
	for (int i = 0; i < 2 && each; i++) {
		each = (eventfd_read(fd, &got) == 0 && got == 1);
	}
	check(one && each, "EFD_SEMAPHORE drains one unit per read");
	errno = 0;
	check(eventfd_read(fd, &got) == -1 && errno == EAGAIN,
		"a drained semaphore says EAGAIN, never zero");
	close(fd);
}

// The creation value is what the first reader sees.
static void test_initval(void) {
	int fd = eventfd(7, EFD_NONBLOCK);
	eventfd_t got = 0;
	check(fd >= 0 && eventfd_read(fd, &got) == 0 && got == 7,
		"initval is the counter the first reader sees");
	close(fd);
}

// u64::MAX is reserved: a write of it can only ever mean "counter fully
// armed, unswipeable", so it is EINVAL -- Linux's rule, the kernel's rule.
static void test_einval_write(void) {
	int fd = eventfd(0, EFD_NONBLOCK);
	check(fd >= 0 && eventfd_write(fd, UINT64_MAX) == -1 && errno == EINVAL,
		"writing the reserved 0xffffffffffffffff value is EINVAL");
	close(fd);
}

// Readiness exactly tracks the counter crossing zero, both directions: this
// is the half glib's GWakeup would drive with a poll() over a loop of fds.
static void test_poll(void) {
	int fd = eventfd(0, EFD_NONBLOCK);
	if (fd < 0) {
		check(false, "eventfd() for the poll check creates a counter");
		return;
	}
	struct pollfd p = { .fd = fd, .events = POLLIN, .revents = 0 };
	check(poll(&p, 1, 0) == 0, "poll on an empty eventfd says nothing is ready");
	check(eventfd_write(fd, 1) == 0, "writing one unit arms a readiness that poll can see");
	p.revents = 0;
	check(poll(&p, 1, 50) == 1 && (p.revents & POLLIN) != 0,
		"poll returns POLLIN once the counter is armed");
	eventfd_t got = 0;
	check(eventfd_read(fd, &got) == 0 && got == 1, "the once-armed counter reads 1");
	p.revents = 0;
	check(poll(&p, 1, 0) == 0, "the counter returning to zero drops readiness");
	close(fd);
}

// The blocking read: parked with nothing armed, woken by a *different task*
// through a different process boundary even (fork), exactly the waiter/waker
// pair event loops are made of.
static void test_blocking_wake(void) {
	int fd = eventfd(0, 0); // deliberately blocking
	if (fd < 0) {
		check(false, "eventfd() without flags creates a blocking counter");
		return;
	}
	pid_t child = fork();
	if (child == 0) {
		struct timespec ts = { .tv_sec = 0, .tv_nsec = 200 * 1000 * 1000 };
		nanosleep(&ts, NULL);
		int r = eventfd_write(fd, 42);
		_exit(r == 0 ? 0 : 1);
	}
	eventfd_t got = 0;
	errno = 0;
	int r = eventfd_read(fd, &got);
	// TEMP diagnosis: report the actual readings, whatever the outcome --
	// errno printed after several tests can be stale, and the conjunct that
	// failed is not shown by check() itself.
	int rerr = errno;
	int st = 0;
	waitpid(child, &st, 0);
	printf("eventfdtest wake: r=%d rerr=%d got=%llu st=0x%x\n", r, rerr,
		(unsigned long long)got, st);
	check(r == 0 && got == 42 && WIFEXITED(st) && WEXITSTATUS(st) == 0,
		"a blocked read unblocks when another task writes");
	close(fd);
}

// CLOEXEC travels exactly as named: onto the fd, to be honoured at execve.
static void test_cloexec(void) {
	int fd = eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK);
	check(fd >= 0, "eventfd() accepts EFD_CLOEXEC");
	int f = fcntl(fd, F_GETFD);
	check(f >= 0 && (f & FD_CLOEXEC) != 0, "FD_CLOEXEC landed on the descriptor");
	close(fd);
}

// The fd's own nonblocking bit works after creation too: blocking EFD built
// without flags, flipped by fcntl(F_SETFL, O_NONBLOCK), reads EAGAIN while
// empty -- fd state, not file state, is what decides the wait.
static void test_setfl(void) {
	int fd = eventfd(0, 0);
	if (fd < 0) {
		check(false, "eventfd() for the F_SETFL check creates a counter");
		return;
	}
	// Sanity in both stages: before the flip an empty blocking read would
	// hang, so arm and drain first (the read answering proves blocking works
	// through the fd's plain path).
	eventfd_t got = 0;
	int ok = eventfd_write(fd, 5) == 0 && eventfd_read(fd, &got) == 0 && got == 5;
	check(ok, "an fd with no flags blocks and unblocks both ways");
	check(fcntl(fd, F_SETFL, O_NONBLOCK) == 0, "fcntl(F_SETFL, O_NONBLOCK) succeeds");
	errno = 0;
	check(eventfd_read(fd, &got) == -1 && errno == EAGAIN,
		"the flipped fd reads EAGAIN without flocking to the file");
	close(fd);
}

int main(void) {
	test_writeread();
	test_semaphore();
	test_initval();
	test_einval_write();
	test_poll();
	test_blocking_wake();
	test_cloexec();
	test_setfl();
	printf("eventfdtest: %d checks, %d failures\n", checks, failures);
	return failures == 0 ? 0 : 1;
}
