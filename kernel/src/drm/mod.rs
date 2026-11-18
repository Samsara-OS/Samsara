// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! DRM device, `/dev/dri/card0`.
//!
//! Linux card UAPI (numbers from `abi::drm`), single-master, GEM for dumb
//! buffers only, KMS over the QEMU stdvga scanout (`io::bochs` DISPI
//! registers). Differences from a full Linux DRM:
//!
//! - the client is the task, not the open file description: a second `open`
//!   shares the handle namespace. Fine here — everything is single-server
//!   workloads (X, a compositor), so the distinction never shows. Client
//!   state dies with the task (`task_exit`, from descriptor cleanup), which
//!   is also how Linux releases per-file state.
//! - master: at most one task holds it, claimed with `SET_MASTER`; others
//!   get `EACCES` until the holder dies or drops.
//! - GEM handles live in a per-task namespace, like Linux's per-file one.
//! - the scanout pool IS the stdvga aperture: the controller only scans out
//!   of that BAR, so dumb buffers are allocated there. The boot framebuffer
//!   keeps `[0, pitch * height)`; dumb buffers go above it, so fbdev and
//!   DRM never fight over bytes.

use crate::abi::drm as uapi;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use crate::sync::Spinlock;
use driver_common::{FsError, NodeKind, Vnode, VnodeRef};

const PAGE: u64 = 4096;
/// pool cap when the BAR is generous; the boot fb comes off the aperture
/// first, whatever remains up to this is the pool
const POOL_DESIRED: u64 = 16 * 1024 * 1024;

const DRIVER_NAME: &[u8] = b"samsara-drm";
const DRIVER_DATE: &[u8] = b"20261027";
const DRIVER_DESC: &[u8] = b"Samsara KMS (Bochs stdvga)";

/// one CRTC, one encoder, one connector, ids fixed at 1: the stdvga is a
/// single fixed-function display pipe
const CRTC_ID: u32 = 1;
const ENCODER_ID: u32 = 1;
const CONNECTOR_ID: u32 = 1;

fn align_up(v: u64, a: u64) -> u64 {
    (v + a - 1) & !(a - 1)
}

// ioctl args arrive as kernel-side byte buffers sized by the `_IOC` word.
// reads and writes both validate the length, so a handler never scribbles
// past its argument.

fn read_arg<T: Copy>(data: &[u8]) -> Result<T, FsError> {
    if data.len() != core::mem::size_of::<T>() {
        return Err(FsError::Invalid);
    }
    Ok(unsafe { core::ptr::read_unaligned(data.as_ptr() as *const T) })
}

fn write_arg<T: Copy>(data: &mut [u8], value: &T) {
    if data.len() != core::mem::size_of::<T>() {
        return;
    }
    let bytes = unsafe {
        core::slice::from_raw_parts(value as *const T as *const u8, core::mem::size_of::<T>())
    };
    data.copy_from_slice(bytes);
}

/// string field `(len, ptr)` into caller memory. len always comes back with
/// the real length; the copy truncates to the caller's capacity.
fn copy_string(field_len: &mut usize, ptr: u64, string: &[u8], capacity: usize) {
    *field_len = string.len();
    if ptr == 0 || capacity == 0 {
        return;
    }
    let n = capacity.min(string.len());
    if let Some(user) = unsafe { crate::abi::user_ptr_bytes(ptr, n as u64) } {
        user.copy_from_slice(&string[..n]);
    }
}

/// id array field: count in the arg, array behind a caller pointer. copies
/// `min(count, total)` entries but always reports the total in the count
/// field, which is what makes the standard two-pass protocol work. returns
/// the total.
fn copy_ids(count_field: &mut u32, ptr: u64, ids: impl ExactSizeIterator<Item = u32>) -> u32 {
    let total = ids.len() as u32;
    // caller's count is the capacity; save it before overwriting
    let capacity = *count_field as usize;
    *count_field = total;
    if ptr == 0 {
        return total;
    }
    for (i, id) in ids.enumerate() {
        if i >= capacity {
            break;
        }
        if let Some(b) = unsafe { crate::abi::user_ptr_bytes(ptr + i as u64 * 4, 4) } {
            b.copy_from_slice(&id.to_le_bytes());
        }
    }
    total
}

