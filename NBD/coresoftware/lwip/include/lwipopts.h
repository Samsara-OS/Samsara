// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! lwIP configuration for Samsara.
//!
//! The whole design point of this build: lwIP's TCP/IP core (`tcpip` thread)
//! runs inside the userspace network daemon (`/bin/lwipd`), with the Samsara
//! `sys_arch` port over mlibc pthreads underneath. Every tunable here names
//! the one consumer it was sized for: a daemon serving a handful of TCP
//! connections and datagram traffic over a 10 Mbit virtual interface, not a
//! general-purpose router.

#ifndef LWIPOPTS_H
#define LWIPOPTS_H

// - threading ------------------------------------------------------------------
// The full cooperative core: a dedicated `tcpip` thread flying every protocol
// callback, with socket/netconn operations marshalled through its mailbox.
// NO_SYS=0 is what makes netconn — and therefore the POSIX socket glue — an
// option at all.
#define NO_SYS                          0
#define SYS_LIGHTWEIGHT_PROT            0
#define LWIP_TCPIP_CORE_LOCKING         0
#define LWIP_NETCONN                    1
#define LWIP_SOCKET                     1
#define LWIP_NETIF_API                  1
// Thread-local semantics and semi-duplex mboxes are the two features this
// daemon never asks for; each drags its own weight in port code.
#define LWIP_NETCONN_SEM_PER_THREAD     0
#define LWIP_NETCONN_FULLDUPLEX         0

// - address families ------------------------------------------------------------
#define LWIP_IPV4                       1
#define LWIP_IPV6                       0
// DNS up for the DHCP lease handoff: the daemon reads the learned resolver
// back with dns_getserver and writes /etc/resolv.conf, and every program's
// queries run through mlibc's own resolver over ordinary UDP sockets carried
// by this daemon. lwIP's DNS module answers nothing here; it is the lease's
// nameserver mailbox. LWIP_DHCP_PROVIDE_DNS_SERVERS makes dhcp_handle_ack
// pour the lease's option-6 list into that table.
#define LWIP_DNS                        1
#define LWIP_DHCP                       1
#define LWIP_DHCP_PROVIDE_DNS_SERVERS   1

// lwIP's transaction ids (DNS) and confidential cfgs reach for a PRNG the
// arch must name. The port supplies it from getrandom(2); see sys_arch.c.
// The declaration spells the arch's uint32_t rather than lwIP's u32_t:
// this file is expanded before cc.h defines that typedef.
#define LWIP_RAND lwip_samsara_rand
#include <stdint.h>
uint32_t lwip_samsara_rand(void);

#define LWIP_AUTOIP                     0
#define LWIP_IGMP                       0

// - link layer ------------------------------------------------------------------
#define LWIP_ETHERNET                   1
#define LWIP_ARP                        1
// Frames come through a vortex personality unpadded; the driver hands us
// exactly what the wire carried.
#define ETH_PAD_SIZE                    0

// - protocols -------------------------------------------------------------------
#define LWIP_TCP                        1
#define LWIP_UDP                        1
#define LWIP_RAW                        0
#define LWIP_ICMP                       1
#define LWIP_ICMP6                      0

// - netconn receive timeouts ------------------------------------------------------
// lwipd runs one thread per client session and parks its recv/accept calls in
// the mailboxes with a short timeout so it can notice a client that closed its
// channel mid-block. Without the option the field does not exist and every
// fetch is an unbounded wait: a process that dies inside recv(2) leaks its
// thread and its netconn for the life of the daemon.
#define LWIP_SO_RCVTIMEO                1

// - memory ----------------------------------------------------------------------
// lwIP allocates pbuf pools and PCBs from its own pools and general data from
// the C heap (mlibc's); MEM_SIZE is only meaningful for the pool-less
// allocator, which we do not use.
#define MEM_LIBC_MALLOC                 1
#define MEM_SIZE                        (0)
#define MEM_ALIGNMENT                   4

// Four MSS-sized windows: 5840 bytes of receive window. Slirp is not a
// talkative peer and no cross-country RTTs apply, so this is comfortably
// larger than anything an HTTP exchange needs in flight.
#define TCP_MSS                         1460
#define TCP_WND                         (4 * TCP_MSS)
#define TCP_SND_BUF                     (4 * TCP_MSS)
#define TCP_SND_QUEUELEN                ((4 * TCP_SND_BUF + (TCP_MSS - 1)) / TCP_MSS)

// - pool sizes ------------------------------------------------------------------
#define PBUF_POOL_SIZE                  32
#define MEMP_NUM_TCP_PCB                16
#define MEMP_NUM_TCP_PCB_LISTEN         4
#define MEMP_NUM_NETCONN                64
#define MEMP_NUM_UDP_PCB                16
#define MEMP_NUM_TCPIP_MSG_API          64
#define MEMP_NUM_TCPIP_MSG_INPKT        64
#define MEMP_NUM_SYS_TIMEOUT            8

// - misc -------------------------------------------------------------------------
#define LWIP_STATS                      0
#define LWIP_COMPAT_SOCKETS             0

// The loopback interface (127.0.0.1). Turned on for the daemon's own startup
// check: a TCP round-trip on the loop address is the one connection the stack
// can complete without a frame ever leaving for the wire, so the check is a
// fact about lwIP itself rather than about the driver or the network. With
// this on, lwIP adds its 'lo' netif automatically during lwip_init.
#define LWIP_NETIF_LOOPBACK             1

#endif /* LWIPOPTS_H */
