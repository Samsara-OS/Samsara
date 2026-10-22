// SPDX-License-Identifier: Zlib
// Copyright (C) 2026 Harsh Nikarsa
//
// End-to-end exercise of the socket syscalls, run as a user program.
//
// Everything here goes through mlibc's public socket API and reaches the kernel
// through the Samsara ABI, so a pass means the whole path works: the sysdep
// marshalling, the syscall numbers, `sockaddr_un`'s layout, the filesystem entry
// a `bind` creates, and the blocking and the wakeups. A socket that compiles and
// links but cannot carry a byte between two tasks is exactly what this is for.
//
// Grouped like the other subsystem tests: each case is the one a port would get
// wrong first.

#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <zlib.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static int failures;
static int checks;
static int quiet;

// Each passing case is counted rather than printed. The volume is the reason:
// this program writes through the console pty, where the output is echoed as
// well as displayed, so a per-case line costs twice what it looks like it costs
// and the descriptor eventually blocks on a full buffer. A run that stalls part
// way through with no failure reported is that, not a socket.
static void ok(int cond, const char *what) {
	checks++;
	if (cond) {
		if (!quiet)
			printf("ok   %s\n", what);
	} else {
		printf("FAIL %s: %s\n", what, strerror(errno));
		failures++;
	}
}

static void fill_addr(struct sockaddr_un *sa, const char *path) {
	memset(sa, 0, sizeof(*sa));
	sa->sun_family = AF_UNIX;
	strncpy(sa->sun_path, path, sizeof(sa->sun_path) - 1);
}

// --- stream sockets over a filesystem name ---------------------------------

static void test_stream(void) {
	struct sockaddr_un addr;
	fill_addr(&addr, "/tmp/socktest-stream");
	unlink(addr.sun_path);

	int server = socket(AF_UNIX, SOCK_STREAM, 0);
	ok(server >= 0, "socket(AF_UNIX, SOCK_STREAM)");
	if (server < 0)
		return;

	// Reuse set, so a stale entry from an earlier run does not stop this one.
	int one = 1;
	setsockopt(server, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
	ok(bind(server, (struct sockaddr *)&addr, sizeof(addr)) == 0, "bind");
	ok(listen(server, 4) == 0, "listen");

	// The bind has to produce a real directory entry, or `ls` would not show the
	// socket and a client could not decide whether a server is running.
	struct stat st;
	ok(stat(addr.sun_path, &st) == 0, "the bound path exists in the filesystem");
	ok(S_ISSOCK(st.st_mode), "the bound path is a socket");

	// Non-blocking the listener, so a missing connection fails instead of parking
	// the test for ever.
	fcntl(server, F_SETFL, O_NONBLOCK);
	int client = socket(AF_UNIX, SOCK_STREAM, 0);
	ok(client >= 0, "socket for the client");
	ok(connect(client, (struct sockaddr *)&addr, sizeof(addr)) == 0, "connect");

	int conn = accept(server, NULL, NULL);
	ok(conn >= 0, "accept");

	struct sockaddr_un name;
	socklen_t namelen = sizeof(name);
	ok(getsockname(conn, (struct sockaddr *)&name, &namelen) == 0,
	   "getsockname on the accepted socket");
	// The returned `sun_path` has to be a C string. Every caller reaches it as
	// one, and an unterminated path is whatever happened to be next in the
	// caller's buffer.
	ok(name.sun_path[0] != '\0' && name.sun_path[strlen(name.sun_path)] == 0,
	   "getsockname terminates sun_path");
	ok(namelen == 2 + strlen(addr.sun_path) + 1,
	   "getsockname reports the length including the terminator");
	ok(strcmp(name.sun_path, addr.sun_path) == 0,
	   "the accepted socket reports the name it was reached at");
	socklen_t peerlen = sizeof(name);
	ok(getpeername(conn, (struct sockaddr *)&name, &peerlen) == 0, "getpeername");

	const char *out = "ping";
	ok(send(client, out, 4, 0) == 4, "send");
	char buf[32];
	memset(buf, 0, sizeof(buf));
	ok(recv(conn, buf, sizeof(buf), 0) == 4, "recv");
	ok(memcmp(buf, out, 4) == 0, "the bytes arrived in order");

	const char *back = "pong-pong-pong";
	ok(send(conn, back, 14, 0) == 14, "send the other way");
	memset(buf, 0, sizeof(buf));
	ok(recv(client, buf, sizeof(buf), 0) == 14, "recv the other way");
	ok(memcmp(buf, back, 14) == 0, "the reverse direction is independent");

	// MSG_PEEK: two peeks, then one real read, and the data is still there.
	ok(send(client, "peek-me", 7, 0) == 7, "send for peeking");
	memset(buf, 0, sizeof(buf));
	ok(recv(conn, buf, sizeof(buf), MSG_PEEK) == 7, "recv with MSG_PEEK");
	ok(memcmp(buf, "peek-me", 7) == 0, "MSG_PEEK returned the bytes");
	memset(buf, 0, sizeof(buf));
	ok(recv(conn, buf, sizeof(buf), MSG_PEEK) == 7, "MSG_PEEK again");
	memset(buf, 0, sizeof(buf));
	ok(recv(conn, buf, sizeof(buf), 0) == 7, "the real read after two peeks");
	ok(memcmp(buf, "peek-me", 7) == 0, "MSG_PEEK did not consume");

	// shutdown(SHUT_WR): the peer sees end-of-file, this end still reads.
	ok(shutdown(conn, SHUT_WR) == 0, "shutdown(SHUT_WR)");
	memset(buf, 0, sizeof(buf));
	ok(recv(client, buf, sizeof(buf), 0) == 0,
	   "the peer reads end-of-file after SHUT_WR");

	// ... and the reverse direction still carries data after the shutdown.
	ok(send(conn, "still-open", 10, 0) == 10, "send after SHUT_WR");
	memset(buf, 0, sizeof(buf));
	ok(recv(client, buf, sizeof(buf), 0) == 10, "recv after SHUT_WR");
	ok(memcmp(buf, "still-open", 10) == 0, "the other direction survived SHUT_WR");

	// A dead peer is EPIPE, and whether it is also a signal is what MSG_NOSIGNAL
	// decides.
	//
	// The two cases are told apart by running them in separate processes rather
	// than by blocking SIGPIPE and watching the pending set. Blocking would be
	// the tidier test, but this kernel numbers a signal's mask bit by the signal
	// itself while POSIX numbers it by signal-minus-one, so a mask built by
	// `sigaddset` blocks a bit the kernel does not read: the signal arrives
	// anyway and takes the process down. Observed rather than assumed -- a
	// `sigprocmask(SIG_BLOCK, ...)` here returns success and does nothing
	// useful.
	//
	// A child process is immune to that, which makes it the only way to show what
	// MSG_NOSIGNAL changes.
	ok(close(client) == 0, "closing the client");

	errno = 0;
	ok(send(conn, "gone", 4, MSG_NOSIGNAL) == -1 && errno == EPIPE,
	   "send with MSG_NOSIGNAL to a closed peer is EPIPE");

	// Without the flag the same send raises SIGPIPE, whose default disposition
	// ends the process. A child that is reaped dead is the observable.
	pid_t child = fork();
	if (child == 0) {
		(void)send(conn, "gone", 4, 0);
		_exit(0);
	}
	if (child > 0) {
		int st = 0;
		waitpid(child, &st, 0);
		ok(WIFSIGNALED(st) && WTERMSIG(st) == SIGPIPE,
		   "the same send without MSG_NOSIGNAL raised SIGPIPE");
	}

	close(conn);
	close(server);
	unlink(addr.sun_path);
}

// --- socketpair -------------------------------------------------------------

static void test_socketpair(void) {
	int sv[2];
	ok(socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0, "socketpair");
	if (sv[0] < 0)
		return;

	ok(send(sv[0], "pair", 4, 0) == 4, "send on a socketpair");
	char buf[8];
	memset(buf, 0, sizeof(buf));
	ok(recv(sv[1], buf, sizeof(buf), 0) == 4, "recv on the other end");
	ok(memcmp(buf, "pair", 4) == 0, "the bytes crossed the pair");

	close(sv[0]);
	memset(buf, 0, sizeof(buf));
	ok(recv(sv[1], buf, sizeof(buf), 0) == 0, "the peer of a closed end reads EOF");
	close(sv[1]);
}

// --- O_NONBLOCK -------------------------------------------------------------

static void test_nonblock(void) {
	int sv[2];
	if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) != 0) {
		ok(0, "socketpair for the non-blocking case");
		return;
	}

	// F_GETFL has to report what F_SETFL stored, or a caller cannot tell whether
	// its flag took.
	int before = fcntl(sv[0], F_GETFL);
	ok(before >= 0, "fcntl(F_GETFL)");
	ok(!(before & O_NONBLOCK), "a fresh descriptor is blocking");

	errno = 0;
	ok(fcntl(sv[0], F_SETFL, O_NONBLOCK) == 0, "fcntl(F_SETFL, O_NONBLOCK)");
	ok(fcntl(sv[0], F_GETFL) & O_NONBLOCK, "F_GETFL reports O_NONBLOCK back");

	// Nothing to read and no writer closed, so a read must not park.
	char buf[8];
	errno = 0;
	ok(recv(sv[0], buf, sizeof(buf), 0) == -1 && errno == EAGAIN,
	   "recv on an empty non-blocking socket is EAGAIN, not a block");

	ok(send(sv[1], "x", 1, 0) == 1, "send for the non-blocking read");
	ok(recv(sv[0], buf, sizeof(buf), 0) == 1, "recv on a ready non-blocking socket");
	ok(send(sv[0], "y", 1, 0) == 1, "send on a non-blocking socket with room");

	close(sv[0]);
	close(sv[1]);
}

