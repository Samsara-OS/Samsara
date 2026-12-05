// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// main.c -- dispatch. Everything else lives with the part of the format or
// the machine it is about; this file is the usage message and the argv.

#include "npkg.h"

#include <dirent.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

// The cached file for a name: the plain <name>.npkg the central convention
// uses, or the <name>-<version>.npkg a tree's own packer writes. Seed installs
// every cached package either way, so a versioned cache stays valid.
static int cached_package(const char* name, char* out, size_t outlen) {
    snprintf(out, outlen, NPKG_CACHE_DIR "/%s.npkg", name);
    if (access(out, F_OK) == 0) {
        return 1;
    }
    DIR* d = opendir(NPKG_CACHE_DIR);
    if (!d) {
        return 0;
    }
    size_t n = strlen(name);
    struct dirent* e;
    int found = 0;
    while ((e = readdir(d)) != NULL) {
        size_t len = strlen(e->d_name);
        if (len < n + 6 || strncmp(e->d_name, name, n) != 0 ||
            e->d_name[n] != '-' || strcmp(e->d_name + len - 5, ".npkg") != 0) {
            continue;
        }
        if ((size_t)snprintf(out, outlen, NPKG_CACHE_DIR "/%s", e->d_name) >=
            outlen) {
            continue;
        }
        found = 1;
        break;
    }
    closedir(d);
    return found;
}

static int cmd_install(const char* arg) {
    // A path installs as itself -- with or without a slash, so `npkg install
    // foo.npkg` works from the directory holding it. A bare name is the
    // cached package the build packed into /usr/lib/npkg (or a seed left
    // there); when no cache carries it, the centrals in /etc/npkg.conf are
    // asked for it.
    if (strchr(arg, '/') || access(arg, F_OK) == 0) {
        return npkg_install_file(arg, arg) == 0 ? 0 : 1;
    }
    char cached[512];
    if (cached_package(arg, cached, sizeof(cached))) {
        return npkg_install_file(cached, cached) == 0 ? 0 : 1;
    }
    return npkg_install_named(arg);
}

static void usage(FILE* out) {
    fprintf(out,
            "npkg -- the Numeric Package Manager\n"
            "\n"
            "usage: npkg <command> [args]\n"
            "\n"
            "  install <pkg.npkg | name>   install a file, a package cached in "
            NPKG_CACHE_DIR ",\n"
            "                              or a name served by a central in " NPKG_CONF
            "\n"
            "  remove <name>               remove an installed package and its files\n"
            "  list                        list installed packages\n"
            "  info <name>                 show one installed package's details\n"
            "  files <name>                list the files an installed package carries\n"
            "  verify <name>               re-hash an installed package's files\n"
            "  seed                        first boot: install every cached package\n"
            "\n"
            "packages end in .npkg and carry a manifest; every payload is hashed "
            "before anything is written\n");
}

int main(int argc, char** argv) {
    // The console is a character device, not a tty, so stdio would otherwise
    // hold a whole boot's output in memory and lose it if a command exits
    // through the raw path. Say each line when it happens.
    setvbuf(stdout, NULL, _IONBF, 0);
    setvbuf(stderr, NULL, _IONBF, 0);
    if (argc < 2) {
        usage(stderr);
        return 1;
    }
    const char* cmd = argv[1];
    const char* arg = argc > 2 ? argv[2] : NULL;

    if (strcmp(cmd, "-h") == 0 || strcmp(cmd, "--help") == 0 || strcmp(cmd, "help") == 0) {
        usage(stdout);
        return 0;
    }
    if (strcmp(cmd, "seed") == 0) {
        return npkg_seed(argc > 2) == 0 ? 0 : 1;
    }
    if (strcmp(cmd, "list") == 0) {
        return npkg_cmd_list();
    }
    if (!arg) {
        fprintf(stderr, "npkg: %s: needs an argument\n", cmd);
        usage(stderr);
        return 1;
    }
    if (strcmp(cmd, "install") == 0) {
        return cmd_install(arg);
    }
    if (strcmp(cmd, "remove") == 0) {
        return npkg_cmd_remove(arg);
    }
    if (strcmp(cmd, "info") == 0) {
        return npkg_cmd_info(arg);
    }
    if (strcmp(cmd, "files") == 0) {
        return npkg_cmd_files(arg);
    }
    if (strcmp(cmd, "verify") == 0) {
        return npkg_cmd_verify(arg);
    }
    fprintf(stderr, "npkg: %s: no such command\n", cmd);
    usage(stderr);
    return 1;
}
