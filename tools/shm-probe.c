// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// shm-probe -- exercise the memfd + MAP_SHARED path Wayland's wl_shm needs.
//
// Weston's os_create_anonymous_file() does exactly this sequence:
//
//   memfd_create(name, MFD_CLOEXEC | MFD_ALLOW_SEALING | MFD_NOEXEC_SEAL)
//   fcntl(fd, F_ADD_SEALS, F_SEAL_SHRINK)
//   posix_fallocate(fd, 0, size)
//   mmap(NULL, size, PROT_READ|PROT_WRITE, MAP_SHARED, fd, 0)
//
// and clients pass the fd over SCM_RIGHTS.  This probe checks each step, that
// two mappings of the same file alias each other, and that a forked child
// sees the parent's writes.

#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <unistd.h>

#ifndef MFD_CLOEXEC
#define MFD_CLOEXEC 0x0001U
#endif
#ifndef MFD_ALLOW_SEALING
#define MFD_ALLOW_SEALING 0x0002U
#endif
#ifndef MFD_NOEXEC_SEAL
#define MFD_NOEXEC_SEAL 0x0008U
#endif
#ifndef F_ADD_SEALS
#define F_ADD_SEALS 1033
#endif
#ifndef F_GET_SEALS
#define F_GET_SEALS 1034
#endif
#ifndef F_SEAL_SEAL
#define F_SEAL_SEAL 0x0001U
#endif
#ifndef F_SEAL_SHRINK
#define F_SEAL_SHRINK 0x0002U
#endif
#ifndef F_SEAL_GROW
#define F_SEAL_GROW 0x0004U
#endif
#ifndef F_SEAL_WRITE
#define F_SEAL_WRITE 0x0008U
#endif

static int failures;

static void ok(const char *what, int cond) {
    printf("%-46s %s\n", what, cond ? "ok" : "FAIL");
    if (!cond) {
        failures++;
    }
}

static void info(const char *what, long value) {
    printf("%-46s %ld\n", what, value);
}

static int fd_pass_check(int fd, size_t size) {
    int sv[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) != 0) {
        return -1;
    }
    pid_t child = fork();
    if (child == 0) {
        close(sv[0]);
        char byte = 0;
        char cmsgbuf[CMSG_SPACE(sizeof(int))];
        struct iovec iov = {.iov_base = &byte, .iov_len = 1};
        struct msghdr msg;
        memset(&msg, 0, sizeof(msg));
        msg.msg_iov = &iov;
        msg.msg_iovlen = 1;
        msg.msg_control = cmsgbuf;
        msg.msg_controllen = sizeof(cmsgbuf);
        if (recvmsg(sv[1], &msg, 0) <= 0) {
            _exit(10);
        }
        struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
        if (c == NULL || c->cmsg_level != SOL_SOCKET || c->cmsg_type != SCM_RIGHTS) {
            _exit(11);
        }
        int got = -1;
        memcpy(&got, CMSG_DATA(c), sizeof(got));
        unsigned char *p = mmap(NULL, size, PROT_READ, MAP_SHARED, got, 0);
        if (p == MAP_FAILED) {
            _exit(12);
        }
        int good = p[0] == 0xA5 &&
                   p[size - 1] == (unsigned char)((size - 1) * 31u + 7u);
        munmap(p, size);
        close(got);
        close(sv[1]);
        _exit(good ? 0 : 13);
    }
    close(sv[1]);
    if (child < 0) {
        close(sv[0]);
        return -1;
    }

    char byte = 'x';
    char cmsgbuf[CMSG_SPACE(sizeof(int))];
    memset(cmsgbuf, 0, sizeof(cmsgbuf));
    struct iovec iov = {.iov_base = &byte, .iov_len = 1};
    struct msghdr msg;
    memset(&msg, 0, sizeof(msg));
    msg.msg_iov = &iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsgbuf;
    msg.msg_controllen = sizeof(cmsgbuf);
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    c->cmsg_level = SOL_SOCKET;
    c->cmsg_type = SCM_RIGHTS;
    c->cmsg_len = CMSG_LEN(sizeof(int));
    memcpy(CMSG_DATA(c), &fd, sizeof(fd));
    if (sendmsg(sv[0], &msg, 0) < 0) {
        close(sv[0]);
        return -1;
    }
    close(sv[0]);

    int status = 0;
    if (waitpid(child, &status, 0) != child) {
        return -1;
    }
    return WIFEXITED(status) && WEXITSTATUS(status) == 0 ? 0 : -1;
}

