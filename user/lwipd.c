// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// lwipd — Samsara's userland network stack.
//
// The daemon owns three things and refuses to know about anything else:
//
//   * the interface: it opens /dev/eth0, feeds every frame it reads into
//     lwIP's ethernet_input, and writes every pbuf the stack hands back out
//     through the same descriptor;
//   * the stack: lwIP runs here, with its tcpip thread and its timers, as
//     ordinary userspace code linked against liblwip;
//   * the POSIX face: every program's socket(AF_INET) lands on a unix-domain
//     channel to this daemon, and one thread per channel turns the frames
//     the client sends into netconn calls.
//
// One thread per channel does the whole job of one session: reading the
// client's frames, running the netconn call, and writing the reply. The
// thread therefore serializes its own work without locks, and — because
// every blocking netconn call is made from the session thread — a client
// blocked in recv(2) holds one thread, not the daemon.
//
// Readiness for poll(2) is answered the same disciplined way: a client polls
// by sending a POLL frame, and the daemon examines the netconn's receive and
// accept mailboxes (via the sys_arch port's msgcount helper) and returns
// which bits are set, pausing between checks. Nothing is ever pushed down a
// channel unasked, which is what keeps the framing protocol proof against
// two threads writing into one socket.
//
// The numbers both ends agree on, fixed in one place:
//
//   address       DHCP (fallback: 10.0.2.15/24, slirp's default guest side)
//   gateway       DHCP (fallback: 10.0.2.2, slirp's virtual gateway)
//   socket path   /tmp/.netd.sock   init makes /tmp before spawning us
//
// DHCP is attempted on every boot with the static slirp defaults in reserve:
// the lease is what says who we are on a network that is not the one fixed
// slirp net, and it carries the resolver's address. Either answer is
// published to /etc/resolv.conf, whatever it was. The static defaults keep
// the stack answering from the first tick even on a wire with no server.
//
// Frame reference — every channel carries:
//
//   [1-byte tag][2-byte big-endian payload length][payload]
//
//   client → daemon                      reply (same tag)
//   'N' NEW    u16 dom, u16 type         u32 err, u32 token
//   '@' ATTACH u32 token                  u32 err
//   'R' RECV   u32 maxlen                 u32 err, addr, data
//   'S' SEND   u8 flags, [addr], data     u32 err
//   'C' CTRL   u8 op, body                per-op
//   'A' ACCEPT —                          u32 err, u32 token, addr
//   'B' BYE    —                          u32 err
//   'P' POLL   u32 tm, u16 n, n×u32 tok   u32 err, u16 n, n×u8 revents
//
// addr is u16 af, u16 port, 4-byte v4 address; AF_INET is the only family the
// stack answers today, and EAFNOSUPPORT is the reply for everything else.

#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#include "lwip/api.h"
#include "lwip/err.h"
#include "lwip/netif.h"
#include "lwip/netifapi.h"
#include "lwip/pbuf.h"
#include "lwip/sys.h"
#include "lwip/tcp.h"
#include "lwip/tcpip.h"

#include "lwip/dhcp.h"    /* netifapi_dhcp_start, dhcp_supplied_address */
#include "lwip/dns.h"     /* dns_getserver: the lease's nameserver list */
#include "lwip/etharp.h"  /* etharp_output */
#include "netif/ethernet.h" /* ethernet_input */

#include "arch/sys_arch.h" /* sys_mbox_msgcount lives beside the port's types */

#include <bits/samsara-abi.h>
#include <bits/syscall.h>

// The daemon's account of its own boot: stderr lands on the console pty (a
// framebuffer terminal, unreadable from a serial verification boot), so the
// facts a boot report needs go through the kernel's debug-write channel,
// which reaches the UART directly. Deliberately terse: only what a boot
// report quotes, not per-packet noise.
static void kbootlog(const char *s) {
	syscall(SYSCALL_DEBUG_WRITE, (long)s, (long)strlen(s));
}

// ---------------------------------------------------------------------------
// the device
// ---------------------------------------------------------------------------

#define NIC_GET_INFO 0x4e69 /* from kernel vfs/nic.rs */

static int eth_fd = -1;
static unsigned char eth_mac[6];
static unsigned short eth_mtu = 1500;

// The largest frame the device carries: an Ethernet frame of MTU 1500 plus
// room for a VLAN tag and the checksum bytes. Everything above this in lwIP
// gets segmented by TCP long before it reaches the wire.
#define MAX_FRAME 2048

// The largest payload any single frame carries on the wire. A recv reply is
// the biggest: bounded by the client's own maxlen request, which the daemon
// clamps to this before copying, so a hostile-or-bugged client cannot make
// the daemon address memory it did not allocate.

// Frame tags, exactly as documented in the header comment above.
#define F_N 'N'
#define F_AT '@'
#define F_RC 'R'
#define F_SD 'S'
#define F_CT 'C'
#define F_AC 'A'
#define F_BY 'B'
#define F_PL 'P'

// CONTROL ops.
#define C_BIND        1
#define C_LISTEN      2
#define C_CONNECT     3
#define C_GETNAME     4
#define C_SETSOCKOPT  5
#define C_GETSOCKOPT  6
#define C_SHUTDOWN    7
#define C_SETNONBLOCK 8
#define C_GETNONBLOCK 9

#define ADDR_WIRE 8 /* u16 af, u16 port, 4-byte v4 address */

// lwIP's netif object. Session threads read it freely: every field used is
// set before any thread exists and never changes afterwards.
static struct netif eth_netif;
static volatile int netif_ready;

static void msleep(unsigned ms) {
	struct timespec ts;
	ts.tv_sec = ms / 1000;
	ts.tv_nsec = (long)(ms % 1000) * 1000 * 1000;
	while (nanosleep(&ts, &ts) == -1 && errno == EINTR) {
	}
}

static unsigned long samsara_ms(void) {
	struct timespec ts;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (unsigned long)ts.tv_sec * 1000 + ts.tv_nsec / 1000 / 1000;
}

// ---------------------------------------------------------------------------
// frame wire helpers
// ---------------------------------------------------------------------------

static void put_u16be(unsigned char *p, unsigned v) {
	p[0] = (unsigned char)((v >> 8) & 0xff);
	p[1] = (unsigned char)(v & 0xff);
}

static void put_u32be(unsigned char *p, unsigned long v) {
	p[0] = (unsigned char)((v >> 24) & 0xff);
	p[1] = (unsigned char)((v >> 16) & 0xff);
	p[2] = (unsigned char)((v >> 8) & 0xff);
	p[3] = (unsigned char)(v & 0xff);
}

static unsigned get_u16be(const unsigned char *p) {
	return ((unsigned)p[0] << 8) | p[1];
}

static unsigned long get_u32be(const unsigned char *p) {
	return ((unsigned long)p[0] << 24) | ((unsigned long)p[1] << 16) |
	       ((unsigned long)p[2] << 8) | p[3];
}

static int read_exact(int fd, void *buf, size_t n) {
	size_t got = 0;
	while (got < n) {
		ssize_t r = read(fd, (char *)buf + got, n - got);
		if (r == 0) {
			return -1;
		}
		if (r < 0) {
			if (errno == EINTR) {
				continue;
			}
			return -1;
		}
		got += (size_t)r;
	}
	return 0;
}

