// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// mkstemp(3) for the Samsara sysroot.
//
// mlibc does not implement it, and netbsd-curses' tic uses it to create its
// temporary output file. The standard interface: fill the six trailing Xs of
// the template with a unique suffix, create the file exclusively and
// read-write, mode 0600, and hand the descriptor back. A xorshift sequence
// seeded from the pid and the clock supplies the suffixes, which is enough
// randomness for a temp-file name -- the O_EXCL is what actually guarantees
// the file is ours.
//
// Compiled and linked exactly like the compat hsearch (see compat/hsearch.c);
// nothing is added to the shared sysroot.

#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

int mkstemp(char *tpl) {
    static const char alphabet[] =
        "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    static unsigned state;

    size_t len = strlen(tpl);
    if (len < 6) {
        errno = EINVAL;
        return -1;
    }
    char *suffix = tpl + len - 6;
    for (int i = 0; i < 6; i++) {
        if (suffix[i] != 'X') {
            errno = EINVAL;
            return -1;
        }
    }

    if (!state)
        state = (unsigned)getpid() << 16 ^ (unsigned)time(NULL) ^ 0x9e3779b9u;

    for (int attempt = 0; attempt < 4096; attempt++) {
        for (int i = 0; i < 6; i++) {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            suffix[i] = alphabet[state % 62];
        }
        int fd = open(tpl, O_CREAT | O_EXCL | O_RDWR, 0600);
        if (fd >= 0)
            return fd;
        if (errno != EEXIST)
            return -1;
    }

    errno = EEXIST;
    return -1;
}