// --- poll -------------------------------------------------------------------

static void test_poll(void) {
	int sv[2];
	if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) != 0) {
		ok(0, "socketpair for the poll case");
		return;
	}

	struct pollfd pfd;
	pfd.fd = sv[0];
	pfd.events = POLLIN;
	pfd.revents = 0;

	// Nothing yet: a bounded wait must come back empty rather than park for ever.
	ok(poll(&pfd, 1, 0) == 0, "poll on an empty socket times out with no events");

	ok(send(sv[1], "p", 1, 0) == 1, "send for the poll case");
	int n = poll(&pfd, 1, 0);
	ok(n == 1 && (pfd.revents & POLLIN), "poll reports POLLIN once data arrives");

	// The other direction must not be reported to a caller that did not ask for
	// it, or a poller wakes and re-probes for ever.
	pfd.fd = sv[1];
	pfd.events = POLLOUT;
	pfd.revents = 0;
	n = poll(&pfd, 1, 0);
	ok(n == 1 && (pfd.revents & POLLOUT), "poll reports POLLOUT on a writable socket");

	// Hangup: the peer's close makes a read return zero at once, which is POLLIN
	// as well as POLLHUP.
	close(sv[1]);
	pfd.fd = sv[0];
	pfd.events = POLLIN;
	pfd.revents = 0;
	n = poll(&pfd, 1, 0);
	ok(n == 1 && (pfd.revents & (POLLIN | POLLHUP)), "poll reports a hangup");
	close(sv[0]);
}

// --- two processes ----------------------------------------------------------

static void test_two_processes(void) {
	struct sockaddr_un addr;
	fill_addr(&addr, "/tmp/socktest-proc");
	unlink(addr.sun_path);

	// The server binds and listens *before* the fork.
	//
	// The other order is a race the caller has to lose sometimes: a client that
	// reaches `connect` before the server has published its name gets ENOENT,
	// which is what the path lookup says and what POSIX asks for. A server
	// therefore has to be listening before its first client can arrive, and
	// modelling it the other way round tests the race rather than the socket.
	int server = socket(AF_UNIX, SOCK_STREAM, 0);
	ok(server >= 0, "socket for the server");
	if (server < 0)
		return;
	ok(bind(server, (struct sockaddr *)&addr, sizeof(addr)) == 0, "the server binds");
	ok(listen(server, 4) == 0, "the server listens");

	pid_t pid = fork();
	if (pid < 0) {
		ok(0, "fork");
		return;
	}

	if (pid == 0) {
		// The client. Nothing here may block for ever, so the one step that
		// waits is bounded by a short poll.
		int client = socket(AF_UNIX, SOCK_STREAM, 0);
		if (client < 0)
			_exit(1);
		if (connect(client, (struct sockaddr *)&addr, sizeof(addr)) != 0)
			_exit(2);

		struct pollfd pfd = { .fd = client, .events = POLLIN, .revents = 0 };
		if (poll(&pfd, 1, 5000) != 1)
			_exit(3);

		char buf[64];
		ssize_t n = recv(client, buf, sizeof(buf) - 1, 0);
		if (n <= 0)
			_exit(4);
		buf[n] = '\0';

		char reply[80];
		snprintf(reply, sizeof(reply), "%s|echo", buf);
		size_t rlen = strlen(reply);
		if (send(client, reply, rlen, 0) != (ssize_t)rlen)
			_exit(5);

		// Half-close, so the server's read returns zero and knows the client is
		// finished sending.
		shutdown(client, SHUT_WR);
		char tail[16];
		while (recv(client, tail, sizeof(tail), 0) > 0)
			;
		close(client);
		_exit(0);
	}

	int conn = accept(server, NULL, NULL);
	ok(conn >= 0, "accept across two processes");
	if (conn < 0) {
		waitpid(pid, NULL, 0);
		return;
	}

	ok(send(conn, "hello", 5, 0) == 5, "the server sends first");

	char buf[64];
	ssize_t n = recv(conn, buf, sizeof(buf) - 1, 0);
	if (n > 0) {
		buf[n] = '\0';
		ok(strcmp(buf, "hello|echo") == 0,
		   "the reply made the round trip through both processes");
	} else {
		ok(0, "the server received the reply");
	}

	// The client half-closed, so this read returns zero rather than blocking.
	memset(buf, 0, sizeof(buf));
	ok(recv(conn, buf, sizeof(buf), 0) == 0,
	   "the server sees the client's half-close");

	close(conn);
	close(server);
	int status = 0;
	waitpid(pid, &status, 0);
	ok(WIFEXITED(status) && WEXITSTATUS(status) == 0, "the client exited cleanly");
	unlink(addr.sun_path);
}

// --- the refusals -----------------------------------------------------------