static int write_all(int fd, const void *buf, size_t n) {
	size_t put = 0;
	while (put < n) {
		ssize_t w = write(fd, (const char *)buf + put, n - put);
		if (w < 0) {
			if (errno == EINTR) {
				continue;
			}
			return -1;
		}
		put += (size_t)w;
	}
	return 0;
}

static void frame_start(unsigned char hdr[3], unsigned char tag, unsigned payload_len) {
	hdr[0] = tag;
	put_u16be(hdr + 1, payload_len);
}

// ---------------------------------------------------------------------------
// lwIP errno mapping
//
// lwIP's own err-to-errno table lives in the archive, but its ABI belongs to
// lwIP and is unversioned; keeping the mapping here means the POSIX face owns
// the exact numbers its callers see, whatever lwipopts.h does to err.c.
// ---------------------------------------------------------------------------

static int lwip_errno(err_t e) {
	switch (e) {
	case ERR_OK:
		return 0;
	case ERR_MEM:
	case ERR_BUF:
		return ENOMEM;
	case ERR_TIMEOUT:
		return ETIMEDOUT;
	case ERR_RTE:
		return EHOSTUNREACH;
	case ERR_INPROGRESS:
		return EINPROGRESS;
	case ERR_VAL:
		return EINVAL;
	case ERR_WOULDBLOCK:
		return EAGAIN;
	case ERR_USE:
		return EADDRINUSE;
	case ERR_ALREADY:
		return EALREADY;
	case ERR_ISCONN:
		return EISCONN;
	case ERR_CONN:
	case ERR_CLSD:
		return ENOTCONN;
	case ERR_ABRT:
		return ECONNABORTED;
	case ERR_RST:
		return ECONNRESET;
	default:
		return EIO;
	}
}

// ---------------------------------------------------------------------------
// the interface
// ---------------------------------------------------------------------------

// lwIP hands back chain-fragmented pbufs; the device takes frames, not
// fragments. Linearize into one buffer. Full TX rings are transient — they
// drain with the peer's ACKs — so a short write waits at tick cadence; the
// device node's own write path parks between attempts, which is where the
// time actually goes.
static unsigned char out_scratch[MAX_FRAME];

static err_t samsara_output(struct netif *netif, struct pbuf *p) {
	(void)netif;
	if (p->tot_len > MAX_FRAME) {
		return ERR_BUF;
	}
	size_t at = 0;
	for (struct pbuf *q = p; q != NULL; q = q->next) {
		memcpy(out_scratch + at, q->payload, q->len);
		at += q->len;
	}
	if (at == 0) {
		return ERR_BUF;
	}
	for (;;) {
		ssize_t w = write(eth_fd, out_scratch, at);
		if (w == (ssize_t)at) {
			return ERR_OK;
		}
		if (w > 0) {
			// A partial frame is garbage on the wire either way, so
			// drop it and let TCP retransmission repair things. The
			// device node writes all-or-nothing, so this branch fires
			// only where it cannot actually happen; the pessimism is
			// cheaper than pretending the case is impossible.
			return ERR_IF;
		}
		if (w < 0 && (errno == EINTR || errno == EAGAIN)) {
			msleep(2);
			continue;
		}
		return ERR_IF;
	}
}

// Netif bring-up, run once by lwIP on the tcpip thread inside
// netifapi_netif_add: attach the ethernet behaviours.
static err_t samsara_netif_init(struct netif *netif) {
	netif->name[0] = 'e';
	netif->name[1] = 'n';
	netif->output = etharp_output;
	netif->linkoutput = samsara_output;
	netif->mtu = eth_mtu;
	netif->flags =
		NETIF_FLAG_BROADCAST | NETIF_FLAG_ETHARP | NETIF_FLAG_ETHERNET | NETIF_FLAG_LINK_UP;
	netif->hwaddr_len = ETH_HWADDR_LEN;
	memcpy(netif->hwaddr, eth_mac, 6);
	return ERR_OK;
}

// The RX pump: one thread, forever, pulling a frame off the ring and giving
// it to lwIP. The virtio-net driver is polled — no interrupt wakes readers —
// but the kernel's device node parks a blocked read and re-probes on every
// timer tick, so this loop only runs when there is actually a frame in hand.
static void rx_pump(void) {
	static unsigned char frame[MAX_FRAME];
	for (;;) {
		ssize_t n = read(eth_fd, frame, sizeof(frame));
		if (n <= 0) {
			// "No frame now" (ring raced empty) or a signal. Back off
			// briefly and probe again; the device's read parks on the
			// scheduler anyway, so this costs nothing real.
			msleep(1);
			continue;
		}
		if (!netif_ready) {
			continue;
		}
		struct pbuf *p = pbuf_alloc(PBUF_RAW, (u16_t)n, PBUF_POOL);
		if (p == NULL) {
			// Out of pool space under sustained load: the frame silently
			// falls on the floor, and lwIP recovers from loss the same
			// way every real stack always has.
			continue;
		}
		if (pbuf_take(p, frame, (u16_t)n) != ERR_OK) {
			pbuf_free(p);
			continue;
		}
		// tcpip_input is mbox-safe: it queues the packet for the tcpip
		// thread, which runs ethernet_input → ARP → IP → netconns.
		if (tcpip_input(p, &eth_netif) != ERR_OK) {
			pbuf_free(p);
		}
	}
}

// The pump's pthread entry: rx_pump is void(void), and pthread_create wants
// something with the platform's thread signature.
static void *rx_sched(void *arg) {
	(void)arg;
	rx_pump();
	return NULL;
}

// ---------------------------------------------------------------------------
// lwipd's fixed address constants, parsed once into ip_addr_t
// ---------------------------------------------------------------------------

static int parse_v4(const char *text, ip_addr_t *out) {
	unsigned a, b, c, d;
	if (sscanf(text, "%u.%u.%u.%u", &a, &b, &c, &d) != 4 || a > 255 || b > 255 || c > 255 ||
	    d > 255) {
		return -1;
	}
	IP_ADDR4(out, a, b, c, d);
	return 0;
}

// ---------------------------------------------------------------------------
// the lease and the resolver
//
// Addressing comes from DHCP, with the static slirp defaults held in reserve:
// a lease answers who we are on whichever network we happen to boot on, and
// the static block answers only the one fixed slirp network. The negotiated
// lease also carries the resolver's address, and that is the whole point:
// mlibc's own resolver reads /etc/resolv.conf and asks over ordinary UDP,
// so the daemon's only job is to learn the value and write the file.
//
// dhcp_supplied_address() and dns_getserver() are read from this thread
// while the tcpip thread may be renewing: a torn read is impossible on the
// bytes involved (u8 state lane read, 4-byte aligned u32), and every field
// consulted is stable across a renewal of the same lease.
// ---------------------------------------------------------------------------

// One line per chosen resolver, then nothing else: the file exists to name
// servers, and mlibc's reader wants exactly this shape.
#define RESOLV_CONF_PATH "/etc/resolv.conf"
#define DHCP_WAIT_MS 8000

