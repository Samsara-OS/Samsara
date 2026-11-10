// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// hcreate/hsearch/hdestroy for the Samsara sysroot.
//
// mlibc ships <search.h> with the declarations but not the functions, and
// netbsd-curses' tic uses the POSIX hash-table interface to index terminal
// aliases. This is the standard interface, one open-addressed table, no
// deletion (POSIX hsearch has none): keys are hashed with FNV-1a, FIND
// probes and reports, ENTER probes and inserts, ENOMEM when the table is
// full. The key strings are the caller's -- the standard does not copy them
// and neither does this.
//
// One table at a time is all POSIX promises, and all tic uses. It is
// compiled as a plain object and linked into the port's tools beside the
// anchor (see build.sh); nothing is added to the shared sysroot.

#include <errno.h>
#include <search.h>
#include <stdlib.h>
#include <string.h>

static ENTRY *table;
static size_t table_cap;   // power of two, 0 until hcreate
static size_t table_used;

// FNV-1a over the key bytes.
static size_t key_hash(const char *key) {
    size_t hash = (size_t)0xcbf29ce484222325ull;
    while (*key) {
        hash ^= (unsigned char)*key++;
        hash *= (size_t)0x100000001b3ull;
    }
    return hash;
}

// Open addressing: probe from the hash, wrap at the end, stop at an empty
// slot. Returns the slot for key, or the first empty one when insert_ok.
static ENTRY *probe(const char *key, int insert_ok) {
    size_t at = key_hash(key) & (table_cap - 1);
    for (size_t seen = 0; seen < table_cap; seen++, at = (at + 1) & (table_cap - 1)) {
        if (!table[at].key)
            return insert_ok ? &table[at] : NULL;
        if (strcmp(table[at].key, key) == 0)
            return &table[at];
    }
    return NULL;
}

int hcreate(size_t nel) {
    // Leave the table at most three-quarters full so probing stays short;
    // the standard allows refusing nothing here, and a full table on ENTER
    // is the caller's ENOMEM.
    size_t want = nel + nel / 3 + 1;
    table_cap = 16;
    while (table_cap < want)
        table_cap <<= 1;
    table = calloc(table_cap, sizeof(*table));
    if (!table) {
        table_cap = 0;
        return 0;
    }
    table_used = 0;
    return 1;
}

void hdestroy(void) {
    free(table);
    table = NULL;
    table_cap = 0;
    table_used = 0;
}

ENTRY *hsearch(ENTRY item, ACTION action) {
    if (!table) {
        errno = EINVAL;
        return NULL;
    }

    ENTRY *at = probe(item.key, action == ENTER);
    if (at && at->key)
        return at;
    if (action == FIND || !at) {
        errno = action == FIND ? ESRCH : ENOMEM;
        return NULL;
    }
    if (table_used == table_cap) {
        errno = ENOMEM;
        return NULL;
    }
    *at = item;
    table_used++;
    return at;
}