/// same shape for mode arrays (drm_mode_modeinfo-sized entries)
fn copy_modes(count_field: &mut u32, ptr: u64, modes: &[uapi::DrmModeModeInfo]) -> u32 {
    let total = modes.len() as u32;
    let capacity = *count_field as usize;
    *count_field = total;
    if ptr == 0 {
        return total;
    }
    let entry = core::mem::size_of::<uapi::DrmModeModeInfo>() as u64;
    for (i, m) in modes.iter().enumerate() {
        if i >= capacity {
            break;
        }
        let bytes = unsafe {
            core::slice::from_raw_parts(m as *const _ as *const u8, core::mem::size_of::<uapi::DrmModeModeInfo>())
        };
        if let Some(user) = unsafe { crate::abi::user_ptr_bytes(ptr + i as u64 * entry, entry) } {
            user.copy_from_slice(bytes);
        }
    }
    total
}

/// gem object: page-aligned pool range, indexed by slot id
#[derive(Clone, Copy, Debug)]
pub struct GemObject {
    /// byte offset of the object's first page within the pool
    pub offset: u64,
    /// allocated size, page-rounded; also the bound on the object's `mmap`,
    /// not the caller's geometry
    pub size: u64,
}

/// unallocated pool chunk, sorted by offset so coalescing on free is a
/// neighbor lookup
struct FreeRange {
    offset: u64,
    size: u64,
}

struct Client {
    next_handle: u32,
    magic: u32,
    handles: BTreeMap<u32, usize>, // handle -> object slot
}

/// dumb buffer bound to a geometry and pixel format. owned by the task that
/// created it; task exit takes the fb along, roughly a drm_file teardown.
#[derive(Clone, Copy)]
struct Framebuffer {
    owner: usize,
    object: usize,
    width: u32,
    height: u32,
    pitch: u32,
    bpp: u32,
    depth: u32,
    format: u32,
}

struct Device {
    pool_base: u64,
    pool_len: u64,
    pool_top: u64, // bump frontier for fresh allocations
    free: BTreeMap<u64, FreeRange>,
    objects: BTreeMap<usize, GemObject>,
    next_object: usize,
    clients: BTreeMap<usize, Client>,
    master: Option<usize>,
    next_magic: u32,
    unique: Vec<u8>,
    framebuffers: BTreeMap<u32, Framebuffer>,
    next_fb: u32,
    /// the one mode the connector advertises, from the boot geometry
    mode: uapi::DrmModeModeInfo,
    /// bpp of the boot scanout; scanout-capable fbs must match it, the
    /// controller's bpp register stays as bochs programmed it
    boot_bpp: u32,
    /// boot-fb bytes, for the capacity check on scanout programming
    boot_bytes: u64,
    crtc_fb: Option<u32>,
    crtc_owner: usize,
}

impl Device {
    #[allow(clippy::too_many_arguments)]
    fn new(
        pool_base: u64,
        pool_len: u64,
        unique: Vec<u8>,
        mode: uapi::DrmModeModeInfo,
        boot_bpp: u32,
        boot_bytes: u64,
    ) -> Self {
        Device {
            pool_base,
            pool_len,
            pool_top: PAGE, // offset 0 stays "no object"; MAP_DUMB never answers it
            free: BTreeMap::new(),
            objects: BTreeMap::new(),
            next_object: 0,
            clients: BTreeMap::new(),
            master: None,
            next_magic: 1,
            unique,
            framebuffers: BTreeMap::new(),
            next_fb: 1,
            mode,
            boot_bpp,
            boot_bytes,
            crtc_fb: None,
            crtc_owner: 0,
        }
    }

    fn client(&mut self, task: usize) -> &mut Client {
        self.clients.entry(task).or_insert_with(|| Client {
            next_handle: 1,
            magic: 0,
            handles: BTreeMap::new(),
        })
    }

    fn is_master(&self, task: usize) -> bool {
        self.master == Some(task)
    }

    fn object_of(&self, task: usize, handle: u32) -> Option<usize> {
        self.clients.get(&task)?.handles.get(&handle).copied()
    }

    /// handle + fb references; zero of both frees the object and returns its
    /// pool range to the free map
    fn object_refs(&self, object: usize) -> u32 {
        let mut refs = 0;
        for c in self.clients.values() {
            refs += c.handles.values().filter(|v| **v == object).count() as u32;
        }
        refs += self
            .framebuffers
            .values()
            .filter(|f| f.object == object)
            .count() as u32;
        refs
    }

    fn release_object(&mut self, object: usize) {
        if self.object_refs(object) > 0 {
            return;
        }
        let obj = self.objects.remove(&object);
        if let Some(obj) = obj {
            self.free_range(obj.offset, obj.size);
        }
    }