// Netif fields store the address in lwIP's network-byte-order form; the
// standard converter renders it dottily without the byte-order arithmetic
// this function first got wrong (it printed the lease byte-swapped).
static const char *v4text(const ip_addr_t *a, char *buf, size_t n) {
	ip4addr_ntoa_r(ip_2_ip4(a), buf, (int)n);
	return buf;
}

// Publish the resolver list, DHCP-learned when we have one, slirp's fixed
// 10.0.2.3 when we do not. Writing unconditionally (not "only when changed")
// keeps the file owned by whoever answered last boot's address question,
// which is the same daemon that will be asked about it next boot.
static void write_resolv_conf(int from_dhcp) {
	if (mkdir("/etc", 0777) != 0 && errno != EEXIST) {
		return;
	}
	FILE *f = fopen(RESOLV_CONF_PATH, "w");
	if (!f) {
		return;
	}
	if (from_dhcp) {
		// lwIP's nameserver table is cap width DNS_MAX_SERVERS; the lease
		// rarely carries more than two, and only servers that are set
		// (non-zero) are printed.
		for (int i = 0; i < DNS_MAX_SERVERS; i++) {
			const ip_addr_t *ns = dns_getserver((u8_t)i);
			if (ip_addr_isany_val(*ns)) {
				continue;
			}
			char t[16];
			fprintf(f, "nameserver %s\n", v4text(ns, t, sizeof(t)));
		}
	} else {
		// No lease and no learned server: slirp's fixed resolver. A
		// correct value on the one network the static address also
		// assumes, and a comment saying so.
		fprintf(f, "nameserver 10.0.2.3\n");
	}
	fclose(f);
}

// Ask for a lease and wait for the answer. Runs after the RX pump exists,
// because the offer arrives as an ordinary frame that only the pump reads.
static void dhcp_bringup(void) {
	netifapi_dhcp_start(&eth_netif);
	for (unsigned waited = 0; waited < DHCP_WAIT_MS; waited += 100) {
		if (dhcp_supplied_address(&eth_netif)) {
			break;
		}
		msleep(100);
	}
	if (dhcp_supplied_address(&eth_netif)) {
		char ip[16], nm[16], gw[16];
		v4text(netif_ip_addr4(&eth_netif), ip, sizeof(ip));
		v4text(netif_ip_netmask4(&eth_netif), nm, sizeof(nm));
		v4text(netif_ip_gw4(&eth_netif), gw, sizeof(gw));
		write_resolv_conf(1);
		fprintf(stderr, "lwipd: dhcp lease %s netmask %s gateway %s, resolver written to %s\n",
			ip, nm, gw, RESOLV_CONF_PATH);
		char line[96];
		snprintf(line, sizeof(line), "lwipd: dhcp lease %s nm %s gw %s; resolver in %s\n",
			ip, nm, gw, RESOLV_CONF_PATH);
		kbootlog(line);
	} else {
		// The offer never came. The static block is still installed from
		// the netif_add below, so the stack answers on it; say so, and
		// publish the fixed slirp resolver for the library resolver to
		// read.
		write_resolv_conf(0);
		fprintf(stderr, "lwipd: dhcp: no lease in %ums, keeping static 10.0.2.15/24, resolver fixed to 10.0.2.3\n",
			DHCP_WAIT_MS);
		kbootlog("lwipd: no dhcp lease; static 10.0.2.15/24, resolver 10.0.2.3\n");
	}
}

// ---------------------------------------------------------------------------
// session registry
//
// One record per open lwIP netconn. The token is the daemon's own identity
// for the session — minted here and told to the client on NEW/ACCEPT/FORK —
// and poll requests name sessions by token. Every record lives for exactly
// as long as one session thread, EXCEPT records born from ACCEPT into their
// own heap slots: a client can die between accept and attach, and the heap
// record is what makes the netconn findable and freeable after that.
// ---------------------------------------------------------------------------

struct session {
	struct netconn *conn; // NULL once closed
	int kind;             // lwIP NETCONN_TCP / NETCONN_UDP
	uint32_t token;
	int peer_gone; // TCP: FIN or reset seen; recv after this is EOF
};

#define MAX_SESSIONS 128
static struct session *sessions[MAX_SESSIONS]; // ALIVE records only (conn != NULL)
static int nsessions;
static pthread_mutex_t sessions_lock = PTHREAD_MUTEX_INITIALIZER;
static uint32_t token_counter = 0xac01cba1;

static struct session *session_by_token(uint32_t tok) {
	for (int i = 0; i < nsessions; i++) {
		if (sessions[i] && sessions[i]->token == tok) {
			return sessions[i];
		}
	}
	return NULL;
}

static void session_register(struct session *s) {
	pthread_mutex_lock(&sessions_lock);
	s->token = token_counter++;
	if (nsessions < MAX_SESSIONS) {
		sessions[nsessions++] = s;
	}
	pthread_mutex_unlock(&sessions_lock);
}

static void session_unregister(struct session *s) {
	pthread_mutex_lock(&sessions_lock);
	for (int i = 0; i < nsessions; i++) {
		if (sessions[i] == s) {
			sessions[i] = sessions[nsessions - 1];
			sessions[nsessions - 1] = NULL;
			nsessions--;
			break;
		}
	}
	pthread_mutex_unlock(&sessions_lock);
}

// ---------------------------------------------------------------------------
// poll(2) readiness, computed from lwIP's own state
//
//   POLLIN   a receive (or, for a listener, an accept) event waits in a
//            mailbox; or the peer's FIN has been seen
//   POLLOUT  tcp: not mid-connect, pcb present, send window has room in it —
//            exactly the condition a nonblocking connect resolves at
//            udp: always; a datagram socket can always be handed a packet
//   POLLERR  an asynchronous error is pending
//   POLLHUP  FIN/RST seen
//
// Reading a netconn's mailboxes needs the sys_arch port's msgcount, which
// takes the same lock the mailboxes are posted under; reading conn->state /
// pending_err from the session thread races the tcpip thread on purpose —
// both are aligned u32s written with single stores, and a poll answer one
// event late only costs a re-probe.
// ---------------------------------------------------------------------------

#define POLLIN_BIT 0x1
#define POLLOUT_BIT 0x4
#define POLLERR_BIT 0x8
#define POLLHUP_BIT 0x10

static unsigned session_events(struct session *s) {
	struct netconn *c = s->conn;
	if (c == NULL) {
		return 0;
	}
	unsigned r = 0;
	if ((NETCONNTYPE_GROUP(c->type) == NETCONN_TCP) && c->state == NETCONN_LISTEN) {
		// sys_mbox_msgcount(&c->acceptmbox): the slot holds the mailbox
		// pointer; a netconn born NEW has it valid, so the count is 0.
		if (sys_mbox_msgcount(&c->acceptmbox) > 0) {
			r |= POLLIN_BIT;
		}
	} else {
		if (s->peer_gone) {
			r |= POLLIN_BIT | POLLHUP_BIT;
		} else if (sys_mbox_msgcount(&c->recvmbox) > 0) {
			r |= POLLIN_BIT;
		}
		if (NETCONNTYPE_GROUP(c->type) == NETCONN_TCP) {
			if (c->state != NETCONN_CONNECT && c->state != NETCONN_CLOSE &&
			    c->pcb.tcp != NULL) {
				if (tcp_sndbuf(c->pcb.tcp) > 0) {
					r |= POLLOUT_BIT;
				}
			}
		} else {
			r |= POLLOUT_BIT;
		}
	}
	if (c->pending_err != ERR_OK) {
		r |= POLLERR_BIT;
	}
	return r;
}

