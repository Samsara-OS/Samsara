// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//! the drm uapi: linux's `drm.h` and `drm_mode.h` ioctl command table and argument structures

use core::mem::size_of;

/// the `'d'` of `DRM_IOCTL_BASE`.
pub const IOCTL_BASE: u32 = 0x64;

pub const DIR_NONE: u32 = 0;
pub const DIR_WRITE: u32 = 1;
pub const DIR_READ: u32 = 2;
pub const DIR_READ_WRITE: u32 = 3;

/// linux's `_IOC(dir, type, nr, size)` for the x86_64 encoding: direction in the top two bits
#[inline(always)]
pub const fn ioc(dir: u32, nr: u32, size: u32) -> u32 {
    (dir << 30) | (size << 16) | (IOCTL_BASE << 8) | nr
}

// drm.h: capability and client-capability ids.

pub const CAP_DUMB_BUFFER: u64 = 0x1;
pub const CAP_VBLANK_HIGH_CRTC: u64 = 0x2;
pub const CAP_DUMB_PREFERRED_DEPTH: u64 = 0x3;
pub const CAP_DUMB_PREFER_SHADOW: u64 = 0x4;
pub const CAP_PRIME: u64 = 0x5;
pub const CAP_TIMESTAMP_MONOTONIC: u64 = 0x6;
pub const CAP_ASYNC_PAGE_FLIP: u64 = 0x7;
pub const CAP_CURSOR_WIDTH: u64 = 0x8;
pub const CAP_CURSOR_HEIGHT: u64 = 0x9;
pub const CAP_ADDFB2_MODIFIERS: u64 = 0x10;
pub const CAP_PAGE_FLIP_TARGET: u64 = 0x11;
pub const CAP_CRTC_IN_VBLANK_EVENT: u64 = 0x12;
pub const CAP_SYNCOBJ: u64 = 0x13;
pub const CAP_SYNCOBJ_TIMELINE: u64 = 0x14;

pub const CLIENT_CAP_STEREO_3D: u64 = 1;
pub const CLIENT_CAP_UNIVERSAL_PLANES: u64 = 2;
pub const CLIENT_CAP_ATOMIC: u64 = 3;

// drm_mode.h: connector, encoder and pixel-format ids, mode flags, event ids.

/// `DRM_MODE_CONNECTOR_VIRTUAL` -- the qemu stdvga sink is a virtual one.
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

/// `DRM_MODE_PAGE_FLIP_EVENT`: ask for a completion event.
pub const PAGE_FLIP_EVENT: u32 = 0x01;
/// `DRM_MODE_PAGE_FLIP_ASYNC`: do not wait for vertical blank.
pub const PAGE_FLIP_ASYNC: u32 = 0x02;

// arguments: repr(C) layouts matching the c structures on x86_64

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

/// `DRM_MODE_OBJECT_CRTC` / `_CONNECTOR` / `_PLANE`
pub const OBJECT_CRTC: u32 = 0xcccc_cccc;
pub const OBJECT_CONNECTOR: u32 = 0xc0c0_c0c0;
pub const OBJECT_PLANE: u32 = 0xeeee_eeee;

/// property ids. clients only ever learn these from the object-property ioctls and match them by name
pub const PROP_ID_DPMS: u32 = 1;
pub const PROP_ID_PLANE_TYPE: u32 = 2;
pub const PROP_ID_CRTC_MODE_ID: u32 = 3;
pub const PROP_ID_CRTC_ACTIVE: u32 = 4;
pub const PROP_ID_CONNECTOR_CRTC_ID: u32 = 5;
pub const PROP_ID_PLANE_SRC_X: u32 = 6;
pub const PROP_ID_PLANE_SRC_Y: u32 = 7;
pub const PROP_ID_PLANE_SRC_W: u32 = 8;
pub const PROP_ID_PLANE_SRC_H: u32 = 9;
pub const PROP_ID_PLANE_CRTC_X: u32 = 10;
pub const PROP_ID_PLANE_CRTC_Y: u32 = 11;
pub const PROP_ID_PLANE_CRTC_W: u32 = 12;
pub const PROP_ID_PLANE_CRTC_H: u32 = 13;
pub const PROP_ID_PLANE_FB_ID: u32 = 14;
pub const PROP_ID_PLANE_CRTC_ID: u32 = 15;
pub const DPMS_ON: u64 = 0;

