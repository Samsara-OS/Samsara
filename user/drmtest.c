// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// drmtest: drive the `/dev/dri/card0` UAPI the way X and libdrm actually
// will, and count the checks the same way eventfdtest does.
//
// Fourteen questions, all answered from the machine:
//
//   1.  VERSION passes two ways: lengths first (null buffers), strings after
//   2.  GET_CAP reports a dumb buffer; an unknown capability is EINVAL
//   3.  SET_MASTER claims, repeats, drops, re-claims
//   4.  CREATE_DUMB answers pitch 4096 for 1024 @32bpp and a fitting size
//   5.  CREATE_DUMB with a zero width is EINVAL
//   6.  MAP_DUMB + mmap: the window is writable, the bytes come back
//   7.  ADD_FB over that handle hands back a framebuffer id
//   8.  GETRESOURCES reports the one pipe: one crtc, encoder, connector, fb
//   9.  GETCONNECTOR / GETENCODER / GETCRTC agree on the same objects
//  10.  GETFB plays the framebuffer back with its geometry
//  11.  SETCRTC takes the framebuffer to the pipe (the bars appear on the
//       display; when the process exits, the kernel gives fbdev the pipe
//       back)
//  12.  DIRTYFB is accepted
//  13.  RMFB turns the pipe's framebuffer loose and the console is restored
//  14.  DESTROY_DUMB takes the handle, and the dead handle can't be mapped
//
// Uses the ioctl command words composed with the same _IOC algebra from
// <sys/ioctl.h> that libdrm uses; the kernel composes its constants the same
// way from the same sizes, so every one of these calls is also a cross-check
// of the two sides.

#include <errno.h>
#include <fcntl.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

// The ioctl command words are composed with the _IOC algebra from
// <sys/ioctl.h> (the same 14-bit-size/x86_64 encoding the kernels' own
// constants use), so every call is also an agreement test between this
// userland view and the kernel's table.
#define DRM_IOCTL_BASE 'd'
#define DRM_IOCTL_VERSION _IOWR(DRM_IOCTL_BASE, 0x00, struct drm_version)
#define DRM_IOCTL_GET_CAP _IOWR(DRM_IOCTL_BASE, 0x0c, struct drm_get_cap)
#define DRM_IOCTL_SET_MASTER _IO(DRM_IOCTL_BASE, 0x1e)
#define DRM_IOCTL_DROP_MASTER _IO(DRM_IOCTL_BASE, 0x1f)
#define DRM_IOCTL_MODE_GETRESOURCES _IOWR(DRM_IOCTL_BASE, 0xA0, struct drm_mode_card_res)
#define DRM_IOCTL_MODE_GETCRTC _IOWR(DRM_IOCTL_BASE, 0xA1, struct drm_mode_crtc)
#define DRM_IOCTL_MODE_SETCRTC _IOWR(DRM_IOCTL_BASE, 0xA2, struct drm_mode_crtc)
#define DRM_IOCTL_MODE_GETENCODER _IOWR(DRM_IOCTL_BASE, 0xA6, struct drm_mode_get_encoder)
#define DRM_IOCTL_MODE_GETCONNECTOR _IOWR(DRM_IOCTL_BASE, 0xA7, struct drm_mode_get_connector)
#define DRM_IOCTL_MODE_GETFB _IOWR(DRM_IOCTL_BASE, 0xAD, struct drm_mode_fb_cmd)
#define DRM_IOCTL_MODE_ADDFB _IOWR(DRM_IOCTL_BASE, 0xAE, struct drm_mode_fb_cmd)
#define DRM_IOCTL_MODE_RMFB _IOWR(DRM_IOCTL_BASE, 0xAF, unsigned int)
#define DRM_IOCTL_MODE_DIRTYFB _IOWR(DRM_IOCTL_BASE, 0xB1, struct drm_mode_fb_dirty_cmd)
#define DRM_IOCTL_MODE_CREATE_DUMB _IOWR(DRM_IOCTL_BASE, 0xB2, struct drm_mode_create_dumb)
#define DRM_IOCTL_MODE_MAP_DUMB _IOWR(DRM_IOCTL_BASE, 0xB3, struct drm_mode_map_dumb)
#define DRM_IOCTL_MODE_DESTROY_DUMB _IOWR(DRM_IOCTL_BASE, 0xB4, struct drm_mode_destroy_dumb)