// ---------------------------------------------------------------------------
// addresses on the wire
// ---------------------------------------------------------------------------

static void ip_to_wire(unsigned char dst[/* ADDR_WIRE */], ip_addr_t ip, u16_t port) {
	put_u16be(dst, AF_INET);
	put_u16be(dst + 2, port);
	const ip4_addr_t *a = ip_2_ip4(&ip);
	unsigned long v = a ? (unsigned long)ip4_addr_get_u32((ip4_addr_t *)a) : 0;
	put_u32be(dst + 4, v);
}

static void wire_to_ip(const unsigned char *p, ip_addr_t *ip, u16_t *port) {
	if (port != NULL) {
		*port = (u16_t)get_u16be(p + 2);
	}
	if (ip != NULL) {
		IP_ADDR4(ip, p[4], p[5], p[6], p[7]);
	}
}

// One reply shape used everywhere except the token-carrying NEW/ACCEPT
// replies: u32be err, optional address section, optional data section. The
// build buffer is a lazy thread-local — a recv reply can carry a full
// datagram, 64 KiB, which is heap territory and will not fit a daemon
// thread's default stack.
#define MAX_PAYLOAD (65536 + 64)

static __thread unsigned char *t_reply_buf;

static unsigned char *reply_buf(void) {
	if (t_reply_buf == NULL) {
		t_reply_buf = malloc(MAX_PAYLOAD);
	}
	return t_reply_buf;
}

static int send_reply(int fd, unsigned char tag, int err, ip_addr_t ip, int want_ip,
		u16_t port, const unsigned char *data, unsigned n) {
	unsigned char *out = reply_buf();
	if (out == NULL) {
		return -1;
	}
	if (n > MAX_PAYLOAD) {
		n = MAX_PAYLOAD;
	}
	unsigned payload = 4 + (want_ip ? ADDR_WIRE : 0) + n;
	unsigned char hdr[3];
	frame_start(hdr, tag, payload);
	put_u32be(out, (unsigned long)(err < 0 ? -err : err));
	unsigned at = 4;
	if (want_ip) {
		ip_to_wire(out + at, ip, port);
		at += ADDR_WIRE;
	}
	if (n) {
		memcpy(out + at, data, n);
	}
	if (write_all(fd, hdr, 3) != 0 || write_all(fd, out, payload) != 0) {
		return -1;
	}
	return 0;
}

static int send_plain_reply(int fd, unsigned char tag, int err) {
	return send_reply(fd, tag, err, (ip_addr_t){0}, 0, 0, NULL, 0);
}

// ---------------------------------------------------------------------------
// the stash: frames that arrive while the thread is blocked in lwIP
//
// A client may write BYE (its process is closing the socket) or a normal
// request (one thread of it sends while another recvs) while this thread is
// parked inside netconn_recv. The frame in question cannot stay in the
// kernel socket queue — poll(2) cannot tell EOF from data down here — so the
// blocked probe consumes it and STASHES it, and the thread resumes lwIP's
// fetch; the stash is drained in order at the top of the dispatch loop, so
// replies go out in the order the requests arrived and nothing skips a
// thread's expectations. A BYE (or EOF) consumed mid-block ends the session
// right here: whoever sent it is never going to wait for this reply.
// ---------------------------------------------------------------------------

struct stash {
	struct stash *next;
	unsigned char tag;
	unsigned plen;
	unsigned char *payload; // malloc'd, owned
};

static void stash_push(struct stash **head, unsigned char tag, unsigned plen,
		unsigned char *payload) {
	struct stash *n = malloc(sizeof(*n));
	if (n == NULL) {
		free(payload);
		return;
	}
	n->tag = tag;
	n->plen = plen;
	n->payload = payload;
	n->next = *head;
	*head = n;
}

static int stash_pop(struct stash **head, unsigned char *tag, unsigned *plen,
		unsigned char *out_buf) {
	struct stash *n = *head;
	if (n == NULL) {
		return -1;
	}
	*head = n->next;
	*tag = n->tag;
	*plen = n->plen;
	if (n->plen) {
		memcpy(out_buf, n->payload, n->plen);
	}
	free(n->payload);
	free(n);
	return 0;
}

static void stash_free_all(struct stash **head) {
	while (*head != NULL) {
		struct stash *n = *head;
		*head = n->next;
		free(n->payload);
		free(n);
	}
}

// Called from inside a blocked lwIP fetch (recv/accept) when the fetch timed
// out. Returns: 1 = try the fetch again, 0 = channel is over (EOF, or BYE
// arrived): the caller tears down.
static int blocked_probe(int fd, struct stash **q) {
	struct pollfd pfd;
	pfd.fd = fd;
	pfd.events = POLLIN;
	pfd.revents = 0;
	int r = poll(&pfd, 1, 0);
	if (r <= 0 || !(pfd.revents & POLLIN)) {
		return 1;
	}
	unsigned char hdr[3];
	if (read_exact(fd, hdr, 3) != 0) {
		return 0; // channel closed mid-recv
	}
	unsigned plen = get_u16be(hdr + 1);
	if (plen > MAX_PAYLOAD) {
		return 0;
	}
	if (hdr[0] == F_BY && plen == 0) {
		return 0; // BYE while blocked: no reply can matter
	}
	unsigned char *payload = plen ? malloc(plen) : NULL;
	if (plen && payload == NULL) {
		return 0;
	}
	if (plen && read_exact(fd, payload, plen) != 0) {
		free(payload);
		return 0;
	}
	stash_push(q, hdr[0], plen, payload);
	return 1;
}

// ---------------------------------------------------------------------------
// the session thread
// ---------------------------------------------------------------------------

