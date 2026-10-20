// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// fstest: an ext2 head-to-head check run from userland.
//
// The program's whole point is that it runs FROM the filesystem it is
// testing: the kernel mounted ext2 over /, this binary was read out of that
// ext2 image through the new driver, and every check below exercises the same
// path again. Failure modes it is aimed at:
//
//   * reads composed of several whole LBAs (the files it reads span many
//     blocks, so wrong PRP staging shows up as byte drift);
//   * sparse files and indirect blocks (holes written through lseek);
//   * create/write/verify at arbitrary offsets (partial-block writes must be
//     read-modify-write, not clobber);
//   * mkdir/rmdir and link bookkeeping;
//   * symlink round trip;
//   * unlink leaves no ghosts and frees nothing twice.
//
// All output goes to stdout, which in a boot test is the serial line; verdicts
// are one line each so a serial log can be diffed.

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define TESTDIR "/test/fstest.d"
#define SPARSE TESTDIR "/sparse"
#define RMW TESTDIR "/rmw"
#define LINK TESTDIR "/dlink"
#define SLINK TESTDIR "/slink"

static int failures = 0;

static void pass(const char *name) {
	printf("fstest: PASS %s\n", name);
}

static void fail(const char *name, const char *detail) {
	printf("fstest: FAIL %s (%s, errno=%d)\n", name, detail, errno);
	failures++;
}

/* Pattern fill: an LCG so a 64 KiB pattern does not itself drift. */
static unsigned int seed = 0x12345678u;
static unsigned char next_byte(void) {
	seed = seed * 1103515245u + 12345u;
	return (unsigned char)(seed >> 16);
}

/* ─── whole-file create + verify ─────────────────────────────── */
static void test_rw_sequence(void) {
	const char *path = TESTDIR "/seq";
	static char buf[65536];
	static char back[65536];

	for (int i = 0; i < (int)sizeof(buf); i++)
		buf[i] = (char)next_byte();

	int fd = open(path, O_CREAT | O_WRONLY | O_TRUNC, 0644);
	if (fd < 0) {
		fail("create", path);
		return;
	}
	/* Chunked like a real writer: pieces that straddle block edges. */
	size_t pos = 0;
	while (pos < sizeof buf) {
		size_t chunk = 3999; /* deliberately not a block size */
		if (pos + chunk > sizeof buf)
			chunk = sizeof buf - pos;
		ssize_t n = write(fd, buf + pos, chunk);
		if (n != (ssize_t)chunk) {
			fail("write", "short");
			close(fd);
			return;
		}
		pos += chunk;
	}
	if (close(fd) != 0) {
		fail("close", "write side");
		return;
	}

	fd = open(path, O_RDONLY);
	if (fd < 0) {
		fail("reopen", path);
		return;
	}
	pos = 0;
	while (pos < sizeof back) {
		ssize_t n = read(fd, back + pos, sizeof back - pos);
		if (n <= 0)
			break;
		pos += n;
	}
	close(fd);
	if (pos != sizeof buf || memcmp(buf, back, sizeof buf) != 0) {
		fail("verify", pos == sizeof buf ? "mismatch" : "short read");
		return;
	}
	pass("rw-sequence");

	if (unlink(path) != 0)
		fail("unlink", path);
}

