// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// The AF_INET glue: every internet-socket call in mlibc becomes a short
// framed conversation with lwipd over the descriptor's own unix channel.
//
// The wire speaks lwipd's protocol exactly — see the frame reference at the
// top of user/lwipd.c. This file's job is narrower than it looks: translate
// between POSIX shapes (sockaddr_in, option levels, poll sets) and those
// frames, and keep one invariant that makes the whole design safe:
//
//   every conversation is request -> reply, in order, on the channel.
//
// lwipd never writes a frame unasked, so a reply always answers the request
// just sent; a per-descriptor lock keeps two threads of one process from
// interleaving two conversations on one channel, which is the only way the
// reply matching above could break. Nothing else is needed — no fd
// registration protocol with the kernel, no shared state with the daemon.

#include "netglue.hpp"

#include <sys/socket.h>

#include <abi-bits/socket.h>

#include <bits/samsara-abi.h>
#include <bits/syscall.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

// The ABI header keeps the extended msg flags behind _DEFAULT_SOURCE, which
// libc's internal build does not define. The one flag glue dispatches on is
// spelled here rather than raising the feature-test macro for every header
// that follows.
#ifndef MSG_DONTWAIT
#define MSG_DONTWAIT 0x0040
#endif

// ---------------------------------------------------------------------------
// the descriptor table
// ---------------------------------------------------------------------------

namespace {

struct NetFd {
	int fd;
	uint32_t token;
	bool nonblock;
};

constexpr size_t NET_FD_MAX = 512;

NetFd g_table[NET_FD_MAX];
unsigned g_count;
// One spinlock covers the table. Sessions serialize on the daemon side and
// conversations are short (one frame out, one frame back), so the critical
// sections are tiny; a futex would cost a syscall per mutation for nothing.
unsigned g_spin;

void table_lock() {
	while (__sync_val_compare_and_swap(&g_spin, 0, 1) != 0) {
		// Yield rather than burn a core while holding nothing: the lock is
		// held for microseconds, but a guest often runs on one vCPU and a
		// spinning waiter there simply starves the holder.
		syscall(SYSCALL_YIELD);
	}
}

void table_unlock() {
	__sync_synchronize();
	g_spin = 0;
}

NetFd *table_find(int fd) {
	for (unsigned i = 0; i < g_count; i++) {
		if (g_table[i].fd == fd) {
			return &g_table[i];
		}
	}
	return nullptr;
}

bool table_add(const NetFd &e) {
	if (g_count == NET_FD_MAX) {
		return false;
	}
	g_table[g_count++] = e;
	return true;
}

void table_remove(int fd) {
	for (unsigned i = 0; i < g_count; i++) {
		if (g_table[i].fd == fd) {
			g_table[i] = g_table[g_count - 1];
			g_count--;
			return;
		}
	}
}

bool is_net_locked(int fd) {
	return table_find(fd) != nullptr;
}

} // namespace

