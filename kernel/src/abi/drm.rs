// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
//! The DRM UAPI: Linux's `drm.h` and `drm_mode.h` ioctl command table and
//! argument structures, byte-for-byte.
//!
//! Each command is composed the way the userland headers compose them -- the
//! same `_IOC` direction bits, the `'d'` type, the command number, and the
//! size of the matching structure. Every structure's Rust layout is asserted
//! to the size its C counterpart has on x86_64, so the command word computed
//! here is provably the one userland sends.

use core::mem::size_of;

/// The `'d'` of `DRM_IOCTL_BASE`.
pub const IOCTL_BASE: u32 = 0x64;

pub const DIR_NONE: u32 = 0;
pub const DIR_WRITE: u32 = 1;
pub const DIR_READ: u32 = 2;
pub const DIR_READ_WRITE: u32 = 3;

/// Linux's `_IOC(dir, type, nr, size)` for the x86_64 encoding: direction in
/// the top two bits, a 14-bit size next, then the 8-bit type and number.
#[inline(always)]
pub const fn ioc(dir: u32, nr: u32, size: u32) -> u32 {
    (dir << 30) | (size << 16) | (IOCTL_BASE << 8) | nr
}

// drm.h: capability and client-capability ids.

pub const CAP_DUMB_BUFFER: u64 = 0x1;
pub const CAP_DUMB_PREFERRED_DEPTH: u64 = 0x3;
pub const CAP_DUMB_PREFER_SHADOW: u64 = 0x4;
pub const CAP_CURSOR_WIDTH: u64 = 0x8;
pub const CAP_CURSOR_HEIGHT: u64 = 0x9;
pub const CAP_TIMESTAMP_MONOTONIC: u64 = 0x6;

pub const CLIENT_CAP_STEREO_3D: u64 = 1;
pub const CLIENT_CAP_UNIVERSAL_PLANES: u64 = 2;
pub const CLIENT_CAP_ATOMIC: u64 = 3;

// drm_mode.h: connector, encoder and pixel-format ids, mode flags, event ids.

/// `DRM_MODE_CONNECTOR_VIRTUAL` -- the QEMU stdvga sink is a virtual one.
pub const CONNECTOR_VIRTUAL: u32 = 15;
/// `DRM_MODE_ENCODER_VIRTUAL`.
pub const ENCODER_VIRTUAL: u32 = 5;
/// `enum drm_connector_status`'s `connected`.
pub const CONNECTOR_CONNECTED: u32 = 1;
/// `DRM_MODE_SUBPIXEL_UNKNOWN`.
pub const SUBPIXEL_UNKNOWN: u32 = 1;

/// `DRM_FORMAT_XRGB8888` (`fourcc 'XR24'`).
pub const FORMAT_XRGB8888: u32 = 0x3432_5258;
/// `DRM_FORMAT_ARGB8888` (`fourcc 'AR24'`).
pub const FORMAT_ARGB8888: u32 = 0x3432_4258;
/// `DRM_FORMAT_RGB565` (`fourcc 'RG16'`).
pub const FORMAT_RGB565: u32 = 0x3631_4752;
/// `DRM_FORMAT_MOD_LINEAR`.
pub const MOD_LINEAR: u64 = 0;

pub const MODE_TYPE_PREFERRED: u32 = 1 << 3;
pub const MODE_TYPE_DRIVER: u32 = 1 << 6;
pub const MODE_FLAG_PHSYNC: u32 = 1 << 0;
pub const MODE_FLAG_NHSYNC: u32 = 1 << 1;
pub const MODE_FLAG_PVSYNC: u32 = 1 << 2;
pub const MODE_FLAG_NVSYNC: u32 = 1 << 3;

pub const EVENT_VBLANK: u32 = 0x01;
pub const EVENT_FLIP_COMPLETE: u32 = 0x02;

// Arguments: repr(C) layouts matching the C structures on x86_64, padding
// where C leaves it implicit.

