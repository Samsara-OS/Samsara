// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! DRM: the Direct Rendering Manager device, `/dev/dri/card0`.
//!
//! The device speaks Linux's card UAPI (see `abi::drm` for where every number
//! comes from), single-master, GEM for dumb buffers only, KMS over the QEMU
//! stdvga scanout (the `io::bochs` DISPI registers). What is different from a
//! full Linux DRM, and why:
//!
//! - The client identity is the task, not the open file description. A
//!   task's second `open` shares its handle namespace, where Linux would
//!   issue a second one; everything here is single-server workloads (the X
//!   server, a compositor), so the distinction is never visible to them.
//!   Client state dies with the task (`task_exit`, called from the descriptor
//!   cleanup), which is also how Linux releases its per-file state.
//! - Master: at most one task holds it, claimed with `SET_MASTER`; other
//!   tasks get `EACCES` until the holder dies or drops.
//! - GEM handles live in the per-task namespace, like Linux's per-file one.
//! - The scanout pool IS the stdvga aperture: the controller can only scan
//!   out of that BAR, so dumb buffers are allocated there. The boot
//!   framebuffer keeps `[0, pitch * height)` for fbdev; dumb buffers go
//!   above it, so fbdev and DRM never fight over bytes.

use crate::abi::drm as uapi;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use crate::sync::Spinlock;
use driver_common::{FsError, NodeKind, Vnode, VnodeRef};

const PAGE: u64 = 4096;
/// Upper bound on the pool when the BAR is generous. The boot framebuffer
/// comes off the aperture first, whatever remains up to this is the pool.
const POOL_DESIRED: u64 = 16 * 1024 * 1024;

const DRIVER_NAME: &[u8] = b"samsara-drm";
const DRIVER_DATE: &[u8] = b"20261027";
const DRIVER_DESC: &[u8] = b"Samsara KMS (Bochs stdvga)";

fn align_up(v: u64, a: u64) -> u64 {
    (v + a - 1) & !(a - 1)
}

// Struct marshalling: every ioctl argument arrives as a kernel-side byte
// buffer the same length the `_IOC` word carries. Reading validates the
// length; writing happens only after the same check, so a handler never
// scribbles past its argument.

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

/// A string field of an ioctl argument: `(len, ptr)` into caller memory.
/// The len field always comes back with the string's real length; the copy
/// is truncated to the capacity the caller passed in.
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

/// A GEM object: a page-aligned range of the pool, indexed by slot id.
#[derive(Clone, Copy, Debug)]
pub struct GemObject {
    /// Byte offset of the first page of the object within the GEM pool.
    pub offset: u64,
    /// Allocated size: the request rounded up to page granularity. This is
    /// also the bound on the object's `mmap`, not the caller's geometry.
    pub size: u64,
}

/// A chunk of the pool that is not allocated: sorted by offset, so coalescing
/// on free is a neighbor lookup.
struct FreeRange {
    offset: u64,
    size: u64,
}

struct Client {
    next_handle: u32,
    magic: u32,
    handles: BTreeMap<u32, usize>, // handle -> object slot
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
}

impl Device {
    fn new(pool_base: u64, pool_len: u64, unique: Vec<u8>) -> Self {
        Device {
            pool_base,
            pool_len,
            pool_top: 0,
            free: BTreeMap::new(),
            objects: BTreeMap::new(),
            next_object: 0,
            clients: BTreeMap::new(),
            master: None,
            next_magic: 1,
            unique,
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

    /// Handle references; an object with none is gone and its pool range
    /// goes back to the free map.
    fn object_refs(&self, object: usize) -> u32 {
        let mut refs = 0;
        for c in self.clients.values() {
            refs += c.handles.values().filter(|v| **v == object).count() as u32;
        }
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
        // Lower neighbor ends exactly at our start.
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
        // Upper neighbor starts exactly at our end.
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

    /// First-fit from the coalesced free map, else bump. Page-aligned.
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

/// Boot init: carve the pool out of the stdvga aperture above the boot scanout
/// and publish `/dev/dri/card0` under a `dri` subdirectory.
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
    let a = dev.addr;
    let unique = alloc::format!("pci:{:04x}:{:02x}:{:02x}.{}", a.bus, a.device, a.function, 0);
    DEVICE.lock().replace(Device::new(pool_start, pool_len, unique.into_bytes()));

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

/// The client is going away: drop its handle namespace and free the master
/// slot if this task held it. Called from descriptor-table teardown.
pub fn task_exit(task: usize) {
    let _ = with_device(|d| {
        d.clients.remove(&task);
        if d.master == Some(task) {
            d.master = None;
        }
        Ok(())
    });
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

/// Unknown `GET_CAP` ids are `EINVAL`, like drm_getcap's default case.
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

/// Client caps we do not implement: a zero value (the "unset" ask) is fine,
/// anything else is `EINVAL`, matching Linux's rejection of caps it cannot
/// honor.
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
    // Bits must land on whole pixels, and the buffer must be addressable.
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

    /// The card fd is not a data source; only its ioctls mean anything.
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
            _ => Err(FsError::NotSupported),
        }
    }

    /// A GEM object map: `offset` is the value `MAP_DUMB` reported, i.e. the
    /// object's offset in the pool, so map `[pool_phys, +offset) +
    /// offset = object`. The length bound below it reads `offset + len <=
    /// base_len`, so the range is stated to make that check equal exactly the
    /// object's own bounds -- maps cannot run into neighboring objects.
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

/// The `/dev/dri/card0` node. Everything is in the `ioctl_as` dispatch; the
/// node itself is stateless.
struct CardNode;