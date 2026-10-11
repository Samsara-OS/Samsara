/* SPDX-License-Identifier: MIT
 * Copyright (C) 2026 Harsh Nikarsa
 *
 * The X keyboard database, carried in a program image.
 *
 * The X server reads its keyboard description from a tree of text files under
 * `/usr/share/X11/xkb`. There is no filesystem image here -- `init` builds the
 * namespace one write at a time at boot -- so the tree travels as data inside a
 * program and is written out from there. See user/gen-xkb-data.py for how the
 * arrays in xkb-data.c are produced.
 *
 * Every file is NUL-terminated in the blob, so a path can be handed straight to
 * a string-taking call. That costs one byte per file and saves the alternative:
 * bounds arithmetic at every read, which is the kind of thing that is right
 * until one of 293 files is a byte shorter than the last.
 */

#ifndef _XKB_DATA_H
#define _XKB_DATA_H

struct xkb_file {
    /* Path, relative to the directory the tree is installed under. */
    const char *path;
    /* Byte offset of this file's contents in `xkb_blob`. */
    unsigned int offset;
    /* Length of the contents, not counting the terminating NUL. */
    unsigned int length;
};

extern const unsigned char xkb_blob[];
extern const unsigned int xkb_blob_len;
extern const struct xkb_file xkb_files[];

/* How many entries `xkb_files` has.
 *
 * Written out rather than derived from the array's size, because the header is
 * C and the array is defined in another translation unit: `sizeof xkb_files`
 * would have to be repeated at the point of use and the two would drift.
 */
extern const unsigned int xkb_file_count;

#endif /* _XKB_DATA_H */