// struct drm_version -- sizeof 64 on x86_64.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVersion {
    pub major: i32,
    pub minor: i32,
    pub patchlevel: i32,
    pub _pad: u32,
    pub name_len: usize,
    pub name_ptr: u64,
    pub date_len: usize,
    pub date_ptr: u64,
    pub desc_len: usize,
    pub desc_ptr: u64,
}
const _: () = assert!(size_of::<DrmVersion>() == 64);

// struct drm_unique -- sizeof 16.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmUnique {
    pub unique_len: usize,
    pub unique_ptr: u64,
}
const _: () = assert!(size_of::<DrmUnique>() == 16);

// struct drm_auth -- sizeof 4.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmAuth {
    pub magic: u32,
}
const _: () = assert!(size_of::<DrmAuth>() == 4);

// struct drm_gem_close -- sizeof 8.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmGemClose {
    pub handle: u32,
    pub pad: u32,
}
const _: () = assert!(size_of::<DrmGemClose>() == 8);

// struct drm_get_cap -- sizeof 16.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmGetCap {
    pub capability: u64,
    pub value: u64,
}
const _: () = assert!(size_of::<DrmGetCap>() == 16);

// struct drm_set_client_cap -- sizeof 16.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmSetClientCap {
    pub capability: u64,
    pub value: u64,
}
const _: () = assert!(size_of::<DrmSetClientCap>() == 16);

/// `struct drm_mode_modeinfo` -- sizeof 68.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeModeInfo {
    pub clock: u32,
    pub hdisplay: u16,
    pub hsync_start: u16,
    pub hsync_end: u16,
    pub htotal: u16,
    pub hskew: u16,
    pub vdisplay: u16,
    pub vsync_start: u16,
    pub vsync_end: u16,
    pub vtotal: u16,
    pub vscan: u16,
    pub vrefresh: u32,
    pub flags: u32,
    pub mode_type: u32,
    pub name: [u8; 32],
}
const _: () = assert!(size_of::<DrmModeModeInfo>() == 68);

// struct drm_mode_card_res -- sizeof 64.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeCardRes {
    pub fb_id_ptr: u64,
    pub crtc_id_ptr: u64,
    pub connector_id_ptr: u64,
    pub encoder_id_ptr: u64,
    pub count_fbs: u32,
    pub count_crtcs: u32,
    pub count_connectors: u32,
    pub count_encoders: u32,
    pub min_width: u32,
    pub max_width: u32,
    pub min_height: u32,
    pub max_height: u32,
}
const _: () = assert!(size_of::<DrmModeCardRes>() == 64);

// struct drm_mode_crtc -- sizeof 104.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeCrtc {
    pub set_connectors_ptr: u64,
    pub count_connectors: u32,
    pub crtc_id: u32,
    pub fb_id: u32,
    pub x: u32,
    pub y: u32,
    pub gamma_size: u32,
    pub mode_valid: u32,
    pub mode: DrmModeModeInfo,
}
const _: () = assert!(size_of::<DrmModeCrtc>() == 104);

// struct drm_mode_get_encoder -- sizeof 20.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeGetEncoder {
    pub encoder_id: u32,
    pub encoder_type: u32,
    pub crtc_id: u32,
    pub possible_crtcs: u32,
    pub possible_clones: u32,
}
const _: () = assert!(size_of::<DrmModeGetEncoder>() == 20);

// struct drm_mode_get_connector -- sizeof 80.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeGetConnector {
    pub encoders_ptr: u64,
    pub modes_ptr: u64,
    pub props_ptr: u64,
    pub prop_values_ptr: u64,
    pub count_modes: u32,
    pub count_props: u32,
    pub count_encoders: u32,
    pub encoder_id: u32,
    pub connector_id: u32,
    pub connector_type: u32,
    pub connector_type_id: u32,
    pub connection: u32,
    pub mm_width: u32,
    pub mm_height: u32,
    pub subpixel: u32,
    pub pad: u32,
}
const _: () = assert!(size_of::<DrmModeGetConnector>() == 80);

