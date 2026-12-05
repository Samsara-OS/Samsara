// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// install.c -- the flow every package goes through, and the first boot.
//
// Install is verify-then-write: the whole archive is loaded, every payload
// is hashed against the manifest, and only then is anything written to /.
// A package with one bad byte installs nothing at all -- /bin never holds a
// half of something.

#include "npkg.h"

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static int write_member(const struct npkg_file* f, const unsigned char* data, size_t len) {
    char* p = npkg_abs_path(f->path);
    if (!p) {
        return -1;
    }
    if (npkg_mkdir_parents(p) != 0) {
        fprintf(stderr, "npkg: %s: %s\n", p, strerror(errno));
        free(p);
        return -1;
    }
    FILE* out = fopen(p, "wb");
    if (!out) {
        fprintf(stderr, "npkg: %s: %s\n", p, strerror(errno));
        free(p);
        return -1;
    }
    int rc = 0;
    if (len > 0 && fwrite(data, 1, len, out) != len) {
        rc = -1;
    }
    if (fclose(out) != 0) {
        rc = -1;
    }
    if (rc == 0 && chmod(p, f->mode) != 0) {
        rc = -1;
    }
    if (rc != 0) {
        fprintf(stderr, "npkg: %s: %s\n", p, strerror(errno));
    }
    free(p);
    return rc;
}

// One .npkg file, verified in full and then written. `source` is the string
// the database records: where the file came from, which is the only
// provenance an installed package carries.
int npkg_install_file(const char* path, const char* source) {
    struct npkg_archive a;
    if (npkg_load(path, &a) != 0) {
        fprintf(stderr, "npkg: %s: %s\n", path, strerror(errno));
        return -1;
    }

    const unsigned char* mraw = NULL;
    size_t mlen = 0;
    if (npkg_member(&a, NPKG_MANIFEST_MEMBER, &mraw, &mlen) != 0) {
        fprintf(stderr, "npkg: %s: no manifest\n", path);
        npkg_unload(&a);
        return -1;
    }
    struct npkg_manifest m;
    if (npkg_parse_manifest(mraw, mlen, &m) != 0) {
        fprintf(stderr, "npkg: %s: bad manifest: %s\n", path, strerror(errno));
        npkg_unload(&a);
        return -1;
    }

    // Verify first. Every member must be present and must hash to what the
    // manifest promised.
    int fail = 0;
    size_t i;
    for (i = 0; i < m.nfiles; i++) {
        char member[300];
        if (snprintf(member, sizeof(member), NPKG_DATA_MEMBER_PREFIX "%s", m.files[i].path) >=
            (int)sizeof(member)) {
            fprintf(stderr, "npkg: %s: path too long for the archive: %s\n", path,
                    m.files[i].path);
            fail = 1;
            break;
        }
        const unsigned char* data = NULL;
        size_t len = 0;
        if (npkg_member(&a, member, &data, &len) != 0) {
            fprintf(stderr, "npkg: %s: manifest names a file the archive does not carry: %s\n",
                    path, m.files[i].path);
            fail = 1;
            break;
        }
        unsigned char got[NPKG_SHA_LEN];
        if (npkg_sha256_buf(data, len, got) != 0 ||
            memcmp(got, m.files[i].sha, NPKG_SHA_LEN) != 0) {
            fprintf(stderr, "npkg: %s: payload does not match its manifest hash: %s\n", path,
                    m.files[i].path);
            fail = 1;
            break;
        }
    }
    if (fail) {
        npkg_free_manifest(&m);
        npkg_unload(&a);
        return -1;
    }

    // Then write.
    for (i = 0; i < m.nfiles; i++) {
        char member[300];
        snprintf(member, sizeof(member), NPKG_DATA_MEMBER_PREFIX "%s", m.files[i].path);
        const unsigned char* data = NULL;
        size_t len = 0;
        npkg_member(&a, member, &data, &len);  // verified above; cannot fail now
        if (write_member(&m.files[i], data, len) != 0) {
            npkg_free_manifest(&m);
            npkg_unload(&a);
            return -1;
        }
    }

    printf("npkg: installed %s %s (%zu file%s)\n", m.name, m.version, m.nfiles,
           m.nfiles == 1 ? "" : "s");

    int rc = 0;
    if (npkg_db_record(m.name, mraw, mlen, source) != 0) {
        fprintf(stderr, "npkg: recording %s: %s\n", m.name, strerror(errno));
        rc = -1;  // the files are in /; the database is what knows they are
    }
    npkg_free_manifest(&m);
    npkg_unload(&a);
    return rc;
}

static void root_mode(char* out, size_t n) {
    // The installer's marker is what separates a machine whose / persists
    // from one whose / does not.
    snprintf(out, n, "%s", access("/etc/setup-done", F_OK) == 0 ? "disk-root (permanent)"
                                                               : "ramfs");
}

// seed: the first boot's work. Every cached package the db does not know
// about is installed; the marker is written; the mode is said out loud.
int npkg_seed(int verbose) {
    if (npkg_db_ready() != 0) {
        fprintf(stderr, "npkg: seed: %s: %s\n", NPKG_DB_ROOT, strerror(errno));
        return -1;
    }
    struct stat st;
    if (stat(NPKG_DB_SEED_MARKER, &st) == 0) {
        if (verbose) {
            printf("npkg: seed: already done\n");
        }
        return 0;
    }

    char mode[64];
    root_mode(mode, sizeof(mode));

    DIR* d = opendir(NPKG_CACHE_DIR);
    if (!d) {
        if (errno == ENOENT) {
            // No cache: nothing this boot could install. The marker still
            // goes down -- an empty /usr/lib/npkg is a seeded machine too.
            fprintf(stderr, "npkg: seed: no packages cached at %s\n", NPKG_CACHE_DIR);
        } else {
            fprintf(stderr, "npkg: seed: %s: %s\n", NPKG_CACHE_DIR, strerror(errno));
            return -1;
        }
    } else {
        int count = 0, errors = 0;
        struct dirent* e;
        while ((e = readdir(d)) != NULL) {
            size_t n = strlen(e->d_name);
            if (n < 6 || strcmp(e->d_name + n - 5, ".npkg") != 0) {
                continue;
            }
            char full[512];
            snprintf(full, sizeof(full), NPKG_CACHE_DIR "/%s", e->d_name);
            if (npkg_install_file(full, "seed (" NPKG_CACHE_DIR ")") != 0) {
                errors++;
                continue;
            }
            count++;
        }
        closedir(d);
        printf("npkg: seed: %d package%s installed (%s)\n", count, count == 1 ? "" : "s", mode);
        if (errors) {
            fprintf(stderr, "npkg: seed: %d package%s failed\n", errors,
                    errors == 1 ? "" : "s");
            return -1;
        }
    }

    FILE* f = fopen(NPKG_DB_SEED_MARKER, "wb");
    if (!f) {
        fprintf(stderr, "npkg: seed: %s: %s\n", NPKG_DB_SEED_MARKER, strerror(errno));
        return -1;
    }
    fprintf(f, "seeded in %s mode\n", mode);
    fclose(f);
    return 0;
}
