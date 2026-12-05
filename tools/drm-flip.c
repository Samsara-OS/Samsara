// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// drm-flip -- the two-buffer, page-flip path a compositor uses after it has
// chosen its scanout buffers.  drm-smoke validates the one-shot ioctls;
// this probe validates the steady state: allocate two dumb buffers, make a
// framebuffer over each, SetCrtc one, then flip between them and wait for
// every flip-complete event.
//
//   drm-flip [--count N] [--device /dev/dri/card0]
//
// The test takes DRM master, so stop kmscon/Weston first.  It restores the
// kernel console (SetCrtc with fb_id 0) before it exits, including on failure.

#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#include <drm_fourcc.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

static int failures;
static volatile int flip_done;
static volatile uint64_t last_user_data;

static void ok(const char *what, int cond) {
    printf("%-40s %s\n", what, cond ? "ok" : "FAIL");
    if (!cond) {
        failures++;
    }
}

static void info(const char *what, long value) {
    printf("%-40s %ld\n", what, value);
}

struct buffer {
    uint32_t handle;
    uint32_t fb;
    uint32_t pitch;
    uint64_t size;
    void *map;
};

static void page_flip_handler(int fd, unsigned int sequence, unsigned int tv_sec,
                              unsigned int tv_usec, void *user_data) {
    (void)fd;
    (void)sequence;
    (void)tv_sec;
    (void)tv_usec;
    last_user_data = (uint64_t)(uintptr_t)user_data;
    flip_done = 1;
}

static void paint(struct buffer *b, uint32_t width, uint32_t height,
                  uint32_t color, uint32_t phase) {
    // A solid field plus a moving white bar: every flip is visibly different,
    // so a completed event that did not actually change the scanout is
    // obvious to the person watching the screen.
    uint32_t bar = (phase * 24) % (width > 24 ? width - 24 : 1);
    for (uint32_t y = 0; y < height; y++) {
        uint32_t *row = (uint32_t *)((uint8_t *)b->map + (uint64_t)y * b->pitch);
        for (uint32_t x = 0; x < width; x++) {
            row[x] = (x >= bar && x < bar + 24) ? 0xffffffffu : color;
        }
    }
}

static int make_buffer(int fd, uint32_t width, uint32_t height, uint32_t color,
                       struct buffer *b) {
    uint64_t offset = 0;
    memset(b, 0, sizeof(*b));
    b->map = MAP_FAILED;

    if (drmModeCreateDumbBuffer(fd, width, height, 32, 0,
                                &b->handle, &b->pitch, &b->size) != 0) {
        return -1;
    }
    if (drmModeMapDumbBuffer(fd, b->handle, &offset) != 0) {
        return -1;
    }
    b->map = mmap(NULL, b->size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, offset);
    if (b->map == MAP_FAILED) {
        return -1;
    }
    paint(b, width, height, color, 0);

    uint32_t handles[4] = { b->handle, 0, 0, 0 };
    uint32_t pitches[4] = { b->pitch, 0, 0, 0 };
    uint32_t offsets[4] = { 0, 0, 0, 0 };
    if (drmModeAddFB2(fd, width, height, DRM_FORMAT_XRGB8888,
                      handles, pitches, offsets, &b->fb, 0) != 0) {
        return -1;
    }
    return 0;
}

static void destroy_buffer(int fd, struct buffer *b) {
    if (b->fb != 0) {
        drmModeRmFB(fd, b->fb);
        b->fb = 0;
    }
    if (b->map != MAP_FAILED && b->map != NULL) {
        munmap(b->map, b->size);
        b->map = MAP_FAILED;
    }
    if (b->handle != 0) {
        drmModeDestroyDumbBuffer(fd, b->handle);
        b->handle = 0;
    }
}

static int wait_for_flip(int fd, drmEventContext *ev, int timeout_ms) {
    struct pollfd pfd = { .fd = fd, .events = POLLIN, .revents = 0 };
    int ready = poll(&pfd, 1, timeout_ms);
    if (ready <= 0 || !(pfd.revents & POLLIN)) {
        return -1;
    }
    if (drmHandleEvent(fd, ev) != 0) {
        return -1;
    }
    return flip_done ? 0 : -1;
}

static drmModeConnector *connected_connector(int fd, drmModeRes *res) {
    for (int i = 0; i < res->count_connectors; i++) {
        drmModeConnector *conn = drmModeGetConnector(fd, res->connectors[i]);
        if (conn == NULL) {
            continue;
        }
        if (conn->connection == DRM_MODE_CONNECTED && conn->count_modes > 0) {
            return conn;
        }
        drmModeFreeConnector(conn);
    }
    return NULL;
}