    fn free_range(&mut self, offset: u64, size: u64) {
        let mut start = offset;
        let mut len = size;
        // lower neighbor ends exactly at our start
        let lo = self
            .free
            .range(..start)
            .next_back()
            .filter(|(_, r)| r.offset + r.size == start)
            .map(|(o, _)| *o);
        if let Some(lo) = lo {
            let r = self.free.remove(&lo).expect("entry present");
            start = r.offset;
            len += r.size;
        }
        // upper neighbor starts exactly at our end
        let up = self
            .free
            .range((start + len)..)
            .next()
            .filter(|(o, _)| **o == start + len)
            .map(|(o, _)| *o);
        if let Some(up) = up {
            let r = self.free.remove(&up).expect("entry present");
            len += r.size;
        }
        self.free.insert(start, FreeRange { offset: start, size: len });
    }

    /// first-fit from the coalesced free map, else bump. page-aligned
    fn alloc_range(&mut self, size: u64) -> Option<u64> {
        let size = align_up(size, PAGE);
        let hit = self
            .free
            .iter()
            .find(|(_, r)| r.size >= size)
            .map(|(o, r)| (*o, r.size));
        if let Some((offset, available)) = hit {
            self.free.remove(&offset).expect("entry present");
            if available > size {
                self.free.insert(
                    offset + size,
                    FreeRange { offset: offset + size, size: available - size },
                );
            }
            return Some(offset);
        }
        if self.pool_top + size <= self.pool_len {
            let offset = self.pool_top;
            self.pool_top += size;
            return Some(offset);
        }
        None
    }

    fn new_object(&mut self, offset: u64, size: u64) -> usize {
        let id = self.next_object;
        self.next_object += 1;
        self.objects.insert(id, GemObject { offset, size });
        id
    }
}

static DEVICE: Spinlock<Option<Device>> = Spinlock::new(None);

fn with_device<T>(f: impl FnOnce(&mut Device) -> Result<T, FsError>) -> Result<T, FsError> {
    let mut guard = DEVICE.lock();
    match guard.as_mut() {
        Some(d) => f(d),
        None => Err(FsError::NotSupported),
    }
}

/// boot init: carve the pool from the stdvga aperture above the boot
/// scanout, publish `/dev/dri/card0` under a `dri` subdir
pub fn init() {
    if !crate::framebuffer::active() {
        return;
    }
    let Some(dev) = crate::io::pci::find_device(0x1234, 0x1111) else {
        return;
    };
    let lfb = dev.bar[0] & !0xF;
    let bar_size = dev.bar_size[0];
    if lfb == 0 || bar_size == 0 {
        return;
    }
    let g = crate::framebuffer::get().expect("framebuffer").geometry();
    let boot_bytes = align_up(g.pitch as u64 * g.height as u64, PAGE);
    let pool_start = align_up(lfb + boot_bytes, PAGE);
    let aperture_end = lfb + align_up(bar_size, PAGE);
    if pool_start >= aperture_end {
        crate::log::kwarn!("drm: no aperture left above the boot framebuffer for a GEM pool");
        return;
    }
    let pool_len = (aperture_end - pool_start).min(POOL_DESIRED);
    // registers GEM pool coordinates for mmap; without this
    // sys_device_mmap refuses every pool address (EPERM)
    crate::memory::user_map::register_device_region(pool_start, pool_len);
    let a = dev.addr;
    let unique = alloc::format!("pci:{:04x}:{:02x}:{:02x}.{}", a.bus, a.device, a.function, 0);
    let mode = mode_from_geometry(g.width as u32, g.height as u32);
    DEVICE.lock().replace(Device::new(
        pool_start,
        pool_len,
        unique.into_bytes(),
        mode,
        g.bpp as u32,
        boot_bytes,
    ));

    let node: VnodeRef = alloc::sync::Arc::new(CardNode);
    let dir = alloc::sync::Arc::new(crate::vfs::devfs::DevSubdir::new("dri"));
    dir.insert("card0", node);
    if let Err(e) = crate::vfs::devfs::register_subdir("dri", dir) {
        crate::log::kwarn!("drm: registering /dev/dri failed: {:?}", e);
        return;
    }
    crate::log::kinfo!(
        "drm: card0 online, {} KiB GEM pool at {:#x} (aperture {:#x}..{:#x})",
        pool_len / 1024,
        pool_start,
        lfb,
        aperture_end
    );
}

/// task going away: drop its handle namespace and free the master slot if
/// it held one. called from descriptor-table teardown
pub fn task_exit(task: usize) {
    let _ = with_device(|d| {
        d.clients.remove(&task);
        for fb_id in d
            .framebuffers
            .iter()
            .filter(|(_, f)| f.owner == task)
            .map(|(id, _)| *id)
            .collect::<Vec<_>>()
        {
            let fb = d.framebuffers.remove(&fb_id).expect("removed fb");
            if d.crtc_fb == Some(fb_id) {
                scanout_off(d);
            }
            d.release_object(fb.object);
        }
        if d.master == Some(task) {
            d.master = None;
        }
        Ok(())
    });
}