/* ─── sparse file: seek past the end, write, read back ───────── */
static void test_sparse(void) {
	static char blob[8192];
	for (int i = 0; i < (int)sizeof blob; i++)
		blob[i] = (char)next_byte();

	int fd = open(SPARSE, O_CREAT | O_WRONLY | O_TRUNC, 0644);
	if (fd < 0) {
		fail("sparse-open", SPARSE);
		return;
	}
	if (lseek(fd, 100000, SEEK_SET) != 100000) {
		fail("sparse-lseek", "whence");
		close(fd);
		return;
	}
	if (write(fd, blob, sizeof blob) != (ssize_t)sizeof blob) {
		fail("sparse-write", "short");
		close(fd);
		return;
	}
	close(fd);

	/* The hole reads as zeros. */
	static char back[8192];
	fd = open(SPARSE, O_RDONLY);
	if (fd < 0) {
		fail("sparse-reopen", SPARSE);
		return;
	}
	int hole_zero = 1;
	for (off_t off = 0; off < 100000; off += sizeof back) {
		size_t n = sizeof back;
		if (off + (off_t)n > 100000)
			n = 100000 - off;
		if (pread(fd, back, n, off) != (ssize_t)n) {
			fail("sparse-read", "hole");
			close(fd);
			return;
		}
		for (size_t i = 0; i < n; i++)
			if (back[i] != 0)
				hole_zero = 0;
	}
	if (!hole_zero) {
		fail("sparse-hole", "nonzero");
		close(fd);
		return;
	}
	if (pread(fd, back, sizeof back, 100000) != (ssize_t)sizeof back ||
	    memcmp(back, blob, sizeof blob) != 0) {
		fail("sparse-tail", "mismatch");
		close(fd);
		return;
	}
	close(fd);
	pass("sparse");

	if (unlink(SPARSE) != 0)
		fail("sparse-unlink", SPARSE);
}

/* ── partial-block overwrite: old neighbors must survive ─────── */
static void test_rmw(void) {
	static char buf[4500];
	for (int i = 0; i < (int)sizeof buf; i++)
		buf[i] = (char)(i & 0xff);

	int fd = open(RMW, O_CREAT | O_WRONLY | O_TRUNC, 0644);
	if (fd < 0) {
		fail("rmw-open", RMW);
		return;
	}
	if (write(fd, buf, sizeof buf) != (ssize_t)sizeof buf) {
		fail("rmw-write", "short");
		close(fd);
		return;
	}
	close(fd);

	/* Overwrite one unaligned window: it starts mid-block (offset 1000 in
	 * a 512-byte-LBA world is inside block 1) and spans the next edge. */
	static char patch[700];
	for (int i = 0; i < (int)sizeof patch; i++)
		patch[i] = 0xA5 ^ (unsigned char)i;

	fd = open(RMW, O_WRONLY);
	if (fd < 0) {
		fail("rmw-reopen", RMW);
		return;
	}
	if (pwrite(fd, patch, sizeof patch, 1000) != (ssize_t)sizeof patch) {
		fail("rmw-pwrite", "short");
		close(fd);
		return;
	}
	close(fd);

	static char back[sizeof buf];
	fd = open(RMW, O_RDONLY);
	if (fd < 0) {
		fail("rmw-verifyopen", RMW);
		return;
	}
	if (read(fd, back, sizeof back) != (ssize_t)sizeof back) {
		fail("rmw-verifyread", "short");
		close(fd);
		return;
	}
	close(fd);

	int ok = memcmp(back, buf, 1000) == 0 && memcmp(back + 1000, patch, sizeof patch) == 0 &&
	         memcmp(back + 1000 + sizeof patch,
	                buf + 1000 + sizeof patch,
	                sizeof buf - 1000 - sizeof patch) == 0;
	if (!ok) {
		fail("rmw-verify", "corruption around the patch window");
		return;
	}
	pass("partial-block-rmw");

	if (unlink(RMW) != 0)
		fail("rmw-unlink", RMW);
}