static void *session_thread(void *arg) {
	int fd = (int)(long)arg;
	struct session s;
	memset(&s, 0, sizeof(s));
	struct stash *q = NULL;
	unsigned char *buf = malloc(MAX_PAYLOAD);
	unsigned char hdr[3];
	int opened = 0;
	if (buf == NULL) {
		close(fd);
		return NULL;
	}
	memset(buf, 0, MAX_PAYLOAD);

	for (;;) {
		// Fetch the next request: stashed frames first (they arrived
		// while a fetch was blocked), then the channel itself.
		unsigned char tag;
		unsigned plen;
		if (stash_pop(&q, &tag, &plen, buf) != 0) {
			if (read_exact(fd, hdr, 3) != 0) {
				break;
			}
			tag = hdr[0];
			plen = get_u16be(hdr + 1);
			if (plen > MAX_PAYLOAD) {
				break;
			}
			if (plen && read_exact(fd, buf, plen) != 0) {
				break;
			}
		}
		const unsigned char *body = buf;
		int dead = 0;

		// ---- NEW: open a fresh netconn --------------------------------
		if (tag == F_N) {
			unsigned domain = get_u16be(body);
			unsigned type = get_u16be(body + 2);
			int tcp = (type == 1); // SOCK_STREAM
			int udp = (type == 2); // SOCK_DGRAM
			if (domain != AF_INET || (!tcp && !udp)) {
				if (send_plain_reply(fd, tag, EAFNOSUPPORT) != 0) {
					break;
				}
				continue;
			}
			memset(&s, 0, sizeof(s));
			s.kind = tcp ? NETCONN_TCP : NETCONN_UDP;
			s.conn = tcp ? netconn_new(NETCONN_TCP) : netconn_new(NETCONN_UDP);
			if (s.conn == NULL) {
				if (send_plain_reply(fd, tag, ENOMEM) != 0) {
					break;
				}
				continue;
			}
			// A bounded receive wait is what keeps a client that dies
			// inside a blocking recv from owning a daemon thread
			// forever: the below fetches come back every 300 ms and
			// re-check the channel for BYE/EOF between tries.
			netconn_set_recvtimeout(s.conn, 300);
			opened = 1;
			session_register(&s);
			unsigned char out[8];
			put_u32be(out, 0);
			put_u32be(out + 4, s.token);
			unsigned char rh[3];
			frame_start(rh, tag, 8);
			if (write_all(fd, rh, 3) != 0 || write_all(fd, out, 8) != 0) {
				dead = 1;
			}
			if (dead) {
				break;
			}
			continue;
		}

		// ---- ATTACH: bind this channel to an ACCEPT-created session ---
		if (tag == F_AT) {
			uint32_t tok = (uint32_t)get_u32be(body);
			struct session *other = NULL;
			pthread_mutex_lock(&sessions_lock);
			other = session_by_token(tok);
			// Steal the record's netconn for this thread's stack record,
			// and remove the accept-born record from the registry: it
			// was heap, and once the netconn moves it frees here.
			if (other != NULL) {
				s.conn = other->conn;
				s.kind = other->kind;
				s.peer_gone = other->peer_gone;
				s.token = other->token;
				for (int i = 0; i < nsessions; i++) {
					if (sessions[i] == other) {
						sessions[i] = sessions[nsessions - 1];
						sessions[nsessions - 1] = NULL;
						nsessions--;
						break;
					}
				}
			}
			pthread_mutex_unlock(&sessions_lock);
			if (other == NULL) {
				if (send_plain_reply(fd, tag, EINVAL) != 0) {
					break;
				}
				continue;
			}
			free(other);
			opened = 1;
			// Register this thread's own record under the token the
			// client already knows, so poll keeps answering without a
			// re-walk. Teardown now belongs to this thread alone.
			pthread_mutex_lock(&sessions_lock);
			if (nsessions < MAX_SESSIONS) {
				sessions[nsessions++] = &s;
			}
			pthread_mutex_unlock(&sessions_lock);
			if (send_plain_reply(fd, tag, 0) != 0) {
				break;
			}
			continue;
		}

		// ---- everything below needs an open session --------------------
		if (!opened) {
			send_plain_reply(fd, tag, EBADF);
			continue;
		}

		// ---- BYE: close --------------------------------------------------
		if (tag == F_BY) {
			err_t e = ERR_OK;
			if (NETCONNTYPE_GROUP(s.conn->type) == NETCONN_TCP) {
				e = netconn_close(s.conn);
			}
			session_unregister(&s);
			netconn_delete(s.conn);
			s.conn = NULL;
			send_plain_reply(fd, tag, lwip_errno(e));
			break;
		}

		// ---- RECV --------------------------------------------------------
		if (tag == F_RC) {
			unsigned maxlen = (unsigned)get_u32be(body);
			// Frame extension: a second byte carrying bit 0 = "don't wait"
			// (POSIX MSG_DONTWAIT). Honoured by flipping the netconn into
			// nonblocking mode for the duration of this one fetch — safe,
			// because the session thread is the netconn's only user — and
			// restored before the reply, so the socket's own state is
			// exactly as the caller left it.
			unsigned xflags = (plen >= 5) ? body[4] : 0;
			int was_nonblocking = netconn_is_nonblocking(s.conn);
			if (xflags & 1) {
				netconn_set_nonblocking(s.conn, 1);
			}
			// recvout: the successful-or-eof result and its length, so the
			// restore happens once around both protocol paths.
			err_t recvout = ERR_OK;
			struct netbuf *recvout_nb = NULL;
			struct pbuf *recvout_p = NULL;
			if (maxlen > MAX_PAYLOAD) {
				maxlen = MAX_PAYLOAD;
			}
			unsigned n = 0;
			int err = 0;
			ip_addr_t from;
			IP_ADDR4(&from, 0, 0, 0, 0);
			u16_t from_port = 0;
			if (NETCONNTYPE_GROUP(s.conn->type) == NETCONN_TCP) {
				for (;;) {
					recvout_p = NULL;
					err_t e = netconn_recv_tcp_pbuf(s.conn, &recvout_p);
					if (e == ERR_TIMEOUT) {
						if (!blocked_probe(fd, &q)) {
							dead = 1;
							break;
						}
						continue;
					}
					recvout = e;
					break;
				}
				if (dead) {
					break;
				}
				if (recvout == ERR_CLSD || recvout == ERR_CONN) {
					// FIN: this read returns zero bytes, and every
					// later one should too; poll(2) says the same.
					s.peer_gone = 1;
					err = 0;
				} else if (recvout != ERR_OK) {
					err = lwip_errno(recvout);
				} else {
					struct pbuf *p = recvout_p;
					n = (maxlen < p->tot_len) ? maxlen : p->tot_len;
					pbuf_copy_partial(p, buf, (u16_t)n, 0);
					pbuf_free(p);
				}
			} else {
				for (;;) {
					recvout_nb = NULL;
					err_t e = netconn_recv(s.conn, &recvout_nb);
					if (e == ERR_TIMEOUT) {
						if (!blocked_probe(fd, &q)) {
							dead = 1;
							break;
						}
						continue;
					}
					recvout = e;
					break;
				}
				if (dead) {
					break;
				}
				if (recvout != ERR_OK) {
					err = lwip_errno(recvout);
				} else {
					struct netbuf *nb = recvout_nb;
					n = (maxlen < nb->p->tot_len) ? maxlen : nb->p->tot_len;
					pbuf_copy_partial(nb->p, buf, (u16_t)n, 0);
					from = nb->addr;
					from_port = nb->port;
					netbuf_delete(nb);
				}
			}
			if (xflags & 1) {
				netconn_set_nonblocking(s.conn, was_nonblocking);
			}
			if (send_reply(fd, tag, err, from, 1, from_port, buf, n) != 0) {
				break;
			}
			continue;
		}

		// ---- SEND --------------------------------------------------------
		if (tag == F_SD) {
			unsigned flags = body[0];
			unsigned at = 1;
			ip_addr_t dest;
			IP_ADDR4(&dest, 0, 0, 0, 0);
			u16_t dest_port = 0;
			if (flags & 1) {
				wire_to_ip(body + at, &dest, &dest_port);
				at += ADDR_WIRE;
			}
			unsigned n = (plen > at) ? (plen - at) : 0;
			err_t e = ERR_OK;
			if (NETCONNTYPE_GROUP(s.conn->type) == NETCONN_TCP) {
				e = netconn_write(s.conn, buf + at, n, NETCONN_COPY);
			} else {
				struct netbuf *nb = netbuf_new();
				if (nb == NULL) {
					e = ERR_MEM;
				} else {
					void *d = netbuf_alloc(nb, (u16_t)n);
					if (d == NULL || netbuf_take(nb, buf + at, (u16_t)n) != ERR_OK) {
						e = ERR_MEM;
					} else if (flags & 1) {
						e = netconn_sendto(s.conn, nb, &dest, dest_port);
					} else {
						e = netconn_send(s.conn, nb);
					}
					netbuf_free(nb);
					netbuf_delete(nb);
				}
			}
			if (send_plain_reply(fd, tag, lwip_errno(e)) != 0) {
				break;
			}
			continue;
		}

		// ---- ACCEPT ------------------------------------------------------
		if (tag == F_AC) {
			struct netconn *nc = NULL;
			err_t e = ERR_OK;
			for (;;) {
				e = netconn_accept(s.conn, &nc);
				if (e == ERR_TIMEOUT) {
					if (!blocked_probe(fd, &q)) {
						dead = 1;
						break;
					}
					continue;
				}
				break;
			}
			if (dead) {
				break;
			}
			if (e != ERR_OK) {
				if (send_plain_reply(fd, tag, lwip_errno(e)) != 0) {
					break;
				}
				continue;
			}
			// The accepted connection gets its own heap record and its
			// own token NOW, because between this reply and the client's
			// ATTACH the record must be findable by poll, and freeable
			// if the client dies on the way.
			struct session *as = malloc(sizeof(*as));
			if (as == NULL) {
				netconn_delete(nc);
				if (send_plain_reply(fd, tag, ENOMEM) != 0) {
					break;
				}
				continue;
			}
			memset(as, 0, sizeof(*as));
			as->conn = nc;
			as->kind = NETCONN_TCP;
			netconn_set_recvtimeout(nc, 300);
			session_register(as);
			ip_addr_t peer;
			u16_t peer_port = 0;
			netconn_getaddr(nc, &peer, &peer_port, 0);
			unsigned char out[16];
			put_u32be(out, 0);
			put_u32be(out + 4, as->token);
			ip_to_wire(out + 8, peer, peer_port);
			unsigned char rh[3];
			frame_start(rh, tag, 16);
			if (write_all(fd, rh, 3) != 0 || write_all(fd, out, 16) != 0) {
				// Client gone before attach: fold the record away so
				// the netconn does not outlive the exchange.
				netconn_close(as->conn);
				netconn_delete(as->conn);
				session_unregister(as);
				free(as);
				break;
			}
			continue;
		}

		// ---- POLL --------------------------------------------------------
		if (tag == F_PL) {
			unsigned timeout_ms = (unsigned)get_u32be(body);
			if (timeout_ms > 60000) {
				timeout_ms = 60000;
			}
			unsigned n = get_u16be(body + 4);
			if (n > MAX_SESSIONS) {
				n = MAX_SESSIONS;
			}
			const unsigned char *toks = body + 6;
			unsigned char revents[MAX_SESSIONS];
			unsigned long now = samsara_ms();
			unsigned long deadline = now + timeout_ms;
			for (;;) {
				unsigned any = 0;
				for (unsigned i = 0; i < n; i++) {
					uint32_t tok = (uint32_t)get_u32be(toks + 4 * i);
					struct session *sess;
					pthread_mutex_lock(&sessions_lock);
					sess = session_by_token(tok);
					if (sess == NULL) {
						pthread_mutex_unlock(&sessions_lock);
						revents[i] = 0;
						continue;
					}
					unsigned ev = session_events(sess);
					pthread_mutex_unlock(&sessions_lock);
					if (ev) {
						any = 1;
					}
					revents[i] = (unsigned char)ev;
				}
				if (any || timeout_ms == 0 || samsara_ms() >= deadline) {
					break;
				}
				msleep(1);
			}
			unsigned char out[8 + MAX_SESSIONS];
			put_u32be(out, 0);
			put_u16be(out + 4, n);
			memcpy(out + 6, revents, n);
			unsigned char rh[3];
			frame_start(rh, tag, 6 + n);
			if (write_all(fd, rh, 3) != 0 || write_all(fd, out, 6 + n) != 0) {
				break;
			}
			continue;
		}

		// ---- CONTROL -------------------------------------------------------
		if (tag == F_CT) {
			unsigned op = body[0];
			const unsigned char *cb = body + 1;
			int err = 0;
			unsigned char *out = reply_buf();
			unsigned out_len = 0;
			switch (op) {
			case C_BIND: {
				u16_t port = (u16_t)get_u16be(cb + 2);
				ip_addr_t a;
				int any = cb[4] | cb[5] | cb[6] | cb[7];
				wire_to_ip(cb, &a, NULL);
				err = lwip_errno(netconn_bind(s.conn, any ? &a : NULL, port));
				out_len = 0;
				break;
			}
			case C_LISTEN: {
				unsigned backlog = (unsigned)get_u32be(cb);
				if (backlog > 255) {
					backlog = 255;
				}
				err = lwip_errno(netconn_listen_with_backlog(s.conn, (u8_t)backlog));
				out_len = 0;
				break;
			}
			case C_CONNECT: {
				ip_addr_t a;
				u16_t port;
				wire_to_ip(cb, &a, &port);
				err = lwip_errno(netconn_connect(s.conn, &a, port));
				out_len = 0;
				break;
			}
			case C_GETNAME: {
				int is_peer = cb[0];
				ip_addr_t a;
				u16_t port = 0;
				err_t e = netconn_getaddr(s.conn, &a, &port, is_peer);
				if (e == ERR_OK) {
					put_u32be(out, 0);
					ip_to_wire(out + 4, a, port);
					out_len = 4 + ADDR_WIRE;
				} else if (!is_peer) {
					// POSIX: getsockname on an unbound socket is fine,
					// it just says 0.0.0.0:0 — lwIP calls that an
					// error only because nothing is bound yet.
					put_u32be(out, 0);
					memset(out + 4, 0, ADDR_WIRE);
					out_len = 4 + ADDR_WIRE;
				} else {
					put_u32be(out, (unsigned long)lwip_errno(e));
					out_len = 4;
				}
				break;
			}
			case C_SETSOCKOPT: {
				unsigned level = (unsigned)get_u32be(cb);
				unsigned name = (unsigned)get_u32be(cb + 4);
				unsigned len = get_u16be(cb + 8);
				const unsigned char *val = cb + 10;
				if (level == 1 /* SOL_SOCKET */) {
					if (name == 2 /* SO_REUSEADDR */ && len >= 4) {
						s.conn->pcb.ip->so_options |= SOF_REUSEADDR;
						err = 0;
					} else if (name == 9 /* SO_KEEPALIVE */ && len >= 4) {
						s.conn->pcb.ip->so_options |= SOF_KEEPALIVE;
						err = 0;
					} else if (name == 7 || name == 8) { // SO_SNDBUF/SO_RCVBUF
						err = 0; // accepted, advisory; lwIP sizes itself
					} else if (name == 4 /* SO_ERROR */) {
						err = 0; // read-only, a set is a no-op
					} else {
						err = ENOPROTOOPT;
					}
				} else if (level == 6 /* IPPROTO_TCP */ &&
				           NETCONNTYPE_GROUP(s.conn->type) == NETCONN_TCP) {
					if (name == 1 /* TCP_NODELAY */ && len >= 4 && get_u32be(val)) {
						tcp_nagle_disable(s.conn->pcb.tcp);
						err = 0;
					} else if (name == 1) {
						tcp_nagle_enable(s.conn->pcb.tcp);
						err = 0;
					} else {
						err = ENOPROTOOPT;
					}
				} else {
					err = ENOPROTOOPT;
				}
				out_len = 0;
				break;
			}
			case C_GETSOCKOPT: {
				unsigned level = (unsigned)get_u32be(cb);
				unsigned name = (unsigned)get_u32be(cb + 4);
				if (level == 1) {
					if (name == 4 /* SO_ERROR */) {
						put_u32be(out, 0);
						put_u32be(out + 4, (unsigned long)lwip_errno(s.conn->pending_err));
						out_len = 8;
						err = 0;
					} else if (name == 3 /* SO_TYPE */) {
						put_u32be(out, 0);
						put_u32be(out + 4, s.kind == NETCONN_TCP ? 1 : 2);
						out_len = 8;
						err = 0;
					} else if (name == 2 /* SO_REUSEADDR */) {
						put_u32be(out, 0);
						put_u32be(out + 4, (s.conn->pcb.ip->so_options & SOF_REUSEADDR) ? 1 : 0);
						out_len = 8;
						err = 0;
					} else if (name == 9 /* SO_KEEPALIVE */) {
						put_u32be(out, 0);
						put_u32be(out + 4, (s.conn->pcb.ip->so_options & SOF_KEEPALIVE) ? 1 : 0);
						out_len = 8;
						err = 0;
					} else if (name == 7 || name == 8) {
						put_u32be(out, 0);
						put_u32be(out + 4, s.kind == NETCONN_TCP ? 4 * 1460 : 4096);
						out_len = 8;
						err = 0;
					} else {
						err = ENOPROTOOPT;
						out_len = 0;
					}
				} else if (level == 6 && NETCONNTYPE_GROUP(s.conn->type) == NETCONN_TCP &&
				           name == 1) {
					put_u32be(out, 0);
					put_u32be(out + 4, tcp_nagle_disabled(s.conn->pcb.tcp) ? 1 : 0);
					out_len = 8;
					err = 0;
				} else {
					err = ENOPROTOOPT;
					out_len = 0;
				}
				break;
			}
			case C_SHUTDOWN: {
				unsigned how = (unsigned)get_u32be(cb);
				// POSIX: 0 = read, 1 = write, 2 = both.
				err = lwip_errno(
					netconn_shutdown(s.conn, how == 0 || how == 2, how == 1 || how == 2));
				out_len = 0;
				break;
			}
			case C_SETNONBLOCK: {
				netconn_set_nonblocking(s.conn, get_u32be(cb));
				err = 0;
				out_len = 0;
				break;
			}
			case C_GETNONBLOCK: {
				put_u32be(out, 0);
				put_u32be(out + 4, netconn_is_nonblocking(s.conn) ? 1 : 0);
				out_len = 8;
				err = 0;
				break;
			}
			default:
				err = EINVAL;
				out_len = 0;
			}
			if (out_len) {
				unsigned char rh[3];
				frame_start(rh, tag, out_len);
				if (write_all(fd, rh, 3) != 0 || write_all(fd, out, out_len) != 0) {
					dead = 1;
				}
			} else if (send_plain_reply(fd, tag, err) != 0) {
				dead = 1;
			}
			if (dead) {
				break;
			}
			continue;
		}

		fprintf(stderr, "lwipd: unknown frame tag 0x%02x on a session channel\n", tag);
		break;
	}

	// The channel is over. Whatever opened here gets closed and deleted
	// exactly once; the accepted-but-never-attached case is what makes the
	// s.conn != NULL guard load-bearing.
	if (opened && s.conn != NULL) {
		session_unregister(&s);
		if (NETCONNTYPE_GROUP(s.conn->type) == NETCONN_TCP) {
			netconn_close(s.conn);
		}
		netconn_delete(s.conn);
	}
	stash_free_all(&q);
	free(buf);
	close(fd);
	return NULL;
}

