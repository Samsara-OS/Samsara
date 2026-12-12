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
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use crate::sync::Spinlock;
use driver_common::{FsError, NodeKind, Vnode, VnodeRef};

const PAGE: u64 = 4096;
/// pool cap when the BAR is generous; the boot fb comes off the aperture
/// first, whatever remains up to this is the pool
const POOL_DESIRED: u64 = 16 * 1024 * 1024;

const DRIVER_NAME: &[u8] = b"samsara-drm";
const DRIVER_DATE: &[u8] = b"20261205";
const DRIVER_DESC: &[u8] = b"Samsara KMS (Bochs stdvga)";

/// one CRTC, one encoder, one connector, one primary plane.  KMS object ids
/// are unique across types (an atomic request names its objects by id alone),
/// so the single fixed-function pipe gets four distinct ids.
const CRTC_ID: u32 = 1;
const ENCODER_ID: u32 = 2;
const CONNECTOR_ID: u32 = 3;
const PLANE_ID: u32 = 4;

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
/// 64-bit array field, the values half of `drm_mode_obj_get_properties`.
/// `capacity` is the count the caller passed before it was overwritten.
fn copy_u64_values(capacity: u32, ptr: u64, values: &[u64]) {
    if ptr == 0 {
        return;
    }
    for (i, value) in values.iter().enumerate() {
        if i >= capacity as usize {
            break;
        }
        if let Some(b) = unsafe { crate::abi::user_ptr_bytes(ptr + i as u64 * 8, 8) } {
            b.copy_from_slice(&value.to_le_bytes());
        }
    }
}

/// one `drm_mode_property_enum` record with its name copied into the fixed
/// 32-byte field.
fn property_enum(value: u64, name: &[u8]) -> uapi::DrmModePropertyEnum {
    let mut entry = uapi::DrmModePropertyEnum { value, name: [0u8; 32] };
    let n = name.len().min(entry.name.len());
    entry.name[..n].copy_from_slice(&name[..n]);
    entry
}

/// enum-value array field of GETPROPERTY: count in the arg, records behind a
/// caller pointer, total always reported so the two-pass protocol works.
fn copy_property_enums(
    count_field: &mut u32,
    ptr: u64,
    enums: &[uapi::DrmModePropertyEnum],
) {
    let total = enums.len() as u32;
    let capacity = *count_field as usize;
    *count_field = total;
    if ptr == 0 {
        return;
    }
    let entry = core::mem::size_of::<uapi::DrmModePropertyEnum>() as u64;
    for (i, e) in enums.iter().enumerate() {
        if i >= capacity {
            break;
        }
        let bytes = unsafe {
            core::slice::from_raw_parts(
                e as *const _ as *const u8,
                core::mem::size_of::<uapi::DrmModePropertyEnum>(),
            )
        };
        if let Some(user) = unsafe { crate::abi::user_ptr_bytes(ptr + i as u64 * entry, entry) } {
            user.copy_from_slice(bytes);
        }
    }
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
    /// base of the stdvga linear aperture; scanout offsets are measured from
    /// here, while GEM object offsets are measured from `pool_base`.
    aperture_base: u64,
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
    /// completed KMS events, read back as `struct drm_event*`.
    events: VecDeque<uapi::DrmEventVblank>,
    /// tasks parked in poll() on the card fd.
    waiters: Vec<usize>,
    /// last sequence number reported in a vblank event.
    sequence: u32,
    /// property blobs, currently only mode blobs for atomic commits.
    blobs: BTreeMap<u32, Vec<u8>>,
    next_blob: u32,
}