/// hand the pipe back to fbdev; used when the scanout's fb is removed or
/// its owner exits
fn scanout_off(d: &mut Device) {
    crate::io::bochs::scanout_restore();
    d.crtc_fb = None;
    d.crtc_owner = 0;
}

fn version_arg(data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmVersion>(data)?;
    v.major = 1;
    v.minor = 0;
    v.patchlevel = 0;
    let name_cap = v.name_len as usize;
    let date_cap = v.date_len as usize;
    let desc_cap = v.desc_len as usize;
    copy_string(&mut v.name_len, v.name_ptr, DRIVER_NAME, name_cap);
    copy_string(&mut v.date_len, v.date_ptr, DRIVER_DATE, date_cap);
    copy_string(&mut v.desc_len, v.desc_ptr, DRIVER_DESC, desc_cap);
    write_arg(data, &v);
    Ok(())
}

fn unique_arg(device: &mut Device, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmUnique>(data)?;
    let cap = v.unique_len as usize;
    copy_string(&mut v.unique_len, v.unique_ptr, &device.unique, cap);
    write_arg(data, &v);
    Ok(())
}

/// unknown GET_CAP ids are EINVAL, like drm_getcap's default case
fn get_cap_arg(data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmGetCap>(data)?;
    v.value = match v.capability {
        uapi::CAP_DUMB_BUFFER => 1,
        uapi::CAP_DUMB_PREFERRED_DEPTH => 32,
        uapi::CAP_DUMB_PREFER_SHADOW => 0,
        uapi::CAP_CURSOR_WIDTH | uapi::CAP_CURSOR_HEIGHT => 64,
        _ => return Err(FsError::Invalid),
    };
    write_arg(data, &v);
    Ok(())
}

/// unimplemented client caps: 0 (the "unset" ask) is fine, anything else is
/// EINVAL, matching Linux's rejection of caps it can't honor
fn set_client_cap_arg(data: &mut [u8]) -> Result<(), FsError> {
    let v = read_arg::<uapi::DrmSetClientCap>(data)?;
    match v.capability {
        uapi::CLIENT_CAP_STEREO_3D | uapi::CLIENT_CAP_UNIVERSAL_PLANES
        | uapi::CLIENT_CAP_ATOMIC => {
            if v.value == 0 {
                Ok(())
            } else {
                Err(FsError::Invalid)
            }
        }
        _ => Err(FsError::Invalid),
    }
}

fn create_dumb(d: &mut Device, task: usize, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeCreateDumb>(data)?;
    if v.flags != 0 {
        return Err(FsError::Invalid);
    }
    // whole pixels only, and the buffer must fit the pool
    if v.width == 0 || v.height == 0 || v.bpp % 8 != 0 || v.bpp < 8 || v.bpp > 32 {
        return Err(FsError::Invalid);
    }
    let pitch = align_up(v.width as u64 * (v.bpp as u64 / 8), 64);
    let size = align_up(pitch * v.height as u64, PAGE);
    if size > d.pool_len {
        return Err(FsError::Invalid);
    }
    let offset = d.alloc_range(size).ok_or(FsError::OutOfSpace)?;
    let object = d.new_object(offset, size);
    let c = d.client(task);
    let handle = c.next_handle;
    c.next_handle += 1;
    c.handles.insert(handle, object);
    v.handle = handle;
    v.pitch = pitch as u32;
    v.size = size;
    write_arg(data, &v);
    Ok(())
}

fn gem_close(d: &mut Device, task: usize, handle: u32) -> Result<(), FsError> {
    let object = d
        .object_of(task, handle)
        .ok_or(FsError::Invalid)?;
    d.clients.get_mut(&task).unwrap().handles.remove(&handle);
    d.release_object(object);
    Ok(())
}

fn map_dumb(d: &mut Device, task: usize, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeMapDumb>(data)?;
    let object = d.object_of(task, v.handle).ok_or(FsError::Invalid)?;
    v.offset = d.objects[&object].offset;
    write_arg(data, &v);
    Ok(())
}