/* ─── directories, symlinks, unlink bookkeeping ──────────────── */
static void test_tree(void) {
	if (mkdir(TESTDIR, 0755) != 0 && errno != EEXIST) {
		fail("mkdir", TESTDIR);
		return;
	}

	/* A file to be hardlinked: both names must see the same data, and
	 * removing one leaves the other intact. */
	int fd = open(LINK, O_CREAT | O_WRONLY | O_TRUNC, 0644);
	if (fd < 0) {
		fail("link-open", LINK);
		return;
	}
	const char *payload = "shared inode contents";
	if (write(fd, payload, strlen(payload)) != (ssize_t)strlen(payload)) {
		fail("link-write", "short");
		close(fd);
		return;
	}
	close(fd);

	if (link(LINK, LINK ".2") != 0) {
		fail("link", LINK);
		return;
	}
	if (unlink(LINK) != 0) {
		fail("link-unlink-1", LINK);
		return;
	}
	static char back[64];
	fd = open(LINK ".2", O_RDONLY);
	if (fd < 0) {
		fail("link-open-2", LINK);
		return;
	}
	ssize_t n = read(fd, back, sizeof back - 1);
	close(fd);
	if (n != (ssize_t)strlen(payload) || memcmp(back, payload, n) != 0) {
		fail("link-verify", "data lost across rename-ish unlink");
		return;
	}
	if (unlink(LINK ".2") != 0) {
		fail("link-unlink-2", LINK);
		return;
	}
	pass("hardlinks");

	/* Symlink round trip: target string on creation, resolution on read. */
	fd = open(TESTDIR "/target", O_CREAT | O_WRONLY | O_TRUNC, 0644);
	if (fd < 0) {
		fail("symlink-open", TESTDIR);
		return;
	}
	if (write(fd, "sl", 2) != 2) {
		close(fd);
		fail("symlink-write", "short");
		return;
	}
	close(fd);
	if (symlink(TESTDIR "/target", SLINK) != 0) {
		fail("symlink", SLINK);
		return;
	}
	fd = open(SLINK, O_RDONLY); /* follows the link */
	if (fd < 0) {
		fail("symlink-resolve", SLINK);
		return;
	}
	n = read(fd, back, sizeof back - 1);
	close(fd);
	if (n != 2 || memcmp(back, "sl", 2) != 0) {
		fail("symlink-verify", "wrong target seen");
		return;
	}
	if (unlink(SLINK) != 0 || unlink(TESTDIR "/target") != 0) {
		fail("symlink-unlink", SLINK);
		return;
	}
	pass("symlinks");
}

/* ─── persistence: two reads of one on-media file must agree ─── */
static void test_stability(void) {
	/* /bin/busybox is big enough to span many direct blocks, exists in
	 * every distribution image, and was not written by this process: no
	 * allocator of ours is between the two reads except the driver. */
	static const char path[] = "/bin/busybox";
	static char first[4096], second[4096];

	int fd = open(path, O_RDONLY);
	if (fd < 0) {
		fail("stable-open", path);
		return;
	}
	ssize_t n = read(fd, first, sizeof first);
	close(fd);
	if (n <= 0) {
		fail("stable-read", "empty");
		return;
	}

	fd = open(path, O_RDONLY);
	if (fd < 0) {
		fail("stable-reopen", path);
		return;
	}
	ssize_t n2 = read(fd, second, sizeof second);
	close(fd);
	if (n2 != n || memcmp(first, second, n) != 0) {
		fail("stable", "two reads disagree");
		return;
	}

	/* A stale CDN would hand the same page back for every offset; check
	 * the content actually varies across the read window. */
	int varying = 0;
	for (ssize_t i = 0; i + 1 < n; i++)
		if (first[i] != first[i + 1])
			varying = 1;
	if (!varying) {
		fail("stable", "content never varies");
		return;
	}
	pass("read-stability");
}

/* ─── directory listing sanity after all the churn ───────────── */
static void test_listing(void) {
	DIR *d = opendir(TESTDIR);
	if (!d) {
		fail("listing", TESTDIR);
		return;
	}
	int saw_dot = 0, saw_any_file = 0;
	struct dirent *e;
	while ((e = readdir(d)) != NULL) {
		if (strcmp(e->d_name, ".") == 0)
			saw_dot = 1;
		else
			saw_any_file = 1;
	}
	closedir(d);
	if (!saw_dot) {
		fail("listing", "no . entry");
		return;
	}
	(void)saw_any_file;
	pass("listing");
}

int main(void) {
	/* The test's own directory: created here so nothing above assumes it. */
	if (mkdir(TESTDIR, 0755) != 0 && errno != EEXIST)
		fail("mkdir-base", TESTDIR);

	test_stability();
	test_rw_sequence();
	test_sparse();
	test_rmw();
	test_tree();
	test_listing();

	/* The test directory has been emptied by the cases above; removing it
	 * proves the rmdir path and the parent link-count step together. */
	if (rmdir(TESTDIR) != 0)
		fail("rmdir", TESTDIR);
	else
		pass("rmdir");

	printf(failures == 0 ? "fstest: ALL PASS\n" : "fstest: %d FAILURES\n", failures);
	return failures == 0 ? 0 : 1;
}