/// `enum drm_plane_type`: the raw values carried by the `type` property.
pub const PLANE_TYPE_OVERLAY: u64 = 0;
pub const PLANE_TYPE_PRIMARY: u64 = 1;
pub const PLANE_TYPE_CURSOR: u64 = 2;

/// `DRM_MODE_PROP_*` flag bits used by the property objects above.
pub const PROP_FLAG_RANGE: u32 = 1 << 1;
pub const PROP_FLAG_IMMUTABLE: u32 = 1 << 2;
pub const PROP_FLAG_ENUM: u32 = 1 << 3;
pub const PROP_FLAG_BLOB: u32 = 1 << 5;
pub const PROP_FLAG_OBJECT: u32 = 1 << 6;
pub const PROP_FLAG_SIGNED_RANGE: u32 = 1 << 7;

/// `DRM_MODE_OBJECT_FB`, the object type an fb-id property references.
pub const OBJECT_FB: u32 = 0xfbfb_fbfb;

/// `drm_mode_atomic` flag bits.
pub const ATOMIC_TEST_ONLY: u32 = 0x0100;
pub const ATOMIC_NONBLOCK: u32 = 0x0200;
pub const ATOMIC_ALLOW_MODESET: u32 = 0x0400;

// struct drm_mode_get_property -- sizeof 64.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeGetProperty {
    pub values_ptr: u64,
    pub enum_blob_ptr: u64,
    pub prop_id: u32,
    pub flags: u32,
    pub name: [u8; 32],
    pub count_values: u32,
    pub count_enum_blobs: u32,
}
const _: () = assert!(size_of::<DrmModeGetProperty>() == 64);

// struct drm_mode_obj_set_property -- sizeof 24.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeObjSetProperty {
    pub value: u64,
    pub prop_id: u32,
    pub obj_id: u32,
    pub obj_type: u32,
    pub _pad: u32,
}
const _: () = assert!(size_of::<DrmModeObjSetProperty>() == 24);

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

// struct drm_mode_get_plane_res -- sizeof 16.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeGetPlaneRes {
    pub plane_id_ptr: u64,
    pub count_planes: u32,
    pub _pad: u32,
}
const _: () = assert!(size_of::<DrmModeGetPlaneRes>() == 16);

// struct drm_mode_get_plane -- sizeof 32.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeGetPlane {
    pub plane_id: u32,
    pub crtc_id: u32,
    pub fb_id: u32,
    pub possible_crtcs: u32,
    pub gamma_size: u32,
    pub count_format_types: u32,
    pub format_type_ptr: u64,
}
const _: () = assert!(size_of::<DrmModeGetPlane>() == 32);

// struct drm_mode_property_enum -- sizeof 40.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModePropertyEnum {
    pub value: u64,
    pub name: [u8; 32],
}
const _: () = assert!(size_of::<DrmModePropertyEnum>() == 40);

// struct drm_mode_obj_get_properties -- sizeof 32.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeObjGetProperties {
    pub props_ptr: u64,
    pub prop_values_ptr: u64,
    pub count_props: u32,
    pub obj_id: u32,
    pub obj_type: u32,
    pub _pad: u32,
}
const _: () = assert!(size_of::<DrmModeObjGetProperties>() == 32);

// struct drm_mode_connector_set_property -- sizeof 16.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeConnectorSetProperty {
    pub value: u64,
    pub prop_id: u32,
    pub connector_id: u32,
}
const _: () = assert!(size_of::<DrmModeConnectorSetProperty>() == 16);

// struct drm_mode_atomic -- sizeof 56.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeAtomic {
    pub flags: u32,
    pub count_objs: u32,
    pub objs_ptr: u64,
    pub count_props_ptr: u64,
    pub props_ptr: u64,
    pub prop_values_ptr: u64,
    pub reserved: u64,
    pub user_data: u64,
}
const _: () = assert!(size_of::<DrmModeAtomic>() == 56);

// struct drm_mode_get_blob -- sizeof 16.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmModeGetBlob {
    pub blob_id: u32,
    pub length: u32,
    pub data_ptr: u64,
}
const _: () = assert!(size_of::<DrmModeGetBlob>() == 16);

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

// struct drm_event -- sizeof 8.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmEvent {
    pub event_type: u32,
    pub length: u32,
}
const _: () = assert!(size_of::<DrmEvent>() == 8);