static void test_refusals(void) {
	int s = socket(AF_UNIX, SOCK_STREAM, 0);
	if (s < 0) {
		ok(0, "socket for the refusal cases");
		return;
	}

	// A family that does not exist here, and a type that does not. Both have to
	// name themselves, so a caller can tell which half of its request was wrong.
	// A family the network daemon serves, and a type that does not exist at
	// all. socket(AF_INET) stopped being a refusal when lwipd arrived: the
	// libc glue routes it to the daemon and the program gets a descriptor it
	// can close again. The assertion that used to pin the refusal now pins
	// the arrival — a family that exists works, not one that answers no.
	errno = 0;
	int nets = socket(AF_INET, SOCK_STREAM, 0);
	ok(nets >= 0, "socket(AF_INET) is a real socket");
	if (nets >= 0) {
		close(nets);
	}
	errno = 0;
	ok(socket(AF_UNIX, SOCK_DGRAM, 0) == -1 && errno == EPROTOTYPE,
	   "socket(SOCK_DGRAM) is EPROTOTYPE");

	// Connecting to a name nothing has published. ENOENT rather than
	// ECONNREFUSED, because that is what the path lookup says and what POSIX
	// asks for: there is no object at the name, as opposed to an object that is
	// there and not serving.
	struct sockaddr_un addr;
	fill_addr(&addr, "/tmp/socktest-absent");
	int c = socket(AF_UNIX, SOCK_STREAM, 0);
	errno = 0;
	ok(connect(c, (struct sockaddr *)&addr, sizeof(addr)) == -1 && errno == ENOENT,
	   "connect to a name nothing has published is ENOENT");

	// listen with no name to be found at.
	errno = 0;
	ok(listen(s, 4) == -1 && errno == EINVAL, "listen on an unbound socket is EINVAL");

	// recv before there is a peer.
	char buf[8];
	errno = 0;
	ok(recv(s, buf, sizeof(buf), 0) == -1 && errno == ENOTCONN,
	   "recv on an unbound socket is ENOTCONN");

	// A name taken by something that is not a socket.
	struct sockaddr_un onfile;
	fill_addr(&onfile, "/tmp/socktest-file");
	int f = open(onfile.sun_path, O_CREAT | O_RDWR, 0600);
	close(f);
	int c2 = socket(AF_UNIX, SOCK_STREAM, 0);
	errno = 0;
	ok(connect(c2, (struct sockaddr *)&onfile, sizeof(onfile)) == -1
	       && errno == ENOTSOCK,
	   "connect to a regular file is ENOTSOCK");
	unlink(onfile.sun_path);
	close(c2);

	// Two names, one socket, then the same name on a second socket.
	struct sockaddr_un a1;
	fill_addr(&a1, "/tmp/socktest-twice");
	unlink(a1.sun_path);
	if (bind(s, (struct sockaddr *)&a1, sizeof(a1)) != 0) {
		ok(0, "bind for the name-collision cases");
		close(c);
		close(s);
		return;
	}
	errno = 0;
	ok(bind(s, (struct sockaddr *)&a1, sizeof(a1)) == -1,
	   "binding one socket twice fails");

	// A second socket wanting the *same* name. Without SO_REUSEADDR that is
	// EADDRINUSE, which is a different error from EEXIST on purpose: a socket
	// name is not a file name, and a caller binding one needs to be able to tell
	// "something is serving there" from "a file is in the way".
	int t = socket(AF_UNIX, SOCK_STREAM, 0);
	errno = 0;
	ok(bind(t, (struct sockaddr *)&a1, sizeof(a1)) == -1 && errno == EADDRINUSE,
	   "binding a name already in use is EADDRINUSE");

	// ... which SO_REUSEADDR permits here, because the holder has no connection
	// queued to lose.
	int one = 1;
	setsockopt(t, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
	ok(bind(t, (struct sockaddr *)&a1, sizeof(a1)) == 0,
	   "SO_REUSEADDR takes the name from a socket with no connection queued");
	unlink(a1.sun_path);

	close(t);
	close(c);
	close(s);
}

// --- the abstract namespace -------------------------------------------------

static void test_abstract(void) {
	// A leading NUL puts the name outside the filesystem, so there is no entry to
	// create and nothing to clean up afterwards.
	struct sockaddr_un addr;
	memset(&addr, 0, sizeof(addr));
	addr.sun_family = AF_UNIX;
	addr.sun_path[0] = '\0';
	strcpy(&addr.sun_path[1], "samsara-socktest");

	int server = socket(AF_UNIX, SOCK_STREAM, 0);
	ok(server >= 0, "socket for the abstract case");
	if (server < 0)
		return;

	if (bind(server, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
		ok(0, "bind into the abstract namespace");
		close(server);
		return;
	}
	ok(1, "bind into the abstract namespace");

	// Nothing exists at that path, which is the whole point of the namespace.
	ok(access("/samsara-socktest", F_OK) == -1,
	   "an abstract name is not in the filesystem");

	ok(listen(server, 4) == 0, "listen on an abstract socket");

	int client = socket(AF_UNIX, SOCK_STREAM, 0);
	ok(connect(client, (struct sockaddr *)&addr, sizeof(addr)) == 0,
	   "connect to an abstract name");

	int conn = accept(server, NULL, NULL);
	ok(conn >= 0, "accept an abstract connection");

	ok(send(client, "abs", 3, 0) == 3, "send over an abstract connection");
	char buf[8];
	memset(buf, 0, sizeof(buf));
	ok(recv(conn, buf, sizeof(buf), 0) == 3, "recv over an abstract connection");
	ok(memcmp(buf, "abs", 3) == 0, "the bytes arrived");

	close(conn);
	close(client);
	close(server);
}

// --- FIONREAD --------------------------------------------------------------

// "How many bytes can I read without blocking", asked of a socket.
//
// This is the query the X11 transport layer makes before deciding whether to read
// or wait, so it is not an exotic request: it is on the path between an X client
// and its server's first reply. What matters is not that it answers but *what* it
// answers, because the two plausible answers differ in whether a disconnect looks
// like a hang:
//
//   * 0 at end-of-file means a caller polling this sees nothing, waits again, and
//     on a peer that has gone away waits forever. The transport layer is exactly
//     such a caller.
//   * 1 at end-of-file is what a terminal does, because a terminal's read at EOF
//     really does return one byte. A socket is not a terminal: its read at EOF
//     returns 0, once.
//
// So the expectation here is 0 at EOF, and it is asserted rather than tolerated.
// A caller that needs to tell "nothing yet" from "peer is gone" wants poll(2),
// which reports POLLHUP alongside POLLIN.
static void test_fionread(void) {
	struct sockaddr_un addr;
	fill_addr(&addr, "/tmp/socktest-fionread");

	int server = socket(AF_UNIX, SOCK_STREAM, 0);
	ok(server >= 0, "socket for FIONREAD");
	unlink(addr.sun_path);
	ok(bind(server, (struct sockaddr *)&addr, sizeof(addr)) == 0,
	   "bind for FIONREAD");
	ok(listen(server, 1) == 0, "listen for FIONREAD");

	int client = socket(AF_UNIX, SOCK_STREAM, 0);
	ok(connect(client, (struct sockaddr *)&addr, sizeof(addr)) == 0,
	   "connect for FIONREAD");

	int conn = accept(server, NULL, NULL);
	ok(conn >= 0, "accept for FIONREAD");

	int avail = -1;
	ok(ioctl(conn, FIONREAD, &avail) == 0, "FIONREAD on an empty socket");
	ok(avail == 0, "FIONREAD is 0 with nothing buffered");

	// One byte, then three: each count is separate so a partial read cannot be
	// mistaken for a whole one.
	ok(send(client, "a", 1, 0) == 1, "send one byte");
	ok(ioctl(conn, FIONREAD, &avail) == 0, "FIONREAD after one byte");
	ok(avail == 1, "FIONREAD counts exactly one byte");

	ok(send(client, "bcd", 3, 0) == 3, "send three more");
	ok(ioctl(conn, FIONREAD, &avail) == 0, "FIONREAD after four");
	ok(avail == 4, "FIONREAD accumulates");

	// Draining has to be visible, or the count is a running total rather than a
	// count of what is there now.
	char buf[8];
	memset(buf, 0, sizeof(buf));
	ok(recv(conn, buf, 2, 0) == 2, "recv two of the four");
	ok(ioctl(conn, FIONREAD, &avail) == 0, "FIONREAD after a partial read");
	ok(avail == 2, "FIONREAD drops by what was read");

	// The other end must see its own count, not the peer's: the two directions
	// are separate buffers and conflating them would make this a test of nothing.
	avail = -1;
	ok(ioctl(client, FIONREAD, &avail) == 0, "FIONREAD on the sending side");
	ok(avail == 0, "the sending side has nothing to read");

	// Two bytes are still buffered at this point. Closing the peer must not
	// discard them: a sender that is allowed to go away with data in flight has
	// its last write silently lost, and the reader sees a short file rather than
	// a closed one.
	ok(close(client) == 0, "close the peer with two bytes still buffered");
	ok(ioctl(conn, FIONREAD, &avail) == 0, "FIONREAD after the peer closed");
	ok(avail == 2, "buffered data survives the peer's close");

	// Reading them out is still a real read, not an end-of-file report.
	ok(recv(conn, buf, sizeof(buf), 0) == 2, "the last two bytes still arrive");
	ok(memcmp(buf, "cd", 2) == 0, "and they are the right two");

	// Only now is it end of file, and the count is 0 -- not the 1 a terminal
	// would report, because a socket's read at EOF returns 0 rather than the
	// terminal's one EOF byte. A caller deciding whether to read or wait sees 0,
	// waits, and must be told the difference by poll(2)'s POLLHUP rather than
	// being handed a byte that is not there.
	ok(ioctl(conn, FIONREAD, &avail) == 0, "FIONREAD at end of file");
	ok(avail == 0, "FIONREAD is 0 at end of file, not 1");

	// A read at EOF returns 0, once, and does not block -- the whole point of
	// the number above being 0 rather than 1.
	ok(recv(conn, buf, sizeof(buf), 0) == 0, "read at end of file returns 0");

	// And poll reports the hangup, which is the question FIONREAD cannot answer.
	// Without this, "no bytes" and "no peer" are the same value and a client
	// waiting for a reply waits forever.
	struct pollfd pfd = { .fd = conn, .events = POLLIN };
	int n = poll(&pfd, 1, 0);
	ok(n == 1, "poll reports the closed socket is ready");
	ok((pfd.revents & POLLIN) != 0, "a closed socket is readable");
	ok((pfd.revents & POLLHUP) != 0, "and is hung up, which is the other half");

	// An unbound socket has nothing buffered and still answers, rather than
	// failing: a caller asking before connecting wants "nothing", not ENOTTY.
	int lone = socket(AF_UNIX, SOCK_STREAM, 0);
	avail = -1;
	ok(ioctl(lone, FIONREAD, &avail) == 0, "FIONREAD on an unconnected socket");
	ok(avail == 0, "an unconnected socket has nothing to read");
	close(lone);

	// A listening socket's accept queue is a count of connections, not of bytes.
	// Reporting it here would be a number that changes for a reason unrelated to
	// what the request asks.
	avail = -1;
	ok(ioctl(server, FIONREAD, &avail) == 0, "FIONREAD on a listening socket");
	ok(avail == 0, "a listening socket reports bytes, not queued connections");

	// Not a socket at all: ENOTTY is what makes isatty-style probing work, and
	// it is also what a program sees for a request this kernel does not answer.
	int null = open("/dev/zero", O_RDONLY);
	if (null >= 0) {
		avail = -1;
		int r = ioctl(null, 0x1234, &avail);
		ok(r < 0 && errno == ENOTTY, "an unknown request is ENOTTY");
		close(null);
	}

	close(conn);
	close(server);
	unlink(addr.sun_path);
}

// --- Memory mapping ---------------------------------------------------------

// What a dynamic loader needs in order to place an ELF object's segments.
//
// This exists as a question rather than an assumption. A loader maps a shared
// object at an address it chooses, marks the result readable and executable, and
// then tightens some of it back down -- so three capabilities decide whether it can
// work at all, and each of them has to be answered by the kernel rather than
// inferred from a header:
//
//   MAP_FIXED   place a mapping at an address rather than letting the kernel choose
//   PROT_EXEC   mark a mapping executable
//   mprotect    change a mapping's protection afterwards, which is what RELRO and
//               the GOT both need
//
// All three fail with ENOSYS on a kernel that has not implemented them, which
// compiles and then fails at the first dlopen. So they are asked here.
static void test_mmap(void) {
	const size_t len = 4096;
	void *p;
	void *want;

	// The ordinary case: an anonymous private mapping, written to. Everything
	// else assumes this one works.
	p = mmap(NULL, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
	ok(p != MAP_FAILED, "anonymous PROT_READ|PROT_WRITE mapping");
	if (p != MAP_FAILED) {
		memset(p, 0xa5, len);
		ok(((unsigned char *)p)[0] == 0xa5, "the mapping is writable");
		ok(((unsigned char *)p)[len - 1] == 0xa5, "and the whole of it");
	}

	// PROT_EXEC. Checked on the mapping just made, by writing a known instruction
	// through it and calling into it: a mapping that claims to be executable but
	// is not would fail here rather than at the loader's first relocation.
	if (p != MAP_FAILED) {
		static const unsigned char code[] = {
			0xb8, 0x2a, 0x00, 0x00, 0x00,  /* mov $42, %eax */
			0xc3,                          /* ret              */
		};
		void *exec;

		exec = mmap(p, len, PROT_READ | PROT_WRITE | PROT_EXEC,
		            MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
		ok(exec == p, "MAP_FIXED over an existing mapping");
		if (exec == p) {
			memcpy(p, code, sizeof(code));
			ok(((int (*)(void))p)() == 42,
			   "code written into a PROT_EXEC mapping runs");
			ok(mprotect(p, len, PROT_READ) == 0, "mprotect back to read-only");
			ok(mprotect(p, len, PROT_READ | PROT_WRITE | PROT_EXEC) == 0,
			   "and to read-write-execute again");
		}
		munmap(p, len);
	}

	// A mapping at a chosen address, which is the whole point: a loader has to
	// place segments relative to a load base it picked, not wherever the kernel
	// feels like putting them.
	//
	// 0x40000000 rather than a round number below that, so an answer of "yes"
	// cannot come from a region that happens to be free for unrelated reasons.
	want = (void *)0x40000000;
	p = mmap(want, len, PROT_READ | PROT_WRITE,
	         MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
	ok(p == want, "MAP_FIXED at a chosen address");
	if (p == want) {
		memset(p, 0x5a, len);
		ok(((unsigned char *)want)[len / 2] == 0x5a, "and it is usable there");
		munmap(p, len);
	}

	// MAP_FIXED is defined to destroy whatever was at the address, silently. That
	// is what a loader relies on when a segment lands over a previous mapping, so
	// it is checked rather than assumed: map, write, map again at the same place,
	// and require the old contents to be gone.
	p = mmap(want, len, PROT_READ | PROT_WRITE,
	         MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
	if (p != MAP_FAILED) {
		memset(p, 0x11, len);
		p = mmap(want, len, PROT_READ | PROT_WRITE,
		         MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
		ok(p == want, "MAP_FIXED again over the same address");
		if (p == want) {
			int clobbered = 0;
			for (size_t i = 0; i < len; i++)
				if (((unsigned char *)p)[i] != 0)
					clobbered = 1;
			ok(!clobbered, "and it replaced the previous contents");
		}
		munmap(p, len);
	}

	// PROT_EXEC as the *initial* protection, which is how a shared object's text
	// segment is mapped. Separate from the MAP_FIXED case because a kernel can
	// accept one and refuse the other.
	want = (void *)0x41000000;
	p = mmap(want, len, PROT_READ | PROT_EXEC,
	         MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
	ok(p == want, "MAP_FIXED with PROT_EXEC at a chosen address");
	if (p == want) {
		/* Writing to a read-only mapping must fault. In a child, because the
		 * fault is *supposed* to end the process: the kernel raises SIGSEGV and
		 * the default disposition terminates, so doing it here would take the
		 * whole test down and take the remaining cases with it. */
		pid_t child = fork();
		if (child == 0) {
			volatile unsigned char *ro = (unsigned char *)want;
			ro[0] = 0x42;
			/* Reached only if the store did not fault, which would mean the
			 * page was writable after all. Exit with a status the parent can
			 * tell apart from a fatal signal. */
			_exit(42);
		}
		if (child > 0) {
			int st = 0;
			waitpid(child, &st, 0);
			ok(WIFSIGNALED(st) && WTERMSIG(st) == SIGSEGV,
			   "a PROT_EXEC-only mapping faults on write, with SIGSEGV");
			ok(WEXITSTATUS(st) != 42,
			   "and the store really did not happen");
		}
		munmap(p, len);
	}

	// A file mapping, since that is the other half of loading an object.
	{
		int fd = open("/dev/zero", O_RDONLY);
		if (fd >= 0) {
			p = mmap(NULL, len, PROT_READ, MAP_PRIVATE, fd, 0);
			ok(p != MAP_FAILED, "MAP_PRIVATE over a file");
			if (p != MAP_FAILED) {
				ok(((volatile unsigned char *)p)[0] == 0,
				   "and it reads as the file does");
				munmap(p, len);
			}
			close(fd);
		}
	}

	// Two adjacent PROT_EXEC mappings. A loader maps a shared object's text and
	// its data next to each other and then relocates between them, and a kernel
	// with a single executable region rather than per-mapping permissions cannot
	// express that. Asking for two of them back to back is the cheapest way to
	// find out.
	{
		void *a = mmap(NULL, len, PROT_READ | PROT_EXEC,
		               MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
		void *b = NULL;
		ok(a != MAP_FAILED, "first executable mapping for an adjacency check");
		if (a != MAP_FAILED) {
			b = mmap((char *)a + len, len, PROT_READ | PROT_WRITE,
			         MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
			ok(b == (char *)a + len, "a second mapping immediately above it");
			ok(a != MAP_FAILED && b != MAP_FAILED,
			   "an executable mapping and a writable one can be adjacent");
			if (b != MAP_FAILED) {
				memset(b, 0x33, len);
				ok(((unsigned char *)b)[0] == 0x33,
				   "and the writable one really is writable");
				munmap(b, len);
			}
			munmap(a, len);
		}
	}
}

// --- loading a shared object at run time ------------------------------------

// The bytes of `target/libdltest.so`, generated by user/build-dltest.sh. See
// there for why the fixture is carried inside this program rather than found on
// the filesystem.
extern const unsigned char dltest_so[];
extern const unsigned long dltest_so_len;

#define DLTEST_PATH "/tmp/libdltest.so"

// A loader that silently does nothing is the worst outcome available, and it is
// the one most likely: nothing here has to crash for it to happen. So the cases
// are ordered so that each one fails for a distinguishable reason, and the
// error state is checked after every call that can fail -- a `dlopen` that
// returns a handle it should not have is caught before the calls that would
// fault, not after.
static void test_dynamic_loading(void) {
	void *h;
	int (*plain)(int);
	int (*tls_peek)(void);
	int (*tls_bump)(void);
	int (*ctor_ran)(void);
	FILE *f;
	int fd;

	// The object has to exist as a file before any of this means anything, and
	// "exists" is not "was written": a short write on a full filesystem is
	// reported at `fclose`, which is the case every other program here
	// ignores. The size is compared too, because a truncated object can still
	// open and fail somewhere much less legible.
	f = fopen(DLTEST_PATH, "wb");
	if (!f) {
		printf("       cannot create %s: %s\n", DLTEST_PATH,
		       strerror(errno));
		ok(0, "create the object to load");
		return;
	}
	ok(1, "create the object to load");
	ok(fwrite(dltest_so, 1, dltest_so_len, f) == dltest_so_len,
	   "write every byte of it");
	// fclose returns the failure a short write reports; fflush would not.
	ok(fclose(f) == 0, "and close it, which is where a short write shows");
	ok(access(DLTEST_PATH, R_OK) == 0, "the object is there to be opened");

	fd = open(DLTEST_PATH, O_RDONLY);
	ok(fd >= 0, "and can be opened for reading");
	if (fd >= 0) {
		off_t end = lseek(fd, 0, SEEK_END);
		ok(end == (off_t)dltest_so_len,
		   "at the length it was written");
		close(fd);
	}

	// The load itself. RTLD_NOW rather than RTLD_LAZY, so that an unresolvable
	// symbol is reported here rather than at the first call through the PLT --
	// where the failure is a jump to null, which is a fault and tells nothing
	// about which symbol was missing.
	dlerror();
	h = dlopen(DLTEST_PATH, RTLD_NOW);
	if (!h) {
		const char *e = dlerror();
		printf("       dlopen: %s\n", e ? e : "(no message)");
		ok(0, "dlopen the object");
		return;
	}
	ok(1, "dlopen the object");

	// No error state left over. `dlerror` returns NULL when the last call
	// succeeded; a stale non-NULL means something failed and nobody looked,
	// which on a path this short is the same as something failing silently.
	ok(dlerror() == NULL, "dlopen left no error behind");

	// Symbol lookup. `dlsym` returning NULL for a symbol that exists is
	// indistinguishable from success if not checked, so each is checked for
	// non-NULL before it is called.
	plain = (int (*)(int))dlsym(h, "plain");
	ok(plain != NULL, "dlsym finds a plain function");
	tls_peek = (int (*)(void))dlsym(h, "tls_peek");
	ok(tls_peek != NULL, "dlsym finds a thread-local accessor");
	tls_bump = (int (*)(void))dlsym(h, "tls_bump");
	ok(tls_bump != NULL, "dlsym finds the writer for the same thread-local");
	ctor_ran = (int (*)(void))dlsym(h, "ctor_ran");
	ok(ctor_ran != NULL, "dlsym finds the constructor's witness");

	// A symbol that is not there must be reported as not there rather than as
	// a pointer to something. A loader that answered every query with the
	// module's base address would pass every lookup above.
	dlerror();
	ok(dlsym(h, "no_such_symbol_here") == NULL,
	   "dlsym reports a symbol that is not there as absent");
	ok(dlerror() != NULL, "and says so in the error state");

	if (!plain || !tls_peek || !tls_bump || !ctor_ran)
		goto out;

	// A call across the boundary. The relocation for this is a PLT entry the
	// loader has to resolve, so a loader that maps the object without fixing
	// relocations gets here and jumps to an unrelocated address.
	ok(plain(2) == 7, "a call across the boundary returns the right value");
	ok(plain(0) == 1, "and again with a different argument");

	// The thread-local. This is the one that cannot be satisfied by a resolved
	// offset: a statically linked image addresses thread-local data as
	// local-exec, but a loaded object's offset is not known until it is placed,
	// so the read goes through `__tls_get_addr` and a per-module pointer table
	// the loader maintains.
	//
	// 7 and not 0 is the point. Zero is what a buffer that was never
	// initialised looks like, so a loader that mapped the module and did
	// nothing else would pass a `== 0` check and fail this one.
	ok(tls_peek() == 7, "a thread-local reads back its initialiser");

	// Write and read back, so the two are known to be the same storage rather
	// than two things that happen to agree.
	ok(tls_bump() == 8, "incrementing the thread-local changes it");
	ok(tls_peek() == 8, "and the change is visible to the reader");
	ok(tls_bump() == 9, "and it accumulates rather than resetting");

	// The constructor. A module whose `.init_array` does not run is a module
	// with uninitialised statics: silent, and wrong only later and elsewhere.
	ok(ctor_ran() == 1, "the module's constructor ran on load");

out:
	// Reopening an already-loaded object must hand back the same instance
	// rather than mapping a second copy. Two copies means two copies of every
	// thread-local and every static, and a program that loaded a module twice
	// would disagree with itself.
	{
		void *again = dlopen(DLTEST_PATH, RTLD_NOW);
		ok(again == h, "reopening the same object returns the same handle");
		if (again)
			dlclose(again);
	}

	// The thread-local has to survive the close-and-reopen, which it does only
	// if the second dlopen did not re-run the initialisers over the first
	// object's state.
	if (tls_peek)
		ok(tls_peek() == 9, "and its state survived the reopen");

	dlclose(h);

	// An object that does not exist has to fail, and has to fail without
	// taking the process with it. A loader that aborts on a missing file is a
	// loader that cannot run anything with an optional dependency, which is
	// most software.
	dlerror();
	ok(dlopen("/tmp/no-such-object.so", RTLD_NOW) == NULL,
	   "dlopen of a file that is not there fails");
	ok(dlerror() != NULL, "and reports why");
}

// --- the framebuffer character device ---------------------------------------

// The struct definitions below are transcribed from `linux/fb.h`, not included
// from it. That is deliberate: including the header would test the kernel
// against a copy of the kernel's own declarations, and the failure this group
// exists to catch is exactly the case where those two disagree. A test that
// includes the same header it is testing cannot see the disagreement.
//
// The offsets are asserted at run time, so a transcription slip is a reported
// failure rather than a test that quietly measures nothing.
struct fb_bitfield {
	unsigned int offset;
	unsigned int length;
	unsigned int msb_right;
};

struct fb_var_screeninfo {
	unsigned int xres;
	unsigned int yres;
	unsigned int xres_virtual;
	unsigned int yres_virtual;
	unsigned int xoffset;
	unsigned int yoffset;
	unsigned int bits_per_pixel;
	unsigned int grayscale;
	struct fb_bitfield red;
	struct fb_bitfield green;
	struct fb_bitfield blue;
	struct fb_bitfield transp;
	unsigned int nonstd;
	unsigned int activate;
	unsigned int height;
	unsigned int width;
	unsigned int accel_flags;
	unsigned int pixclock;
	unsigned int left_margin;
	unsigned int right_margin;
	unsigned int upper_margin;
	unsigned int lower_margin;
	unsigned int hsync_len;
	unsigned int vsync_len;
	unsigned int sync;
	unsigned int vmode;
	unsigned int rotate;
	unsigned int colorspace;
	unsigned int reserved[4];
};

struct fb_fix_screeninfo {
	char id[16];
	unsigned long smem_start;
	unsigned int smem_len;
	unsigned int type;
	unsigned int type_aux;
	unsigned int visual;
	unsigned int xpanstep;
	unsigned int ypanstep;
	unsigned int ywrapstep;
	unsigned int line_length;
	unsigned long mmio_start;
	unsigned int mmio_len;
	unsigned int accel;
	unsigned short capabilities;
	unsigned short reserved[2];
};

// x86's <asm/page.h>: PAGE_MASK is ~(PAGE_SIZE - 1), *not* PAGE_SIZE - 1. The
// distinction matters because the fbdev video driver reuses the one pair of
// symbols for two unrelated jobs:
//
//     fboff     = smem_start & ~PAGE_MASK      -- low 12 bits
//     fbmem_len = (fboff + smem_len + ~PAGE_MASK) & PAGE_MASK
//                                                  -- a round-up to a frame
//
// Read the other way round -- PAGE_MASK as the low bits -- `~PAGE_MASK` becomes
// the round-up constant and the expression degenerates to `(a - 4096) & 0xfff`,
// which is `a & 0xfff`: the requested length rounded down to nothing. That is
// not a near miss, it asks mmap for zero bytes and gets EINVAL.
#define PAGE_SIZE 4096UL
#define PAGE_MASK (~(PAGE_SIZE - 1))

#define FBIOGET_VSCREENINFO 0x4600
#define FBIOPUT_VSCREENINFO 0x4601
#define FBIOGET_FSCREENINFO 0x4602
#define FBIOPAN_DISPLAY    0x4606

#define FB_TYPE_PACKED_PIXELS 0
#define FB_VISUAL_TRUECOLOR   2

#define FB_ACTIVATE_NOW       0x1
#define FB_ACTIVATE_TEST      0x8

// Every field the fbdev video driver reads, and nothing else. The driver is the
// reason this device's interface has to be exactly right, so the test asserts
// the properties *it* depends on rather than a list of properties that happen to
// be true of the current mode.
//
// The three that decide whether the driver starts at all:
//
//   smem_start   frame-aligned. The driver derives a linear offset from it
//                (`fboff = smem_start & ~PAGE_MASK`, which is the low twelve
//                bits) and draws at `mapping + fboff`, so any set low bit
//                shifts every draw it makes off the start of the mapping.
//   smem_len     large enough to accept the driver's own rounded request. It
//                asks for `(fboff + smem_len + ~PAGE_MASK) & PAGE_MASK`, which
//                is the length rounded up to a frame -- a request longer than
//                the reported length for any mode whose last scanline does not
//                end on a frame boundary.
//   line_length  the scanline stride, in bytes. Zero here would make the driver
//                fall back to `xres_virtual * bpp / 8`, which silently drops any
//                padding the mode actually has.
static void test_framebuffer(void) {
	struct fb_var_screeninfo var;
	struct fb_fix_screeninfo fix;
	unsigned long fbmem_len, fboff, req_len;
	unsigned char *fbmem;
	int fd;

	// The two block sizes, first. Everything after this assumes them, and a
	// struct the wrong size means the ioctl wrote a different number of bytes
	// than the fields below account for.
	ok(sizeof(struct fb_var_screeninfo) == 160,
	   "fb_var_screeninfo is 160 bytes");
	ok(sizeof(struct fb_fix_screeninfo) == 80,
	   "fb_fix_screeninfo is 80 bytes");
	ok(offsetof(struct fb_fix_screeninfo, smem_len) == 24,
	   "fb_fix_screeninfo.smem_len is at 24");
	ok(offsetof(struct fb_fix_screeninfo, line_length) == 52,
	   "fb_fix_screeninfo.line_length is at 52");
	ok(offsetof(struct fb_var_screeninfo, red) == 32,
	   "fb_var_screeninfo.red is at 32");

	fd = open("/dev/fb0", O_RDWR);
	if (fd < 0) {
		// Not a failure: the display can legitimately be absent, and a
		// self-test that cannot run is not a self-test that passes.
		printf("       no /dev/fb0 (%s); framebuffer cases skipped\n",
		       strerror(errno));
		return;
	}

	memset(&var, 0, sizeof(var));
	if (ioctl(fd, FBIOGET_VSCREENINFO, &var) != 0) {
		ok(0, "FBIOGET_VSCREENINFO");
		close(fd);
		return;
	}
	ok(1, "FBIOGET_VSCREENINFO");

	// The geometry has to be self-consistent before anything else is worth
	// checking, because every other field is interpreted relative to it.
	ok(var.xres > 0 && var.yres > 0, "the mode has a non-zero resolution");
	ok(var.xres_virtual >= var.xres && var.yres_virtual >= var.yres,
	   "the virtual screen is at least as large as the visible one");
	ok(var.bits_per_pixel == 24 || var.bits_per_pixel == 32,
	   "the depth is one this device produces");

	// A terminal derives the shift and mask for each channel from these three
	// and nothing else. All zero is not "black": it is a channel of zero width,
	// so every colour collapses to nothing and the screen stays the colour it
	// was. This is the one field where a plausible-looking success hides a
	// device that draws nothing at all.
	ok(var.red.length > 0 && var.green.length > 0 && var.blue.length > 0,
	   "each colour channel has a non-zero width");
	ok(var.red.offset + var.red.length <= var.bits_per_pixel &&
	       var.green.offset + var.green.length <= var.bits_per_pixel &&
	       var.blue.offset + var.blue.length <= var.bits_per_pixel,
	   "each channel fits inside a pixel");
	// The three must not overlap. Overlapping channels are not a different
	// colour, they are a different number of bits per pixel than reported.
	ok(var.red.offset + var.red.length <= var.green.offset ||
	       var.green.offset + var.green.length <= var.red.offset,
	   "red and green do not overlap");
	ok(var.green.offset + var.green.length <= var.blue.offset ||
	       var.blue.offset + var.blue.length <= var.green.offset,
	   "green and blue do not overlap");
	// x86 is little-endian and the bootloader's tag describes left-aligned
	// channels, so zero is the true value. Setting it would tell a program to
	// reverse the channel it is about to write.
	ok(var.red.msb_right == 0 && var.green.msb_right == 0 &&
	       var.blue.msb_right == 0,
	   "channels are left-aligned");

	memset(&fix, 0, sizeof(fix));
	if (ioctl(fd, FBIOGET_FSCREENINFO, &fix) != 0) {
		ok(0, "FBIOGET_FSCREENINFO");
		close(fd);
		return;
	}
	ok(1, "FBIOGET_FSCREENINFO");

	ok(fix.type == FB_TYPE_PACKED_PIXELS, "the framebuffer is packed pixels");
	ok(fix.visual == FB_VISUAL_TRUECOLOR, "the visual is truecolour");
	// See above. The single assertion the driver cannot start without.
	// Page-aligned, which is what makes the driver's derived linear offset come
	// out zero. The offset is the low bits of this field, so *any* set low bit
	// would shift every draw the driver makes off the start of the mapping.
	ok((fix.smem_start & (PAGE_SIZE - 1)) == 0,
	   "smem_start is frame-aligned, so the driver's linear offset is zero");
	ok(fix.smem_start != 0,
	   "smem_start is the physical base, not a stand-in zero");
	ok(fix.smem_len > 0, "the memory area has a length");
	// The stride, cross-checked against the geometry rather than merely
	// required to be non-zero: a driver uses it as `displayWidth`, and one that
	// disagrees with `xres` by even a few bytes draws every scanline shifted.
	ok(fix.line_length >= (unsigned long)var.xres * var.bits_per_pixel / 8,
	   "the scanline is at least as long as the visible row");
	ok(fix.line_length % 4 == 0 || var.bits_per_pixel == 24,
	   "the scanline is a whole number of pixels");
	// Panning is not possible: there is no overscan area behind the visible
	// window. A non-zero step would make a caller believe it could scroll by
	// shifting a window, and it would scroll into whatever the next page held.
	ok(fix.xpanstep == 0 && fix.ypanstep == 0 && fix.ywrapstep == 0,
	   "the display cannot pan");

	// The mapping arithmetic, done here exactly as the driver does it. This is
	// the check that would have caught a device reporting the visible window as
	// its mappable length: the driver rounds the request up to a frame, and a
	// device whose range is the unrounded size refuses the request -- with
	// EINVAL, which reads as a permissions problem and is not one.
	fboff = (unsigned long)fix.smem_start & ~PAGE_MASK;
	req_len = (fboff + fix.smem_len + ~PAGE_MASK) & PAGE_MASK;
	fbmem_len = req_len;
	fbmem = mmap(NULL, fbmem_len, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
	if (fbmem == MAP_FAILED) {
		printf("       mmap of %lu bytes failed: %s\n", fbmem_len,
		       strerror(errno));
		ok(0, "mmap the driver's rounded request");
		close(fd);
		return;
	}
	ok(1, "mmap the driver's rounded request");

	// The mapping must be at least as long as the visible window, or the last
	// scanline runs off the end of it.
	ok(fbmem_len >= (unsigned long)var.yres * fix.line_length,
	   "the mapping covers every scanline");

	// Now the property that no amount of field checking can substitute for:
	// write a pixel through the mapping and read it back, and put a recognisable
	// value at the four corners of the visible window so an off-by-a-page
	// mapping shows up as a read of the wrong address rather than as success.
	//
	// Only the top-left and bottom-right pixels are touched. The driver clears
	// the whole screen through this mapping when it starts, and a test that
	// scribbled over the display would be noticed; two pixels are enough to
	// catch a mapping that is displaced, reflected, or off by a frame.
	{
		unsigned char *tl = fbmem + fboff;
		unsigned char *br = fbmem + fboff +
		                    (unsigned long)(var.yres - 1) * fix.line_length +
		                    (unsigned long)(var.xres - 1) *
		                        (var.bits_per_pixel / 8);
		unsigned char tl_want[4], tl_got[4], br_want[4], br_got[4];
		unsigned int px = var.bits_per_pixel / 8;
		unsigned int i;

		// Two distinct, non-zero, non-black values. Black would pass a
		// round trip through a mapping that is not connected to anything.
		for (i = 0; i < px; i++) {
			tl_want[i] = (unsigned char)(0xa0 + i);
			br_want[i] = (unsigned char)(0x50 + i);
		}
		memcpy(tl, tl_want, px);
		memcpy(br, br_want, px);

		memcpy(tl_got, tl, px);
		memcpy(br_got, br, px);

		ok(memcmp(tl_got, tl_want, px) == 0,
		   "a pixel written at the origin reads back");
		ok(memcmp(br_got, br_want, px) == 0,
		   "a pixel written at the far corner reads back");

		// And the two must be independent. A mapping whose stride is wrong
		// makes the bottom-right write land on top of the top-left one, which
		// passes both round trips above when the two addresses coincide.
		ok(tl != br || var.xres == 1,
		   "the two corner pixels are at different addresses");
		if (tl != br) {
			ok(memcmp(tl, tl_want, px) == 0,
			   "writing one corner does not disturb the other");
		}

		// Put them back to black so the display is left as it was found.
		memset(tl, 0, px);
		memset(br, 0, px);
	}

	// A request past the end of the device is refused rather than clamped. A
	// clamped mapping faults on its last page, which is a much worse failure
	// than a refusal at mmap time -- and a refusal is diagnosable.
	{
		void *too_far = mmap(NULL, fbmem_len + (1u << 20),
		                     PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
		ok(too_far == MAP_FAILED && errno == EINVAL,
		   "a mapping past the end of the device is refused");
	}

	munmap(fbmem, fbmem_len);

	// FBIOPUT_VSCREENINFO. Not optional: the fbdev video driver calls it on
	// every mode, including the mode it just discovered, treats a refusal as
	// "no valid modes", and declines to start at all.
	{
		struct fb_var_screeninfo req = var;
		struct fb_var_screeninfo back;

		req.activate = FB_ACTIVATE_TEST;
		back = req;
		memset(&back, 0, sizeof(back));
		ok(ioctl(fd, FBIOPUT_VSCREENINFO, &req) == 0,
		   "FBIOPUT_VSCREENINFO accepts the mode already running");

		// And it echoes the request back. The driver compares every field and
		// treats a difference as a failure to set the mode, so writing the
		// current mode back instead would zero the margins and sync lengths
		// the caller had just asked for and fail a comparison for a mode that
		// is in fact the mode already running.
		ok(ioctl(fd, FBIOGET_VSCREENINFO, &back) == 0,
		   "the mode is still readable afterwards");
		ok(back.xres == var.xres && back.yres == var.yres &&
		       back.bits_per_pixel == var.bits_per_pixel,
		   "the mode is unchanged after being set");
	}

	// A mode this device cannot honour must be refused, not quietly accepted.
	// Accepting it would leave a caller laying out pixels for a screen that
	// does not exist.
	{
		struct fb_var_screeninfo req = var;

		req.xres = var.xres + 64;
		ok(ioctl(fd, FBIOPUT_VSCREENINFO, &req) == -1 && errno == EINVAL,
		   "a resolution the device does not have is refused");

		req = var;
		req.bits_per_pixel = 8;
		ok(ioctl(fd, FBIOPUT_VSCREENINFO, &req) == -1 && errno == EINVAL,
		   "a depth the device does not have is refused");

		req = var;
		req.green.offset = 0;
		ok(ioctl(fd, FBIOPUT_VSCREENINFO, &req) == -1 && errno == EINVAL,
		   "a colour layout the device does not have is refused");

		// A request for the mode that is running, with a timing field changed.
		// Timings are not properties of this display -- every margin is
		// reported as zero -- so this is accepted, and echoed back, which is
		// what makes the driver's field-by-field comparison succeed.
		req = var;
		req.left_margin = 0;
		req.activate = FB_ACTIVATE_NOW;
		ok(ioctl(fd, FBIOPUT_VSCREENINFO, &req) == 0,
		   "the current mode is accepted with every activate flag");
	}

	// Panning. The only pan the reported geometry admits is none, so anything
	// else is a request that cannot be honoured and is refused rather than
	// answered -- a caller told it panned to an offset with no screen behind it
	// will draw into memory it believes it owns and is not.
	{
		struct fb_var_screeninfo pan = var;

		pan.xoffset = 0;
		pan.yoffset = 0;
		ok(ioctl(fd, FBIOPAN_DISPLAY, &pan) == 0,
		   "a pan of zero is accepted");

		pan.yoffset = 1;
		ok(ioctl(fd, FBIOPAN_DISPLAY, &pan) == -1 && errno == EINVAL,
		   "a pan with nowhere to pan to is refused");
	}

	// The device name is copied out of a 16-byte field, so a full-length name
	// would run off the end of whatever the caller allocated.
	ok(fix.id[sizeof(fix.id) - 1] == 0 || fix.id[0] == 0,
	   "the driver identifier is NUL-terminated within its 16 bytes");

	// Reading the device directly must report the same geometry, since a
	// caller that cannot map still has to learn the shape of the thing.
	{
		unsigned char info[40];

		ok(read(fd, info, sizeof(info)) == (ssize_t)sizeof(info),
		   "the device reports its geometry when read");
		{
			unsigned long w = (unsigned long)info[0] |
			                 ((unsigned long)info[1] << 8) |
			                 ((unsigned long)info[2] << 16) |
			                 ((unsigned long)info[3] << 24);
			ok(w == var.xres,
			   "and the width agrees with FBIOGET_VSCREENINFO");
		}
	}

	close(fd);
}

// --- zlib -------------------------------------------------------------------

// A compressor that links and computes the wrong answer is worse than one that
// fails to build, so this is a round trip rather than a link check.
//
// `libXfont2` requires zlib unconditionally -- configure stops with
// `*** zlib is required` -- and uses it for gzip-compressed bitmap font files. So
// this is on the path between the X server and any font at all, and the only way
// to know the codec works is to run it.
//
// The input is deliberately *compressible*: a run of one byte is what a bitmap
// font's glyph padding actually looks like, and it is the case where a broken
// Huffman or match search produces plausible-looking output of the wrong size
// rather than an obvious failure.
static void test_zlib(void) {
	static unsigned char in[4096];
	static unsigned char out[8192];
	static unsigned char back[4096];
	unsigned char scratch[4096];
	uLong out_len, back_len;
	int rc;

	memset(in, 'A', sizeof(in));
	memset(back, 0, sizeof(back));
	memset(scratch, 0, sizeof(scratch));

	// The checksum functions first: they are the least code and the most likely to
	// be silently wrong, since they produce a number either way. These are the
	// published test vectors, so a wrong answer is unambiguous.
	ok(crc32(0, 0, 0) == 0, "crc32 of nothing is zero");

	/* Printed rather than only compared. A checksum that comes back wrong says
	 * nothing about *why*, and a codec has exactly one arithmetic routine -- both
	 * of these are the same loop over the same bytes -- so seeing the value is
	 * most of the diagnosis. One line, and unlike a per-case listing it does not
	 * risk the pty buffer: this group prints four lines in total. */
	// Adler-32 starts from 1, not 0. `adler32(0, buf, n)` starts from zero and is
	// a *different* checksum -- it comes out one lower in the low half and nine
	// lower in the high half for this input, which is a difference small enough to
	// look like an arithmetic bug in the library and is not one. The documented
	// way to begin is `adler32(0, Z_NULL, 0)`, which yields the 1.
	ok(adler32(0, 0, 0) == 1, "adler32 initialises to 1");

	{
		unsigned long want_crc = 0xcbf43926UL;
		unsigned long want_adler = 0x091e01deUL;
		unsigned long init = adler32(0, 0, 0);
		unsigned long got_crc = crc32(0, (const unsigned char *)"123456789", 9);
		unsigned long got_adler =
		    adler32(init, (const unsigned char *)"123456789", 9);

		printf("       crc32   %08lx (want %08lx)  adler32 %08lx (want %08lx)\n",
		       got_crc, want_crc, got_adler, want_adler);
		ok(got_crc == want_crc, "crc32 of \"123456789\"");
		ok(got_adler == want_adler, "adler32 of \"123456789\"");
	}

	// The round trip. `compress2` at level 9 against 4 KiB of one repeated byte
	// should be far smaller than the input; requiring that is what catches a
	// codec that "works" by storing everything uncompressed.
	out_len = sizeof(out);
	rc = compress2(out, &out_len, in, sizeof(in), 9);
	ok(rc == Z_OK, "compress2 succeeds");
	ok(out_len < sizeof(in) / 4,
	   "and actually compresses a highly compressible input");

	back_len = sizeof(back);
	rc = uncompress(back, &back_len, out, out_len);
	ok(rc == Z_OK, "uncompress succeeds");
	ok(back_len == sizeof(in), "round trip returns every byte");
	ok(memcmp(back, in, sizeof(in)) == 0, "round trip returns the right bytes");

	// The one-shot API has a documented precondition: the destination must be at
	// least compressBound(). Getting that wrong is a buffer overflow, so the
	// bound is checked against what was actually needed.
	ok(compressBound(sizeof(in)) >= sizeof(in),
	   "compressBound covers the uncompressed size");
	ok(out_len <= compressBound(sizeof(in)),
	   "and the compressed output fits inside it");

	// A corrupt stream must be *reported*, not decoded into whatever is in the
	// destination. A codec that returns Z_OK on garbage is the worst failure mode
	// there is, and this is where it shows.
	memcpy(scratch, out, out_len);
	scratch[out_len / 2] ^= 0xff;
	back_len = sizeof(back);
	rc = uncompress(back, &back_len, scratch, out_len);
	ok(rc == Z_DATA_ERROR, "a corrupted stream is rejected, not decoded");
	ok(back_len == 0, "and nothing is reported as decoded");

	// Truncated, which is a different failure and a different return code.
	back_len = sizeof(back);
	rc = uncompress(back, &back_len, out, out_len / 2);
	ok(rc != Z_OK, "a truncated stream is rejected");

	// Streaming, because a caller that does not know its output size up front has
	// to use it, and because the two share very little code with the one-shot
	// path.
	{
		z_stream s;
		uLong produced = 0, consumed = 0;

		memset(&s, 0, sizeof(s));
		s.next_in = in;
		s.avail_in = sizeof(in);
		s.next_out = out;
		s.avail_out = sizeof(out);

		ok(deflateInit(&s, 9) == Z_OK, "deflateInit");
		do {
			rc = deflate(&s, Z_FINISH);
			ok(rc == Z_OK || rc == Z_STREAM_END,
			   "deflate reaches the end of the stream");
			produced = sizeof(out) - s.avail_out;
			consumed = s.total_in;
		} while (rc == Z_OK);
		ok(deflateEnd(&s) == Z_OK, "deflateEnd");
		ok(consumed == sizeof(in), "the stream consumed every input byte");
		ok(produced < sizeof(in) / 4,
		   "and produced a compressed stream, not a stored one");

		memset(&s, 0, sizeof(s));
		s.next_in = out;
		s.avail_in = produced;
		s.next_out = back;
		s.avail_out = sizeof(back);
		ok(inflateInit(&s) == Z_OK, "inflateInit");
		do {
			rc = inflate(&s, Z_FINISH);
			ok(rc == Z_OK || rc == Z_STREAM_END || rc == Z_BUF_ERROR,
			   "inflate runs to completion");
		} while (rc == Z_OK);
		ok(inflateEnd(&s) == Z_OK, "inflateEnd");
		ok(s.total_out == sizeof(in), "the stream decoded to the full length");
		ok(memcmp(back, in, sizeof(in)) == 0,
		   "and the streaming round trip returns the right bytes");
	}

	// gzip framing, which is the case the font reader actually uses: a `.pcf.gz`
	// is a gzip *member* around the raw font, not a bare zlib stream. If this does
	// not work, uncompressed fonts would still render and every compressed one
	// would fail, which is the kind of failure that looks like a missing font.
	{
		z_stream s;
		uLong produced = 0;

		memset(&s, 0, sizeof(s));
		s.next_in = in;
		s.avail_in = sizeof(in);
		s.next_out = out;
		s.avail_out = sizeof(out);
		/* windowBits + 16 selects gzip framing rather than zlib's. */
		ok(deflateInit2(&s, 9, Z_DEFLATED, 15 + 16, 8,
		                Z_DEFAULT_STRATEGY) == Z_OK,
		   "deflateInit2 with gzip framing");
		do {
			rc = deflate(&s, Z_FINISH);
			produced = sizeof(out) - s.avail_out;
		} while (rc == Z_OK);
		ok(deflateEnd(&s) == Z_OK, "deflateEnd after gzip framing");
		ok(produced > 0 && produced < sizeof(in),
		   "a gzip member is produced");

		/* And it carries the gzip magic, which is how the font reader's caller
		 * tells a compressed font from an uncompressed one. */
		ok(produced > 2 && out[0] == 0x1f && out[1] == 0x8b,
		   "and it starts with the gzip magic");

		memset(&s, 0, sizeof(s));
		s.next_in = out;
		s.avail_in = produced;
		s.next_out = back;
		s.avail_out = sizeof(back);
		/* 15 + 32 asks inflate to read the gzip header and trailer itself. */
		ok(inflateInit2(&s, 15 + 32) == Z_OK,
		   "inflateInit2 reads gzip framing");
		do {
			rc = inflate(&s, Z_FINISH);
		} while (rc == Z_OK);
		ok(inflateEnd(&s) == Z_OK, "inflateEnd after gzip framing");
		ok(s.total_out == sizeof(in), "the gzip member decodes to the full length");
		ok(memcmp(back, in, sizeof(in)) == 0, "and to the right bytes");
	}
}


// --- waking a wait that has no timeout ---------------------------------------

/*
 * A wait with no timeout is a different thing from a wait with one.
 *
 * Everything else in this file bounds its waits, because a self-test that hangs
 * is worse than one that fails: it looks like a slow machine. But bounding a
 * wait hides the failure it is there to find, because a kernel that never wakes
 * a blocked reader and a kernel that wakes it a hundred milliseconds late both
 * pass a test with a generous deadline.
 *
 * So this case waits with no timeout at all, and the other end is written by a
 * child *after* the wait has started. That is the shape a server is built out
 * of: the reader is already parked when the answer arrives, so the wake-up is
 * the only thing that can move it. A reader that is handed its data before it
 * gets to the wait has not tested anything.
 *
 * The child is put to sleep first so the write cannot win the race against the
 * parent reaching the wait. If the wake-up does not work, this hangs rather
 * than fails, and that is the observation worth having.
 */
static void test_wakeup(void) {
	int sv[2];
	pid_t pid;

	if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) != 0) {
		ok(0, "socketpair for the wake-up case");
		return;
	}

	pid = fork();
	if (pid < 0) {
		ok(0, "fork for the wake-up case");
		close(sv[0]);
		close(sv[1]);
		return;
	}
	if (pid == 0) {
		/* Late enough that the parent is already parked in the wait. */
		struct timespec nap = { 0, 200 * 1000 * 1000 };
		close(sv[0]);
		nanosleep(&nap, NULL);
		(void)send(sv[1], "awake", 5, 0);
		close(sv[1]);
		_exit(0);
	}

	close(sv[1]);
	{
		struct pollfd pfd = { .fd = sv[0], .events = POLLIN, .revents = 0 };
		int n = poll(&pfd, 1, -1);          /* no timeout: only a wake-up ends this */

		ok(n == 1 && (pfd.revents & POLLIN),
		   "an unbounded wait is woken by a write that arrives while it waits");
	}
	{
		char buf[8];
		ssize_t n = recv(sv[0], buf, sizeof(buf), 0);

		ok(n == 5 && memcmp(buf, "awake", 5) == 0,
		   "the woken wait returns the bytes that woke it");
	}
	close(sv[0]);
	{
		int st = 0;

		waitpid(pid, &st, 0);
	}
}


// The same question again, on a socket that came from `accept` rather than from
// `socketpair`.
//
// This is not the same thing and it is the one that matters here. A socketpair
// is one object from the moment it is created; an accepted socket is a second
// object, created by `accept` from a pending connection, with its own buffer and
// its own wait queue. Everything a server does to a client -- what a display
// server does to every terminal, every window manager, every font tool -- happens
// on the second kind. A wake-up that works on the first kind says nothing about
// the second, and the first kind is the one that is easiest to reach for.
//
// So the shape is a bound and listening socket, a client that connects, a server
// that accepts, and then a wait with no timeout that a child answers *after* the
// wait has started.
static void test_wakeup_accepted(void) {
	struct sockaddr_un addr;
	int server, client, conn;
	pid_t pid;

	fill_addr(&addr, "/tmp/socktest-wakeup-accept");
	unlink(addr.sun_path);

	server = socket(AF_UNIX, SOCK_STREAM, 0);
	if (server < 0) {
		ok(0, "socket for the accepted wake-up case");
		return;
	}
	int one = 1;
	setsockopt(server, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
	if (bind(server, (struct sockaddr *)&addr, sizeof(addr)) != 0 ||
	    listen(server, 4) != 0) {
		ok(0, "bind and listen for the accepted wake-up case");
		close(server);
		return;
	}

	client = socket(AF_UNIX, SOCK_STREAM, 0);
	if (client < 0 || connect(client, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
		ok(0, "connect for the accepted wake-up case");
		close(server);
		return;
	}
	conn = accept(server, NULL, NULL);
	ok(conn >= 0, "accept for the accepted wake-up case");
	if (conn < 0) {
		close(server);
		close(client);
		return;
	}

	pid = fork();
	if (pid < 0) {
		ok(0, "fork for the accepted wake-up case");
		return;
	}
	if (pid == 0) {
		/* The client end, writing late: the parent is already parked. */
		struct timespec nap = { 0, 200 * 1000 * 1000 };

		nanosleep(&nap, NULL);
		(void)send(client, "awake", 5, 0);
		nanosleep(&nap, NULL);
		(void)send(client, "awake", 5, 0);
		_exit(0);
	}

	{
		struct pollfd pfd = { .fd = conn, .events = POLLIN, .revents = 0 };
		int n = poll(&pfd, 1, -1);      /* no timeout: only a wake-up ends this */

		ok(n == 1 && (pfd.revents & POLLIN),
		   "an unbounded wait on an accepted socket is woken by a late write");
	}
	{
		char buf[8];
		ssize_t n = recv(conn, buf, sizeof(buf), 0);

		ok(n == 5 && memcmp(buf, "awake", 5) == 0,
		   "the woken accepted socket returns the bytes that woke it");
	}
	{
		int st = 0;

		waitpid(pid, &st, 0);
	}
	close(conn);
	close(client);
	close(server);
	unlink(addr.sun_path);
}

int main(int argc, char **argv) {
	quiet = !(argc > 1 && argv[1][0] == 'v');

	// The directory the filesystem cases bind into is created here rather than
	// assumed. `init` builds the namespace before it execs anything, and this
	// program is spawned independently of that ordering -- depending on another
	// program's having run first is how a self-test ends up reporting ENOENT for
	// a directory that exists in every normal session.
	//
	// EEXIST is success here, since a previous run's directory is exactly what
	// this wants; anything else is reported, because every filesystem case below
	// depends on it and would otherwise fail for one shared reason.
	int mk = mkdir("/tmp", 01777);
	ok(mk == 0 || errno == EEXIST, "mkdir /tmp");

	printf("=== AF_UNIX stream sockets\n");
	test_stream();
	printf("=== socketpair\n");
	test_socketpair();
	printf("=== O_NONBLOCK\n");
	test_nonblock();
	printf("=== waking an unbounded wait\n");
	test_wakeup();
	printf("=== waking an unbounded wait on an accepted socket\n");
	test_wakeup_accepted();
	printf("=== poll\n");
	test_poll();
	printf("=== two processes\n");
	test_two_processes();
	printf("=== refusals\n");
	test_refusals();
	printf("=== abstract namespace\n");
	test_abstract();
	printf("=== FIONREAD\n");
	test_fionread();
	printf("=== memory mapping\n");
	test_mmap();
	printf("=== loading a shared object\n");
	test_dynamic_loading();
	printf("=== the framebuffer device\n");
	test_framebuffer();
	printf("=== zlib\n");
	test_zlib();

	printf("\nsocktest: %d checks, %d failures\n", checks, failures);
	return failures ? 1 : 0;
}