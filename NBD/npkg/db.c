// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// db.c -- the database of installed packages.
//
// One directory per package at /var/lib/npkg/db/<name>/, holding two files:
// the manifest exactly as installed, and the source the package came from
// (a cached package's path today, a central's URL once centrals exist).
// Plain files in plain directories: the database is inspectable with cat and
// ls, which is what a package manager's state should be.

#include "npkg.h"

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static void db_pkg_path(char* out, size_t n, const char* name) {
    snprintf(out, n, NPKG_DB_DIR "/%s", name);
}

int npkg_db_ready(void) {
    // Every level, because the machine's boot writes /var and /var/log but
    // nothing before npkg has a reason to make /var/lib. EEXIST is how
    // "already there" spells at every level.
    if (mkdir("/var/lib", 0755) != 0 && errno != EEXIST) {
        return -1;
    }
    if (mkdir(NPKG_DB_ROOT, 0755) != 0 && errno != EEXIST) {
        return -1;
    }
    if (mkdir(NPKG_DB_DIR, 0755) != 0 && errno != EEXIST) {
        return -1;
    }
    return 0;
}

int npkg_db_installed(const char* name) {
    char path[512];
    db_pkg_path(path, sizeof(path), name);
    struct stat st;
    if (stat(path, &st) == 0) {
        return 1;
    }
    if (errno == ENOENT) {
        return 0;
    }
    return -1;
}

static int write_whole(const char* path, const void* data, size_t len) {
    FILE* f = fopen(path, "wb");
    if (!f) {
        return -1;
    }
    int rc = (len == 0 || fwrite(data, 1, len, f) == len) ? 0 : -1;
    if (fclose(f) != 0) {
        rc = -1;
    }
    return rc;
}

int npkg_db_record(const char* name, const unsigned char* manifest_raw, size_t raw_len,
                   const char* source) {
    if (npkg_db_ready() != 0) {
        return -1;
    }
    char dir[512], path[640];
    db_pkg_path(dir, sizeof(dir), name);
    if (mkdir(dir, 0755) != 0 && errno != EEXIST) {
        return -1;
    }
    snprintf(path, sizeof(path), NPKG_DB_DIR "/%s/manifest", name);
    if (write_whole(path, manifest_raw, raw_len) != 0) {
        return -1;
    }
    snprintf(path, sizeof(path), NPKG_DB_DIR "/%s/source", name);
    if (write_whole(path, source, strlen(source)) != 0) {
        return -1;
    }
    return 0;
}

static int namecmp(const void* a, const void* b) {
    return strcmp(*(const char* const*)a, *(const char* const*)b);
}

int npkg_db_names(char*** names, size_t* n) {
    *names = NULL;
    *n = 0;
    DIR* d = opendir(NPKG_DB_DIR);
    if (!d) {
        // No database yet is an empty list, not an error: every command that
        // lists must work before the first seed.
        return errno == ENOENT ? 0 : -1;
    }
    struct dirent* e;
    while ((e = readdir(d)) != NULL) {
        if (e->d_name[0] == '.') {
            continue;
        }
        char** grown = realloc(*names, (*n + 1) * sizeof(**names));
        if (!grown) {
            closedir(d);
            return -1;
        }
        *names = grown;
        (*names)[(*n)++] = strdup(e->d_name);
    }
    closedir(d);
    if (*n) {
        qsort(*names, *n, sizeof(**names), namecmp);
    }
    return 0;
}

int npkg_db_manifest(const char* name, unsigned char** raw, size_t* len) {
    char path[640];
    snprintf(path, sizeof(path), NPKG_DB_DIR "/%s/manifest", name);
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
    if (sz > 0 && fread(buf, 1, (size_t)sz, f) != (size_t)sz) {
        free(buf);
        fclose(f);
        return -1;
    }
    fclose(f);
    *raw = buf;
    *len = (size_t)sz;
    return 0;
}

int npkg_db_source(const char* name, char* buf, size_t buflen) {
    char path[640];
    snprintf(path, sizeof(path), NPKG_DB_DIR "/%s/source", name);
    FILE* f = fopen(path, "rb");
    if (!f) {
        return -1;
    }
    int rc = fgets(buf, (int)buflen, f) ? 0 : -1;
    fclose(f);
    if (rc == 0) {
        size_t n = strlen(buf);
        while (n && (buf[n - 1] == '\n' || buf[n - 1] == '\r')) {
            buf[--n] = 0;
        }
    }
    return rc;
}

int npkg_db_remove(const char* name) {
    char path[640];
    db_pkg_path(path, sizeof(path), name);
    char file[700];
    snprintf(file, sizeof(file), "%s/manifest", path);
    if (unlink(file) != 0 && errno != ENOENT) {
        return -1;
    }
    snprintf(file, sizeof(file), "%s/source", path);
    if (unlink(file) != 0 && errno != ENOENT) {
        return -1;
    }
    if (rmdir(path) != 0 && errno != ENOENT) {
        return -1;
    }
    return 0;
}