/// the one advertised mode, from the boot geometry. DISPI ignores sync
/// timings — the register interface is only xres/yres/bpp/virtual — so the
/// fields modesetting programs derive refresh rates from are arithmetic,
/// not probed hardware truth
pub fn mode_from_geometry(width: u32, height: u32) -> uapi::DrmModeModeInfo {
    let htotal = width + 160;
    let vtotal = height + 38;
    let clock = htotal * vtotal * 60 / 1000;
    let mut name = [0u8; 32];
    let label = alloc::format!("{}x{}", width, height);
    let bytes = label.as_bytes();
    let n = bytes.len().min(name.len());
    name[..n].copy_from_slice(&bytes[..n]);
    uapi::DrmModeModeInfo {
        clock,
        hdisplay: width as u16,
        hsync_start: (width + 8) as u16,
        hsync_end: (width + 8 + 56) as u16,
        htotal: htotal as u16,
        hskew: 0,
        vdisplay: height as u16,
        vsync_start: (height + 3) as u16,
        vsync_end: (height + 3 + 6) as u16,
        vtotal: vtotal as u16,
        vscan: 0,
        vrefresh: 60,
        flags: uapi::MODE_FLAG_PHSYNC | uapi::MODE_FLAG_PVSYNC,
        mode_type: uapi::MODE_TYPE_PREFERRED | uapi::MODE_TYPE_DRIVER,
        name,
    }
}

fn get_resources(d: &mut Device, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeCardRes>(data)?;
    copy_ids(&mut v.count_fbs, v.fb_id_ptr, d.framebuffers.keys().copied());
    copy_ids(&mut v.count_crtcs, v.crtc_id_ptr, [CRTC_ID].into_iter());
    copy_ids(
        &mut v.count_connectors,
        v.connector_id_ptr,
        [CONNECTOR_ID].into_iter(),
    );
    copy_ids(
        &mut v.count_encoders,
        v.encoder_id_ptr,
        [ENCODER_ID].into_iter(),
    );
    v.min_width = d.mode.hdisplay as u32;
    v.max_width = d.mode.hdisplay as u32;
    v.min_height = d.mode.vdisplay as u32;
    v.max_height = d.mode.vdisplay as u32;
    // drm_mode_getresources succeeds even when over-asked
    write_arg(data, &v);
    Ok(())
}

fn get_crtc(d: &mut Device, v: &mut uapi::DrmModeCrtc) -> Result<(), FsError> {
    if v.crtc_id != CRTC_ID {
        return Err(FsError::NotFound);
    }
    copy_ids(&mut v.count_connectors, v.set_connectors_ptr, [CONNECTOR_ID].into_iter());
    v.fb_id = d.crtc_fb.unwrap_or(0);
    v.x = 0;
    v.y = 0;
    v.gamma_size = 0;
    v.mode_valid = 1;
    v.mode = d.mode;
    Ok(())
}

/// program the scanout for SETCRTC: every geometry the DISPI registers
/// accept has already been checked, only the register writes are left.
/// returns the new scan coverage for the log line.
fn scanout_program(d: &Device, fb: &Framebuffer, object: usize) -> Result<usize, FsError> {
    let obj = d.objects[&object];
    let pitch = fb.pitch;
    if obj.offset % pitch as u64 != 0 {
        // one global virtual width: the object's start must sit on a
        // scanline boundary of that stride
        return Err(FsError::Invalid);
    }
    let y_rows = (obj.offset / pitch as u64) as u16;
    let virt_px = pitch / (fb.bpp / 8);
    let virt_height = y_rows + fb.height as u16;
    if (virt_height as u64) * pitch as u64 > d.boot_bytes + d.pool_len {
        return Err(FsError::Invalid);
    }
    crate::io::bochs::scanout_program(virt_px as u16, virt_height, y_rows);
    Ok(virt_height as usize)
}

fn set_crtc(d: &mut Device, task: usize, v: &mut uapi::DrmModeCrtc) -> Result<(), FsError> {
    if v.crtc_id != CRTC_ID {
        return Err(FsError::NotFound);
    }
    if !d.is_master(task) {
        // modesetting is a master privilege, as in linux
        return Err(FsError::AccessDenied);
    }
    if v.count_connectors > 0 {
        // the list must name our sole connector first
        let n = v.count_connectors.min(4) as u64 * 4;
        let listed = unsafe { crate::abi::user_ptr_bytes(v.set_connectors_ptr, n) };
        let first = listed
            .and_then(|b| b.first_chunk::<4>())
            .map(|c| u32::from_le_bytes(*c));
        if first != Some(CONNECTOR_ID) {
            return Err(FsError::Invalid);
        }
    }
    if v.x != 0 || v.y != 0 {
        // no panning: the mode is exactly the fb size
        return Err(FsError::Invalid);
    }
    if v.fb_id == 0 {
        // legacy SETCRTC disable: pipe off, back to fbdev, master untouched
        scanout_off(d);
        return Ok(());
    }
    let fb = d.framebuffers.get(&v.fb_id).ok_or(FsError::NotFound)?;
    if fb.bpp != d.boot_bpp {
        // the depth register stays as bochs programmed it; another depth
        // scans out garbage
        return Err(FsError::Invalid);
    }
    if (fb.width, fb.height) < (d.mode.hdisplay as u32, d.mode.vdisplay as u32) {
        return Err(FsError::Invalid);
    }
    if v.mode_valid != 0 && !modes_equal(&v.mode, &d.mode) {
        return Err(FsError::Invalid);
    }
    let object = fb.object;
    let fb_id = v.fb_id;
    scanout_program(d, &d.framebuffers[&fb_id], object)?;
    d.crtc_fb = Some(fb_id);
    d.crtc_owner = task;
    crate::framebuffer::fb_taker_take(task);
    Ok(())
}

