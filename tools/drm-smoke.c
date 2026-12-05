// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// drm-smoke -- walk the ioctl path Mesa's kms_swrast (llvmpipe) depends on.
//
// This is a diagnostic, not a test suite: every step prints ok/FAIL so a
// failure names the ioctl that is wrong instead of "Mesa does not work".
// Run it before adding Mesa to the rootfs.
//
//   drm-smoke [--modeset] [/dev/dri/card0]
//
// --modeset additionally takes DRM master and calls SetCrtc on the first
// connector. That changes what the display shows, so it is opt-in; without it
// the binary validates allocations and fb objects and leaves the scanout alone.

#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#include <drm_fourcc.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

static int failures;

static void ok(const char *what, int cond) {
    printf("%-40s %s\n", what, cond ? "ok" : "FAIL");
    if (!cond) {
        failures++;
    }
}

static void info(const char *what, long value) {
    printf("%-40s %ld\n", what, value);
}

int main(int argc, char **argv) {
    int modeset = 0;
    const char *path = "/dev/dri/card0";
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--modeset") == 0) {
            modeset = 1;
        } else {
            path = argv[i];
        }
    }

    int fd = open(path, O_RDWR | O_CLOEXEC);
    if (fd < 0) {
        printf("open %s: %s\n", path, strerror(errno));
        return 2;
    }

    drmVersionPtr version = drmGetVersion(fd);
    ok("GET_VERSION", version != NULL);
    if (version) {
        printf("driver: %s %d.%d.%d\n", version->name, version->version_major,
               version->version_minor, version->version_patchlevel);
        drmFreeVersion(version);
    }

    uint64_t cap = 0;
    ok("GET_CAP DUMB_BUFFER",
       drmGetCap(fd, DRM_CAP_DUMB_BUFFER, &cap) == 0 && cap == 1);
    // The optional-cap probe a compositor makes before choosing a path.  A
    // known cap must answer with a value, not EINVAL: "0" and "missing" mean
    // different things to libdrm and to Mesa.
    ok("GET_CAP TIMESTAMP_MONOTONIC",
       drmGetCap(fd, DRM_CAP_TIMESTAMP_MONOTONIC, &cap) == 0 && cap == 1);
    ok("GET_CAP ADDFB2_MODIFIERS",
       drmGetCap(fd, DRM_CAP_ADDFB2_MODIFIERS, &cap) == 0 && cap == 0);
#ifdef DRM_CAP_CRTC_IN_VBLANK_EVENT
    ok("GET_CAP CRTC_IN_VBLANK_EVENT",
       drmGetCap(fd, DRM_CAP_CRTC_IN_VBLANK_EVENT, &cap) == 0 && cap == 0);
