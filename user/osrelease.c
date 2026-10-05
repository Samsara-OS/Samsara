// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// Write the system's os-release files.
//
// This is a program rather than a block of seeding code in the kernel because an
// os-release file is configuration, not a kernel constant. See the note on
// `seed_userland` in kernel/src/lib.rs.
//
// Run once at boot, before the login prompt, the same way `busybox --install -s
// /bin` is: the kernel's part is to have the image at /bin/osrelease and to
// start it, and every decision below belongs to user space.
//
// Idempotent. A system that boots twice, or where something else already wrote
// these, leaves a correct file in place rather than fighting over it -- the
// point is that a file exists and is true, not that this program wrote it.

#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

// freedesktop os-release, shell-like syntax, one `KEY=value` per line.
static const char os_release[] =
    "NAME=\"Samsara\"\n"
    "VERSION=\"0.1.0\"\n"
    "ID=samsara\n"
    "ID_LIKE=\n"
    "PRETTY_NAME=\"Samsara 0.1.0\"\n"
    "VERSION_ID=\"0.1.0\"\n"
    "HOME_URL=\"https://github.com/The-Samsara-Project/Samsara\"\n"
    "BUG_REPORT_URL=\"https://github.com/The-Samsara-Project/Samsara/issues\"\n";

// /usr/lib is the fallback location a reader consults when /etc is not the one to
// trust, and this system writes both.
static const char* const paths[] = {"/etc/os-release", "/usr/lib/os-release"};

static int write_one(const char* path) {
    if (access(path, F_OK) == 0) {
        return 0;
    }

    FILE* f = fopen(path, "w");
    if (!f) {
        fprintf(stderr, "osrelease: %s: %s\n", path, strerror(errno));
        return -1;
    }
    size_t len = sizeof(os_release) - 1;
    if (fwrite(os_release, 1, len, f) != len) {
        fprintf(stderr, "osrelease: %s: %s\n", path, strerror(errno));
        fclose(f);
        return -1;
    }
    // The close is where a short write on a full filesystem is reported, so its
    // result is the one that decides whether this file is trustworthy.
    if (fclose(f) != 0) {
        fprintf(stderr, "osrelease: %s: %s\n", path, strerror(errno));
        return -1;
    }
    chmod(path, 0644);
    return 0;
}

int main(void) {
    // mkdir -p the parents. /usr/lib is not otherwise created; /etc already is.
    mkdir("/usr", 0755);
    mkdir("/usr/lib", 0755);

    int failures = 0;
    for (size_t i = 0; i < sizeof(paths) / sizeof(paths[0]); i++) {
        failures += write_one(paths[i]) != 0;
    }
    return failures ? 1 : 0;
}