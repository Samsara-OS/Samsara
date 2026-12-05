// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// ustar.c -- the reader half of the .npkg format.
//
// POSIX ustar, the same format the kernel unpacks its boot ramfs from, read
// with the format's own rules: 512-byte headers at fixed offsets, sizes in
// octal, two zero blocks at the end. Nothing here understands compression or
// long names, and nothing here needs to: the writer (tools/gen-npkg.py) is
// the same archive the kernel already reads, and it fails loudly at pack
// time on a name ustar cannot carry.

#include "npkg.h"

#include <errno.h>
#include <stdlib.h>
#include <string.h>

// The ustar header fields this format uses, at the offsets the standard fixes.
#define USTAR_BLOCK 512
#define USTAR_NAME_OFF 0
#define USTAR_NAME_LEN 100
#define USTAR_MODE_OFF 100
#define USTAR_SIZE_OFF 124
#define USTAR_SIZE_LEN 12
#define USTAR_TYPE_OFF 156

// Octal with nul/space termination, the form the header carries every number
// in. A field that is neither is corruption, not a size of zero.
static long ustar_octal(const unsigned char* field, size_t n) {
    long v = 0;
    size_t i = 0;
    for (; i < n && (field[i] == ' ' || field[i] == '0'); i++) {
        // Leading zeros and padding do not count.
    }
    for (; i < n && field[i] >= '0' && field[i] <= '7'; i++) {
        v = v * 8 + (field[i] - '0');
    }
    return v;
}

int npkg_load(const char* path, struct npkg_archive* a) {
    a->buf = NULL;
    a->len = 0;

    FILE* f = fopen(path, "rb");
    if (!f) {
        return -1;
    }
    if (fseek(f, 0, SEEK_END) != 0) {
        fclose(f);
        return -1;
    }
    long sz = ftell(f);
    if (sz < 0 || fseek(f, 0, SEEK_SET) != 0) {
        fclose(f);
        return -1;
    }
    // Two zero blocks close an ustar stream; a file that stops short of that
    // is a truncated package, and a truncated package is not installed.
    if (sz < (long)USTAR_BLOCK) {
        fclose(f);
        errno = EINVAL;
        return -1;
    }
    a->buf = malloc((size_t)sz);
    if (!a->buf) {
        fclose(f);
        return -1;
    }
    if (fread(a->buf, 1, (size_t)sz, f) != (size_t)sz) {
        fclose(f);
        free(a->buf);
        a->buf = NULL;
        return -1;
    }
    fclose(f);

    // The trailer check is here rather than in the caller: "loaded" means
    // "this is a complete archive", or nothing downstream is trustworthy.
    size_t trailer = (size_t)sz - USTAR_BLOCK;
    int zero = 1;
    for (size_t i = trailer; i < (size_t)sz; i++) {
        if (a->buf[i] != 0) {
            zero = 0;
            break;
        }
    }
    if (!zero) {
        free(a->buf);
        a->buf = NULL;
        errno = EINVAL;
        return -1;
    }
    a->len = (size_t)sz;
    return 0;
}

void npkg_unload(struct npkg_archive* a) {
    free(a->buf);
    a->buf = NULL;
    a->len = 0;
}

int npkg_member(const struct npkg_archive* a, const char* name, const unsigned char** data,
                size_t* len) {
    size_t off = 0;
    while (off + USTAR_BLOCK <= a->len) {
        const unsigned char* h = a->buf + off;
        size_t namelen = strnlen((const char*)h, USTAR_NAME_LEN);
        if (namelen == 0) {
            // The first empty name ends the archive; the trailer below is
            // padding, not members.
            break;
        }
        long size = ustar_octal(h + USTAR_SIZE_OFF, USTAR_SIZE_LEN);
        if (size < 0) {
            return -1;
        }
        size_t data_off = off + USTAR_BLOCK;
        size_t data_len = (size_t)size;
        size_t next = data_off + ((data_len + USTAR_BLOCK - 1) / USTAR_BLOCK) * USTAR_BLOCK;
        if (next > a->len) {
            return -1;  // truncated mid-member
        }
        if (h[USTAR_TYPE_OFF] == '0' || h[USTAR_TYPE_OFF] == 0) {
            // Regular file, and the one kind of member this format carries.
            if (strcmp((const char*)h, name) == 0) {
                *data = a->buf + data_off;
                *len = data_len;
                return 0;
            }
        }
        off = next;
    }
    return -1;
}