// ---------------------------------------------------------------------------
// loopback self-test
// ---------------------------------------------------------------------------

// The startup check: one TCP round-trip over 127.0.0.1 through lwIP's own
// loopback netif (LWIP_NETIF_LOOPBACK). No frame reaches the ethernet device
// and no peer exists -- passing asks whether the protocol machinery answers
// for an address the stack owns: netconn plumbing, the tcpip thread and the
// connect/listen/echo path in both directions. Two detached threads, and the
// result is one line on the console; failing never stops the daemon, which
// serves whoever is already waiting for it.

#define LWIPD_ECHO_PORT 4188

static void *echo_client_thread(void *arg) {
	(void)arg;
	for (int tries = 0;; ++tries) {
		struct netconn *c = netconn_new(NETCONN_TCP);
		if (c == NULL) {
			fprintf(stderr, "lwipd: echo self-test: FAIL no pcb\n");
			return NULL;
		}
		ip_addr_t lo;
		IP_ADDR4(&lo, 127, 0, 0, 1);
		err_t e = netconn_connect(c, &lo, LWIPD_ECHO_PORT);
		if (e == ERR_OK) {
			static const char msg[] = "lwipd echo";
			e = netconn_write(c, msg, sizeof(msg) - 1, NETCONN_COPY);
			if (e == ERR_OK) {
				struct netbuf *nb = NULL;
				if (netconn_recv(c, &nb) == ERR_OK && nb != NULL) {
					u16_t len;
					void *data;
					netbuf_data(nb, &data, &len);
					if (len == sizeof(msg) - 1 && memcmp(data, msg, len) == 0) {
						fprintf(stderr, "lwipd: echo self-test: ok (%u bytes over 127.0.0.1)\n",
							(unsigned)len);
					} else {
						fprintf(stderr, "lwipd: echo self-test: FAIL wrong reply (%u bytes)\n",
							(unsigned)len);
					}
					netbuf_delete(nb);
				} else {
					fprintf(stderr, "lwipd: echo self-test: FAIL recv\n");
				}
				netconn_close(c);
			} else {
				fprintf(stderr, "lwipd: echo self-test: FAIL write (%d)\n", e);
			}
			netconn_delete(c);
			return NULL;
		}
		netconn_delete(c);
		// The server thread may not be listening yet on the first rounds;
		// a short retry window is all the synchronisation this needs.
		if (tries >= 200) {
			fprintf(stderr, "lwipd: echo self-test: FAIL connect (%d)\n", e);
			return NULL;
		}
		msleep(5);
	}
}

