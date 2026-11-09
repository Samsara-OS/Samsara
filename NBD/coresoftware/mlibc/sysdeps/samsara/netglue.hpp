// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// The AF_INET face of mlibc on Samsara. The kernel speaks unix-domain sockets
// only; every internet socket call on an AF_INET descriptor is carried, over a
// private per-socket channel, to lwipd — the userland daemon that runs lwIP.
//
// sysdeps.cpp calls in here whenever (a) `socket()` names AF_INET, or (b) the
// descriptor is one this file created. Everything else goes straight to the
// kernel. The descriptor that a net program sees is a real kernel unix-socket
// channel; its readiness never means data, though — lwipd replies, and only
// replies. Readiness is asked for, over the same channel, and poll() here is
// the function that asks.

#ifndef __SAMSARA_NETGLUE_HPP
#define __SAMSARA_NETGLUE_HPP

#include <abi-bits/poll.h>
#include <abi-bits/socket.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/types.h>

namespace netglue {

// Is this descriptor one of ours? O(1) lookup, fine under a libc whose
// descriptor tables are small.
bool is_net(int fd);

int socket(int family, int type, int protocol, int *fd);
int bind(int fd, const struct sockaddr *addr, socklen_t len);
int listen(int fd, int backlog);
int accept(int fd, int *newfd, struct sockaddr *addr, socklen_t *addr_len, int flags);
int connect(int fd, const struct sockaddr *addr, socklen_t len);
int sendto(int fd, const void *buf, size_t size, int flags, const struct sockaddr *dest,
		socklen_t dest_len, ssize_t *sent);
int recvfrom(int fd, void *buf, size_t size, int flags, struct sockaddr *src,
		socklen_t *src_len, ssize_t *received);
int sockname(int fd, struct sockaddr *addr, socklen_t max_len, socklen_t *actual_len);
int peername(int fd, struct sockaddr *addr, socklen_t max_len, socklen_t *actual_len);
int setsockopt(int fd, int layer, int number, const void *value, socklen_t size);
int getsockopt(int fd, int layer, int number, void *value, socklen_t *size);
int shutdown(int fd, int how);
int msgsend(int fd, const struct msghdr *hdr, int flags, ssize_t *length);
int msgrecv(int fd, struct msghdr *hdr, int flags, ssize_t *length);
int read(int fd, void *buf, size_t size, ssize_t *received);
int write(int fd, const void *buf, size_t size, ssize_t *sent);
int close(int fd);
int poll(struct pollfd *fds, nfds_t count, int timeout, int *num_events);
int fcntl_getfl(int fd, int *result);
int fcntl_setfl(int fd, int value);

} // namespace netglue

#endif // __SAMSARA_NETGLUE_HPP
