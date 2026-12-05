// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// manifest.c -- the parser half of the .npkg format.
//
// The manifest is the package's identity and its file list. It is parsed
// strictly: a count that disagrees with the file lines, a path that escapes
// /, a hash that is not hex -- any of these is a failed parse, because a
// manifest that half-parses is a package that half-installs.

#include "npkg.h"

#include <ctype.h>
#include <errno.h>
#include <stdlib.h>
#include <string.h>

static int hexval(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

// A path is clean when it is relative, and every component between slashes
// is a real name: "" (a double slash), "." and ".." are all escapes from the
// directory the package was granted, and the manifest carries no such thing.
static int clean_path(const char* p) {
    if (!*p || p[0] == '/') {
        return 0;
    }
    const char* s = p;
    while (*s) {
        const char* e = strchr(s, '/');
        size_t n = e ? (size_t)(e - s) : strlen(s);
        if (n == 0 || (n == 1 && s[0] == '.') || (n == 2 && s[0] == '.' && s[1] == '.')) {
            return 0;
        }
        if (!e) {
            break;
        }
        s = e + 1;
    }
    return 1;
}

void npkg_free_manifest(struct npkg_manifest* m) {
    if (!m) {
        return;
    }
    for (size_t i = 0; i < m->nfiles; i++) {
        free(m->files[i].path);
    }
    free(m->files);
    free(m->name);
    free(m->version);
    memset(m, 0, sizeof(*m));
}

int npkg_parse_manifest(const unsigned char* data, size_t len, struct npkg_manifest* m) {
    memset(m, 0, sizeof(*m));

    // Line-shaped view over the bytes; the manifest is text.
    const char* p = (const char*)data;
    size_t left = len;

    long declared = -1;
    long seen = 0;
    int rc = -1;

    while (left > 0) {
        size_t linelen = 0;
        while (linelen < left && p[linelen] != '\n') {
            linelen++;
        }
        const char* line = p;
        size_t ll = linelen;
        p += linelen + (linelen < left ? 1 : 0);
        left -= linelen + (linelen < left ? 1 : 0);

        // Trim the trailing CR a foreign editor might have left.
        if (ll && line[ll - 1] == '\r') {
            ll--;
        }
        // Words, whitespace-split.
        const char* w[4];
        size_t wl[4];
        int nw = 0;
        size_t i = 0;
        while (i < ll) {
            while (i < ll && isspace((unsigned char)line[i])) i++;
            size_t start = i;
            while (i < ll && !isspace((unsigned char)line[i])) i++;
            if (i > start && nw < 4) {
                w[nw] = line + start;
                wl[nw] = i - start;
                nw++;
            }
        }
        if (nw == 0 || line[0] == '#') {
            continue;
        }

        if (wl[0] == 1 && w[0][0] == 'n') {
            if (nw != 2 || m->name) goto bad;
            m->name = strndup(w[1], wl[1]);
        } else if (wl[0] == 1 && w[0][0] == 'v') {
            if (nw != 2 || m->version) goto bad;
            m->version = strndup(w[1], wl[1]);
        } else if (wl[0] == 1 && w[0][0] == 'c') {
            if (nw != 2 || declared >= 0) goto bad;
            char tmp[32];
            if (wl[1] >= sizeof(tmp)) goto bad;
            memcpy(tmp, w[1], wl[1]);
            tmp[wl[1]] = 0;
            declared = strtol(tmp, NULL, 10);
            if (declared < 0) goto bad;
        } else if (wl[0] == 1 && w[0][0] == 'f') {
            if (nw != 4) goto bad;
            struct npkg_file* nf =
                realloc(m->files, (seen + 1) * sizeof(*m->files));
            if (!nf) goto oom;
            m->files = nf;
            struct npkg_file* f = &m->files[seen];
            memset(f, 0, sizeof(*f));

            char mode[8];
            if (wl[1] == 0 || wl[1] >= sizeof(mode)) goto bad;
            memcpy(mode, w[1], wl[1]);
            mode[wl[1]] = 0;
            char* end;
            long mo = strtol(mode, &end, 8);
            if (*end || mo < 0 || mo > 07777) goto bad;
            f->mode = (unsigned)mo;

            if (wl[2] != NPKG_SHA_HEX_LEN) goto bad;
            for (size_t k = 0; k < NPKG_SHA_LEN; k++) {
                int hi = hexval(w[2][2 * k]);
                int lo = hexval(w[2][2 * k + 1]);
                if (hi < 0 || lo < 0) goto bad;
                f->sha[k] = (unsigned char)((hi << 4) | lo);
            }

            if (!clean_path(w[3])) goto bad;
            f->path = strndup(w[3], wl[3]);
            if (!f->path) goto oom;
            seen++;
        } else {
            goto bad;  // unknown keyword: a manifest npkg cannot vouch for
        }
    }

    if (!m->name || !m->version || declared < 0 || declared != seen) {
        goto bad;
    }
    m->nfiles = (size_t)seen;
    return 0;

oom:
    errno = ENOMEM;
    rc = -1;
    goto out;
bad:
    errno = EINVAL;
    rc = -1;
out:
    npkg_free_manifest(m);
    return rc;
}
