// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// query.c -- the commands that read, remove, and go looking for packages.

#include "npkg.h"

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

int npkg_cmd_list(void) {
    char** names = NULL;
    size_t n = 0;
    if (npkg_db_names(&names, &n) != 0) {
        fprintf(stderr, "npkg: list: %s\n", strerror(errno));
        return 1;
    }
    for (size_t i = 0; i < n; i++) {
        unsigned char* raw = NULL;
        size_t len = 0;
        struct npkg_manifest m;
        if (npkg_db_manifest(names[i], &raw, &len) != 0 ||
            npkg_parse_manifest(raw, len, &m) != 0) {
            fprintf(stderr, "npkg: %s: unreadable database entry\n", names[i]);
            free(raw);
            free(names[i]);
            continue;
        }
        printf("%s %s (%zu file%s)\n", m.name, m.version, m.nfiles,
               m.nfiles == 1 ? "" : "s");
        npkg_free_manifest(&m);
        free(raw);
        free(names[i]);
    }
    free(names);
    return 0;
}

// The one manifest an installed name maps to, or the error a caller wants to
// print. On success *raw holds the verbatim bytes (freed by the caller).
static int load_installed(const char* name, struct npkg_manifest* m, unsigned char** raw,
                          size_t* rawlen) {
    int have = npkg_db_installed(name);
    if (have < 0) {
        fprintf(stderr, "npkg: %s: %s\n", name, strerror(errno));
        return -1;
    }
    if (!have) {
        fprintf(stderr, "npkg: %s: not installed\n", name);
        return -1;
    }
    unsigned char* r = NULL;
    size_t l = 0;
    if (npkg_db_manifest(name, &r, &l) != 0 || npkg_parse_manifest(r, l, m) != 0) {
        fprintf(stderr, "npkg: %s: unreadable database entry\n", name);
        free(r);
        return -1;
    }
    *raw = r;
    *rawlen = l;
    return 0;
}

int npkg_cmd_info(const char* name) {
    struct npkg_manifest m;
    unsigned char* raw = NULL;
    size_t rawlen = 0;
    if (load_installed(name, &m, &raw, &rawlen) != 0) {
        return 1;
    }
    char source[512];
    printf("name:     %s\n", m.name);
    printf("version:  %s\n", m.version);
    printf("files:    %zu\n", m.nfiles);
    if (npkg_db_source(name, source, sizeof(source)) == 0) {
        printf("source:   %s\n", source);
    }
    npkg_free_manifest(&m);
    free(raw);
    return 0;
}

int npkg_cmd_files(const char* name) {
    struct npkg_manifest m;
    unsigned char* raw = NULL;
    size_t rawlen = 0;
    if (load_installed(name, &m, &raw, &rawlen) != 0) {
        return 1;
    }
    for (size_t i = 0; i < m.nfiles; i++) {
        printf("%s\n", m.files[i].path);
    }
    npkg_free_manifest(&m);
    free(raw);
    return 0;
}

int npkg_cmd_verify(const char* name) {
    struct npkg_manifest m;
    unsigned char* raw = NULL;
    size_t rawlen = 0;
    if (load_installed(name, &m, &raw, &rawlen) != 0) {
        return 1;
    }
    int bad = 0;
    for (size_t i = 0; i < m.nfiles; i++) {
        char* p = npkg_abs_path(m.files[i].path);
        unsigned char got[NPKG_SHA_LEN];
        if (!p) {
            bad = 1;
            continue;
        }
        if (npkg_sha256_file(p, got) != 0) {
            printf("%-70s MISSING\n", m.files[i].path);
            bad = 1;
        } else if (memcmp(got, m.files[i].sha, NPKG_SHA_LEN) != 0) {
            printf("%-70s MODIFIED\n", m.files[i].path);
            bad = 1;
        } else {
            printf("%-70s ok\n", m.files[i].path);
        }
        free(p);
    }
    npkg_free_manifest(&m);
    free(raw);
    if (bad) {
        fprintf(stderr, "npkg: %s: does not verify\n", name);
        return 1;
    }
    return 0;
}

int npkg_cmd_remove(const char* name) {
    struct npkg_manifest m;
    unsigned char* raw = NULL;
    size_t rawlen = 0;
    if (load_installed(name, &m, &raw, &rawlen) != 0) {
        return 1;
    }
    if (npkg_remove_files(&m) != 0) {
        // Files that would not go are the reason to keep the record: a
        // database entry for a package still half-present says more than a
        // clean list would.
        fprintf(stderr, "npkg: %s: files remain, record kept\n", name);
        npkg_free_manifest(&m);
        free(raw);
        return 1;
    }
    if (npkg_db_remove(name) != 0) {
        fprintf(stderr, "npkg: %s: %s\n", name, strerror(errno));
        npkg_free_manifest(&m);
        free(raw);
        return 1;
    }
    printf("npkg: removed %s %s (%zu file%s)\n", m.name, m.version, m.nfiles,
           m.nfiles == 1 ? "" : "s");
    npkg_free_manifest(&m);
    free(raw);
    return 0;
}

// A bare name: ask the centrals named in /etc/npkg.conf for it.
//
//   central <name> <url>
//
// The urls the conf names are the interface. A local path (or a file:// url)
// works today: the package is looked up at <url>/<name>.npkg and installed
// by the same flow a path install uses. A network url is named but not
// wired: lwipd carries the stack, and the client face that would turn a url
// into a package is the piece this system has not grown yet. Saying so beats
// a spinner that cannot spin. Every central is tried in order; the first one
// that has the package wins.
int npkg_install_named(const char* name) {
    FILE* f = fopen(NPKG_CONF, "rb");
    if (!f) {
        fprintf(stderr,
                "npkg: install: %s not cached, and no central configured -- "
                "name one in %s:\n"
                "  central <name> <url>\n",
                name, NPKG_CONF);
        return 1;
    }

    char line[512];
    int found = 0;
    while (fgets(line, sizeof(line), f)) {
        if (line[0] == '#' || line[0] == '\n') {
            continue;
        }
        char cname[128], url[384];
        if (sscanf(line, "central %127s %383s", cname, url) != 2) {
            continue;
        }
        found = 1;

        // Local paths work today. Everything else is named, not wired.
        const char* local = url;
        if (strncmp(url, "file://", 7) == 0) {
            local = url + 7;
        } else if (url[0] != '/') {
            fprintf(stderr,
                    "npkg: install: central %s at %s is a network url, and the "
                    "network face of npkg is not wired yet -- lwipd carries the "
                    "stack, the client does not speak to it yet\n",
                    cname, url);
            continue;
        }

        char filebuf[420];
        snprintf(filebuf, sizeof(filebuf), "%s/%s.npkg", local, name);
        struct stat st;
        if (stat(filebuf, &st) != 0) {
            continue;  // not in this central; the next one may have it
        }
        fclose(f);
        printf("npkg: install: %s from central %s at %s\n", name, cname, url);
        return npkg_install_file(filebuf, filebuf) == 0 ? 0 : 1;
    }
    fclose(f);

    if (!found) {
        fprintf(stderr,
                "npkg: install: %s not cached, and %s names no central:\n"
                "  central <name> <url>\n",
                name, NPKG_CONF);
        return 1;
    }
    fprintf(stderr, "npkg: install: %s: not found in any configured central\n", name);
    return 1;
}