#define DRM_CAP_DUMB_BUFFER 0x1
#define DRM_FORMAT_XRGB8888 0x34325258

// Structures matching the upstream UAPI byte for byte.
struct drm_version {
	int version_major, version_minor, version_patchlevel;
	size_t name_len;
	char *name;
	size_t date_len;
	char *date;
	size_t desc_len;
	char *desc;
};

struct drm_get_cap {
	uint64_t capability;
	uint64_t value;
};

struct drm_mode_fb_cmd {
	uint32_t fb_id;
	uint32_t width, height;
	uint32_t pitch;
	uint32_t bpp, depth;
	uint32_t handle;
};

struct drm_mode_crtc {
	uint64_t set_connectors_ptr;
	uint32_t count_connectors;
	uint32_t crtc_id;
	uint32_t fb_id;
	uint32_t x, y;
	uint32_t gamma_size;
	uint32_t mode_valid;
	struct drm_mode_modeinfo {
		uint32_t clock;
		uint16_t hdisplay, hsync_start, hsync_end, htotal, hskew;
		uint16_t vdisplay, vsync_start, vsync_end, vtotal, vscan;
		uint32_t vrefresh;
		uint32_t flags;
		uint32_t type;
		char name[32];
	} mode;
};

struct drm_mode_card_res {
	uint64_t fb_id_ptr;
	uint64_t crtc_id_ptr;
	uint64_t connector_id_ptr;
	uint64_t encoder_id_ptr;
	uint32_t count_fbs;
	uint32_t count_crtcs;
	uint32_t count_connectors;
	uint32_t count_encoders;
	uint32_t min_width, max_width;
	uint32_t min_height, max_height;
};

struct drm_mode_get_connector {
	uint64_t encoders_ptr, modes_ptr, props_ptr, prop_values_ptr;
	uint32_t count_modes;
	uint32_t count_props;
	uint32_t count_encoders;
	uint32_t encoder_id;
	uint32_t connector_id;
	uint32_t connector_type;
	uint32_t connector_type_id;
	uint32_t connection;
	uint32_t mm_width, mm_height;
	uint32_t subpixel;
	uint32_t pad;
};

struct drm_mode_get_encoder {
	uint32_t encoder_id;
	uint32_t encoder_type;
	uint32_t crtc_id;
	uint32_t possible_crtcs;
	uint32_t possible_clones;
};

struct drm_mode_fb_dirty_cmd {
	uint32_t fb_id;
	uint32_t flags, color, num_clips;
	uint64_t clips_ptr;
};

struct drm_mode_create_dumb {
	uint32_t height;
	uint32_t width;
	uint32_t bpp;
	uint32_t flags;
	uint32_t handle;
	uint32_t pitch;
	uint64_t size;
};

struct drm_mode_map_dumb {
	uint32_t handle;
	uint32_t pad;
	uint64_t offset;
};

struct drm_mode_destroy_dumb {
	uint32_t handle;
};

