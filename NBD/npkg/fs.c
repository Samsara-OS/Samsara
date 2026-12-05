// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// fs.c -- the filesystem helpers every command leans on.
//
// Path building and directory creation with one rule enforced in one place:
// a path npkg writes to is built from a manifest path that the parser has
// already vetted, component by component, and nothing else. A package
// installs into /, not through /.

#include "npkg.h"

#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

char* npkg_abs_path(const char* rel) {
    size_t n = strlen(rel) + 2;  // slash + nul
    char* p = malloc(n);
    if (!p) {
        return NULL;
    }
    p[0] = '/';
    memcpy(p + 1, rel, n - 1);
    return p;
}

int npkg_mkdir_parents(const char* path) {
    // Walk the components, mkdir'ing each prefix. Failures of EEXIST are
    // success; anything else is the reason the write below will fail too,
    // and the caller reports the path it was aiming at.
    char* tmp = strdup(path);
    if (!tmp) {
        return -1;
    }
    for (char* s = tmp + 1; *s; s++) {
        if (*s != '/') {
            continue;
        }
        *s = 0;
        if (mkdir(tmp, 0755) != 0 && errno != EEXIST) {
            free(tmp);
            return -1;
        }
        *s = '/';
    }
    free(tmp);
    return 0;
}

int npkg_remove_files(struct npkg_manifest* m) {
    int rc = 0;
    for (size_t i = 0; i < m->nfiles; i++) {
        char* p = npkg_abs_path(m->files[i].path);
        if (!p) {
            return -1;
        }
        if (unlink(p) != 0 && errno != ENOENT) {
            fprintf(stderr, "npkg: %s: %s\n", p, strerror(errno));
            rc = -1;
        }
        free(p);
    }
    return rc;
}