fn modes_equal(a: &uapi::DrmModeModeInfo, b: &uapi::DrmModeModeInfo) -> bool {
    let ab = unsafe {
        core::slice::from_raw_parts(a as *const _ as *const u8, core::mem::size_of::<uapi::DrmModeModeInfo>())
    };
    let bb = unsafe {
        core::slice::from_raw_parts(b as *const _ as *const u8, core::mem::size_of::<uapi::DrmModeModeInfo>())
    };
    ab == bb
}

fn get_encoder(_d: &mut Device, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeGetEncoder>(data)?;
    if v.encoder_id != ENCODER_ID {
        return Err(FsError::NotFound);
    }
    v.encoder_type = uapi::ENCODER_VIRTUAL;
    v.crtc_id = CRTC_ID;
    v.possible_crtcs = 1;
    v.possible_clones = 0;
    write_arg(data, &v);
    Ok(())
}

fn get_connector(d: &mut Device, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeGetConnector>(data)?;
    if v.connector_id != CONNECTOR_ID {
        return Err(FsError::NotFound);
    }
    copy_ids(&mut v.count_encoders, v.encoders_ptr, [ENCODER_ID].into_iter());
    copy_modes(&mut v.count_modes, v.modes_ptr, &[d.mode]);
    // property enums later, when something needs them
    v.count_props = 0;
    v.encoder_id = ENCODER_ID;
    v.connector_type = uapi::CONNECTOR_VIRTUAL;
    v.connector_type_id = 1;
    v.connection = uapi::CONNECTOR_CONNECTED;
    v.mm_width = 0;
    v.mm_height = 0;
    v.subpixel = uapi::SUBPIXEL_UNKNOWN;
    write_arg(data, &v);
    Ok(())
}

/// legacy ADD_FB depth/bpp -> fourcc: depth 24 XRGB, depth 32 ARGB,
/// 16-bpp RGB565
fn legacy_format(depth: u32, bpp: u32) -> Option<(u32, u32)> {
    match (depth, bpp) {
        (24, 32) => Some((24, uapi::FORMAT_XRGB8888)),
        (32, 32) => Some((32, uapi::FORMAT_ARGB8888)),
        (15, 16) => Some((15, uapi::FORMAT_RGB565)),
        (16, 16) => Some((16, uapi::FORMAT_RGB565)),
        _ => None,
    }
}

/// register an fb over an owned handle: geometry checked against the
/// object, id handed out, owner recorded
fn create_fb(
    d: &mut Device,
    task: usize,
    width: u32,
    height: u32,
    pitch: u32,
    bpp: u32,
    depth: u32,
    format: u32,
    handle: u32,
) -> Result<u32, FsError> {
    if width == 0 || height == 0 || handle == 0 {
        return Err(FsError::Invalid);
    }
    let object = d.object_of(task, handle).ok_or(FsError::AccessDenied)?;
    let obj = d.objects[&object];
    if (pitch as u64) * height as u64 > obj.size {
        return Err(FsError::Invalid);
    }
    if (width as u64) * (bpp as u64 / 8) > pitch as u64 {
        return Err(FsError::Invalid);
    }
    let id = d.next_fb;
    d.next_fb += 1;
    d.framebuffers.insert(
        id,
        Framebuffer {
            owner: task,
            object,
            width,
            height,
            pitch,
            bpp,
            depth,
            format,
        },
    );
    Ok(id)
}

/// legacy ADD_FB: bpp + depth together pick the format, the 32-bit entries
/// being XRGB for depth 24 and ARGB for depth 32
fn add_fb(d: &mut Device, task: usize, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeFbCmd>(data)?;
    if v.fb_id != 0 {
        return Err(FsError::Invalid);
    }
    let (depth, format) = legacy_format(v.depth, v.bpp).ok_or(FsError::Invalid)?;
    let id = create_fb(
        d, task, v.width, v.height, v.pitch, v.bpp, depth, format, v.handle,
    )?;
    v.fb_id = id;
    write_arg(data, &v);
    Ok(())
}