#endif
    ok("CAP_PRIME is 0", drmGetCap(fd, DRM_CAP_PRIME, &cap) == 0 && cap == 0);

    drmModeRes *res = drmModeGetResources(fd);
    ok("GETRESOURCES", res != NULL);
    if (!res) {
        return failures;
    }
    info("crtcs", res->count_crtcs);
    info("connectors", res->count_connectors);
    info("encoders", res->count_encoders);

    // Universal planes are real: the primary plane is enumerated with its
    // `type` property.  Atomic is still refused, which is what keeps Weston
    // on the SetCrtc/PageFlip path and its software cursor.
    ok("SET_CLIENT_CAP universal planes",
       drmSetClientCap(fd, DRM_CLIENT_CAP_UNIVERSAL_PLANES, 1) == 0);

    drmModePlaneRes *plane_res = drmModeGetPlaneResources(fd);
    ok("GETPLANERESOURCES", plane_res != NULL && plane_res->count_planes >= 1);
    if (plane_res && plane_res->count_planes > 0) {
        drmModePlane *plane = drmModeGetPlane(fd, plane_res->planes[0]);
        ok("GETPLANE", plane != NULL && plane->count_formats > 0);
        if (plane) {
            drmModeObjectProperties *props =
                drmModeObjectGetProperties(fd, plane->plane_id,
                                           DRM_MODE_OBJECT_PLANE);
            ok("OBJ_GETPROPERTIES (plane)",
               props != NULL && props->count_props >= 1);
            if (props) {
                drmModePropertyPtr type_prop =
                    drmModeGetProperty(fd, props->props[0]);
                ok("GETPROPERTY (plane type)",
                   type_prop != NULL && type_prop->count_enums == 3 &&
                       strcmp(type_prop->name, "type") == 0);
                if (type_prop) {
                    drmModeFreeProperty(type_prop);
                }
                drmModeFreeObjectProperties(props);
            }
            drmModeFreePlane(plane);
        }
    }
    if (plane_res) {
        drmModeFreePlaneResources(plane_res);
    }

    ok("SET_CLIENT_CAP atomic refused",
       drmSetClientCap(fd, DRM_CLIENT_CAP_ATOMIC, 1) != 0);
    ok("SET_CLIENT_CAP universal planes off",
       drmSetClientCap(fd, DRM_CLIENT_CAP_UNIVERSAL_PLANES, 0) == 0);

    if (res->count_crtcs > 0) {
        // No hardware cursor plane exists; libdrm must see a refusal so the
        // compositor draws its pointer into the primary buffer instead.
        info("SET_CURSOR (expect -1)",
             drmModeSetCursor(fd, res->crtcs[0], 0, 0, 0));
    }

    drmModeConnector *conn = NULL;
    if (res->count_connectors > 0) {
        conn = drmModeGetConnector(fd, res->connectors[0]);
    }
    ok("GETCONNECTOR", conn != NULL);

    uint32_t width = 640, height = 480;
    if (conn) {
        info("connector", conn->connector_id);
        info("connection status", conn->connection);
        info("modes", conn->count_modes);
        if (conn->count_modes > 0) {
            width = conn->modes[0].hdisplay;
            height = conn->modes[0].vdisplay;
            printf("%-40s %ux%u\n", "preferred mode", width, height);
        }
    }

    drmModeEncoder *enc = NULL;
    if (res->count_encoders > 0) {
        enc = drmModeGetEncoder(fd, res->encoders[0]);
    }
    ok("GETENCODER", enc != NULL);

    drmModeCrtc *crtc = NULL;
    if (res->count_crtcs > 0) {
        crtc = drmModeGetCrtc(fd, res->crtcs[0]);
    }
    ok("GETCRTC", crtc != NULL);

    // The allocation kms_swrast makes for its scanout shadow.
    uint32_t handle = 0, pitch = 0;
    uint64_t size = 0;
    ok("CREATE_DUMB",
       drmModeCreateDumbBuffer(fd, width, height, 32, 0, &handle, &pitch, &size) == 0);
    if (handle == 0) {
        return failures;
    }
    info("pitch", pitch);
    info("size", (long)size);

    uint64_t offset = 0;
    ok("MAP_DUMB", drmModeMapDumbBuffer(fd, handle, &offset) == 0);

    void *map = MAP_FAILED;
    if (offset != 0) {
        map = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, offset);
    }
    ok("mmap(dumb)", map != MAP_FAILED);
    if (map != MAP_FAILED) {
        // Touch both ends: a mapping that only works for one page is a
        // partial mmap, which Mesa would hit on the second scanline.
        memset(map, 0x5a, (size_t)size < 4096 ? (size_t)size : 4096);
        ((volatile uint8_t *)map)[size - 1] = 0xa5;
        ok("mapping is writable", ((uint8_t *)map)[0] == 0x5a);
    }

    uint32_t fb = 0;
    ok("ADDFB", drmModeAddFB(fd, width, height, 24, 32, pitch, handle, &fb) == 0);

    if (fb != 0) {
        // getfb2 is what a compositor uses to re-import a client buffer.
        drmModeFBPtr readback = drmModeGetFB(fd, fb);
        ok("GETFB", readback != NULL);
        if (readback) {
            info("fb width", readback->width);
            info("fb height", readback->height);
            drmModeFreeFB(readback);
        }
#ifdef DRM_IOCTL_MODE_GETFB2
        // The fourcc form is what a compositor re-imports a client buffer
        // with; exercise it alongside the legacy struct.
        drmModeFB2Ptr fb2 = drmModeGetFB2(fd, fb);
        ok("GETFB2", fb2 != NULL && fb2->width == width && fb2->height == height
                         && fb2->pixel_format == DRM_FORMAT_XRGB8888);
        if (fb2) {
            drmModeFreeFB2(fb2);
        }
#endif
    }

    if (modeset && fb != 0 && crtc && conn && conn->count_modes > 0) {
        ok("SET_MASTER", drmSetMaster(fd) == 0);
        ok("SETCRTC",
           drmModeSetCrtc(fd, crtc->crtc_id, fb, 0, 0, &conn->connector_id, 1,
                          &conn->modes[0]) == 0);
    } else {
        printf("%-40s %s\n", "SETCRTC", "skipped (needs --modeset)");
    }

    if (fb != 0) {
        ok("RMFB", drmModeRmFB(fd, fb) == 0);
    }
    if (map != MAP_FAILED) {
        munmap(map, size);
    }
    if (handle != 0) {
        ok("DESTROY_DUMB", drmModeDestroyDumbBuffer(fd, handle) == 0);
    }

    if (crtc) {
        drmModeFreeCrtc(crtc);
    }
    if (enc) {
        drmModeFreeEncoder(enc);
    }
    if (conn) {
        drmModeFreeConnector(conn);
    }
    drmModeFreeResources(res);
    if (drmDropMaster(fd) != 0 && modeset) {
        // Not fatal: the display still diffs against what SetCrtc programmed.
    }
    close(fd);

    printf("\n%s (%d failure%s)\n", failures ? "FAILED" : "PASSED", failures,
           failures == 1 ? "" : "s");
    return failures ? 1 : 0;
}