static int round_trip(int fd, size_t size) {
    unsigned char *a = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (a == MAP_FAILED) {
        return -1;
    }
    for (size_t i = 0; i < size; i++) {
        a[i] = (unsigned char)(i * 31u + 7u);
    }

    unsigned char *b = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (b == MAP_FAILED) {
        munmap(a, size);
        return -1;
    }
    int aliased = 1;
    for (size_t i = 0; i < size; i++) {
        if (b[i] != (unsigned char)(i * 31u + 7u)) {
            aliased = 0;
            break;
        }
    }
    ok("second MAP_SHARED alias sees writes", aliased);

    // Write through the second alias and read it back through the first.
    b[0] = 0xA5;
    ok("writes cross aliases in both directions", a[0] == 0xA5);

    // A forked child inherits the alias and must see the same bytes.
    pid_t child = fork();
    if (child == 0) {
        int good = a[0] == 0xA5 && a[size - 1] == (unsigned char)((size - 1) * 31u + 7u);
        _exit(good ? 0 : 1);
    }
    int status = 0;
    if (child < 0 || waitpid(child, &status, 0) != child) {
        munmap(a, size);
        munmap(b, size);
        return -1;
    }
    ok("forked child sees the shared mapping",
       WIFEXITED(status) && WEXITSTATUS(status) == 0);

    ok("memfd survives SCM_RIGHTS and aliases in the receiver",
       fd_pass_check(fd, size) == 0);

    // read(2)/write(2) still traverse the same backing pages.
    unsigned char probe = 0;
    ok("pread reads the mapped bytes",
       pread(fd, &probe, 1, 0) == 1 && probe == 0xA5);

    munmap(b, size);
    munmap(a, size);
    return 0;
}

int main(void) {
    const size_t size = 3 * 4096 + 100;

    printf("memfd_create(MFD_CLOEXEC|MFD_ALLOW_SEALING|MFD_NOEXEC_SEAL)\n");
    int fd = memfd_create("samsara-shm", MFD_CLOEXEC | MFD_ALLOW_SEALING | MFD_NOEXEC_SEAL);
    if (fd < 0 && errno == EINVAL) {
        printf("MFD_NOEXEC_SEAL refused, retrying without it (old-kernel path)\n");
        fd = memfd_create("samsara-shm", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    }
    ok("memfd_create", fd >= 0);
    if (fd < 0) {
        info("errno", errno);
        printf("\nSHM PHASE 2: FAIL\n");
        return 1;
    }

    ok("ftruncate", ftruncate(fd, (off_t)size) == 0);
    info("file size", (long)lseek(fd, 0, SEEK_END));

    ok("fcntl(F_ADD_SEALS, F_SEAL_SHRINK)",
       fcntl(fd, F_ADD_SEALS, F_SEAL_SHRINK) == 0);
    int seals = fcntl(fd, F_GET_SEALS);
    ok("fcntl(F_GET_SEALS) reports SHRINK", seals >= 0 && (seals & F_SEAL_SHRINK) != 0);

    int falloc = posix_fallocate(fd, 0, (off_t)size);
    ok("posix_fallocate", falloc == 0);
    if (falloc != 0) {
        info("posix_fallocate error", falloc);
    }

    ok("file size covers the range", (size_t)lseek(fd, 0, SEEK_END) >= size);

    // A second, larger file exercises grow-after-create without a sitting
    // mapping, then shrink.
    int grow = memfd_create("samsara-grow", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    ok("memfd_create for resize", grow >= 0);
    if (grow >= 0) {
        ok("ftruncate grow", ftruncate(grow, 8192) == 0);
        ok("ftruncate shrink", ftruncate(grow, 4096) == 0);
        ok("size reflects shrink", lseek(grow, 0, SEEK_END) == 4096);
        close(grow);
    }

    if (round_trip(fd, size) != 0) {
        ok("mmap round trip", 0);
    } else {
        ok("mmap round trip", 1);
    }

    close(fd);

    if (failures == 0) {
        printf("\nSHM PHASE 2: PASS\n");
        return 0;
    }
    printf("\nSHM PHASE 2: FAIL (%d)\n", failures);
    return 1;
}
