// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// httptest — an HTTP server on 0.0.0.0:80, written to be reachable.
//
// It is deliberately the smallest honest exercise of the whole receive
// direction: socket, bind, listen, accept — the accept read-blocks exactly
// the way a real server's does — a read of the request line, and a writing
// answer that carries what the requester asked for. curl(1) from the host
// is its judge, and curl is honest to a fault.

#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static void serve(int cfd) {
	char req[1024];
	ssize_t got = read(cfd, req, sizeof(req) - 1);
	if (got < 0) {
		fprintf(stderr, "httptest: read: %s\n", strerror(errno));
		close(cfd);
		return;
	}
	req[got > 0 ? got : 0] = 0;

	// One header block, body on: the Connection: close line matters, because
	// an HTTP/1.0 client (curl without keepalive) reads to EOF and cares that
	// the socket closes promptly after the body rather than hanging on
	// fin-wait conjecture.
	char path[256] = "/";
	if (got > 4 && req[0] == 'G') {
		const char *sp = strchr(req, ' ');
		if (sp) {
			const char *ep = strchr(sp + 1, ' ');
			if (ep && (size_t)(ep - sp - 1) < sizeof(path)) {
				size_t n = (size_t)(ep - sp - 1);
				memcpy(path, sp + 1, n);
				path[n] = 0;
			}
		}
	}
	char body[512];
	int blen = snprintf(body, sizeof(body),
			"<html><head><title>samsara</title></head>"
			"<body><h1>hello from samsara</h1><p>path: %s</p></body></html>\n",
			path);
	char head[256];
	int hlen = snprintf(head, sizeof(head),
			"HTTP/1.0 200 OK\r\n"
			"Content-Type: text/html\r\n"
			"Content-Length: %d\r\n"
			"Connection: close\r\n"
			"\r\n",
			blen);
	if (write(cfd, head, hlen) != hlen || write(cfd, body, blen) != blen) {
		fprintf(stderr, "httptest: write: %s\n", strerror(errno));
	}
	close(cfd);
}

int main(void) {
	// The daemon is told to start first, but services start concurrently:
	// a program that needs lwipd running waits for lwipd to be running,
	// and the honest way to check is to ask for a socket until one
	// arrives (bounded, so a boot without the daemon still logs the
	// refusal and exits rather than spinning forever).
	int s = -1;
	for (int i = 0; i < 20; i++) {
		s = socket(AF_INET, SOCK_STREAM, 0);
		if (s >= 0) {
			break;
		}
		if (errno != EAFNOSUPPORT) {
			break;
		}
		sleep(1);
	}
	if (s < 0) {
		fprintf(stderr, "httptest: socket: %s\n", strerror(errno));
		return 1;
	}
	struct sockaddr_in addr;
	memset(&addr, 0, sizeof(addr));
	addr.sin_family = AF_INET;
	addr.sin_port = htons(80);
	// INADDR_ANY: slirp's hostfwd lands the inbound connection on the
	// guest's own address, but binding the wildcard is what a server that
	// does not care which interface asked for it looks like — the daemon
	// maps 0.0.0.0 to lwIP's "any" and the accept answers regardless.
	inet_pton(AF_INET, "0.0.0.0", &addr.sin_addr);
	if (bind(s, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
		fprintf(stderr, "httptest: bind: %s\n", strerror(errno));
		return 1;
	}
	if (listen(s, 8) != 0) {
		fprintf(stderr, "httptest: listen: %s\n", strerror(errno));
		return 1;
	}
	fprintf(stderr, "httptest: serving on 0.0.0.0:80\n");
	for (;;) {
		struct sockaddr_in peer;
		socklen_t plen = sizeof(peer);
		char ptext[INET_ADDRSTRLEN];
		int cfd = accept(s, (struct sockaddr *)&peer, &plen);
		if (cfd < 0) {
			fprintf(stderr, "httptest: accept: %s\n", strerror(errno));
			continue;
		}
		inet_ntop(AF_INET, &peer.sin_addr, ptext, sizeof(ptext));
		fprintf(stderr, "httptest: %s:%d connected\n", ptext, ntohs(peer.sin_port));
		serve(cfd);
	}
}