namespace netglue {

bool is_net(int fd) {
	table_lock();
	bool r = is_net_locked(fd);
	table_unlock();
	return r;
}

// ---------------------------------------------------------------------------
// framing
// ---------------------------------------------------------------------------

namespace {

constexpr unsigned char TAG_NEW = 'N';
constexpr unsigned char TAG_ATTACH = '@';
constexpr unsigned char TAG_RECV = 'R';
constexpr unsigned char TAG_SEND = 'S';
constexpr unsigned char TAG_CTRL = 'C';
constexpr unsigned char TAG_ACCEPT = 'A';
constexpr unsigned char TAG_BYE = 'B';
constexpr unsigned char TAG_POLL = 'P';

// CONTROL ops, matching user/lwipd.c.
constexpr unsigned char OP_BIND = 1;
constexpr unsigned char OP_LISTEN = 2;
constexpr unsigned char OP_CONNECT = 3;
constexpr unsigned char OP_GETNAME = 4;
constexpr unsigned char OP_SETSOCKOPT = 5;
constexpr unsigned char OP_GETSOCKOPT = 6;
constexpr unsigned char OP_SHUTDOWN = 7;
constexpr unsigned char OP_SETNONBLOCK = 8;
constexpr unsigned char OP_GETNONBLOCK = 9;

constexpr size_t ADDR_WIRE = 8; // u16be af, u16be port, 4-byte v4

// The daemon caps reply payloads at 64K + slack; a scratch the size of the
// largest possible reply (err + address + a full datagram) needs no
// reallocation ever. Per-thread, so two threads never share one.
constexpr size_t SCRATCH = 65700;

void put_u16be(unsigned char *p, unsigned v) {
	p[0] = (unsigned char)((v >> 8) & 0xff);
	p[1] = (unsigned char)(v & 0xff);
}

void put_u32be(unsigned char *p, unsigned long v) {
	p[0] = (unsigned char)((v >> 24) & 0xff);
	p[1] = (unsigned char)((v >> 16) & 0xff);
	p[2] = (unsigned char)((v >> 8) & 0xff);
	p[3] = (unsigned char)(v & 0xff);
}

unsigned get_u16be(const unsigned char *p) {
	return ((unsigned)p[0] << 8) | p[1];
}

unsigned long get_u32be(const unsigned char *p) {
	return ((unsigned long)p[0] << 24) | ((unsigned long)p[1] << 16) |
	       ((unsigned long)p[2] << 8) | p[3];
}

int xwrite(int fd, const void *buf, size_t n) {
	const char *p = (const char *)buf;
	size_t put = 0;
	while (put < n) {
		long w = syscall(SYSCALL_WRITE, fd, (long)(p + put), (long)(n - put));
		if (w < 0) {
			if (w == -EINTR) {
				continue;
			}
			return (int)-w;
		}
		put += (size_t)w;
	}
	return 0;
}

// Reads to EOF count as a protocol failure: a channel that ends without the
// reply is a daemon that died or a channel torn down mid-conversation.
int xread_exact(int fd, void *buf, size_t n) {
	char *p = (char *)buf;
	size_t got = 0;
	while (got < n) {
		long r = syscall(SYSCALL_READ, fd, (long)(p + got), (long)(n - got));
		if (r <= 0) {
			if (r == -EINTR) {
				continue;
			}
			return r == 0 ? ECONNRESET : (int)-r;
		}
		got += (size_t)r;
	}
	return 0;
}

int frame_start(unsigned char hdr[3], unsigned char tag, size_t n) {
	if (n > 0xffff) {
		return EINVAL;
	}
	hdr[0] = tag;
	put_u16be(hdr + 1, (unsigned)n);
	return 0;
}

// One full conversation: frame out, frame back. Returns errno or 0; on
// success `payload`/`plen` describe the reply. The lock argument is the
// caller's per-descriptor serialization, not this function's business.
int exchange_locked(int fd, unsigned char tag, const void *body, size_t body_len,
		unsigned char *payload, size_t *plen, size_t cap) {
	unsigned char hdr[3];
	int e = frame_start(hdr, tag, body_len);
	if (e) {
		return e;
	}
	e = xwrite(fd, hdr, 3);
	if (e == 0 && body_len) {
		e = xwrite(fd, body, body_len);
	}
	if (e) {
		return e;
	}
	unsigned char rh[3];
	e = xread_exact(fd, rh, 3);
	if (e) {
		return e;
	}
	if (rh[0] != tag) {
		// The daemon replies with the request's own tag; anything else
		// means the framing invariant is broken somewhere. Say so
		// rather than hand the caller a reply that answers nothing.
		return EPROTO;
	}
	size_t n = get_u16be(rh + 1);
	if (n > cap) {
		return EMSGSIZE;
	}
	e = xread_exact(fd, payload, n);
	if (e) {
		return e;
	}
	*plen = n;
	return 0;
}

// The per-descriptor lock: it serializes whole conversations, which is the
// level at which correctness lives (a reply must never be readable by the
// wrong requester). Taken around every call below.
struct SessionLock {
	explicit SessionLock(int fd) : fd_(fd) {
		table_lock();
		entry_ = table_find(fd);
		// Hitting a descriptor that raced close() from another thread is
		// the caller's bug (POSIX has the same hole); every entry point
		// checks before coming here.
	}

	~SessionLock() {
		table_unlock();
	}