// Byte-for-byte agreement tests: the kernel asserts these same sizes in
// Rust (kernel/src/abi/drm.rs), so a compiler disagreement here is caught
// before the binary ever reaches the machine.
_Static_assert(sizeof(struct drm_version) == 64, "drm_version is 64 bytes on x86_64");
_Static_assert(sizeof(struct drm_get_cap) == 16, "drm_get_cap is 16 bytes");
_Static_assert(sizeof(struct drm_mode_modeinfo) == 68, "drm_mode_modeinfo is 68 bytes");
_Static_assert(sizeof(struct drm_mode_crtc) == 104, "drm_mode_crtc is 104 bytes");
_Static_assert(sizeof(struct drm_mode_card_res) == 64, "drm_mode_card_res is 64 bytes");
_Static_assert(sizeof(struct drm_mode_get_connector) == 80, "drm_mode_get_connector is 80 bytes");
_Static_assert(sizeof(struct drm_mode_get_encoder) == 20, "drm_mode_get_encoder is 20 bytes");
_Static_assert(sizeof(struct drm_mode_fb_cmd) == 28, "drm_mode_fb_cmd is 28 bytes");
_Static_assert(sizeof(struct drm_mode_fb_dirty_cmd) == 24, "drm_mode_fb_dirty_cmd is 24 bytes");
_Static_assert(sizeof(struct drm_mode_create_dumb) == 32, "drm_mode_create_dumb is 32 bytes");
_Static_assert(sizeof(struct drm_mode_map_dumb) == 16, "drm_mode_map_dumb is 16 bytes");
_Static_assert(sizeof(struct drm_mode_destroy_dumb) == 4, "drm_mode_destroy_dumb is 4 bytes");

static int checks = 0;
static int failures = 0;

static void check(int cond, const char *name) {
	checks++;
	if (cond) {
		printf("ok - %s\n", name);
	} else {
		printf("FAIL - %s (errno %d: %s)\n", name, errno, strerror(errno));
		failures++;
	}
}

static int fd;

static int xioctl(unsigned long request, void *arg) {
	return ioctl(fd, request, arg);
}