fn add_fb2(d: &mut Device, task: usize, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeFbCmd2>(data)?;
    if v.fb_id != 0 {
        return Err(FsError::Invalid);
    }
    // one plane only; no planar formats on this card
    if v.handles[1..].iter().any(|h| *h != 0)
        || v.pitches[1..].iter().any(|p| *p != 0)
        || v.offsets[1..].iter().any(|o| *o != 0)
    {
        return Err(FsError::Invalid);
    }
    if v.offsets[0] != 0 {
        // objects map from their first byte; a sub-offset has nowhere to
        // come from
        return Err(FsError::Invalid);
    }
    let (bpp, depth) = match v.pixel_format {
        uapi::FORMAT_XRGB8888 => (32, 24),
        uapi::FORMAT_ARGB8888 => (32, 32),
        uapi::FORMAT_RGB565 => (16, 16),
        _ => return Err(FsError::Invalid),
    };
    let id = create_fb(
        d,
        task,
        v.width,
        v.height,
        v.pitches[0],
        bpp,
        depth,
        v.pixel_format,
        v.handles[0],
    )?;
    v.fb_id = id;
    write_arg(data, &v);
    Ok(())
}

/// GET_FB (legacy) and GET_FB2 (fourcc): format fields from the fb's
/// record, and the caller gets a handle to the object, created in its
/// namespace if needed — exactly what linux's GETFB path does for a client
/// that never touched the buffer
fn get_fb(d: &mut Device, task: usize, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeFbCmd>(data)?;
    let id = v.fb_id;
    if id == 0 {
        return Err(FsError::NotFound);
    }
    let fb = d.framebuffers.get(&id).cloned().ok_or(FsError::NotFound)?;
    let handle = ensure_handle(d, task, fb.object).ok_or(FsError::Invalid)?;
    v.width = fb.width;
    v.height = fb.height;
    v.pitch = fb.pitch;
    v.bpp = fb.bpp;
    v.depth = fb.depth;
    v.handle = handle;
    write_arg(data, &v);
    Ok(())
}

fn get_fb2(d: &mut Device, task: usize, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeFbCmd2>(data)?;
    let id = v.fb_id;
    if id == 0 {
        return Err(FsError::NotFound);
    }
    let fb = d.framebuffers.get(&id).cloned().ok_or(FsError::NotFound)?;
    v.width = fb.width;
    v.height = fb.height;
    v.pixel_format = fb.format;
    v.flags = 0;
    let handle = ensure_handle(d, task, fb.object).ok_or(FsError::Invalid)?;
    v.handles[0] = handle;
    v.pitches[0] = fb.pitch;
    v.offsets[0] = 0;
    v.modifier[0] = uapi::MOD_LINEAR;
    write_arg(data, &v);
    Ok(())
}

fn ensure_handle(d: &mut Device, task: usize, object: usize) -> Option<u32> {
    if let Some(c) = d.clients.get(&task) {
        if let Some(h) = c.handles.iter().find(|(_, o)| **o == object).map(|(h, _)| *h) {
            return Some(h);
        }
    }
    let c = d.client(task);
    let h = c.next_handle;
    c.next_handle += 1;
    c.handles.insert(h, object);
    Some(h)
}

fn rm_fb(d: &mut Device, data: &mut [u8]) -> Result<(), FsError> {
    let id = read_arg::<u32>(data)?;
    if !d.framebuffers.contains_key(&id) {
        return Err(FsError::NotFound);
    }
    if d.crtc_fb == Some(id) {
        scanout_off(d);
    }
    let fb = d.framebuffers.remove(&id).expect("checked above");
    d.release_object(fb.object);
    Ok(())
}

/// nothing to flush on this hardware: the cpu wrote the scanout bytes
/// straight into the aperture (uncached), so the pipe is always current.
/// still validates the fb id like the real ioctl
fn dirty_fb(d: &mut Device, data: &mut [u8]) -> Result<(), FsError> {
    let v = read_arg::<uapi::DrmModeFbDirtyCmd>(data)?;
    if v.fb_id != 0 && !d.framebuffers.contains_key(&v.fb_id) {
        return Err(FsError::NotFound);
    }
    Ok(())
}

impl Vnode for CardNode {
    fn kind(&self) -> NodeKind {
        NodeKind::CharDevice
    }

    fn mode(&self) -> u32 {
        0o666
    }

    fn readable_now(&self) -> bool {
        false
    }

    /// not a data source; only the ioctls mean anything
    fn poll_events(&self, interest: u16) -> u16 {
        interest & driver_common::POLLOUT
    }

