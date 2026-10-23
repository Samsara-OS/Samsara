/* SPDX-License-Identifier: GPL-3.0-or-later */
/* Copyright (C) 2026 Harsh Nikarsa */

/* mkpasswd -- turn a password into a `crypt(3)` hash, on stdout. */

#include <errno.h>
#include <string.h>
#include <unistd.h>
#include <stdlib.h>
#include <crypt.h>
#include <sys/random.h>

/* Longest password accepted. `crypt(3)` has no limit; this bounds the buffers. */
#define MAX_PASSWORD 256
#define SALT_LEN 16

/* The alphabet `crypt(3)`'s base64 encoding uses, and therefore the only
 * characters a salt may contain. */
static const char B64[] =
    "./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/* Write a NUL-terminated string, in full. */
static void write_str(int fd, const char *s)
{
	size_t len = strlen(s);
	size_t off = 0;

	while (off < len) {
		ssize_t w = write(fd, s + off, len - off);
		if (w < 0) {
			if (errno == EINTR)
				continue;
			return;	/* nowhere left to complain to */
		}
		off += (size_t)w;
	}
}

/* Diagnostics go to descriptor 2 as a plain write. */
static void warn(const char *msg)
{
	write_str(2, "mkpasswd: ");
	write_str(2, msg);
	write_str(2, "\n");
}


/* True when a failed call should simply be tried again. */
static int errno_is_retry(void)
{
	return errno == EINTR;
}

int main(int argc, char **argv)
{
	char password[MAX_PASSWORD];
	char setting[32];
	unsigned char rnd[SALT_LEN];
	char salt[SALT_LEN + 1];
	size_t len = 0;

	/* The descriptors arrive as arguments and are re-pointed here rather than */
	if (argc < 3) {
		warn("usage: mkpasswd <password-fd> <output-fd>");
		return 2;
	}
	int in_fd = atoi(argv[1]);
	int out_fd = atoi(argv[2]);
	if (in_fd < 0 || out_fd < 0) {
		warn("bad descriptor arguments");
		return 2;
	}
	if (in_fd != 0 && dup2(in_fd, 0) < 0) {
		warn("could not adopt the password descriptor");
		return 1;
	}
	if (out_fd != 1 && dup2(out_fd, 1) < 0) {
		warn("could not adopt the output descriptor");
		return 1;
	}

	/* Read one line with read(2), NOT with stdio. */
	for (;;) {
		ssize_t n;
		char *nl;

		if (len >= sizeof password - 1)
			break;	/* longer than we accept; the rest is discarded */
		n = read(0, password + len, sizeof password - 1 - len);
		if (n < 0) {
			if (errno_is_retry())
				continue;
			warn("could not read the password");
			return 1;
		}
		if (n == 0)
			break;	/* end of file, without a newline */
		len += (size_t)n;

		nl = memchr(password, '\n', len);
		if (nl) {
			len = (size_t)(nl - password);	/* the newline is not part of it */
			break;
		}
	}
	password[len] = '\0';

	if (len == 0) {
		warn("refusing to hash an empty password");
		return 1;
	}

	if (getrandom(rnd, sizeof rnd, 0) != (ssize_t)sizeof rnd) {
		warn("no entropy for a salt");
		return 1;
	}
	/* Rejection sampling, so every salt character is uniform. */
	for (size_t i = 0; i < SALT_LEN; i++) {
		unsigned char b = rnd[i] & 0x3f;
		salt[i] = B64[b];
	}
	salt[SALT_LEN] = '\0';

	/* SHA-512-crypt at the default cost. */
	strcpy(setting, "$6$");
	strcat(setting, salt);

	char *hash = crypt(password, setting);
	if (!hash || hash[0] != '$') {
		warn("crypt(3) refused the setting");
		return 1;
	}

	/* The salt is generated here, so a hash that does not contain it means the */
	if (strncmp(hash + 3, salt, SALT_LEN) != 0) {
		warn("crypt(3) did not use the salt it was given");
		return 1;
	}

	/* One line, written to the descriptor rather than through stdio, for the */
	{
		size_t off = 0;
		size_t n = strlen(hash);

		while (off < n) {
			ssize_t w = write(1, hash + off, n - off);
			if (w < 0) {
				if (errno_is_retry())
					continue;
				warn("could not write the hash");
				return 1;
			}
			off += (size_t)w;
		}
		if (write(1, "\n", 1) != 1) {
			warn("could not write the hash");
			return 1;
		}
	}
	return 0;
}
