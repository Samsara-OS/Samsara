// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// npkg — the Numeric Package Manager.
//
// A .npkg file is a POSIX ustar archive with two kinds of members:
//
//   manifest        the package's identity and its file list (below)
//   data/<path>     one payload file, stored at its path relative to /
//
// The manifest is line-based, keyword first, in octal or hex where marked:
//
//   # comment
//   n <name>            the package name
//   v <version>         the package version
//   c <count>           the number of 'f' lines (verified when parsed)
//   f <mode> <sha256> <path>
//                       one payload file: octal mode, the sha256 of its
//                       content, and its path relative to / with no leading
//                       slash. A path is rejected if any component is "",
//                       "." or ".." -- an install never writes outside /
//                       through the front door or the back one.
//
// The database lives at /var/lib/npkg: one directory per installed package,
// holding the manifest as installed and the source the package came from.
// The cached packages npkg installs from (the build packs them, and a central
// will seed them) live at /usr/lib/npkg/*.npkg.
//
// Commands, all runnable on the machine itself:
//
//   npkg install <pkg.npkg | name>   install a package file, a cached one, or
//                                    one named in /etc/npkg.conf's centrals
//   npkg remove <name>               remove an installed package and its files
//   npkg list                        list installed packages
//   npkg info <name>                 one installed package's details
//   npkg files <name>                the files an installed package carries
//   npkg verify <name>               re-hash an installed package's files
//   npkg seed                        first boot: install every cached package
//
// seed is what init runs at boot. The first boot after an install has no seed
// marker at /var/lib/npkg/seeded, so seed installs every cached package and
// writes the marker. A ramfs boot starts with an empty /var every time, so it
// reseeds into the ramfs on every boot; a disk-root boot keeps /var, so it
// seeds once, permanently. npkg does not have to know which one it is -- but
// it says so in the marker, because the difference is the difference between
// "until shutdown" and "forever".

#ifndef NPKG_H
#define NPKG_H

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

// The on-machine layout, every path npkg reads or writes in one place.
#define NPKG_DB_ROOT "/var/lib/npkg"
#define NPKG_DB_DIR NPKG_DB_ROOT "/db"
#define NPKG_DB_SEED_MARKER NPKG_DB_ROOT "/seeded"
#define NPKG_CACHE_DIR "/usr/lib/npkg"
#define NPKG_CONF "/etc/npkg.conf"
#define NPKG_MANIFEST_MEMBER "manifest"
#define NPKG_DATA_MEMBER_PREFIX "data/"

#define NPKG_SHA_LEN 32
#define NPKG_SHA_HEX_LEN (2 * NPKG_SHA_LEN)

// An archive loaded whole. npkg files are at most a program image or three;
// reading one in one piece is what keeps the reader honest (every member
// verified before a single byte is written) without a seek dance.
struct npkg_archive {
    unsigned char* buf;
    size_t len;
};

// ustar.c
int npkg_load(const char* path, struct npkg_archive* a);
void npkg_unload(struct npkg_archive* a);
// The member's payload; *len is 0 for an empty member. A missing member
// returns -1 with errno untouched -- callers say what they were looking for.
int npkg_member(const struct npkg_archive* a, const char* name, const unsigned char** data,
                size_t* len);

// manifest.c
struct npkg_file {
    char* path;      // relative to /, no leading slash
    unsigned mode;   // octal, as written
    unsigned char sha[NPKG_SHA_LEN];
};

struct npkg_manifest {
    char* name;
    char* version;
    struct npkg_file* files;
    size_t nfiles;
};

// Parses and verifies: the 'c' count must match the 'f' lines, every path must
// be clean (relative, no "." or ".." components), every hash must parse. Any
// doubt is a parse failure -- a manifest that half-parses is a package that
// half-installs.
int npkg_parse_manifest(const unsigned char* data, size_t len, struct npkg_manifest* m);
void npkg_free_manifest(struct npkg_manifest* m);

// sha256.c, over libcrypto (ports/openssl): the hash that verifies every
// payload and every installed file. Nothing in npkg hashes by hand.
int npkg_sha256_buf(const unsigned char* d, size_t n, unsigned char out[NPKG_SHA_LEN]);
int npkg_sha256_file(const char* path, unsigned char out[NPKG_SHA_LEN]);

// db.c
// Creates /var/lib/npkg/db if absent; returns 0 when the tree is ready.
int npkg_db_ready(void);
// 1 when a package by this name is installed, 0 when not, -1 on error.
int npkg_db_installed(const char* name);
// Records the install: the manifest as installed, and where it came from.
int npkg_db_record(const char* name, const unsigned char* manifest_raw, size_t raw_len,
                   const char* source);
// The names of every installed package, sorted; caller frees each name and
// the array.
int npkg_db_names(char*** names, size_t* n);
// The installed manifest, verbatim (what npkg_db_record was handed).
int npkg_db_manifest(const char* name, unsigned char** raw, size_t* len);
// The source line, as npkg_db_record was handed it.
int npkg_db_source(const char* name, char* buf, size_t buflen);
// Removes the database entry. The package's files are the caller's to remove
// first: this only forgets.
int npkg_db_remove(const char* name);

// install.c
// The whole flow for one .npkg file: load, verify every payload against the
// manifest, then and only then write the files into /, then record the
// database entry. Nothing is written unless every payload verified.
int npkg_install_file(const char* path, const char* source);
// seed: install every cached package not already recorded. Returns the number
// installed, or -1. Says the boot mode it detected in its output.
int npkg_seed(int verbose);

// query.c -- the commands that read the database and act on what it holds.
// Each returns the process exit code: 0 done, nonzero failed.
int npkg_cmd_list(void);
int npkg_cmd_info(const char* name);
int npkg_cmd_files(const char* name);
int npkg_cmd_verify(const char* name);
int npkg_cmd_remove(const char* name);
// A bare package name: install it from the centrals named in NPKG_CONF. A
// local path works today (a central url is a directory or a file:// url); a
// network url is accepted and reported as not wired yet.
int npkg_install_named(const char* name);

// fs.c
// mkdir -p for the directories a path's file lives in (the file's last
// component is not created here).
int npkg_mkdir_parents(const char* path);
// A cleaned absolute path from a manifest-relative one, or NULL.
char* npkg_abs_path(const char* rel);
// Removes the installed files of a parsed manifest. A missing file is a
// warning, not a failure.
int npkg_remove_files(struct npkg_manifest* m);

#endif  // NPKG_H