// struct drm_event_vblank -- sizeof 32.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmEventVblank {
    pub base: DrmEvent,
    pub user_data: u64,
    pub tv_sec: u32,
    pub tv_usec: u32,
    pub sequence: u32,
    pub crtc_id: u32,
}
const _: () = assert!(size_of::<DrmEventVblank>() == 32);

// the ioctl table.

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
/// not dispatched. The stdvga scanout has no hardware cursor plane
pub const IOCTL_MODE_CURSOR: u32 = ioc(DIR_READ_WRITE, 0xA3, 24);
pub const IOCTL_MODE_GETENCODER: u32 =
    ioc(DIR_READ_WRITE, 0xA6, size_of::<DrmModeGetEncoder>() as u32);
pub const IOCTL_MODE_GETCONNECTOR: u32 =
    ioc(DIR_READ_WRITE, 0xA7, size_of::<DrmModeGetConnector>() as u32);
pub const IOCTL_MODE_GETPROPBLOB: u32 =
    ioc(DIR_READ_WRITE, 0xAC, size_of::<DrmModeGetBlob>() as u32);
pub const IOCTL_MODE_ATOMIC: u32 =
    ioc(DIR_READ_WRITE, 0xBC, size_of::<DrmModeAtomic>() as u32);
pub const IOCTL_MODE_GETFB: u32 = ioc(DIR_READ_WRITE, 0xAD, size_of::<DrmModeFbCmd>() as u32);
pub const IOCTL_MODE_ADDFB: u32 = ioc(DIR_READ_WRITE, 0xAE, size_of::<DrmModeFbCmd>() as u32);
pub const IOCTL_MODE_RMFB: u32 = ioc(DIR_READ_WRITE, 0xAF, 4);
pub const IOCTL_MODE_GETPROPERTY: u32 =
    ioc(DIR_READ_WRITE, 0xAA, size_of::<DrmModeGetProperty>() as u32);
pub const IOCTL_MODE_SETPROPERTY: u32 =
    ioc(DIR_READ_WRITE, 0xAB, size_of::<DrmModeConnectorSetProperty>() as u32);
pub const IOCTL_MODE_GETPLANERESOURCES: u32 =
    ioc(DIR_READ_WRITE, 0xB5, size_of::<DrmModeGetPlaneRes>() as u32);
pub const IOCTL_MODE_GETPLANE: u32 =
    ioc(DIR_READ_WRITE, 0xB6, size_of::<DrmModeGetPlane>() as u32);
pub const IOCTL_MODE_PAGE_FLIP: u32 =
    ioc(DIR_READ_WRITE, 0xB0, size_of::<DrmModeCrtcPageFlip>() as u32);
pub const IOCTL_MODE_DIRTYFB: u32 =
    ioc(DIR_READ_WRITE, 0xB1, size_of::<DrmModeFbDirtyCmd>() as u32);
pub const IOCTL_MODE_CREATE_DUMB: u32 =
    ioc(DIR_READ_WRITE, 0xB2, size_of::<DrmModeCreateDumb>() as u32);
pub const IOCTL_MODE_MAP_DUMB: u32 = ioc(DIR_READ_WRITE, 0xB3, size_of::<DrmModeMapDumb>() as u32);
pub const IOCTL_MODE_DESTROY_DUMB: u32 =
    ioc(DIR_READ_WRITE, 0xB4, size_of::<DrmModeDestroyDumb>() as u32);
pub const IOCTL_MODE_OBJ_GETPROPERTIES: u32 =
    ioc(DIR_READ_WRITE, 0xB9, size_of::<DrmModeObjGetProperties>() as u32);
pub const IOCTL_MODE_OBJ_SETPROPERTY: u32 =
    ioc(DIR_READ_WRITE, 0xBA, size_of::<DrmModeObjSetProperty>() as u32);
pub const IOCTL_MODE_ADDFB2: u32 = ioc(DIR_READ_WRITE, 0xB8, size_of::<DrmModeFbCmd2>() as u32);
pub const IOCTL_MODE_GETFB2: u32 = ioc(DIR_READ_WRITE, 0xCE, size_of::<DrmModeFbCmd2>() as u32);
pub const IOCTL_MODE_CREATEPROPBLOB: u32 =
    ioc(DIR_READ_WRITE, 0xBD, size_of::<DrmModeCreateBlob>() as u32);