    fn ioctl_as(&self, task: usize, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        match cmd {
            uapi::IOCTL_VERSION => version_arg(data),
            uapi::IOCTL_GET_UNIQUE => {
                with_device(|d| unique_arg(d, data))
            }
            uapi::IOCTL_SET_VERSION => Ok(()),
            uapi::IOCTL_GET_CAP => get_cap_arg(data),
            uapi::IOCTL_SET_CLIENT_CAP => set_client_cap_arg(data),
            uapi::IOCTL_GET_MAGIC => {
                let mut v = read_arg::<uapi::DrmAuth>(data)?;
                v.magic = with_device(|d| {
                    let magic = d.next_magic;
                    d.next_magic += 1;
                    d.client(task).magic = magic;
                    Ok(magic)
                })?;
                write_arg(data, &v);
                Ok(())
            }
            uapi::IOCTL_AUTH_MAGIC => {
                read_arg::<uapi::DrmAuth>(data)?;
                with_device(|d| {
                    if !d.is_master(task) {
                        return Err(FsError::AccessDenied);
                    }
                    Ok(())
                })
            }
            uapi::IOCTL_SET_MASTER => with_device(|d| match d.master {
                Some(t) if t == task => Ok(()),
                Some(_) => Err(FsError::AccessDenied),
                None => {
                    d.master = Some(task);
                    Ok(())
                }
            }),
            uapi::IOCTL_DROP_MASTER => with_device(|d| {
                if !d.is_master(task) {
                    return Err(FsError::AccessDenied);
                }
                d.master = None;
                Ok(())
            }),
            uapi::IOCTL_GEM_CLOSE => {
                let v = read_arg::<uapi::DrmGemClose>(data)?;
                with_device(|d| gem_close(d, task, v.handle))
            }
            uapi::IOCTL_MODE_CREATE_DUMB => {
                with_device(|d| create_dumb(d, task, data))
            }
            uapi::IOCTL_MODE_MAP_DUMB => {
                with_device(|d| map_dumb(d, task, data))
            }
            uapi::IOCTL_MODE_DESTROY_DUMB => {
                let v = read_arg::<uapi::DrmModeDestroyDumb>(data)?;
                with_device(|d| gem_close(d, task, v.handle))
            }
            uapi::IOCTL_MODE_GETRESOURCES => {
                with_device(|d| get_resources(d, data))
            }
            uapi::IOCTL_MODE_GETCRTC => {
                let mut v = read_arg::<uapi::DrmModeCrtc>(data)?;
                with_device(|d| get_crtc(d, &mut v))?;
                write_arg(data, &v);
                Ok(())
            }
            uapi::IOCTL_MODE_SETCRTC => {
                let mut v = read_arg::<uapi::DrmModeCrtc>(data)?;
                with_device(|d| set_crtc(d, task, &mut v))?;
                write_arg(data, &v);
                Ok(())
            }
            uapi::IOCTL_MODE_GETENCODER => {
                with_device(|d| get_encoder(d, data))
            }
            uapi::IOCTL_MODE_GETCONNECTOR => {
                with_device(|d| get_connector(d, data))
            }
            uapi::IOCTL_MODE_GETFB => {
                with_device(|d| get_fb(d, task, data))
            }
            uapi::IOCTL_MODE_ADDFB => {
                with_device(|d| add_fb(d, task, data))
            }
            uapi::IOCTL_MODE_ADDFB2 => {
                with_device(|d| add_fb2(d, task, data))
            }
            uapi::IOCTL_MODE_GETFB2 => {
                with_device(|d| get_fb2(d, task, data))
            }
            uapi::IOCTL_MODE_RMFB => {
                with_device(|d| rm_fb(d, data))
            }
            uapi::IOCTL_MODE_DIRTYFB => {
                with_device(|d| dirty_fb(d, data))
            }
            _ => Err(FsError::NotSupported),
        }
    }

    /// gem map: `offset` is what MAP_DUMB reported, the object's offset in
    /// the pool. the returned range makes the caller's `offset + len <=
    /// base_len` check equal the object's own bounds, so maps can't run
    /// into neighboring objects
    fn mmap_phys_for(&self, task: usize, offset: u64) -> Option<(u64, u64)> {
        with_device(|d| {
            let mut found = None;
            if let Some(c) = d.clients.get(&task) {
                for object in c.handles.values() {
                    if d.objects[object].offset == offset {
                        found = Some(*object);
                    }
                }
            }
            let object = found.ok_or(FsError::AccessDenied)?;
            let obj = d.objects[&object];
            let phys = d.pool_base + obj.offset;
            Ok((phys - offset, offset + obj.size))
        })
        .ok()
    }
}

/// the `/dev/dri/card0` node; stateless, everything happens in `ioctl_as`
struct CardNode;