static void *echo_server_thread(void *arg) {
	(void)arg;
	struct netconn *l = netconn_new(NETCONN_TCP);
	if (l == NULL) {
		fprintf(stderr, "lwipd: echo self-test: FAIL no listener pcb\n");
		return NULL;
	}
	if (netconn_bind(l, NULL, LWIPD_ECHO_PORT) != ERR_OK) {
		fprintf(stderr, "lwipd: echo self-test: FAIL bind\n");
		netconn_delete(l);
		return NULL;
	}
	if (netconn_listen_with_backlog(l, 1) != ERR_OK) {
		fprintf(stderr, "lwipd: echo self-test: FAIL listen\n");
		netconn_delete(l);
		return NULL;
	}
	struct netconn *c = NULL;
	if (netconn_accept(l, &c) == ERR_OK && c != NULL) {
		// Echo every segment back unchanged, once per receive, until the
		// client closes. A local pair delivers exactly the sent bytes.
		struct netbuf *nb = NULL;
		while (netconn_recv(c, &nb) == ERR_OK && nb != NULL) {
			u16_t len;
			void *data;
			netbuf_data(nb, &data, &len);
			netconn_write(c, data, len, NETCONN_COPY);
			netbuf_delete(nb);
		}
		netconn_close(c);
		netconn_delete(c);
	}
	// Held only until its client arrives and leaves; the listener socket
	// itself is not part of the service.
	netconn_delete(l);
	return NULL;
}