pub const IOCTL_MODE_DESTROYPROPBLOB: u32 =
    ioc(DIR_READ_WRITE, 0xBE, size_of::<DrmModeDestroyBlob>() as u32);

// virtgpu / virgl uapi (linux `virtgpu_drm.h`).

pub const IOCTL_PRIME_HANDLE_TO_FD: u32 = ioc(DIR_READ_WRITE, 0x2d, 12);
pub const IOCTL_PRIME_FD_TO_HANDLE: u32 = ioc(DIR_READ_WRITE, 0x2e, 12);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmGemFlink {
    pub handle: u32,
    pub name: u32,
}
const _: () = assert!(size_of::<DrmGemFlink>() == 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmGemOpen {
    pub name: u32,
    pub handle: u32,
    pub size: u64,
}
const _: () = assert!(size_of::<DrmGemOpen>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmPrimeHandle {
    pub handle: u32,
    pub flags: u32,
    pub fd: i32,
}
const _: () = assert!(size_of::<DrmPrimeHandle>() == 12);

pub const DRM_CLOEXEC: u32 = 0o2000000;
pub const DRM_RDWR: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVirtgpuMap {
    pub offset: u64,
    pub handle: u32,
    pub pad: u32,
}
const _: () = assert!(size_of::<DrmVirtgpuMap>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVirtgpuExecbuffer {
    pub flags: u32,
    pub size: u32,
    pub command: u64,
    pub bo_handles: u64,
    pub num_bo_handles: u32,
    pub fence_fd: i32,
    pub ring_idx: u32,
    pub syncobj_stride: u32,
    pub num_in_syncobjs: u32,
    pub num_out_syncobjs: u32,
    pub in_syncobjs: u64,
    pub out_syncobjs: u64,
}
const _: () = assert!(size_of::<DrmVirtgpuExecbuffer>() == 64);

pub const VIRTGPU_EXECBUF_FENCE_FD_IN: u32 = 0x01;
pub const VIRTGPU_EXECBUF_FENCE_FD_OUT: u32 = 0x02;
pub const VIRTGPU_EXECBUF_RING_IDX: u32 = 0x04;

pub const VIRTGPU_PARAM_3D_FEATURES: u64 = 1;
pub const VIRTGPU_PARAM_CAPSET_QUERY_FIX: u64 = 2;
pub const VIRTGPU_PARAM_RESOURCE_BLOB: u64 = 3;
pub const VIRTGPU_PARAM_HOST_VISIBLE: u64 = 4;
pub const VIRTGPU_PARAM_CROSS_DEVICE: u64 = 5;
pub const VIRTGPU_PARAM_CONTEXT_INIT: u64 = 6;
pub const VIRTGPU_PARAM_SUPPORTED_CAPSET_IDS: u64 = 7;
pub const VIRTGPU_PARAM_EXPLICIT_DEBUG_NAME: u64 = 8;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVirtgpuGetparam {
    pub param: u64,
    pub value: u64,
}
const _: () = assert!(size_of::<DrmVirtgpuGetparam>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVirtgpuResourceCreate {
    pub target: u32,
    pub format: u32,
    pub bind: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub array_size: u32,
    pub last_level: u32,
    pub nr_samples: u32,
    pub flags: u32,
    pub bo_handle: u32,
    pub res_handle: u32,
    pub size: u32,
    pub stride: u32,
}
const _: () = assert!(size_of::<DrmVirtgpuResourceCreate>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVirtgpuResourceInfo {
    pub bo_handle: u32,
    pub res_handle: u32,
    pub size: u32,
    pub blob_mem: u32,
}
const _: () = assert!(size_of::<DrmVirtgpuResourceInfo>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DrmVirtgpu3dBox {
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub w: u32,
    pub h: u32,
    pub d: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVirtgpu3dTransferToHost {
    pub bo_handle: u32,
    pub box_: DrmVirtgpu3dBox,
    pub level: u32,
    pub offset: u32,
    pub stride: u32,
    pub layer_stride: u32,
}
const _: () = assert!(size_of::<DrmVirtgpu3dTransferToHost>() == 44);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVirtgpu3dTransferFromHost {
    pub bo_handle: u32,
    pub box_: DrmVirtgpu3dBox,
    pub level: u32,
    pub offset: u32,
    pub stride: u32,
    pub layer_stride: u32,
}
const _: () = assert!(size_of::<DrmVirtgpu3dTransferFromHost>() == 44);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVirtgpu3dWait {
    pub handle: u32,
    pub flags: u32,
}
const _: () = assert!(size_of::<DrmVirtgpu3dWait>() == 8);
pub const VIRTGPU_WAIT_NOWAIT: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVirtgpuGetCaps {
    pub cap_set_id: u32,
    pub cap_set_ver: u32,
    pub addr: u64,
    pub size: u32,
    pub pad: u32,
}
const _: () = assert!(size_of::<DrmVirtgpuGetCaps>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVirtgpuResourceCreateBlob {
    pub blob_mem: u32,
    pub blob_flags: u32,
    pub bo_handle: u32,
    pub res_handle: u32,
    pub size: u64,
    pub pad: u32,
    pub cmd_size: u32,
    pub cmd: u64,
    pub blob_id: u64,
}
const _: () = assert!(size_of::<DrmVirtgpuResourceCreateBlob>() == 48);

pub const VIRTGPU_BLOB_MEM_GUEST: u32 = 0x0001;
pub const VIRTGPU_BLOB_MEM_HOST3D: u32 = 0x0002;
pub const VIRTGPU_BLOB_MEM_HOST3D_GUEST: u32 = 0x0003;
pub const VIRTGPU_BLOB_FLAG_USE_MAPPABLE: u32 = 0x0001;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVirtgpuContextSetParam {
    pub param: u64,
    pub value: u64,
}
const _: () = assert!(size_of::<DrmVirtgpuContextSetParam>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmVirtgpuContextInit {
    pub num_params: u32,
    pub pad: u32,
    pub ctx_set_params: u64,
}
const _: () = assert!(size_of::<DrmVirtgpuContextInit>() == 16);

pub const VIRTGPU_CONTEXT_PARAM_CAPSET_ID: u64 = 0x0001;
pub const VIRTGPU_CONTEXT_PARAM_NUM_RINGS: u64 = 0x0002;
pub const VIRTGPU_CONTEXT_PARAM_POLL_RINGS_MASK: u64 = 0x0003;
pub const VIRTGPU_CONTEXT_PARAM_DEBUG_NAME: u64 = 0x0004;

pub const VIRTGPU_DRM_CAPSET_VIRGL: u32 = 1;
pub const VIRTGPU_DRM_CAPSET_VIRGL2: u32 = 2;

pub const IOCTL_VIRTGPU_MAP: u32 = ioc(DIR_READ_WRITE, 0x41, 16);
pub const IOCTL_VIRTGPU_EXECBUFFER: u32 = ioc(DIR_READ_WRITE, 0x42, 64);
pub const IOCTL_VIRTGPU_GETPARAM: u32 = ioc(DIR_READ_WRITE, 0x43, 16);
pub const IOCTL_VIRTGPU_RESOURCE_CREATE: u32 = ioc(DIR_READ_WRITE, 0x44, 56);
pub const IOCTL_VIRTGPU_RESOURCE_INFO: u32 = ioc(DIR_READ_WRITE, 0x45, 16);
pub const IOCTL_VIRTGPU_TRANSFER_FROM_HOST: u32 = ioc(DIR_READ_WRITE, 0x46, 44);
pub const IOCTL_VIRTGPU_TRANSFER_TO_HOST: u32 = ioc(DIR_READ_WRITE, 0x47, 44);
pub const IOCTL_VIRTGPU_WAIT: u32 = ioc(DIR_READ_WRITE, 0x48, 8);
pub const IOCTL_VIRTGPU_GET_CAPS: u32 = ioc(DIR_READ_WRITE, 0x49, 24);
pub const IOCTL_VIRTGPU_RESOURCE_CREATE_BLOB: u32 = ioc(DIR_READ_WRITE, 0x4a, 48);
pub const IOCTL_VIRTGPU_CONTEXT_INIT: u32 = ioc(DIR_READ_WRITE, 0x4b, 16);

/// `SYNC_IOC_MERGE` (`_IOWR('>', 3, struct sync_merge_data)`), size 48.
pub const SYNC_IOC_MERGE: u32 = (3 << 30) | (48 << 16) | ((b'>' as u32) << 8) | 3;
/// `SYNC_IOC_FILE_INFO` (`_IOWR('>', 4, struct sync_file_info)`), size 56.
pub const SYNC_IOC_FILE_INFO: u32 = (3 << 30) | (56 << 16) | ((b'>' as u32) << 8) | 4;