int main(int argc, char **argv) {
    int count = 30;
    const char *path = "/dev/dri/card0";
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--count") == 0 && i + 1 < argc) {
            count = atoi(argv[++i]);
        } else if (strcmp(argv[i], "--device") == 0 && i + 1 < argc) {
            path = argv[++i];
        } else {
            fprintf(stderr, "usage: %s [--count N] [--device PATH]\n", argv[0]);
            return 2;
        }
    }
    if (count <= 0) {
        fprintf(stderr, "drm-flip: --count must be positive\n");
        return 2;
    }

    int fd = open(path, O_RDWR | O_CLOEXEC);
    if (fd < 0) {
        fprintf(stderr, "open %s: %s\n", path, strerror(errno));
        return 2;
    }

    if (drmSetMaster(fd) != 0) {
        fprintf(stderr, "drmSetMaster: %s (stop kmscon/Weston first)\n",
                strerror(errno));
        close(fd);
        return 2;
    }

    drmModeRes *res = drmModeGetResources(fd);
    ok("GETRESOURCES", res != NULL);
    if (res == NULL) {
        drmDropMaster(fd);
        close(fd);
        return failures;
    }

    drmModeConnector *conn = connected_connector(fd, res);
    ok("connected connector with a mode", conn != NULL);
    if (conn == NULL) {
        drmModeFreeResources(res);
        drmDropMaster(fd);
        close(fd);
        return failures;
    }

    drmModeEncoder *enc = conn->encoder_id != 0
                              ? drmModeGetEncoder(fd, conn->encoder_id)
                              : NULL;
    uint32_t crtc_id = enc != NULL ? enc->crtc_id : 0;
    if (crtc_id == 0 && res->count_crtcs > 0) {
        crtc_id = res->crtcs[0];
    }
    ok("CRTC", crtc_id != 0);

    drmModeCrtc *crtc = crtc_id != 0 ? drmModeGetCrtc(fd, crtc_id) : NULL;
    ok("GETCRTC", crtc != NULL);

    drmModeModeInfo mode = conn->modes[0];
    info("mode width", mode.hdisplay);
    info("mode height", mode.vdisplay);

    struct buffer a, b;
    memset(&a, 0, sizeof(a));
    memset(&b, 0, sizeof(b));
    a.map = MAP_FAILED;
    b.map = MAP_FAILED;

    int made_a = make_buffer(fd, mode.hdisplay, mode.vdisplay, 0x00204080u, &a);
    ok("buffer A (dumb + AddFB2 + mmap)", made_a == 0);
    int made_b = made_a == 0
                     ? make_buffer(fd, mode.hdisplay, mode.vdisplay, 0x00802020u, &b)
                     : -1;
    ok("buffer B (dumb + AddFB2 + mmap)", made_b == 0);
    if (made_a != 0 || made_b != 0) {
        fprintf(stderr,
                "drm-flip: two %ux%u buffers did not fit; the DRM GEM pool is "
                "too small for double buffering at this mode\n",
                mode.hdisplay, mode.vdisplay);
    }

    int set = 0;
    if (made_a == 0 && made_b == 0) {
        set = drmModeSetCrtc(fd, crtc_id, a.fb, 0, 0, &conn->connector_id, 1,
                             &mode) == 0;
    }
    ok("SETCRTC buffer A", set);

    drmEventContext ev = {
        .version = DRM_EVENT_CONTEXT_VERSION,
        .page_flip_handler = page_flip_handler,
    };

    int flips = 0;
    if (set) {
        for (int i = 0; i < count; i++) {
            // Flip to B first, then alternate; the point is that the two
            // buffers are distinct objects in the GEM pool.
            struct buffer *next = (i & 1) ? &a : &b;
            uint32_t phase = (uint32_t)(i + 1);
            paint(next, mode.hdisplay, mode.vdisplay,
                  (i & 1) ? 0x00204080u : 0x00802020u, phase);

            flip_done = 0;
            last_user_data = 0;
            uint64_t user_data = (uint64_t)(i + 1);
            int r = drmModePageFlip(fd, crtc_id, next->fb,
                                    DRM_MODE_PAGE_FLIP_EVENT,
                                    (void *)(uintptr_t)user_data);
            if (r != 0) {
                fprintf(stderr, "drmModePageFlip %d: %s\n", i, strerror(errno));
                break;
            }
            if (wait_for_flip(fd, &ev, 2000) != 0) {
                fprintf(stderr, "flip %d: no completion event\n", i);
                break;
            }
            if (last_user_data != user_data) {
                fprintf(stderr, "flip %d: event user_data %llu, wanted %llu\n",
                        i, (unsigned long long)last_user_data,
                        (unsigned long long)user_data);
                break;
            }
            flips++;
        }
    }
    ok("page flips completed", flips == count);
    info("flips", flips);

    // Put the boot scanout back, then drop the buffers.  fb_id 0 is the
    // kernel's "pipe off, console owns the display" request; the driver
    // restores the DISPI registers and reattaches the text console.
    if (crtc != NULL && set) {
        if (crtc->buffer_id != 0) {
            drmModeSetCrtc(fd, crtc_id, crtc->buffer_id, 0, 0,
                           &conn->connector_id, 1, &crtc->mode);
        } else {
            drmModeSetCrtc(fd, crtc_id, 0, 0, 0, NULL, 0, NULL);
        }
    }
    destroy_buffer(fd, &a);
    destroy_buffer(fd, &b);

    if (crtc != NULL) {
        drmModeFreeCrtc(crtc);
    }
    if (enc != NULL) {
        drmModeFreeEncoder(enc);
    }
    drmModeFreeConnector(conn);
    drmModeFreeResources(res);
    drmDropMaster(fd);
    close(fd);

    printf("\n%s (%d failure%s)\n", failures ? "FAILED" : "PASSED", failures,
           failures == 1 ? "" : "s");
    return failures ? 1 : 0;
}