// struct drm_mode_fb_cmd -- sizeof 28.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeFbCmd {
    pub fb_id: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub bpp: u32,
    pub depth: u32,
    pub handle: u32,
}
const _: () = assert!(size_of::<DrmModeFbCmd>() == 28);

// struct drm_mode_fb_cmd2 -- sizeof 104.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeFbCmd2 {
    pub fb_id: u32,
    pub width: u32,
    pub height: u32,
    pub pixel_format: u32,
    pub flags: u32,
    pub handles: [u32; 4],
    pub pitches: [u32; 4],
    pub offsets: [u32; 4],
    pub modifier: [u64; 4],
}
const _: () = assert!(size_of::<DrmModeFbCmd2>() == 104);

// struct drm_mode_fb_dirty_cmd -- sizeof 24.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeFbDirtyCmd {
    pub fb_id: u32,
    pub flags: u32,
    pub color: u32,
    pub num_clips: u32,
    pub clips_ptr: u64,
}
const _: () = assert!(size_of::<DrmModeFbDirtyCmd>() == 24);

// struct drm_mode_create_dumb -- sizeof 32.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeCreateDumb {
    pub height: u32,
    pub width: u32,
    pub bpp: u32,
    pub flags: u32,
    pub handle: u32,
    pub pitch: u32,
    pub size: u64,
}
const _: () = assert!(size_of::<DrmModeCreateDumb>() == 32);

// struct drm_mode_map_dumb -- sizeof 16.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeMapDumb {
    pub handle: u32,
    pub pad: u32,
    pub offset: u64,
}
const _: () = assert!(size_of::<DrmModeMapDumb>() == 16);

// struct drm_mode_destroy_dumb -- sizeof 4.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeDestroyDumb {
    pub handle: u32,
}
const _: () = assert!(size_of::<DrmModeDestroyDumb>() == 4);

// struct drm_mode_create_blob -- sizeof 16.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeCreateBlob {
    pub data_ptr: u64,
    pub length: u32,
    pub blob_id: u32,
}
const _: () = assert!(size_of::<DrmModeCreateBlob>() == 16);

// struct drm_mode_destroy_blob -- sizeof 4.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeDestroyBlob {
    pub blob_id: u32,
}
const _: () = assert!(size_of::<DrmModeDestroyBlob>() == 4);

// struct drm_mode_crtc_page_flip -- sizeof 24.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeCrtcPageFlip {
    pub crtc_id: u32,
    pub fb_id: u32,
    pub flags: u32,
    pub reserved: u32,
    pub user_data: u64,
}
const _: () = assert!(size_of::<DrmModeCrtcPageFlip>() == 24);

// The ioctl table.

pub const IOCTL_VERSION: u32 = ioc(DIR_READ_WRITE, 0x00, size_of::<DrmVersion>() as u32);
pub const IOCTL_GET_UNIQUE: u32 = ioc(DIR_READ_WRITE, 0x01, size_of::<DrmUnique>() as u32);
pub const IOCTL_GET_MAGIC: u32 = ioc(DIR_READ, 0x02, size_of::<DrmAuth>() as u32);
pub const IOCTL_SET_VERSION: u32 = ioc(DIR_READ_WRITE, 0x07, size_of::<i32>() as u32 * 4);
pub const IOCTL_GEM_CLOSE: u32 = ioc(DIR_WRITE, 0x09, 8);
pub const IOCTL_GEM_FLINK: u32 = ioc(DIR_READ_WRITE, 0x0a, 8);
pub const IOCTL_GEM_OPEN: u32 = ioc(DIR_READ_WRITE, 0x0b, 16);
pub const IOCTL_GET_CAP: u32 = ioc(DIR_READ_WRITE, 0x0c, size_of::<DrmGetCap>() as u32);
pub const IOCTL_SET_CLIENT_CAP: u32 = ioc(DIR_WRITE, 0x0d, size_of::<DrmSetClientCap>() as u32);
pub const IOCTL_SET_UNIQUE: u32 = ioc(DIR_WRITE, 0x10, size_of::<DrmUnique>() as u32);
pub const IOCTL_AUTH_MAGIC: u32 = ioc(DIR_WRITE, 0x11, size_of::<DrmAuth>() as u32);
pub const IOCTL_SET_MASTER: u32 = ioc(DIR_NONE, 0x1e, 0);
pub const IOCTL_DROP_MASTER: u32 = ioc(DIR_NONE, 0x1f, 0);