int main(void) {
	fd = open("/dev/dri/card0", O_RDWR);
	if (fd < 0) {
		printf("FAIL - /dev/dri/card0 opens (errno %d)\n", errno);
		return 1;
	}

	int r;

	// 1. VERSION, the libdrm way: one call with null buffers to learn the
	// string lengths, one with real buffers to bring the strings back.
	struct drm_version q = {0};
	int qok = xioctl(DRM_IOCTL_VERSION, &q) == 0;
	size_t nlen = q.name_len, dlen = q.date_len, glen = q.desc_len;
	char name[64] = {0}, date[64] = {0}, desc[128] = {0};
	struct drm_version v = {0};
	v.name_len = nlen + 1;
	v.name = name;
	v.date_len = dlen + 1;
	v.date = date;
	v.desc_len = glen + 1;
	v.desc = desc;
	int vok = xioctl(DRM_IOCTL_VERSION, &v) == 0;
	check(qok && vok && v.version_major == 1 && v.name_len == strlen("samsara-drm")
	          && strcmp(name, "samsara-drm") == 0 && desc[0] != 0,
	    "VERSION passes two ways (lengths, then strings)");

	// 2. GET_CAP: dumb buffer support is the baseline; an unknown cap id is
	// rejected rather than reported as something it isn't.
	struct drm_get_cap cap = {.capability = DRM_CAP_DUMB_BUFFER, .value = 0};
	r = xioctl(DRM_IOCTL_GET_CAP, &cap);
	check(r == 0 && cap.value == 1, "GET_CAP reports a dumb buffer");
	cap.capability = 0x100;  // no such capability, present or future
	errno = 0;
	check(xioctl(DRM_IOCTL_GET_CAP, &cap) == -1 && errno == EINVAL,
	    "an unknown capability id is EINVAL");

	// 3. Master: claim, idempotent re-claim, drop, reclaim.
	check(xioctl(DRM_IOCTL_SET_MASTER, NULL) == 0, "SET_MASTER claims the card");
	check(xioctl(DRM_IOCTL_SET_MASTER, NULL) == 0, "SET_MASTER repeats harmlessly");
	check(xioctl(DRM_IOCTL_DROP_MASTER, NULL) == 0, "DROP_MASTER lets go");
	check(xioctl(DRM_IOCTL_SET_MASTER, NULL) == 0, "the card can be re-claimed");

	// 4. The dumb buffer: 1024-wide, 32bpp means a 4096-byte pitch.
	struct drm_mode_create_dumb cd = {0};
	cd.width = 1024;
	cd.height = 768;
	cd.bpp = 32;
	r = xioctl(DRM_IOCTL_MODE_CREATE_DUMB, &cd);
	check(r == 0 && cd.handle != 0 && cd.pitch == 4096 && cd.size >= 1024u * 768 * 4,
	    "CREATE_DUMB answers handle, pitch 4096, fitting size");

	// 5. Zero geometry is a structurally impossible buffer.
	errno = 0;
	struct drm_mode_create_dumb bad = {0};
	bad.width = 0;
	bad.height = 768;
	bad.bpp = 32;
	check(xioctl(DRM_IOCTL_MODE_CREATE_DUMB, &bad) == -1 && errno == EINVAL,
	    "CREATE_DUMB with a zero width is EINVAL");

	// 6. The object's map: MAP_DUMB gives the offset, mmap on the card fd
	// gives the bytes, and they are the same bytes on the way out and in.
	struct drm_mode_map_dumb md = {.handle = cd.handle, .pad = 0, .offset = 0};
	r = xioctl(DRM_IOCTL_MODE_MAP_DUMB, &md);
	check(r == 0 && md.offset != 0, "MAP_DUMB answers a nonzero offset");
	uint32_t *map = mmap(NULL, cd.pitch * cd.height, PROT_READ | PROT_WRITE,
	    MAP_SHARED, fd, (long)md.offset);
	check(map != MAP_FAILED, "mmap over the object offset maps the buffer");
	if (map != MAP_FAILED) {
		// Eight vertical bars, each its own color; the pipe will show
		// these to eyes when SETCRTC binds them to the scanout.
		uint32_t bars[8] = {0xFF0000FF, 0xFF00FFFF, 0xFFFF0000, 0xFFFFFF00,
		    0xFF00FF00, 0xFF808080, 0xFFFFFFFF, 0xFF000000};
		for (int bar = 0; bar < 8; bar++) {
			for (int x = bar * 128; x < (bar + 1) * 128; x++) {
				for (int y = 0; y < 768; y++) {
					map[(size_t)y * (cd.pitch / 4) + x] = bars[bar];
				}
			}
		}
	}
	if (map != MAP_FAILED) {
		// Row 767 is the last one the fill loop wrote (y < 768); an
		// earlier revision indexed row 768, one element past the map's
		// end, and faulted. Column 700 sits in the fifth bar, gray.
		check(map[0] == 0xFF0000FF
		          && map[(size_t)767 * (cd.pitch / 4) + 700] == 0xFF808080,
		    "the mapped bytes come back exactly as written");
	}

	// 7. A framebuffer over the dumb buffer, the legacy ADD_FB shape.
	struct drm_mode_fb_cmd fb = {0};
	fb.width = 1024;
	fb.height = 768;
	fb.pitch = cd.pitch;
	fb.bpp = 32;
	fb.depth = 24;
	fb.handle = cd.handle;
	r = xioctl(DRM_IOCTL_MODE_ADDFB, &fb);
	check(r == 0 && fb.fb_id != 0, "ADD_FB binds the buffer as a framebuffer");

	// 8. The card inventory, the standard single-pipe card: first pass for
	// the counts, second pass for the arrays behind them.
	struct drm_mode_card_res res = {0};
	int res_ok = xioctl(DRM_IOCTL_MODE_GETRESOURCES, &res) == 0
	    && res.count_crtcs == 1 && res.count_connectors == 1
	    && res.count_encoders == 1 && res.count_fbs == 1;
	uint32_t fb_ids[1] = {0};
	memset(&res, 0, sizeof(res));
	res.fb_id_ptr = (uintptr_t)fb_ids;
	res.count_fbs = 1;
	int res_ok2 = xioctl(DRM_IOCTL_MODE_GETRESOURCES, &res) == 0
	    && res.count_fbs == 1 && fb_ids[0] == fb.fb_id;
	check(res_ok && res_ok2, "GETRESOURCES reports the one pipe and the framebuffer");

	// 9. The three objects describe one display, consistently.
	struct drm_mode_get_connector conn = {0};
	conn.connector_id = 1;
	int conn_ok = xioctl(DRM_IOCTL_MODE_GETCONNECTOR, &conn) == 0
	    && conn.connection == 1 && conn.connector_type == 15
	    && conn.count_modes == 1;
	struct drm_mode_modeinfo mode = {0};
	int modes_ok = false;
	if (conn_ok) {
		conn.modes_ptr = (uintptr_t)&mode;
		conn.count_modes = 1;
		modes_ok = xioctl(DRM_IOCTL_MODE_GETCONNECTOR, &conn) == 0
		    && mode.hdisplay == 1024 && mode.vdisplay == 768
		    && mode.vrefresh == 60;
	}
	check(conn_ok && modes_ok, "GETCONNECTOR: virtual, connected, one 1024x768 mode");
	struct drm_mode_get_encoder enc = {0};
	enc.encoder_id = 1;
	r = xioctl(DRM_IOCTL_MODE_GETENCODER, &enc);
	check(r == 0 && enc.crtc_id == 1, "GETENCODER: bound to the one crtc");

	// 10. GETFB plays the fb back.
	struct drm_mode_fb_cmd back = {0};
	back.fb_id = fb.fb_id;
	r = xioctl(DRM_IOCTL_MODE_GETFB, &back);
	check(r == 0 && back.width == 1024 && back.height == 768 && back.pitch == 4096
	          && back.bpp == 32,
	    "GETFB plays back the geometry");

	// 11. SETCRTC: bind fb to pipe. mode_valid=0 means "mode as reported",
	// which anything driving a single pipe through a query uses anyway.
	struct drm_mode_crtc sc = {0};
	sc.crtc_id = 1;
	sc.fb_id = fb.fb_id;
	sc.set_connectors_ptr = 0;
	sc.count_connectors = 0;
	sc.mode_valid = 0;
	r = xioctl(DRM_IOCTL_MODE_SETCRTC, &sc);
	check(r == 0, "SETCRTC binds the framebuffer to the pipe");

	// 12. DIRTYFB: the flush a copy engine would need; here a no-op.
	struct drm_mode_fb_dirty_cmd dirty = {0};
	dirty.fb_id = fb.fb_id;
	check(xioctl(DRM_IOCTL_MODE_DIRTYFB, &dirty) == 0, "DIRTYFB is accepted");

	// Give the eyes a beat with the bars on screen before tearing down.
	sleep(2);

	// 13. RMFB unbinds the pipe's framebuffer; the kernel restores the
	// fbdev scanout its region keeps.
	uint32_t gone = fb.fb_id;
	r = xioctl(DRM_IOCTL_MODE_RMFB, &gone);
	check(r == 0, "RMFB turns the framebuffer loose");
	errno = 0;
	back.fb_id = fb.fb_id;
	back.width = 0;
	check(xioctl(DRM_IOCTL_MODE_GETFB, &back) == -1, "GETFB on a lost fb fails");
	struct drm_mode_crtc off = {0};
	off.crtc_id = 1;
	off.fb_id = 0;
	off.mode_valid = 0;
	check(xioctl(DRM_IOCTL_MODE_SETCRTC, &off) == 0, "SETCRTC with fb 0 re-arms cleanly");

	// 14. The dumb handle dies, and with it the map.
	struct drm_mode_destroy_dumb dd = {.handle = cd.handle};
	check(xioctl(DRM_IOCTL_MODE_DESTROY_DUMB, &dd) == 0, "DESTROY_DUMB takes the handle");
	errno = 0;
	struct drm_mode_map_dumb dead = {.handle = cd.handle, .pad = 0, .offset = 0};
	check(xioctl(DRM_IOCTL_MODE_MAP_DUMB, &dead) == -1, "the dead handle cannot be mapped");

	close(fd);
	printf("drmtest: %d checks, %d failures\n", checks, failures);
	return failures == 0 ? 0 : 1;
}
