// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// fetchtest — one honest HTTP transaction out of the guest.
//
// The ask is small on purpose: connect to 10.0.2.2:8000 (slirp's gateway
// address, which is the host), send a GET, and report what came back. The
// point is not HTTP parsing — it is that socket, connect, send, recv and
// close all mean something, in this order, across the glue and the daemon,
// with the answers going the way POSIX says.
//
// Failure is a result here, not an error of the test: with nothing serving
// on the host the daemon's connect is refused and the refusal is real.

#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static int fetch_once(struct in_addr host, unsigned port, char *out, size_t outsize) {
	int s = socket(AF_INET, SOCK_STREAM, 0);
	if (s < 0) {
		fprintf(stderr, "fetchtest: socket: %s\n", strerror(errno));
		return -1;
	}
	struct sockaddr_in addr;
	memset(&addr, 0, sizeof(addr));
	addr.sin_family = AF_INET;
	addr.sin_port = htons((unsigned short)port);
	addr.sin_addr = host;
	if (connect(s, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
		fprintf(stderr, "fetchtest: connect: %s\n", strerror(errno));
		close(s);
		return -1;
	}
	const char req[] = "GET / HTTP/1.0\r\nHost: 10.0.2.2\r\n\r\n";
	if (write(s, req, sizeof(req) - 1) != (ssize_t)(sizeof(req) - 1)) {
		fprintf(stderr, "fetchtest: send: %s\n", strerror(errno));
		close(s);
		return -1;
	}
	size_t got = 0;
	for (;;) {
		if (got == outsize - 1) {
			break;
		}
		ssize_t r = read(s, out + got, outsize - 1 - got);
		if (r == 0) {
			break; // EOF: the server closed after its answer
		}
		if (r < 0) {
			fprintf(stderr, "fetchtest: recv: %s\n", strerror(errno));
			close(s);
			return -1;
		}
		got += (size_t)r;
	}
	out[got] = 0;
	close(s);
	return (int)got;
}

int main(void) {
	// Same wait as httptest's: the daemon may still be coming up when
	// this starts, so it is waited for here rather than reported as a
	// family that does not exist.
	for (int i = 0; i < 20; i++) {
		int probe = socket(AF_INET, SOCK_DGRAM, 0);
		if (probe >= 0) {
			close(probe);
			break;
		}
		if (errno != EAFNOSUPPORT) {
			break;
		}
		sleep(1);
	}

	struct in_addr host;
	inet_pton(AF_INET, "10.0.2.2", &host);

	// Three tries, one second apart: the host's server may still be
	// starting when the guest is already up, and a test that starts
	// before its counterpart and reports failure for that alone would be
	// reporting the harness's speed, not the stack's behaviour.
	static char body[8192];
	for (int i = 0; i < 3; i++) {
		int n = fetch_once(host, 8000, body, sizeof(body));
		if (n < 0) {
			if (i < 2) {
				sleep(1);
			}
			continue;
		}
		// The first line carries the verdict; the body's first bytes
		// prove data crossed the wire in this direction too.
		char *eol = strchr(body, '\n');
		if (eol) {
			*eol = 0;
		}
		fprintf(stderr, "fetchtest: response: %s (%d bytes)\n", body, n);
		return 0;
	}
	fprintf(stderr, "fetchtest: no answer from the host (3 tries)\n");
	return 1;
}