pub const IOCTL_MODE_GETRESOURCES: u32 =
    ioc(DIR_READ_WRITE, 0xA0, size_of::<DrmModeCardRes>() as u32);
pub const IOCTL_MODE_GETCRTC: u32 = ioc(DIR_READ_WRITE, 0xA1, size_of::<DrmModeCrtc>() as u32);
pub const IOCTL_MODE_SETCRTC: u32 = ioc(DIR_READ_WRITE, 0xA2, size_of::<DrmModeCrtc>() as u32);
pub const IOCTL_MODE_CURSOR: u32 = ioc(DIR_READ_WRITE, 0xA3, 24);
pub const IOCTL_MODE_GETENCODER: u32 =
    ioc(DIR_READ_WRITE, 0xA6, size_of::<DrmModeGetEncoder>() as u32);
pub const IOCTL_MODE_GETCONNECTOR: u32 =
    ioc(DIR_READ_WRITE, 0xA7, size_of::<DrmModeGetConnector>() as u32);
pub const IOCTL_MODE_GETPROPBLOB: u32 = ioc(DIR_READ_WRITE, 0xAC, 16);
pub const IOCTL_MODE_GETFB: u32 = ioc(DIR_READ_WRITE, 0xAD, size_of::<DrmModeFbCmd>() as u32);
pub const IOCTL_MODE_ADDFB: u32 = ioc(DIR_READ_WRITE, 0xAE, size_of::<DrmModeFbCmd>() as u32);
pub const IOCTL_MODE_RMFB: u32 = ioc(DIR_READ_WRITE, 0xAF, 4);
pub const IOCTL_MODE_PAGE_FLIP: u32 =
    ioc(DIR_READ_WRITE, 0xB0, size_of::<DrmModeCrtcPageFlip>() as u32);
pub const IOCTL_MODE_DIRTYFB: u32 =
    ioc(DIR_READ_WRITE, 0xB1, size_of::<DrmModeFbDirtyCmd>() as u32);
pub const IOCTL_MODE_CREATE_DUMB: u32 =
    ioc(DIR_READ_WRITE, 0xB2, size_of::<DrmModeCreateDumb>() as u32);
pub const IOCTL_MODE_MAP_DUMB: u32 = ioc(DIR_READ_WRITE, 0xB3, size_of::<DrmModeMapDumb>() as u32);
pub const IOCTL_MODE_DESTROY_DUMB: u32 =
    ioc(DIR_READ_WRITE, 0xB4, size_of::<DrmModeDestroyDumb>() as u32);
pub const IOCTL_MODE_ADDFB2: u32 = ioc(DIR_READ_WRITE, 0xB8, size_of::<DrmModeFbCmd2>() as u32);
pub const IOCTL_MODE_GETFB2: u32 = ioc(DIR_READ_WRITE, 0xCE, size_of::<DrmModeFbCmd2>() as u32);
pub const IOCTL_MODE_CREATEPROPBLOB: u32 =
    ioc(DIR_READ_WRITE, 0xBD, size_of::<DrmModeCreateBlob>() as u32);
pub const IOCTL_MODE_DESTROYPROPBLOB: u32 =
    ioc(DIR_READ_WRITE, 0xBE, size_of::<DrmModeDestroyBlob>() as u32);