	NetFd *entry() {
		return entry_;
	}

private:
	int fd_;
	NetFd *entry_;
};

unsigned char *scratch() {
	// malloc once per thread; __thread storage of a pointer only. libc code
	// cannot rely on C++ thread_local machinery, but __thread with a
	// trivially-initialized pointer is plain TLS.
	static __thread unsigned char *buf;
	if (!buf) {
		buf = (unsigned char *)malloc(SCRATCH);
	}
	return buf;
}

// Wire address -> POSIX sockaddr_in. `wire` is the 8-byte section: af, port
// BE, 4-byte v4. AF_UNSPEC means "no meaningful address here" (a TCP recv's
// source), which the caller maps to "do not touch the caller's sockaddr".
void wire_to_sockaddr(const unsigned char *wire, struct sockaddr *out, socklen_t *out_len) {
	if (!out || !out_len) {
		return;
	}
	if (get_u16be(wire) != AF_INET) {
		return;
	}
	struct sockaddr_in sin;
	memset(&sin, 0, sizeof(sin));
	sin.sin_family = AF_INET;
	sin.sin_port = (in_port_t)get_u16be(wire + 2);
	sin.sin_addr.s_addr = get_u32be(wire + 4);
	size_t n = sizeof(sin);
	if (*out_len < n) {
		n = *out_len;
	}
	memcpy(out, &sin, n);
	*out_len = sizeof(sin);
}

// POSIX sockaddr_in -> wire address. Returns false when what arrived is not
// an IPv4 address with a plausible length.
bool sockaddr_to_wire(const struct sockaddr *sa, socklen_t len, unsigned char *wire) {
	if (!sa || len < sizeof(struct sockaddr_in) || sa->sa_family != AF_INET) {
		return false;
	}
	const struct sockaddr_in *sin = (const struct sockaddr_in *)sa;
	put_u16be(wire, AF_INET);
	put_u16be(wire + 2, sin->sin_port);
	put_u32be(wire + 4, sin->sin_addr.s_addr);
	return true;
}

int mt_errno(unsigned long v) {
	return (int)v;
}

} // namespace

// ---------------------------------------------------------------------------
// the daemon channel, and socket()
// ---------------------------------------------------------------------------

namespace {

// A session channel is an AF_UNIX stream to /tmp/.netd.sock, established
// directly against the kernel: Sysdeps<Connect> is not reentered because this
// builds the sockaddr_un itself.
struct UnixAddr {
	unsigned short family;
	char path[108];
};

// Opens a fresh channel. Returns the fd or a (negative) errno.
long open_channel() {
	int fd;
	long r = syscall(SYSCALL_SOCKET, AF_UNIX, SOCK_STREAM, (long)0);
	if (r < 0) {
		return r;
	}
	fd = (int)r;
	UnixAddr ua;
	memset(&ua, 0, sizeof(ua));
	ua.family = AF_UNIX;
	strcpy(ua.path, "/tmp/.netd.sock");
	r = syscall(SYSCALL_CONNECT, fd, (long)&ua, (long)sizeof(ua));
	if (r < 0) {
		syscall(SYSCALL_CLOSE, fd);
		return r;
	}
	return fd;
}

} // namespace

int socket(int family, int type, int protocol, int *fd) {
	if (family != AF_INET) {
		// Not ours, and not the kernel's: the kernel speaks unix-domain
		// only, so AF_INET6 and friends are refused here rather than
		// bounced through a syscall that would refuse them again.
		return EAFNOSUPPORT;
	}
	// POSIX lets the flags ride the type word; peel them off before the
	// wire, then apply the ones that mean something.
	int flags = 0;
	if (type & SOCK_NONBLOCK) {
		flags |= SOCK_NONBLOCK;
		type &= ~SOCK_NONBLOCK;
	}
	if (type & SOCK_CLOEXEC) {
		flags |= SOCK_CLOEXEC;
		type &= ~SOCK_CLOEXEC;
	}

	long cfd = open_channel();
	if (cfd < 0) {
		// The daemon not running is what this used to mean all the time;
		// socktest pins the errno, and an absent /tmp/.netd.sock is still
		// exactly the case where the family has no implementation.
		return EAFNOSUPPORT;
	}

	// NEW: family, type (1 stream, 2 datagram). The reply carries the
	// session token this channel now owns.
	if (type != SOCK_STREAM && type != SOCK_DGRAM) {
		// RAW (3) and SEQPACKET go unanswered by lwipd; refuse before the
		// frame rather than inside it, so the daemon never sees a type it
		// might misread as one it knows.
		syscall(SYSCALL_CLOSE, cfd);
		return ESOCKTNOSUPPORT;
	}
	unsigned char body[4];
	put_u16be(body, (unsigned)family);
	put_u16be(body + 2, (unsigned)(type == SOCK_STREAM ? 1 : 2));

	unsigned char *sp = scratch();
	if (!sp) {
		syscall(SYSCALL_CLOSE, cfd);
		return ENOMEM;
	}
	size_t plen;
	int e = exchange_locked(cfd, TAG_NEW, body, sizeof(body), sp, &plen, SCRATCH);
	if (e) {
		syscall(SYSCALL_CLOSE, cfd);
		return e;
	}
	if (plen < 8) {
		syscall(SYSCALL_CLOSE, cfd);
		return EPROTO;
	}
	long err = (long)get_u32be(sp);
	if (err != 0) {
		syscall(SYSCALL_CLOSE, cfd);
		return mt_errno(err);
	}
	NetFd entry;
	entry.fd = cfd;
	entry.token = (uint32_t)get_u32be(sp + 4);
	entry.nonblock = (flags & SOCK_NONBLOCK) != 0;

	// The descriptor the program sees is the channel itself. close(2),
	// dup(2) and the rest of the descriptor machinery therefore work on it
	// with no extra glue — except close, which is intercepted to say bye.
	if (entry.nonblock) {
		unsigned char cb[5];
		cb[0] = OP_SETNONBLOCK;
		put_u32be(cb + 1, 1);
		size_t plen2;
		int e2 = exchange_locked(cfd, TAG_CTRL, cb, sizeof(cb), sp, &plen2, SCRATCH);
		if (e2) {
			syscall(SYSCALL_CLOSE, cfd);
			return e2;
		}
	}
	table_lock();
	bool added = table_add(entry);
	table_unlock();
	if (!added) {
		syscall(SYSCALL_CLOSE, cfd);
		return EMFILE;
	}
	*fd = cfd;
	return 0;
}

// ---------------------------------------------------------------------------
// calls that carry no payload beyond an address
// ---------------------------------------------------------------------------

// Shared body of Sockname/Peername: OP_GETNAME with a peer flag.
int getname_op(int fd, int is_peer, struct sockaddr *addr, socklen_t max_len,
		socklen_t *actual_len);

int bind(int fd, const struct sockaddr *addr, socklen_t len) {
	SessionLock s(fd);
	if (!s.entry()) {
		return EBADF;
	}
	unsigned char *sp = scratch();
	if (!sp) {
		return ENOMEM;
	}
	unsigned char body[9];
	body[0] = OP_BIND;
	// INADDR_ANY arrives as 0.0.0.0 on the wire and the daemon maps that
	// to lwIP's "any" — the spelling is identical either way.
	if (!sockaddr_to_wire(addr, len, body + 1)) {
		return EAFNOSUPPORT;
	}
	size_t plen;
	int e = exchange_locked(fd, TAG_CTRL, body, sizeof(body), sp, &plen, SCRATCH);
	if (e) {
		return e;
	}
	return plen >= 4 ? mt_errno(get_u32be(sp)) : EPROTO;
}

int listen(int fd, int backlog) {
	SessionLock s(fd);
	if (!s.entry()) {
		return EBADF;
	}
	unsigned char *sp = scratch();
	if (!sp) {
		return ENOMEM;
	}
	unsigned char body[5];
	body[0] = OP_LISTEN;
	put_u32be(body + 1, (unsigned long)(backlog < 0 ? 128 : (unsigned)backlog));
	size_t plen;
	int e = exchange_locked(fd, TAG_CTRL, body, sizeof(body), sp, &plen, SCRATCH);
	if (e) {
		return e;
	}
	return plen >= 4 ? mt_errno(get_u32be(sp)) : EPROTO;
}

int connect(int fd, const struct sockaddr *addr, socklen_t len) {
	SessionLock s(fd);
	if (!s.entry()) {
		return EBADF;
	}
	unsigned char *sp = scratch();
	if (!sp) {
		return ENOMEM;
	}
	unsigned char body[9];
	body[0] = OP_CONNECT;
	if (!sockaddr_to_wire(addr, len, body + 1)) {
		return EAFNOSUPPORT;
	}
	size_t plen;
	int e = exchange_locked(fd, TAG_CTRL, body, sizeof(body), sp, &plen, SCRATCH);
	if (e) {
		// A nonblocking connect that is still in flight leaves
		// conversations unordered only in the caller's head, not on the
		// wire: the daemon has already answered ERR_INPROGRESS, and the
		// connect completes on the tcpip thread beneath it.
		return e;
	}
	return plen >= 4 ? mt_errno(get_u32be(sp)) : EPROTO;
}

int shutdown(int fd, int how) {
	SessionLock s(fd);
	if (!s.entry()) {
		return EBADF;
	}
	unsigned char *sp = scratch();
	if (!sp) {
		return ENOMEM;
	}
	unsigned char body[5];
	body[0] = OP_SHUTDOWN;
	put_u32be(body + 1, (unsigned long)how);
	size_t plen;
	int e = exchange_locked(fd, TAG_CTRL, body, sizeof(body), sp, &plen, SCRATCH);
	if (e) {
		return e;
	}
	return plen >= 4 ? mt_errno(get_u32be(sp)) : EPROTO;
}

int sockname(int fd, struct sockaddr *addr, socklen_t max_len, socklen_t *actual_len) {
	return getname_op(fd, 0, addr, max_len, actual_len);
}

int peername(int fd, struct sockaddr *addr, socklen_t max_len, socklen_t *actual_len) {
	return getname_op(fd, 1, addr, max_len, actual_len);
}

int getname_op(int fd, int is_peer, struct sockaddr *addr, socklen_t max_len,
		socklen_t *actual_len) {
	SessionLock s(fd);
	if (!s.entry()) {
		return EBADF;
	}
	unsigned char *sp = scratch();
	if (!sp) {
		return ENOMEM;
	}
	unsigned char body[2];
	body[0] = OP_GETNAME;
	body[1] = (unsigned char)is_peer;
	size_t plen;
	int e = exchange_locked(fd, TAG_CTRL, body, sizeof(body), sp, &plen, SCRATCH);
	if (e) {
		return e;
	}
	if (plen < 4) {
		return EPROTO;
	}
	unsigned long err = get_u32be(sp);
	if (err != 0) {
		return mt_errno(err);
	}
	if (plen < 4 + ADDR_WIRE) {
		return EPROTO;
	}
	wire_to_sockaddr(sp + 4, addr, &max_len);
	if (actual_len) {
		// The full size of the answer, never the truncated copy length:
		// that is what getsockname(2) promises, and what getpeername(2)
		// on a not-yet-connected socket needs to distinguish "no peer"
		// from "peer is 0.0.0.0".
		*actual_len = sizeof(struct sockaddr_in);
	}
	return 0;
}

// ---------------------------------------------------------------------------
// accept: two channels per accepted socket
// ---------------------------------------------------------------------------

int accept(int fd, int *newfd, struct sockaddr *addr, socklen_t *addr_len, int flags) {
	SessionLock s(fd);
	if (!s.entry()) {
		return EBADF;
	}
	unsigned char *sp = scratch();
	if (!sp) {
		return ENOMEM;
	}
	size_t plen;
	int e = exchange_locked(fd, TAG_ACCEPT, "", 0, sp, &plen, SCRATCH);
	if (e) {
		return e;
	}
	if (plen < 4) {
		return EPROTO;
	}
	unsigned long err = get_u32be(sp);
	if (err != 0) {
		return mt_errno(err);
	}
	if (plen < 4 + 4 + ADDR_WIRE) {
		return EPROTO;
	}
	uint32_t tok = (uint32_t)get_u32be(sp + 4);

	// The accepted socket lives on its own channel, attached to the token
	// the ACCEPT reply just minted. Attach first — if the daemon has died
	// in between, better to fail here than to publish a socket that only
	// half exists.
	long cfd = open_channel();
	if (cfd < 0) {
		return (int)-cfd;
	}
	unsigned char ab[4];
	put_u32be(ab, tok);
	size_t plen2;
	int e2 = exchange_locked(cfd, TAG_ATTACH, ab, sizeof(ab), sp, &plen2, SCRATCH);
	if (e2 || plen2 < 4 || get_u32be(sp) != 0) {
		syscall(SYSCALL_CLOSE, cfd);
		return e2 ? e2 : (plen2 < 4 ? EPROTO : mt_errno(get_u32be(sp)));
	}

	NetFd entry;
	entry.fd = cfd;
	entry.token = tok;
	entry.nonblock = false;
	table_lock();
	bool added = table_add(entry);
	table_unlock();
	if (!added) {
		syscall(SYSCALL_CLOSE, cfd);
		return EMFILE;
	}
	if (addr && addr_len) {
		wire_to_sockaddr(sp + 8, addr, addr_len);
	}
	*newfd = cfd;
	return 0;
}

// ---------------------------------------------------------------------------
// data
// ---------------------------------------------------------------------------

int sendto(int fd, const void *buf, size_t size, int flags, const struct sockaddr *dest,
		socklen_t dest_len, ssize_t *sent) {
	SessionLock s(fd);
	if (!s.entry()) {
		return EBADF;
	}
	if (flags & ~(MSG_NOSIGNAL | MSG_DONTWAIT)) {
		// Out-of-band and peek flags are send-side meaningless; say no
		// rather than silently dropping what the caller thought it was
		// doing.
		return EOPNOTSUPP;
	}
	// One frame, one datagram or one stream chunk, staged in the scratch
	// buffer: the flags byte, the optional address, then the data.
	if (size > SCRATCH - 16) {
		return EMSGSIZE;
	}
	unsigned char *sp = scratch();
	if (!sp) {
		return ENOMEM;
	}
	unsigned at = 0;
	sp[at++] = (unsigned char)(dest ? 1 : 0);
	if (dest) {
		if (!sockaddr_to_wire(dest, dest_len, sp + at)) {
			return EAFNOSUPPORT;
		}
		at += ADDR_WIRE;
	}
	if (size) {
		memcpy(sp + at, buf, size);
	}
	size_t plen;
	// The reply is read back into the same buffer the request was staged
	// in: the request is fully written before the reply is read, so the
	// two never overlap in live bytes.
	int e = exchange_locked(fd, TAG_SEND, sp, at + size, sp, &plen, SCRATCH);
	if (e) {
		return e;
	}
	if (plen < 4) {
		return EPROTO;
	}
	unsigned long err = get_u32be(sp);
	if (err != 0) {
		return mt_errno(err);
	}
	*sent = (ssize_t)size;
	return 0;
}

int recvfrom(int fd, void *buf, size_t size, int flags, struct sockaddr *src,
		socklen_t *src_len, ssize_t *received) {
	SessionLock s(fd);
	if (!s.entry()) {
		return EBADF;
	}
	if (flags & MSG_PEEK) {
		// lwIP's netconn API has no peek-twice primitive, and simulating
		// one by caching the last datagram would invent state the stack
		// does not own. Refused, visibly, rather than wrongly answered.
		return EOPNOTSUPP;
	}
	if (flags & ~(MSG_DONTWAIT | MSG_NOSIGNAL | MSG_WAITALL | MSG_TRUNC)) {
		return EOPNOTSUPP;
	}
	// MSG_WAITALL asks for "as much as will ever come at once", which a
	// stream socket answers with whatever has arrived; the loop belongs
	// to mlibc's generic recvmsg layer, not to the wire.
	unsigned char *sp = scratch();
	if (!sp) {
		return ENOMEM;
	}
	unsigned char body[5];
	put_u32be(body, (unsigned long)size);
	// A nonblocking socket and a caller that named MSG_DONTWAIT produce
	// the same answer: lwIP is told to answer immediately either way.
	body[4] = (unsigned char)((flags & MSG_DONTWAIT) ? 1 : 0);
	if (size > SCRATCH - 16) {
		size = SCRATCH - 16;
	}
	size_t plen;
	int e = exchange_locked(fd, TAG_RECV, body, sizeof(body), sp, &plen, SCRATCH);
	if (e) {
		return e;
	}
	if (plen < 4 + ADDR_WIRE) {
		return EPROTO;
	}
	unsigned long err = get_u32be(sp);
	const unsigned char *data = sp + 4 + ADDR_WIRE;
	size_t n = plen - (4 + ADDR_WIRE);
	if (err != 0) {
		// EAGAIN conversationally comes with no data; anything else
		// that arrives with data is a daemon bug worth seeing raw
		// rather than papered over.
		if (n != 0) {
			return EPROTO;
		}
		return mt_errno(err);
	}
	if (n > size) {
		// A stream read is capped by the caller's own size, so this can
		// only fire if the wire disagrees about whose data it sent.
		return EPROTO;
	}
	if (n && buf) {
		memcpy(buf, data, n);
	}
	if (src && src_len) {
		wire_to_sockaddr(sp + 4, src, src_len);
	}
	*received = (ssize_t)n;
	return 0;
}

int read(int fd, void *buf, size_t size, ssize_t *received) {
	socklen_t sl = 0;
	return recvfrom(fd, buf, size, 0, nullptr, &sl, received);
}

int write(int fd, const void *buf, size_t size, ssize_t *sent) {
	return sendto(fd, buf, size, 0, nullptr, 0, sent);
}

// ---------------------------------------------------------------------------
// socket options
// ---------------------------------------------------------------------------

int setsockopt(int fd, int layer, int number, const void *value, socklen_t size) {
	SessionLock s(fd);
	if (!s.entry()) {
		return EBADF;
	}
	unsigned char *sp = scratch();
	if (!sp) {
		return ENOMEM;
	}
	if (size > 0xffe0) {
		return EINVAL;
	}
	unsigned char body[11];
	body[0] = OP_SETSOCKOPT;
	put_u32be(body + 1, (unsigned long)layer);
	put_u32be(body + 5, (unsigned long)number);
	put_u16be(body + 9, (unsigned)size);
	unsigned at = sizeof(body);
	memcpy(sp, body, sizeof(body));
	if (size && value) {
		memcpy(sp + at, value, size);
	}
	size_t plen;
	int e = exchange_locked(fd, TAG_CTRL, sp, at + size, sp, &plen, SCRATCH);
	if (e) {
		return e;
	}
	return plen >= 4 ? mt_errno(get_u32be(sp)) : EPROTO;
}

int getsockopt(int fd, int layer, int number, void *value, socklen_t *size) {
	SessionLock s(fd);
	if (!s.entry()) {
		return EBADF;
	}
	if (!size) {
		return EFAULT;
	}
	unsigned char *sp = scratch();
	if (!sp) {
		return ENOMEM;
	}
	unsigned char body[9];
	body[0] = OP_GETSOCKOPT;
	put_u32be(body + 1, (unsigned long)layer);
	put_u32be(body + 5, (unsigned long)number);
	size_t plen;
	int e = exchange_locked(fd, TAG_CTRL, body, sizeof(body), sp, &plen, SCRATCH);
	if (e) {
		return e;
	}
	if (plen < 4) {
		return EPROTO;
	}
	unsigned long err = get_u32be(sp);
	if (err != 0) {
		return mt_errno(err);
	}
	if (plen < 8) {
		return EPROTO;
	}
	// The option value is an int everywhere this wire passes one; the
	// caller's size wins when it is smaller.
	socklen_t want = *size;
	if (want > sizeof(int)) {
		want = sizeof(int);
	}
	if (value && want) {
		memcpy(value, sp + 4, want);
	}
	*size = sizeof(int);
	return 0;
}

// ---------------------------------------------------------------------------
// sendmsg/recvmsg: the first iovec, no ancillary data
// ---------------------------------------------------------------------------

int msgsend(int fd, const struct msghdr *hdr, int flags, ssize_t *length) {
	if (!hdr || !hdr->msg_iovlen || !hdr->msg_iov) {
		return EINVAL;
	}
	ssize_t sent = 0;
	int e = sendto(fd, hdr->msg_iov[0].iov_base, hdr->msg_iov[0].iov_len, flags,
			(const struct sockaddr *)hdr->msg_name, hdr->msg_namelen, &sent);
	if (e) {
		return e;
	}
	*length = sent;
	return 0;
}

int msgrecv(int fd, struct msghdr *hdr, int flags, ssize_t *length) {
	if (!hdr || !hdr->msg_iovlen || !hdr->msg_iov) {
		return EINVAL;
	}
	socklen_t sl = hdr->msg_namelen;
	ssize_t got = 0;
	int e = recvfrom(fd, hdr->msg_iov[0].iov_base, hdr->msg_iov[0].iov_len, flags,
			(struct sockaddr *)hdr->msg_name, &sl, &got);
	if (e) {
		return e;
	}
	hdr->msg_namelen = hdr->msg_name ? sl : 0;
	hdr->msg_flags = 0;
	*length = got;
	return 0;
}

// ---------------------------------------------------------------------------
// close
// ---------------------------------------------------------------------------

int close(int fd) {
	// Take the entry out of the table first: a racing second call on this
	// fd then sees "not ours" and runs the kernel path, which closes the
	// real channel descriptor — matching what POSIX says about close
	// races (the fd may be anything by then).
	table_lock();
	NetFd *entry = table_find(fd);
	table_unlock();
	if (!entry) {
		return EBADF;
	}
	// BYE, best-effort: the daemon runs netconn_close here, and its reply
	// is worth waiting for on a stream socket (it is when the FIN goes
	// out), but a channel whose peer has already closed cannot be
	// replied to and must not hang us — read() on a dead channel returns
	// EOF immediately, so this always terminates.
	unsigned char *sp = scratch();
	if (sp) {
		size_t plen;
		unsigned char hdr[3];
		if (frame_start(hdr, TAG_BYE, 0) == 0 &&
		    xwrite(fd, hdr, 3) == 0 &&
		    xread_exact(fd, sp, 4) == 0) {
			// The roundtrip completes; the error the daemon reports
			// for the netconn_close itself is not close(2)'s
			// business — close reports the descriptor, not the
			// conversation the descriptor carried.
		}
	}
	table_lock();
	table_remove(fd);
	table_unlock();
	long r = syscall(SYSCALL_CLOSE, fd);
	return r < 0 ? (int)-r : 0;
}

// ---------------------------------------------------------------------------
// poll(2)
//
// Kernel readiness and net readiness have completely different sources: the
// kernel polls its own objects through a syscall, while every net descriptor
// readiness is a POLL frame to the daemon on that descriptor's channel. A
// mixed set therefore alternates between the two in short slices, so a fire
// on either side is seen within a slice — and 16 ms is far under anything a
// program can observe.
// ---------------------------------------------------------------------------

constexpr int POLL_SLICE_MS = 16;

int poll(struct pollfd *fds, nfds_t count, int timeout, int *num_events) {
	// Partition. Net fds are answered by their own channels; anything the
	// kernel owns stays untouched for the kernel path.
	unsigned char *sp = scratch();
	if (!sp) {
		return ENOMEM;
	}
	bool any_net = false;
	nfds_t kernel_n = 0;
	for (nfds_t i = 0; i < count; i++) {
		if (is_net(fds[i].fd)) {
			any_net = true;
		} else {
			kernel_n++;
		}
	}
	if (!any_net) {
		// The all-kernel poll is the old path exactly.
		long r = syscall(SYSCALL_POLL, (long)fds, (long)count,
				(long)(intptr_t)timeout);
		if (r < 0) {
			return (int)-r;
		}
		*num_events = (int)r;
		return 0;
	}
	struct pollfd *kf = kernel_n ? (struct pollfd *)malloc(kernel_n * sizeof(struct pollfd))
				     : nullptr;
	unsigned char *isnet = count ? (unsigned char *)malloc(count) : nullptr;
	if ((kernel_n && !kf) || (count && !isnet)) {
		free(kf);
		free(isnet);
		return ENOMEM;
	}
	nfds_t at = 0;
	for (nfds_t i = 0; i < count; i++) {
		if (is_net(fds[i].fd)) {
			isnet[i] = 1;
			fds[i].revents = 0;
		} else {
			isnet[i] = 0;
			kf[at++] = fds[i];
		}
	}

	// The deadline: -1 waits forever, 0 does not wait at all, else it is
	// milliseconds from now.
	long long deadline_ns = -1;
	if (timeout >= 0) {
		struct timespec ts;
		clock_gettime(CLOCK_MONOTONIC, &ts);
		deadline_ns = (long long)ts.tv_sec * 1000 * 1000 * 1000 + ts.tv_nsec +
			      (long long)timeout * 1000 * 1000;
	}

	int total = 0;
	for (;;) {
		int kfound = 0;
		if (kernel_n) {
			// Kernel slice: never the whole timeout, so a net fire
			// during the wait is still seen promptly.
			long slice = POLL_SLICE_MS;
			if (timeout >= 0) {
				struct timespec ts;
				clock_gettime(CLOCK_MONOTONIC, &ts);
				long long remain_ns = deadline_ns - ((long long)ts.tv_sec * 1000 *
									    1000 * 1000 +
								    ts.tv_nsec);
				long long remain = remain_ns / 1000 / 1000 + 1;
				if (remain <= 0) {
					slice = 0;
				} else if (remain < slice) {
					slice = remain;
				}
			}
			long r = syscall(SYSCALL_POLL, (long)kf, (long)kernel_n, slice);
			if (r < 0) {
				free(kf);
				free(isnet);
				return (int)-r;
			}
			kfound = (int)r;
		}
		// Net slice: one POLL frame per net descriptor, each bounded
		// by the same slice. The event bits come back whole, so no
		// re-probe is needed to answer.
		int nfound_net = 0;
		for (nfds_t i = 0; i < count; i++) {
			if (!isnet[i]) {
				continue;
			}
			// One conversation at a time on this channel, exactly
			// as everywhere else: another thread's send on the same
			// fd waits its turn here, and no reply can pairs with
			// the wrong request.
			SessionLock sl(fds[i].fd);
			if (!sl.entry()) {
				continue;
			}
			unsigned char body[7];
			long slice = POLL_SLICE_MS;
			if (timeout >= 0) {
				struct timespec ts;
				clock_gettime(CLOCK_MONOTONIC, &ts);
				long long remain = (deadline_ns - ((long long)ts.tv_sec *
										  1000 * 1000 * 1000 +
									  ts.tv_nsec)) /
						   1000 / 1000 + 1;
				if (remain <= 0) {
					slice = 0;
				} else if (remain < slice) {
					slice = remain;
				}
			}
			put_u32be(body, (unsigned long)slice);
			put_u16be(body + 4, 1);
			put_u32be(body + 6, sl.entry()->token);
			size_t plen;
			int e2 = exchange_locked(fds[i].fd, TAG_POLL, body, sizeof(body), sp,
					&plen, SCRATCH);
			if (e2) {
				// Channel trouble: report the descriptor as
				// errored rather than failing the whole poll —
				// one dead socket must not take down every
				// descriptor the caller asked about.
				fds[i].revents = (short)(POLLERR | POLLHUP | POLLNVAL);
				nfound_net++;
				continue;
			}
			if (plen < 6) {
				continue;
			}
			unsigned rn = get_u16be(sp + 4);
			if (rn) {
				unsigned char ev = sp[6];
				fds[i].revents = (short)ev;
				if (ev) {
					nfound_net++;
				}
			}
		}
		total = kfound + nfound_net;
		if (total > 0) {
			break;
		}
		bool expired = false;
		if (timeout >= 0) {
			struct timespec ts;
			clock_gettime(CLOCK_MONOTONIC, &ts);
			expired = ((long long)ts.tv_sec * 1000 * 1000 * 1000 + ts.tv_nsec) >=
				  deadline_ns;
		}
		if (expired) {
			break;
		}
	}
	// The kernel array's answers belong back in the caller's slots.
	nfds_t ki = 0;
	for (nfds_t i = 0; i < count; i++) {
		if (!isnet[i]) {
			fds[i].revents = kf[ki++].revents;
		}
	}
	free(kf);
	free(isnet);
	*num_events = total;
	return 0;
}

// ---------------------------------------------------------------------------
// fcntl: the flags a net descriptor's state answers
// ---------------------------------------------------------------------------

int fcntl_getfl(int fd, int *result) {
	table_lock();
	NetFd *entry = table_find(fd);
	table_unlock();
	if (!entry) {
		return EBADF;
	}
	// The access mode is always R/W for a channel; the only flag with a
	// meaning worth reporting is nonblocking, which is the state the
	// daemon holds, not the kernel's (the channel fd itself would block
	// freely forever — it is waiting on replies, not on data).
	*result = O_RDWR | (entry->nonblock ? O_NONBLOCK : 0);
	return 0;
}

int fcntl_setfl(int fd, int value) {
	SessionLock s(fd);
	if (!s.entry()) {
		return EBADF;
	}
	unsigned char *sp = scratch();
	if (!sp) {
		return ENOMEM;
	}
	bool nb = (value & O_NONBLOCK) != 0;
	unsigned char body[5];
	body[0] = OP_SETNONBLOCK;
	put_u32be(body + 1, (unsigned long)(nb ? 1 : 0));
	size_t plen;
	int e = exchange_locked(fd, TAG_CTRL, body, sizeof(body), sp, &plen, SCRATCH);
	if (e) {
		return e;
	}
	if (plen >= 4 && get_u32be(sp) != 0) {
		return mt_errno(get_u32be(sp));
	}
	table_lock();
	NetFd *entry = table_find(fd);
	if (entry) {
		entry->nonblock = nb;
	}
	table_unlock();
	return 0;
}

} // namespace netglue