impl Device {
    #[allow(clippy::too_many_arguments)]
    fn new(
        pool_base: u64,
        aperture_base: u64,
        pool_len: u64,
        unique: Vec<u8>,
        mode: uapi::DrmModeModeInfo,
        boot_bpp: u32,
        boot_bytes: u64,
    ) -> Self {
        Device {
            pool_base,
            aperture_base,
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
            events: VecDeque::new(),
            waiters: Vec::new(),
            sequence: 0,
            blobs: BTreeMap::new(),
            next_blob: 1,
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

    /// claim master for the first task that asks to modeset.  Linux hands
    /// master to the opener of the primary node; here the compositor's fd is
    /// opened by the seat daemon and passed over a unix socket, so the opener
    /// is not the caller we see.  The first privileged request is the point
    /// where libseat would have made this task master, and a second task is
    /// still refused until the holder exits or drops.
    fn acquire_master(&mut self, task: usize) -> Result<(), FsError> {
        match self.master {
            Some(t) if t == task => Ok(()),
            // The seat daemon opens the card and hands the fd over; it may be
            // the recorded master without ever using the device.  Ownership
            // follows the fd to the task that actually modesets, as it would
            // on Linux when the fd changes hands.  A master with live GEM
            // handles or fbs is a real user and keeps the lock.
            Some(t)
                if self
                    .clients
                    .get(&t)
                    .map_or(true, |c| c.handles.is_empty()) =>
            {
                self.master = Some(task);
                Ok(())
            }
            Some(_) => Err(FsError::AccessDenied),
            None => {
                self.master = Some(task);
                Ok(())
            }
        }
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
        lfb,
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
        d.waiters.retain(|t| *t != task);
        Ok(())
    });
}

/// hand the pipe back to fbdev; used when the scanout's fb is removed, the
/// pipe is disabled, or its owner exits.
///
/// Restoring the DISPI registers alone is not enough for a transient client:
/// the text console was detached when the scanout was programmed and would
/// otherwise stay detached, leaving the last compositor frame frozen on a
/// display nobody owns.  Release the framebuffer claim and, when no other task
/// holds it, bring the kernel console back.
fn scanout_off(d: &mut Device) {
    crate::io::bochs::scanout_restore();
    let owner = d.crtc_owner;
    d.crtc_fb = None;
    d.crtc_owner = 0;
    if owner != 0 {
        crate::framebuffer::fb_taker_release(owner);
    }
    if crate::framebuffer::fb_taker_task() == 0 {
        crate::console::init();
    }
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

/// capability catalogue.  A client probes a list of optional caps and treats
/// `EINVAL` as "the kernel is old"; answering every cap the hardware model can
/// describe keeps libdrm and Mesa on their normal probe paths instead of their
/// error paths.  Only genuinely unknown ids are `EINVAL`, like drm_getcap's
/// default case.
fn get_cap_arg(data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmGetCap>(data)?;
    v.value = match v.capability {
        uapi::CAP_DUMB_BUFFER => 1,
        uapi::CAP_DUMB_PREFERRED_DEPTH => 32,
        uapi::CAP_DUMB_PREFER_SHADOW => 0,
        // vblank timestamps come from `time::millis()`, the monotonic uptime
        // clock, so a client may subtract two of them safely.
        uapi::CAP_TIMESTAMP_MONOTONIC => 1,
        // one CRTC on one virtual pipe.  Atomic events carry the CRTC id, so
        // report it: Weston's atomic path needs a true answer for this cap.
        uapi::CAP_VBLANK_HIGH_CRTC => 0,
        uapi::CAP_CRTC_IN_VBLANK_EVENT => 1,
        uapi::CAP_ASYNC_PAGE_FLIP => 1,
        // no hardware cursor plane exists behind this scanout; reporting 0
        // makes clients use their software cursor instead of an ioctl that
        // would only fail.
        uapi::CAP_CURSOR_WIDTH | uapi::CAP_CURSOR_HEIGHT => 0,
        // no PRIME/dmabuf export, no format modifiers, no explicit sync, and
        // no target-specific flips.  These are all real "no" answers, not
        // missing code, so report them as such.
        uapi::CAP_PRIME => 0,
        uapi::CAP_ADDFB2_MODIFIERS => 0,
        uapi::CAP_PAGE_FLIP_TARGET => 0,
        uapi::CAP_SYNCOBJ | uapi::CAP_SYNCOBJ_TIMELINE => 0,
        _ => return Err(FsError::Invalid),
    };
    write_arg(data, &v);
    Ok(())
}

/// client caps.  Universal planes are real on this card: the primary plane
/// is exposed with its `type` property.  Atomic is not implemented, so asking
/// for it still answers EINVAL and Weston stays on the SetCrtc/PageFlip path.
fn set_client_cap_arg(data: &mut [u8]) -> Result<(), FsError> {
    let v = read_arg::<uapi::DrmSetClientCap>(data)?;
    match v.capability {
        uapi::CLIENT_CAP_UNIVERSAL_PLANES => {
            if v.value <= 1 {
                Ok(())
            } else {
                Err(FsError::Invalid)
            }
        }
        uapi::CLIENT_CAP_ATOMIC => {
            if v.value <= 1 {
                Ok(())
            } else {
                Err(FsError::Invalid)
            }
        }
        uapi::CLIENT_CAP_STEREO_3D => {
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
    // the controller scans from the aperture base, but object offsets are
    // pool-relative (the pool itself sits above the boot framebuffer).
    let y_off_bytes = (d.pool_base - d.aperture_base) + obj.offset;
    if y_off_bytes % pitch as u64 != 0 {
        // one global virtual width: the object's start must sit on a
        // scanline boundary of that stride
        return Err(FsError::Invalid);
    }
    let y_rows = (y_off_bytes / pitch as u64) as u16;
    let virt_px = pitch / (fb.bpp / 8);
    let virt_height = y_rows + fb.height as u16;
    if y_off_bytes + (fb.height as u64) * pitch as u64 > d.boot_bytes + d.pool_len {
        return Err(FsError::Invalid);
    }
    crate::io::bochs::scanout_program(virt_px as u16, virt_height, y_rows);
    Ok(virt_height as usize)
}

/// Complete the flip on this hardware now: the stdvga scanout is programmed
/// from the CPU, so there is no separate vblank engine to wait for.  Events
/// are still queued exactly as the ioctl contract asks, so `drmHandleEvent`
/// sees the completion it is waiting on.
fn page_flip(
    d: &mut Device,
    task: usize,
    data: &mut [u8],
) -> Result<Vec<usize>, FsError> {
    let v = read_arg::<uapi::DrmModeCrtcPageFlip>(data)?;
    if v.crtc_id != CRTC_ID {
        return Err(FsError::NotFound);
    }
    if v.reserved != 0 || v.flags & !(uapi::PAGE_FLIP_EVENT | uapi::PAGE_FLIP_ASYNC) != 0 {
        return Err(FsError::Invalid);
    }
    d.acquire_master(task)?;
    let fb = d
        .framebuffers
        .get(&v.fb_id)
        .cloned()
        .ok_or(FsError::NotFound)?;
    if fb.bpp != d.boot_bpp {
        return Err(FsError::Invalid);
    }
    let object = fb.object;
    scanout_program(d, &d.framebuffers[&v.fb_id], object)?;
    d.crtc_fb = Some(v.fb_id);
    d.crtc_owner = task;
    crate::framebuffer::fb_taker_take(task);
    // a programmed scanout is userspace owning the display: the kernel text
    // console must stop painting and leave the serial mirror behind.
    crate::console::detach();

    if v.flags & uapi::PAGE_FLIP_EVENT == 0 {
        return Ok(Vec::new());
    }
    queue_flip_event(d, v.user_data);
    Ok(d.waiters.drain(..).collect())
}

fn queue_flip_event(d: &mut Device, user_data: u64) {
    // A compositor that stops draining KMS events must not grow this queue
    // without bound; keep the newest completions and drop the oldest.
    const MAX_EVENTS: usize = 256;
    if d.events.len() >= MAX_EVENTS {
        d.events.pop_front();
    }
    d.sequence = d.sequence.wrapping_add(1);
    let millis = crate::time::millis() as u64;
    d.events.push_back(uapi::DrmEventVblank {
        base: uapi::DrmEvent {
            event_type: uapi::EVENT_FLIP_COMPLETE,
            length: core::mem::size_of::<uapi::DrmEventVblank>() as u32,
        },
        user_data,
        tv_sec: (millis / 1000) as u32,
        tv_usec: ((millis % 1000) * 1000) as u32,
        sequence: d.sequence,
        crtc_id: CRTC_ID,
    });
}

fn set_crtc(d: &mut Device, task: usize, v: &mut uapi::DrmModeCrtc) -> Result<(), FsError> {
    if v.crtc_id != CRTC_ID {
        return Err(FsError::NotFound);
    }
    // modesetting is a master privilege, as in linux; the first task to ask
    // is the compositor the seat daemon opened the card for.
    d.acquire_master(task)?;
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
    // the scanout now belongs to userspace; stop drawing over it.
    crate::console::detach();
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

/// plane resources: the universal-planes view of the one primary plane.  It
/// is the same hardware pipe SETCRTC drives, exposed so compositors can
/// discover it (Weston refuses to start without this).
fn get_plane_resources(data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeGetPlaneRes>(data)?;
    copy_ids(&mut v.count_planes, v.plane_id_ptr, [PLANE_ID].into_iter());
    write_arg(data, &v);
    Ok(())
}

/// one plane: the primary plane, bound to the CRTC while an fb is scanned
/// out, advertising the formats the stdvga can scan.  no cursor plane exists,
/// so a compositor draws its pointer itself.
fn get_plane(d: &mut Device, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeGetPlane>(data)?;
    if v.plane_id != PLANE_ID {
        return Err(FsError::NotFound);
    }
    v.crtc_id = if d.crtc_fb.is_some() { CRTC_ID } else { 0 };
    v.fb_id = d.crtc_fb.unwrap_or(0);
    v.possible_crtcs = 1;
    v.gamma_size = 0;
    copy_ids(
        &mut v.count_format_types,
        v.format_type_ptr,
        [
            uapi::FORMAT_XRGB8888,
            uapi::FORMAT_ARGB8888,
            uapi::FORMAT_RGB565,
        ]
        .into_iter(),
    );
    write_arg(data, &v);
    Ok(())
}

/// object properties: planes carry the immutable `type` enum that names them
/// primary; connectors carry `DPMS`; CRTCs expose none.  Weston uses this to
/// classify planes and to decide which per-object properties exist.
fn obj_get_properties(d: &mut Device, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeObjGetProperties>(data)?;
    let capacity = v.count_props;
    let active = d.crtc_fb.is_some();
    let w = d.mode.hdisplay as u64;
    let h = d.mode.vdisplay as u64;
    let (props, values): (Vec<u32>, Vec<u64>) = match (v.obj_type, v.obj_id) {
        (uapi::OBJECT_PLANE, PLANE_ID) => (
            alloc::vec![
                uapi::PROP_ID_PLANE_TYPE,
                uapi::PROP_ID_PLANE_SRC_X,
                uapi::PROP_ID_PLANE_SRC_Y,
                uapi::PROP_ID_PLANE_SRC_W,
                uapi::PROP_ID_PLANE_SRC_H,
                uapi::PROP_ID_PLANE_CRTC_X,
                uapi::PROP_ID_PLANE_CRTC_Y,
                uapi::PROP_ID_PLANE_CRTC_W,
                uapi::PROP_ID_PLANE_CRTC_H,
                uapi::PROP_ID_PLANE_FB_ID,
                uapi::PROP_ID_PLANE_CRTC_ID,
            ],
            alloc::vec![
                uapi::PLANE_TYPE_PRIMARY,
                0,
                0,
                if active { w << 16 } else { 0 },
                if active { h << 16 } else { 0 },
                0,
                0,
                if active { w } else { 0 },
                if active { h } else { 0 },
                d.crtc_fb.unwrap_or(0) as u64,
                if active { CRTC_ID as u64 } else { 0 },
            ],
        ),
        (uapi::OBJECT_CONNECTOR, CONNECTOR_ID) => (
            alloc::vec![uapi::PROP_ID_DPMS, uapi::PROP_ID_CONNECTOR_CRTC_ID],
            alloc::vec![
                uapi::DPMS_ON,
                if active { CRTC_ID as u64 } else { 0 },
            ],
        ),
        (uapi::OBJECT_CRTC, CRTC_ID) => (
            alloc::vec![uapi::PROP_ID_CRTC_MODE_ID, uapi::PROP_ID_CRTC_ACTIVE],
            alloc::vec![0, if active { 1 } else { 0 }],
        ),
        _ => return Err(FsError::NotFound),
    };
    copy_ids(&mut v.count_props, v.props_ptr, props.iter().copied());
    copy_u64_values(capacity, v.prop_values_ptr, &values);
    write_arg(data, &v);
    Ok(())
}

/// the property catalogue: connector DPMS and CRTC_ID, CRTC MODE_ID and
/// ACTIVE, and the primary plane's immutable type plus the ten state
/// properties an atomic commit carries.  clients match properties by name and
/// read enum values out of the ENUM lists, so both are real rather than empty.
fn get_property(data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeGetProperty>(data)?;
    let no_enums: [uapi::DrmModePropertyEnum; 0] = [];
    let dpms = [
        property_enum(0, b"On"),
        property_enum(1, b"Standby"),
        property_enum(2, b"Suspend"),
        property_enum(3, b"Off"),
    ];
    let plane_types = [
        property_enum(uapi::PLANE_TYPE_PRIMARY, b"Primary"),
        property_enum(uapi::PLANE_TYPE_OVERLAY, b"Overlay"),
        property_enum(uapi::PLANE_TYPE_CURSOR, b"Cursor"),
    ];
    let bool_range = [0u64, 1];
    let u32_range = [0u64, u32::MAX as u64];
    let signed_range = [i32::MIN as i64 as u64, i32::MAX as u64];
    let size_range = [1u64, u32::MAX as u64];
    let crtc_object = [uapi::OBJECT_CRTC as u64];
    let fb_object = [uapi::OBJECT_FB as u64];
    let (
        name,
        flags,
        enums,
        values,
    ): (&[u8], u32, &[uapi::DrmModePropertyEnum], &[u64]) = match v.prop_id {
        uapi::PROP_ID_DPMS => (b"DPMS", uapi::PROP_FLAG_ENUM, &dpms, &[]),
        uapi::PROP_ID_PLANE_TYPE => (
            b"type",
            uapi::PROP_FLAG_ENUM | uapi::PROP_FLAG_IMMUTABLE,
            &plane_types,
            &[],
        ),
        uapi::PROP_ID_CRTC_MODE_ID => (b"MODE_ID", uapi::PROP_FLAG_BLOB, &no_enums, &[]),
        uapi::PROP_ID_CRTC_ACTIVE => (b"ACTIVE", uapi::PROP_FLAG_RANGE, &no_enums, &bool_range),
        uapi::PROP_ID_CONNECTOR_CRTC_ID => (
            b"CRTC_ID",
            uapi::PROP_FLAG_OBJECT,
            &no_enums,
            &crtc_object,
        ),
        uapi::PROP_ID_PLANE_SRC_X => (b"SRC_X", uapi::PROP_FLAG_RANGE, &no_enums, &u32_range),
        uapi::PROP_ID_PLANE_SRC_Y => (b"SRC_Y", uapi::PROP_FLAG_RANGE, &no_enums, &u32_range),
        uapi::PROP_ID_PLANE_SRC_W => (b"SRC_W", uapi::PROP_FLAG_RANGE, &no_enums, &size_range),
        uapi::PROP_ID_PLANE_SRC_H => (b"SRC_H", uapi::PROP_FLAG_RANGE, &no_enums, &size_range),
        uapi::PROP_ID_PLANE_CRTC_X => (
            b"CRTC_X",
            uapi::PROP_FLAG_SIGNED_RANGE,
            &no_enums,
            &signed_range,
        ),
        uapi::PROP_ID_PLANE_CRTC_Y => (
            b"CRTC_Y",
            uapi::PROP_FLAG_SIGNED_RANGE,
            &no_enums,
            &signed_range,
        ),
        uapi::PROP_ID_PLANE_CRTC_W => {
            (b"CRTC_W", uapi::PROP_FLAG_RANGE, &no_enums, &size_range)
        }
        uapi::PROP_ID_PLANE_CRTC_H => {
            (b"CRTC_H", uapi::PROP_FLAG_RANGE, &no_enums, &size_range)
        }
        uapi::PROP_ID_PLANE_FB_ID => {
            (b"FB_ID", uapi::PROP_FLAG_OBJECT, &no_enums, &fb_object)
        }
        uapi::PROP_ID_PLANE_CRTC_ID => (
            b"CRTC_ID",
            uapi::PROP_FLAG_OBJECT,
            &no_enums,
            &crtc_object,
        ),
        _ => return Err(FsError::NotFound),
    };
    v.flags = flags;
    v.name = [0u8; 32];
    let n = name.len().min(v.name.len());
    v.name[..n].copy_from_slice(&name[..n]);
    let values_cap = v.count_values;
    v.count_values = values.len() as u32;
    let values_ptr = v.values_ptr;
    copy_u64_values(values_cap, values_ptr, values);
    let enum_ptr = v.enum_blob_ptr;
    copy_property_enums(&mut v.count_enum_blobs, enum_ptr, enums);
    write_arg(data, &v);
    Ok(())
}

/// validate a DPMS value on the connector.  the stdvga pipe has no separate
/// power state, so accepting one of the enum's values is the whole contract.
fn set_dpms(prop_id: u32, value: u64) -> Result<(), FsError> {
    if prop_id != uapi::PROP_ID_DPMS {
        return Err(FsError::NotFound);
    }
    if value > 3 {
        return Err(FsError::Invalid);
    }
    Ok(())
}

/// legacy 0xAB: set a connector property, the form libdrm's
/// `drmModeConnectorSetProperty` sends (and the one Weston's legacy path
/// uses for DPMS).
fn set_property(data: &mut [u8]) -> Result<(), FsError> {
    let v = read_arg::<uapi::DrmModeConnectorSetProperty>(data)?;
    if v.connector_id != CONNECTOR_ID {
        return Err(FsError::NotFound);
    }
    set_dpms(v.prop_id, v.value)
}

/// 0xBA object form: only the connector's DPMS is writable; the plane's
/// `type` is immutable and the CRTC has no properties.
fn obj_set_property(data: &mut [u8]) -> Result<(), FsError> {
    let v = read_arg::<uapi::DrmModeObjSetProperty>(data)?;
    match (v.obj_type, v.obj_id) {
        (uapi::OBJECT_CONNECTOR, CONNECTOR_ID) => set_dpms(v.prop_id, v.value),
        (uapi::OBJECT_PLANE, PLANE_ID) | (uapi::OBJECT_CRTC, CRTC_ID) => {
            Err(FsError::Invalid)
        }
        _ => Err(FsError::NotFound),
    }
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
    // the connector's DPMS property: an enum at `ON`, which is what a
    // console has to report for a display to be usable.
    let props_cap = v.count_props as usize;
    copy_ids(&mut v.count_props, v.props_ptr, [uapi::PROP_ID_DPMS].into_iter());
    if v.prop_values_ptr != 0 && props_cap > 0 {
        if let Some(b) = unsafe { crate::abi::user_ptr_bytes(v.prop_values_ptr, 8) } {
            b.copy_from_slice(&uapi::DPMS_ON.to_le_bytes());
        }
    }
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

fn read_user_u32s(ptr: u64, count: usize) -> Result<Vec<u32>, FsError> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let bytes = unsafe { crate::abi::user_ptr_bytes(ptr, (count * 4) as u64) }
        .ok_or(FsError::Invalid)?;
    Ok(bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

fn read_user_u64s(ptr: u64, count: usize) -> Result<Vec<u64>, FsError> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let bytes = unsafe { crate::abi::user_ptr_bytes(ptr, (count * 8) as u64) }
        .ok_or(FsError::Invalid)?;
    Ok(bytes
        .chunks_exact(8)
        .map(|c| u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]))
        .collect())
}

fn create_blob(d: &mut Device, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeCreateBlob>(data)?;
    if v.length == 0 || v.length as usize > 64 * 1024 || v.data_ptr == 0 {
        return Err(FsError::Invalid);
    }
    let bytes = unsafe { crate::abi::user_ptr_bytes(v.data_ptr, v.length as u64) }
        .ok_or(FsError::Invalid)?;
    let id = d.next_blob;
    d.next_blob += 1;
    d.blobs.insert(id, bytes.to_vec());
    v.blob_id = id;
    write_arg(data, &v);
    Ok(())
}

fn destroy_blob(d: &mut Device, data: &mut [u8]) -> Result<(), FsError> {
    let v = read_arg::<uapi::DrmModeDestroyBlob>(data)?;
    d.blobs
        .remove(&v.blob_id)
        .map(|_| ())
        .ok_or(FsError::NotFound)
}

/// GETPROPBLOB: report the blob's length first, then copy it into the
/// caller's buffer on the second pass, as libdrm expects.
fn get_blob(d: &mut Device, data: &mut [u8]) -> Result<(), FsError> {
    let mut v = read_arg::<uapi::DrmModeGetBlob>(data)?;
    let blob = d.blobs.get(&v.blob_id).ok_or(FsError::NotFound)?;
    let len = blob.len();
    v.length = len as u32;
    if v.data_ptr != 0 {
        let out = unsafe { crate::abi::user_ptr_bytes(v.data_ptr, len as u64) }
            .ok_or(FsError::Invalid)?;
        out.copy_from_slice(blob);
    }
    write_arg(data, &v);
    Ok(())
}

fn blob_is_mode(d: &Device, id: u32) -> bool {
    let Some(blob) = d.blobs.get(&id) else {
        return false;
    };
    let mode_bytes = unsafe {
        core::slice::from_raw_parts(
            &d.mode as *const _ as *const u8,
            core::mem::size_of::<uapi::DrmModeModeInfo>(),
        )
    };
    blob.as_slice() == mode_bytes
}

/// one atomic commit over the single plane/CRTC/connector.  The set of
/// properties is validated, then the same scanout programming the legacy
/// path uses is applied.  TEST_ONLY checks the request but changes nothing.
fn atomic_commit(
    d: &mut Device,
    task: usize,
    data: &mut [u8],
) -> Result<Vec<usize>, FsError> {
    let v = read_arg::<uapi::DrmModeAtomic>(data)?;
    let allowed = uapi::ATOMIC_TEST_ONLY
        | uapi::ATOMIC_NONBLOCK
        | uapi::ATOMIC_ALLOW_MODESET
        | uapi::PAGE_FLIP_EVENT
        | uapi::PAGE_FLIP_ASYNC;
    if v.flags & !allowed != 0
        || v.reserved != 0
        || v.count_objs == 0
        || v.count_objs > 64
    {
        return Err(FsError::Invalid);
    }

    let n_objs = v.count_objs as usize;
    let objs = read_user_u32s(v.objs_ptr, n_objs)?;
    let counts = read_user_u32s(v.count_props_ptr, n_objs)?;
    let total: usize = counts.iter().map(|c| *c as usize).sum();
    if total > 256 {
        return Err(FsError::Invalid);
    }
    let props = read_user_u32s(v.props_ptr, total)?;
    let values = read_user_u64s(v.prop_values_ptr, total)?;

    let test_only = v.flags & uapi::ATOMIC_TEST_ONLY != 0;
    if !test_only {
        d.acquire_master(task)?;
    }

    let mut plane_fb: Option<u32> = None;
    let mut plane_crtc: Option<u64> = None;
    let mut src_x: Option<u64> = None;
    let mut src_y: Option<u64> = None;
    let mut src_w: Option<u64> = None;
    let mut src_h: Option<u64> = None;
    let mut crtc_x: Option<u64> = None;
    let mut crtc_y: Option<u64> = None;
    let mut crtc_w: Option<u64> = None;
    let mut crtc_h: Option<u64> = None;
    let mut crtc_mode: Option<u32> = None;
    let mut crtc_active: Option<u64> = None;
    let mut conn_crtc: Option<u64> = None;

    let mut idx = 0usize;
    for (i, obj) in objs.iter().enumerate() {
        for _ in 0..counts[i] as usize {
            let prop = *props.get(idx).ok_or(FsError::Invalid)?;
            let value = *values.get(idx).ok_or(FsError::Invalid)?;
            idx += 1;
            match *obj {
                PLANE_ID => match prop {
                    uapi::PROP_ID_PLANE_FB_ID => plane_fb = Some(value as u32),
                    uapi::PROP_ID_PLANE_CRTC_ID => plane_crtc = Some(value),
                    uapi::PROP_ID_PLANE_SRC_X => src_x = Some(value),
                    uapi::PROP_ID_PLANE_SRC_Y => src_y = Some(value),
                    uapi::PROP_ID_PLANE_SRC_W => src_w = Some(value),
                    uapi::PROP_ID_PLANE_SRC_H => src_h = Some(value),
                    uapi::PROP_ID_PLANE_CRTC_X => crtc_x = Some(value),
                    uapi::PROP_ID_PLANE_CRTC_Y => crtc_y = Some(value),
                    uapi::PROP_ID_PLANE_CRTC_W => crtc_w = Some(value),
                    uapi::PROP_ID_PLANE_CRTC_H => crtc_h = Some(value),
                    // `type` is immutable, and nothing else is exposed.
                    uapi::PROP_ID_PLANE_TYPE => return Err(FsError::Invalid),
                    _ => return Err(FsError::Invalid),
                },
                CRTC_ID => match prop {
                    uapi::PROP_ID_CRTC_MODE_ID => crtc_mode = Some(value as u32),
                    uapi::PROP_ID_CRTC_ACTIVE => crtc_active = Some(value),
                    _ => return Err(FsError::Invalid),
                },
                CONNECTOR_ID => match prop {
                    uapi::PROP_ID_CONNECTOR_CRTC_ID => conn_crtc = Some(value),
                    uapi::PROP_ID_DPMS => set_dpms(prop, value)?,
                    _ => return Err(FsError::Invalid),
                },
                _ => return Err(FsError::NotFound),
            }
        }
    }

    // A commit that disables the plane (DPMS off, output disable) carries
    // FB_ID/CRTC_ID/ACTIVE of 0 and clears every source/destination
    // rectangle. Weston sends exactly that shape, so the geometry checks only
    // apply while the plane is actually being kept enabled.
    let plane_enabled = plane_fb.map_or(true, |f| f != 0)
        && plane_crtc.map_or(true, |c| c != 0)
        && crtc_active.map_or(true, |a| a != 0);
    let width = d.mode.hdisplay as u64;
    let height = d.mode.vdisplay as u64;
    if plane_enabled
        && (src_x.unwrap_or(0) != 0
            || src_y.unwrap_or(0) != 0
            || src_w.map_or(false, |w| w != width << 16)
            || src_h.map_or(false, |h| h != height << 16)
            || crtc_x.unwrap_or(0) != 0
            || crtc_y.unwrap_or(0) != 0
            || crtc_w.map_or(false, |w| w != width)
            || crtc_h.map_or(false, |h| h != height))
    {
        return Err(FsError::Invalid);
    }
    if plane_crtc.map_or(false, |c| c != CRTC_ID as u64 && c != 0) || conn_crtc.map_or(false, |c| c != CRTC_ID as u64 && c != 0) {
        return Err(FsError::NotFound);
    }
    if crtc_mode.map_or(false, |m| m != 0 && !blob_is_mode(d, m)) {
        return Err(FsError::Invalid);
    }
    if crtc_active.map_or(false, |a| a > 1) {
        return Err(FsError::Invalid);
    }

    let active_now = d.crtc_fb.is_some();
    let want_active = crtc_active.map_or(active_now, |a| a != 0)
        && conn_crtc.map_or(active_now, |c| c != 0)
        && plane_crtc.map_or(active_now, |c| c != 0)
        && plane_fb.map_or(active_now, |f| f != 0)
        && crtc_mode != Some(0);

    if want_active && !test_only {
        let fb_id = plane_fb
            .filter(|f| *f != 0)
            .or(d.crtc_fb)
            .ok_or(FsError::Invalid)?;
        let fb = d
            .framebuffers
            .get(&fb_id)
            .cloned()
            .ok_or(FsError::NotFound)?;
        if fb.bpp != d.boot_bpp {
            return Err(FsError::Invalid);
        }
        if (fb.width, fb.height) < (width as u32, height as u32) {
            return Err(FsError::Invalid);
        }
        let object = fb.object;
        scanout_program(d, &d.framebuffers[&fb_id], object)?;
        d.crtc_fb = Some(fb_id);
        d.crtc_owner = task;
        crate::framebuffer::fb_taker_take(task);
        crate::console::detach();
    } else if !want_active && !test_only && active_now {
        scanout_off(d);
    }

    if !test_only && (v.flags & uapi::PAGE_FLIP_EVENT) != 0 {
        queue_flip_event(d, v.user_data);
        return Ok(d.waiters.drain(..).collect());
    }
    Ok(Vec::new())
}

impl Vnode for CardNode {
    fn kind(&self) -> NodeKind {
        NodeKind::CharDevice
    }

    fn pollable(&self) -> bool {
        true
    }

    fn mode(&self) -> u32 {
        0o666
    }

    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        // KMS events are whole `drm_event_vblank` records.  A short buffer
        // cannot split one: the next read would start in the middle of a
        // record and no longer line up.
        if buf.len() < core::mem::size_of::<uapi::DrmEventVblank>() {
            return Err(FsError::Invalid);
        }
        with_device(|d| match d.events.pop_front() {
            Some(event) => {
                let n = core::mem::size_of::<uapi::DrmEventVblank>();
                let bytes =
                    unsafe { core::slice::from_raw_parts(&event as *const _ as *const u8, n) };
                buf[..n].copy_from_slice(bytes);
                Ok(n)
            }
            None => Err(FsError::WouldBlock),
        })
    }

    fn readable_now(&self) -> bool {
        with_device(|d| Ok(!d.events.is_empty())).unwrap_or(false)
    }

    /// writable for ioctls, and readable while a completed KMS event is
    /// waiting for `drmHandleEvent`.
    fn poll_events(&self, interest: u16) -> u16 {
        let mut ready = interest & driver_common::POLLOUT;
        if interest & driver_common::POLLIN != 0 && self.readable_now() {
            ready |= driver_common::POLLIN;
        }
        ready
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        if interest & driver_common::POLLIN == 0 {
            return true;
        }
        with_device(|d| {
            if !d.events.is_empty() {
                return Ok(true);
            }
            if !d.waiters.contains(&task) {
                d.waiters.push(task);
            }
            // Recheck under the same lock: a flip completed between the
            // caller's readiness probe and this registration was queued by
            // an ioctl, so it cannot be lost.
            Ok(!d.events.is_empty())
        })
        .unwrap_or(true)
    }

    fn poll_cancel(&self, task: usize) {
        let _ = with_device(|d| {
            d.waiters.retain(|t| *t != task);
            Ok(())
        });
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
            uapi::IOCTL_MODE_GETPLANERESOURCES => get_plane_resources(data),
            uapi::IOCTL_MODE_GETPLANE => {
                with_device(|d| get_plane(d, data))
            }
            uapi::IOCTL_MODE_OBJ_GETPROPERTIES => {
                with_device(|d| obj_get_properties(d, data))
            }
            uapi::IOCTL_MODE_ATOMIC => {
                let woken = with_device(|d| atomic_commit(d, task, data))?;
                for t in woken {
                    crate::task::sched::wake(crate::task::TaskId(t));
                }
                Ok(())
            }
            uapi::IOCTL_MODE_CREATEPROPBLOB => with_device(|d| create_blob(d, data)),
            uapi::IOCTL_MODE_DESTROYPROPBLOB => with_device(|d| destroy_blob(d, data)),
            uapi::IOCTL_MODE_GETPROPBLOB => with_device(|d| get_blob(d, data)),
            uapi::IOCTL_MODE_OBJ_SETPROPERTY => obj_set_property(data),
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
            uapi::IOCTL_MODE_PAGE_FLIP => {
                let woken = with_device(|d| page_flip(d, task, data))?;
                for t in woken {
                    crate::task::sched::wake(crate::task::TaskId(t));
                }
                Ok(())
            }
            uapi::IOCTL_MODE_GETPROPERTY => get_property(data),
            uapi::IOCTL_MODE_SETPROPERTY => set_property(data),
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