// ---------------------------------------------------------------------------
// boot
// ---------------------------------------------------------------------------

int main(void) {
	// The daemon is driven entirely by the scheduler; a stray SIGPIPE from
	// a dying client must not end the whole stack. read() tells us the
	// channel died, which is enough.
	signal(SIGPIPE, SIG_IGN);

	eth_fd = open("/dev/eth0", O_RDWR);
	if (eth_fd < 0) {
		fprintf(stderr, "lwipd: /dev/eth0: %s\n", strerror(errno));
		return 1;
	}
	unsigned char info[8] = {0};
	if (ioctl(eth_fd, NIC_GET_INFO, info) != 0) {
		// Loud, not skipped: a failed probe used to be indistinguishable
		// from a NIC that answered with zeros, and the connection only
		// showed that later as a hardware address of 00:00:00:00:00:00
		// on the wire. The loopback self-check below does not need the
		// address, so the daemon keeps coming up.
		fprintf(stderr, "lwipd: NIC_GET_INFO: %s\n", strerror(errno));
	} else {
		memcpy(eth_mac, info, 6);
		eth_mtu = (unsigned short)(((unsigned)info[6] << 8) | info[7]);
	}

	// lwIP up. tcpip_init leaves its own thread looping; netif setup and
	// every netconn call below are mailboxed to it, so the order of these
	// calls is what lwIP decides it wants, not the order our threads run.
	tcpip_init(NULL, NULL);

	ip_addr_t ip, nm, gw;
	if (parse_v4("10.0.2.15", &ip) != 0 || parse_v4("255.255.255.0", &nm) != 0 ||
	    parse_v4("10.0.2.2", &gw) != 0) {
		fprintf(stderr, "lwipd: unreachable: broken address constants\n");
		return 1;
	}
	if (netifapi_netif_add(&eth_netif, ip_2_ip4(&ip), ip_2_ip4(&nm), ip_2_ip4(&gw), NULL,
		    samsara_netif_init, ethernet_input) != ERR_OK) {
		fprintf(stderr, "lwipd: netif add failed\n");
		return 1;
	}
	netifapi_netif_set_up(&eth_netif);
	netifapi_netif_set_default(&eth_netif);
	netif_ready = 1;

	// RX pump. Frames that arrive while the daemon was setting up are not
	// lost — the ring held them — but they wait until the stack exists to
	// receive them, which is why netif_ready gates the pump.
	pthread_attr_t at;
	pthread_attr_init(&at);
	pthread_attr_setdetachstate(&at, PTHREAD_CREATE_DETACHED);
	pthread_t t;
	if (pthread_create(&t, &at, rx_sched, NULL) != 0) {
		fprintf(stderr, "lwipd: rx pump failed to start\n");
		return 1;
	}
	pthread_attr_destroy(&at);

	// Ask for a lease now, before the control listener opens: a client
	// that connects in the first ticks must see the addresses that will
	// stand for the rest of the boot, not the ones being swapped out from
	// under it. The DISCOVER reply needs the pump above; this blocks for
	// at most the lease-wait window, then the daemon is fully up on the
	// static block.
	dhcp_bringup();

	// The control listener: /tmp/.netd.sock. A stale file survives a
	// reboot on the ext2 image, so unlink before bind rather than after —
	// otherwise the accept loop from the previous image's daemon is the
	// one still answering.
	mkdir("/tmp", 0777);
	unlink("/tmp/.netd.sock");
	int ls = socket(AF_UNIX, SOCK_STREAM, 0);
	if (ls < 0) {
		fprintf(stderr, "lwipd: socket: %s\n", strerror(errno));
		return 1;
	}
	struct sockaddr_un sa;
	memset(&sa, 0, sizeof(sa));
	sa.sun_family = AF_UNIX;
	strcpy(sa.sun_path, "/tmp/.netd.sock");
	if (bind(ls, (struct sockaddr *)&sa, sizeof(sa)) != 0) {
		fprintf(stderr, "lwipd: bind: %s\n", strerror(errno));
		return 1;
	}
	if (listen(ls, 16) != 0) {
		fprintf(stderr, "lwipd: listen: %s\n", strerror(errno));
		return 1;
	}

	// Start the loopback self-test: listener first, client second (its
	// connect retries cover the gap). Both detached, so nothing here can
	// stall the daemon's own accept loop behind them.
	pthread_attr_t ea;
	pthread_attr_init(&ea);
	pthread_attr_setdetachstate(&ea, PTHREAD_CREATE_DETACHED);
	pthread_t es, ec;
	if (pthread_create(&es, &ea, echo_server_thread, NULL) != 0 ||
	    pthread_create(&ec, &ea, echo_client_thread, NULL) != 0) {
		fprintf(stderr, "lwipd: echo self-test: FAIL could not start (%s)\n", strerror(errno));
	}
	pthread_attr_destroy(&ea);

	fprintf(stderr, "lwipd: up, %02x:%02x:%02x:%02x:%02x:%02x (address via dhcp or 10.0.2.15/24)\n",
		eth_mac[0], eth_mac[1], eth_mac[2], eth_mac[3], eth_mac[4], eth_mac[5]);

	for (;;) {
		int cfd = accept(ls, NULL, NULL);
		if (cfd < 0) {
			if (errno == EINTR) {
				continue;
			}
			// Every other accept failure is unexplained by
			// anything the daemon does; simple honesty says so,
			// briefly, and keeps going.
			msleep(10);
			continue;
		}
		pthread_attr_init(&at);
		pthread_attr_setdetachstate(&at, PTHREAD_CREATE_DETACHED);
		if (pthread_create(&t, &at, session_thread, (void *)(long)cfd) != 0) {
			close(cfd);
		}
		pthread_attr_destroy(&at);
	}
}
