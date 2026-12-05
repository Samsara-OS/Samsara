// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// sha256.c -- the hash behind every "is this file what the manifest says".
//
// libcrypto does the hashing (ports/openssl built it for exactly this); this
// file only wraps it so the rest of npkg never names the OpenSSL API. One
// call over the whole buffer, one call over a whole file: packages and
// program images both fit in memory easily, and a streaming API would only
// make the verification path harder to argue about.

#include "npkg.h"

#include <openssl/sha.h>

#include <stdlib.h>

int npkg_sha256_buf(const unsigned char* d, size_t n, unsigned char out[NPKG_SHA_LEN]) {
    if (!SHA256(d, n, out)) {
        return -1;
    }
    return 0;
}

int npkg_sha256_file(const char* path, unsigned char out[NPKG_SHA_LEN]) {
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
    unsigned char* buf = malloc(sz ? (size_t)sz : 1);
    if (!buf) {
        fclose(f);
        return -1;
    }
    int rc = -1;
    if (sz == 0 || fread(buf, 1, (size_t)sz, f) == (size_t)sz) {
        rc = SHA256(buf, (size_t)sz, out) ? 0 : -1;
    }
    free(buf);
    fclose(f);
    return rc;
}
