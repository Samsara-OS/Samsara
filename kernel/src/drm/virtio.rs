// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! virtio-gpu VirGL render node (`/dev/dri/renderD128`).
//!
//! The kernel already has a Bochs KMS card on `/dev/dri/card0`.  This module
//! drives the modern virtio PCI GPU device separately and exposes the VirGL
//! DRM UAPI on a render node.  Every control command is synchronous: the
//! driver puts a two-descriptor request on the control virtqueue and waits for
//! the device to consume it, which lets the DRM ioctls complete without an
//! interrupt handler.  Fence FDs returned from EXECBUFFER are already signaled.

use crate::abi::drm as uapi;
use crate::sync::Spinlock;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{fence, AtomicU32, Ordering};
use driver_common::{FsError, NodeKind, Vnode, VnodeRef};

const PAGE: u64 = 4096;
const DRM_MAJOR: u32 = 226;
const RENDER_MINOR: u32 = 128;

// virtio common config registers
const REG_DEVICE_FEATURE_SELECT: u64 = 0x00;
const REG_DEVICE_FEATURE: u64 = 0x04;
const REG_DRIVER_FEATURE_SELECT: u64 = 0x08;
const REG_DRIVER_FEATURE: u64 = 0x0c;
const REG_DEVICE_STATUS: u64 = 0x14;
const REG_QUEUE_SELECT: u64 = 0x16;
const REG_QUEUE_SIZE: u64 = 0x18;
const REG_QUEUE_ENABLE: u64 = 0x1c;
const REG_QUEUE_NOTIFY_OFF: u64 = 0x1e;
const REG_QUEUE_DESC: u64 = 0x20;
const REG_QUEUE_AVAIL: u64 = 0x28;
const REG_QUEUE_USED: u64 = 0x30;

const STATUS_ACKNOWLEDGE: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FEATURES_OK: u8 = 8;

const FEATURE_VIRGL: u32 = 1 << 0;
const FEATURE_RESOURCE_BLOB: u32 = 1 << 3;
const FEATURE_CONTEXT_INIT: u32 = 1 << 4;

// virtio-gpu commands
const CMD_GET_CAPSET_INFO: u32 = 0x0108;
const CMD_GET_CAPSET: u32 = 0x0109;
const CMD_RESOURCE_UNREF: u32 = 0x0102;
const CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const CMD_RESOURCE_CREATE_BLOB: u32 = 0x010c;
const CMD_CTX_CREATE: u32 = 0x0200;
const CMD_CTX_DESTROY: u32 = 0x0201;
const CMD_RESOURCE_CREATE_3D: u32 = 0x0204;
const CMD_TRANSFER_TO_HOST_3D: u32 = 0x0205;
const CMD_TRANSFER_FROM_HOST_3D: u32 = 0x0206;
const CMD_SUBMIT_3D: u32 = 0x0207;
const CMD_RESOURCE_MAP_BLOB: u32 = 0x0208;
const CMD_RESOURCE_UNMAP_BLOB: u32 = 0x0209;

const RESP_OK_NODATA: u32 = 0x1100;
const RESP_OK_CAPSET_INFO: u32 = 0x1102;
const RESP_OK_CAPSET: u32 = 0x1103;
const RESP_OK_MAP_INFO: u32 = 0x1106;

const BLOB_MEM_GUEST: u32 = 1;
const BLOB_MEM_HOST3D: u32 = 2;
const BLOB_MEM_HOST3D_GUEST: u32 = 3;
const BLOB_FLAG_USE_MAPPABLE: u32 = 1;

fn align_up(v: u64, a: u64) -> u64 {
    (v + a - 1) & !(a - 1)
}

fn rd_u32(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(data[off..off + 4].try_into().unwrap())
}
fn rd_i32(data: &[u8], off: usize) -> i32 {
    i32::from_le_bytes(data[off..off + 4].try_into().unwrap())
}
fn rd_u64(data: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(data[off..off + 8].try_into().unwrap())
}
fn wr_u32(data: &mut [u8], off: usize, v: u32) {
    data[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn wr_i32(data: &mut [u8], off: usize, v: i32) {
    data[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn wr_u64(data: &mut [u8], off: usize, v: u64) {
    data[off..off + 8].copy_from_slice(&v.to_le_bytes());
}
fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(bytes);
}

/// 24-byte `virtio_gpu_ctrl_hdr`.
fn cmd_hdr(type_: u32, ctx_id: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(24);
    put_u32(&mut v, type_);
    put_u32(&mut v, 0); // flags
    put_u64(&mut v, 0); // fence_id
    put_u32(&mut v, ctx_id);
    v.push(0); // ring_idx
    v.extend_from_slice(&[0, 0, 0]);
    v
}

fn cfg_read8(dev: &crate::io::pci::PciDevice, off: u8) -> u8 {
    let a = dev.addr;
    let word = crate::io::pci::pci_read_config32(a.bus, a.device, a.function, off & !3);
    (word >> ((off & 3) as u32 * 8)) as u8
}
fn cfg_read32(dev: &crate::io::pci::PciDevice, off: u8) -> u32 {
    let a = dev.addr;
    crate::io::pci::pci_read_config32(a.bus, a.device, a.function, off)
}
fn cfg_write32(dev: &crate::io::pci::PciDevice, off: u8, v: u32) {
    let a = dev.addr;
    crate::io::pci::pci_write_config32(a.bus, a.device, a.function, off, v);
}
fn cfg_write16(dev: &crate::io::pci::PciDevice, off: u8, v: u16) {
    let base = off & !3;
    let shift = (off & 2) as u32 * 8;
    let old = cfg_read32(dev, base);
    let new = (old & !(0xffffu32 << shift)) | ((v as u32) << shift);
    cfg_write32(dev, base, new);
}
fn cfg_read16(dev: &crate::io::pci::PciDevice, off: u8) -> u16 {
    let base = off & !3;
    let shift = (off & 2) as u32 * 8;
    (cfg_read32(dev, base) >> shift) as u16
}

fn mmio_read32(base: u64, off: u64) -> u32 {
    unsafe { core::ptr::read_volatile((base + off) as *const u32) }
}
fn mmio_read16(base: u64, off: u64) -> u16 {
    unsafe { core::ptr::read_volatile((base + off) as *const u16) }
}
fn mmio_read8(base: u64, off: u64) -> u8 {
    unsafe { core::ptr::read_volatile((base + off) as *const u8) }
}
fn mmio_write32(base: u64, off: u64, v: u32) {
    unsafe { core::ptr::write_volatile((base + off) as *mut u32, v) }
}
fn mmio_write16(base: u64, off: u64, v: u16) {
    unsafe { core::ptr::write_volatile((base + off) as *mut u16, v) }
}
fn mmio_write8(base: u64, off: u64, v: u8) {
    unsafe { core::ptr::write_volatile((base + off) as *mut u8, v) }
}

#[derive(Debug, Clone, Copy)]
struct ShmCap {
    bar: u8,
    offset: u64,
    length: u64,
}

#[derive(Debug, Clone, Copy)]
struct VirtioCaps {
    common: (u8, u32, u32),
    notify: (u8, u32, u32),
    notify_mult: u32,
    device: Option<(u8, u32, u32)>,
    shm: Option<ShmCap>,
}

fn parse_virtio_caps(dev: &crate::io::pci::PciDevice) -> Option<VirtioCaps> {
    let mut common = None;
    let mut notify = None;
    let mut notify_mult = 1u32;
    let mut device = None;
    let mut shm = None;
    let mut off = cfg_read8(dev, 0x34);
    let mut hops = 0;
    if off == 0 || off == 0xff {
        return None;
    }
    while off != 0 && off != 0xff && hops < 64 {
        hops += 1;
        if cfg_read8(dev, off) == 0x09 {
            let cfg_type = cfg_read8(dev, off + 3);
            let bar = cfg_read8(dev, off + 4);
            let id = cfg_read8(dev, off + 5);
            let cap_off = cfg_read32(dev, off + 8);
            let cap_len = cfg_read32(dev, off + 12);
            match cfg_type {
                1 => common = Some((bar, cap_off, cap_len)),
                2 => {
                    notify = Some((bar, cap_off, cap_len));
                    notify_mult = cfg_read32(dev, off + 16);
                    if notify_mult == 0 {
                        notify_mult = 1;
                    }
                }
                4 => device = Some((bar, cap_off, cap_len)),
                8 if id == 1 => {
                    let off_hi = cfg_read32(dev, off + 16);
                    let len_hi = cfg_read32(dev, off + 20);
                    shm = Some(ShmCap {
                        bar,
                        offset: ((off_hi as u64) << 32) | cap_off as u64,
                        length: ((len_hi as u64) << 32) | cap_len as u64,
                    });
                }
                _ => {}
            }
        }
        off = cfg_read8(dev, off + 1);
    }
    Some(VirtioCaps {
        common: common?,
        notify: notify?,
        notify_mult,
        device,
        shm,
    })
}

fn bar_phys(dev: &crate::io::pci::PciDevice, bar: u8, off: u32) -> Option<u64> {
    let base = *dev.bar.get(bar as usize)?;
    if base == 0 || base & 1 != 0 {
        return None;
    }
    Some(base + off as u64)
}

struct Transport {
    common: u64,
    notify: u64,
    notify_mult: u32,
    device_cfg: Option<u64>,
    queue_size: u16,
    notify_off: u16,
    desc_phys: u64,
    avail_phys: u64,
    used_phys: u64,
    avail_idx: u16,
    last_used: u16,
    shm_phys: u64,
    shm_len: u64,
    has_virgl: bool,
    has_blob: bool,
    has_context_init: bool,
    num_capsets: u32,
    unique: Vec<u8>,
}

impl Transport {
    fn status(&self) -> u8 {
        mmio_read8(self.common, REG_DEVICE_STATUS)
    }
    fn set_status(&self, v: u8) {
        mmio_write8(self.common, REG_DEVICE_STATUS, v)
    }
    fn add_status(&self, v: u8) {
        let s = self.status();
        self.set_status(s | v);
    }
    fn device_features(&self, sel: u32) -> u32 {
        mmio_write32(self.common, REG_DEVICE_FEATURE_SELECT, sel);
        mmio_read32(self.common, REG_DEVICE_FEATURE)
    }
    fn set_driver_features(&self, sel: u32, v: u32) {
        mmio_write32(self.common, REG_DRIVER_FEATURE_SELECT, sel);
        mmio_write32(self.common, REG_DRIVER_FEATURE, v);
    }
    fn notify(&self) {
        let off = self.notify_off as u64 * self.notify_mult as u64;
        mmio_write16(self.notify, off, 0);
    }

    /// send one control command synchronously, returning the response bytes.
    fn ctrl(&mut self, cmd: &[u8], resp_size: usize) -> Result<Vec<u8>, FsError> {
        if self.queue_size < 2 || cmd.is_empty() || resp_size < 4 {
            return Err(FsError::Invalid);
        }
        let cmd_pages = (cmd.len() as u64).div_ceil(PAGE).max(1) as usize;
        let resp_pages = (resp_size as u64).div_ceil(PAGE).max(1) as usize;
        let cmd_phys = crate::memory::pmm::alloc_contiguous(cmd_pages)
            .ok_or(FsError::OutOfSpace)? as u64;
        let resp_phys = match crate::memory::pmm::alloc_contiguous(resp_pages) {
            Some(p) => p as u64,
            None => {
                crate::memory::pmm::free_dma_pages(cmd_phys, cmd_pages);
                return Err(FsError::OutOfSpace);
            }
        };
        // copy command and zero response
        unsafe {
            core::ptr::copy_nonoverlapping(
                cmd.as_ptr(),
                crate::memory::phys_to_virt(cmd_phys as usize) as *mut u8,
                cmd.len(),
            );
            core::ptr::write_bytes(
                crate::memory::phys_to_virt(resp_phys as usize) as *mut u8,
                0,
                resp_size,
            );
        }
        // descriptor 0: command out; descriptor 1: response in
        let desc = crate::memory::phys_to_virt(self.desc_phys as usize) as *mut u8;
        unsafe {
            // desc[0]
            core::ptr::write_volatile(desc.add(0) as *mut u64, cmd_phys);
            core::ptr::write_volatile(desc.add(8) as *mut u32, cmd.len() as u32);
            core::ptr::write_volatile(desc.add(12) as *mut u16, 1); // NEXT
            core::ptr::write_volatile(desc.add(14) as *mut u16, 1);
            // desc[1]
            core::ptr::write_volatile(desc.add(16) as *mut u64, resp_phys);
            core::ptr::write_volatile(desc.add(24) as *mut u32, resp_size as u32);
            core::ptr::write_volatile(desc.add(28) as *mut u16, 2); // WRITE
            core::ptr::write_volatile(desc.add(30) as *mut u16, 0);
        }
        fence(Ordering::SeqCst);

        let avail = crate::memory::phys_to_virt(self.avail_phys as usize) as *mut u8;
        let idx = self.avail_idx;
        let slot = (idx as usize) % (self.queue_size as usize);
        unsafe {
            core::ptr::write_volatile(
                avail.add(4 + slot * 2) as *mut u16,
                0,
            );
        }
        fence(Ordering::SeqCst);
        unsafe {
            core::ptr::write_volatile(avail.add(2) as *mut u16, idx.wrapping_add(1));
        }
        self.avail_idx = idx.wrapping_add(1);
        fence(Ordering::SeqCst);
        self.notify();

        // wait for the used ring to advance.
        let used = crate::memory::phys_to_virt(self.used_phys as usize) as *mut u8;
        let mut spins: u64 = 0;
        loop {
            let used_idx = unsafe { core::ptr::read_volatile(used.add(2) as *const u16) };
            if used_idx != self.last_used {
                break;
            }
            core::hint::spin_loop();
            spins += 1;
            if spins > 200_000_000 {
                // never free DMA memory that the device may still touch
                return Err(FsError::IoError);
            }
        }
        let used_slot = (self.last_used as usize) % (self.queue_size as usize);
        unsafe {
            let _ = core::ptr::read_volatile(used.add(4 + used_slot * 8) as *const u32);
        }
        self.last_used = self.last_used.wrapping_add(1);

        let resp = unsafe {
            core::slice::from_raw_parts(
                crate::memory::phys_to_virt(resp_phys as usize) as *const u8,
                resp_size,
            )
        }
        .to_vec();
        crate::memory::pmm::free_dma_pages(cmd_phys, cmd_pages);
        crate::memory::pmm::free_dma_pages(resp_phys, resp_pages);

        let typ = rd_u32(&resp, 0);
        if typ >= 0x1200 {
            return Err(match typ {
                0x1201 => FsError::OutOfSpace,
                0x1203 | 0x1204 => FsError::NotFound,
                0x1205 => FsError::Invalid,
                _ => FsError::IoError,
            });
        }
        if typ < 0x1100 {
            return Err(FsError::IoError);
        }
        Ok(resp)
    }
}

fn probe_transport() -> Option<Transport> {
    let dev = crate::io::pci::find_device(0x1af4, 0x1050)?;
    let caps = parse_virtio_caps(&dev)?;
    // enable memory space + bus mastering.
    let cmd = cfg_read16(&dev, 0x04);
    cfg_write16(&dev, 0x04, cmd | 0x0002 | 0x0004);

    let a = dev.addr;
    let unique = alloc::format!("pci:{:04x}:{:02x}:{:02x}.{}", a.bus, a.device, a.function, 0)
        .into_bytes();

    let common_phys = bar_phys(&dev, caps.common.0, caps.common.1)?;
    let notify_phys = bar_phys(&dev, caps.notify.0, caps.notify.1)?;
    let common = crate::memory::map_device_mmio(common_phys as usize, caps.common.2 as usize) as u64;
    let notify = crate::memory::map_device_mmio(notify_phys as usize, caps.notify.2 as usize) as u64;
    let device_cfg = match caps.device {
        Some(loc) => {
            let p = bar_phys(&dev, loc.0, loc.1)?;
            Some(crate::memory::map_device_mmio(p as usize, loc.2 as usize) as u64)
        }
        None => None,
    };

    // reset device
    mmio_write8(common, REG_DEVICE_STATUS, 0);
    let mut spins = 0u64;
    while mmio_read8(common, REG_DEVICE_STATUS) != 0 {
        core::hint::spin_loop();
        spins += 1;
        if spins > 10_000_000 {
            crate::log::kwarn!("virtgpu: device reset timed out");
            return None;
        }
    }
    mmio_write8(common, REG_DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER);

    let feat0 = mmio_read32(common, REG_DEVICE_FEATURE); // wrong until select written
    let _ = feat0;
    mmio_write32(common, REG_DEVICE_FEATURE_SELECT, 0);
    let dev_feat0 = mmio_read32(common, REG_DEVICE_FEATURE);
    mmio_write32(common, REG_DEVICE_FEATURE_SELECT, 1);
    let dev_feat1 = mmio_read32(common, REG_DEVICE_FEATURE);

    let has_virgl = dev_feat0 & FEATURE_VIRGL != 0;
    let has_blob = dev_feat0 & FEATURE_RESOURCE_BLOB != 0;
    let has_context_init = dev_feat0 & FEATURE_CONTEXT_INIT != 0;
    if !has_virgl {
        crate::log::kwarn!("virtgpu: device does not advertise VirGL");
        return None;
    }
    if dev_feat1 & 1 == 0 {
        crate::log::kwarn!("virtgpu: device is not virtio 1.0 modern");
        return None;
    }
    let mut drv0 = FEATURE_VIRGL;
    if has_blob {
        drv0 |= FEATURE_RESOURCE_BLOB;
    }
    if has_context_init {
        drv0 |= FEATURE_CONTEXT_INIT;
    }
    mmio_write32(common, REG_DRIVER_FEATURE_SELECT, 0);
    mmio_write32(common, REG_DRIVER_FEATURE, drv0);
    mmio_write32(common, REG_DRIVER_FEATURE_SELECT, 1);
    mmio_write32(common, REG_DRIVER_FEATURE, 1);
    let st = mmio_read8(common, REG_DEVICE_STATUS);
    mmio_write8(common, REG_DEVICE_STATUS, st | STATUS_FEATURES_OK);
    if mmio_read8(common, REG_DEVICE_STATUS) & STATUS_FEATURES_OK == 0 {
        crate::log::kwarn!("virtgpu: feature negotiation failed");
        return None;
    }

    // control queue 0
    mmio_write16(common, REG_QUEUE_SELECT, 0);
    let qsize = mmio_read16(common, REG_QUEUE_SIZE);
    if qsize < 2 {
        crate::log::kwarn!("virtgpu: no control queue (size {})", qsize);
        return None;
    }
    let desc_bytes = qsize as usize * 16;
    let avail_bytes = 4 + qsize as usize * 2 + 2;
    let used_bytes = 4 + qsize as usize * 8 + 2;
    let desc_pages = desc_bytes.div_ceil(PAGE as usize);
    let avail_pages = avail_bytes.div_ceil(PAGE as usize);
    let used_pages = used_bytes.div_ceil(PAGE as usize);
    let desc_phys = crate::memory::pmm::alloc_contiguous(desc_pages)? as u64;
    let avail_phys = crate::memory::pmm::alloc_contiguous(avail_pages)? as u64;
    let used_phys = crate::memory::pmm::alloc_contiguous(used_pages)? as u64;
    unsafe {
        core::ptr::write_bytes(crate::memory::phys_to_virt(desc_phys as usize) as *mut u8, 0, desc_pages * PAGE as usize);
        core::ptr::write_bytes(crate::memory::phys_to_virt(avail_phys as usize) as *mut u8, 0, avail_pages * PAGE as usize);
        core::ptr::write_bytes(crate::memory::phys_to_virt(used_phys as usize) as *mut u8, 0, used_pages * PAGE as usize);
    }
    mmio_write16(common, REG_QUEUE_SIZE, qsize);
    unsafe {
        core::ptr::write_volatile((common + REG_QUEUE_DESC) as *mut u64, desc_phys);
        core::ptr::write_volatile((common + REG_QUEUE_AVAIL) as *mut u64, avail_phys);
        core::ptr::write_volatile((common + REG_QUEUE_USED) as *mut u64, used_phys);
    }
    fence(Ordering::SeqCst);
    mmio_write16(common, REG_QUEUE_ENABLE, 1);
    let notify_off = mmio_read16(common, REG_QUEUE_NOTIFY_OFF);

    let (shm_phys, shm_len) = match caps.shm {
        Some(sc) => {
            let base = bar_phys(&dev, sc.bar, 0).unwrap_or(0) + sc.offset;
            if base != 0 && sc.length != 0 {
                crate::memory::user_map::register_device_region(base, sc.length);
                (base, sc.length)
            } else {
                (0, 0)
            }
        }
        None => (0, 0),
    };

    let num_capsets = match device_cfg {
        Some(cfg) => unsafe { core::ptr::read_volatile((cfg + 12) as *const u32) },
        None => 0,
    };

    let mut tr = Transport {
        common,
        notify,
        notify_mult: caps.notify_mult,
        device_cfg,
        queue_size: qsize,
        notify_off,
        desc_phys,
        avail_phys,
        used_phys,
        avail_idx: 0,
        last_used: 0,
        shm_phys,
        shm_len,
        has_virgl,
        has_blob,
        has_context_init,
        num_capsets,
        unique,
    };
    mmio_write8(common, REG_DEVICE_STATUS, mmio_read8(common, REG_DEVICE_STATUS) | STATUS_DRIVER_OK);
    // sanity command: fetch display info is not needed, queue will show in capsets.
    crate::log::kinfo!(
        "virtgpu: transport online, qsize {} capsets {} shm {} KiB",
        tr.queue_size,
        tr.num_capsets,
        tr.shm_len / 1024
    );
    Some(tr)
}

#[derive(Clone, Copy, Debug)]
struct CapsetInfo {
    id: u32,
    max_version: u32,
    max_size: u32,
}

struct Resource {
    res_id: u32,
    size: u64,
    /// guest backing pages (legacy resources and host3d_guest blobs)
    phys: u64,
    pages: usize,
    mmap_offset: u64,
    refs: u32,
    flink_name: Option<u32>,
    blob: bool,
    blob_mem: u32,
    mappable: bool,
    attached: bool,
    host3d_shared: bool,
    shm_offset: u64,
}

struct Client {
    ctx_id: u32,
    ctx_created: bool,
    capset_id: u32,
    next_handle: u32,
    handles: BTreeMap<u32, u32>,
}

struct Gpu {
    tr: Transport,
    resources: BTreeMap<u32, Resource>,
    clients: BTreeMap<usize, Client>,
    capsets: Vec<CapsetInfo>,
    next_res_id: u32,
    next_ctx_id: u32,
    next_name: u32,
    next_mmap_offset: u64,
    shm_bump: u64,
}

static GPU: Spinlock<Option<Gpu>> = Spinlock::new(None);

fn with_gpu<T>(f: impl FnOnce(&mut Gpu) -> Result<T, FsError>) -> Result<T, FsError> {
    let mut guard = GPU.lock();
    match guard.as_mut() {
        Some(g) => f(g),
        None => Err(FsError::NoDevice),
    }
}

impl Gpu {
    fn client_mut(&mut self, file: usize) -> &mut Client {
        if !self.clients.contains_key(&file) {
            let ctx_id = self.next_ctx_id;
            self.next_ctx_id += 1;
            self.clients.insert(
                file,
                Client {
                    ctx_id,
                    ctx_created: false,
                    capset_id: 0,
                    next_handle: 1,
                    handles: BTreeMap::new(),
                },
            );
        }
        self.clients.get_mut(&file).unwrap()
    }

    fn default_capset(&self) -> u32 {
        if self.capsets.iter().any(|c| c.id == 2) {
            2
        } else if self.capsets.iter().any(|c| c.id == 1) {
            1
        } else {
            self.capsets.first().map(|c| c.id).unwrap_or(1)
        }
    }

    fn ensure_context(&mut self, file: usize) -> Result<u32, FsError> {
        let default_caps = self.default_capset();
        let (ctx_id, capset, need) = {
            let c = self.client_mut(file);
            let capset = if c.capset_id != 0 { c.capset_id } else { default_caps };
            (c.ctx_id, capset, !c.ctx_created)
        };
        if need {
            let mut cmd = cmd_hdr(CMD_CTX_CREATE, ctx_id);
            put_u32(&mut cmd, 4u32); // nlen
            let ctx_init = if self.tr.has_context_init { capset } else { 0 };
            put_u32(&mut cmd, ctx_init);
            let mut name = [0u8; 64];
            name[..4].copy_from_slice(b"virg");
            put_bytes(&mut cmd, &name);
            self.tr.ctrl(&cmd, 24)?;
            let c = self.client_mut(file);
            c.ctx_created = true;
            c.capset_id = capset;
        }
        Ok(ctx_id)
    }

    fn add_handle(&mut self, file: usize, res_id: u32, res_size: u64) -> u32 {
        let c = self.client_mut(file);
        let mut h = c.next_handle.max(1);
        while h == 0 || c.handles.contains_key(&h) {
            h = h.wrapping_add(1).max(1);
        }
        c.next_handle = h.wrapping_add(1).max(1);
        c.handles.insert(h, res_id);
        if let Some(r) = self.resources.get_mut(&res_id) {
            r.refs += 1;
            let _ = res_size;
        }
        h
    }

    fn res_of(&self, file: usize, handle: u32) -> Option<u32> {
        self.clients.get(&file)?.handles.get(&handle).copied()
    }

    fn alloc_mmap_offset(&mut self, size: u64) -> u64 {
        let off = self.next_mmap_offset;
        self.next_mmap_offset += align_up(size, PAGE).max(PAGE);
        off
    }

    fn alloc_backing(&mut self, size: u64) -> Result<(u64, usize), FsError> {
        let pages = (size as usize).div_ceil(PAGE as usize).max(1);
        let phys = crate::memory::pmm::alloc_contiguous(pages)
            .ok_or(FsError::OutOfSpace)? as u64;
        unsafe {
            core::ptr::write_bytes(crate::memory::phys_to_virt(phys as usize) as *mut u8, 0, pages * PAGE as usize);
        }
        crate::memory::user_map::register_device_region(phys, pages as u64 * PAGE);
        Ok((phys, pages))
    }

    fn ctrl_create_3d(&mut self, res_id: u32, rc: &[u8]) -> Result<(), FsError> {
        let target = rd_u32(rc, 0);
        let format = rd_u32(rc, 4);
        let bind = rd_u32(rc, 8);
        let width = rd_u32(rc, 12);
        let height = rd_u32(rc, 16);
        let depth = rd_u32(rc, 20);
        let array_size = rd_u32(rc, 24);
        let last_level = rd_u32(rc, 28);
        let nr_samples = rd_u32(rc, 32);
        let flags = rd_u32(rc, 36);
        let mut cmd = cmd_hdr(CMD_RESOURCE_CREATE_3D, 0);
        put_u32(&mut cmd, res_id);
        put_u32(&mut cmd, target);
        put_u32(&mut cmd, format);
        put_u32(&mut cmd, bind);
        put_u32(&mut cmd, width);
        put_u32(&mut cmd, height);
        put_u32(&mut cmd, depth);
        put_u32(&mut cmd, array_size);
        put_u32(&mut cmd, last_level);
        put_u32(&mut cmd, nr_samples);
        put_u32(&mut cmd, flags);
        put_u32(&mut cmd, 0);
        self.tr.ctrl(&cmd, 24)?;
        Ok(())
    }

    fn ctrl_attach_backing(&mut self, res_id: u32, phys: u64, size: u64) -> Result<(), FsError> {
        let mut cmd = cmd_hdr(CMD_RESOURCE_ATTACH_BACKING, 0);
        put_u32(&mut cmd, res_id);
        put_u32(&mut cmd, 1);
        put_u64(&mut cmd, phys);
        put_u32(&mut cmd, size as u32);
        put_u32(&mut cmd, 0);
        self.tr.ctrl(&cmd, 24)?;
        Ok(())
    }

    fn ctrl_submit(&mut self, ctx_id: u32, body: &[u8]) -> Result<(), FsError> {
        let mut cmd = cmd_hdr(CMD_SUBMIT_3D, ctx_id);
        put_u32(&mut cmd, body.len() as u32);
        put_u32(&mut cmd, 0);
        put_bytes(&mut cmd, body);
        self.tr.ctrl(&cmd, 24)?;
        Ok(())
    }

    fn release_ref(&mut self, res_id: u32) {
        let remove = match self.resources.get_mut(&res_id) {
            Some(r) => {
                if r.refs > 0 {
                    r.refs -= 1;
                }
                r.refs == 0
            }
            None => false,
        };
        if !remove {
            return;
        }
        let r = match self.resources.remove(&res_id) {
            Some(r) => r,
            None => return,
        };
        if r.host3d_shared {
            let mut cmd = cmd_hdr(CMD_RESOURCE_UNMAP_BLOB, 0);
            put_u32(&mut cmd, res_id);
            put_u32(&mut cmd, 0);
            let _ = self.tr.ctrl(&cmd, 24);
        }
        let mut cmd = cmd_hdr(CMD_RESOURCE_UNREF, 0);
        put_u32(&mut cmd, res_id);
        put_u32(&mut cmd, 0);
        let _ = self.tr.ctrl(&cmd, 24);
        if r.pages > 0 {
            crate::memory::pmm::free_dma_pages(r.phys, r.pages);
        }
    }

    fn destroy_client(&mut self, file: usize) {
        let client = match self.clients.remove(&file) {
            Some(c) => c,
            None => return,
        };
        let handles: Vec<u32> = client.handles.values().copied().collect();
        for res_id in handles {
            self.release_ref(res_id);
        }
        if client.ctx_created {
            let mut cmd = cmd_hdr(CMD_CTX_DESTROY, client.ctx_id);
            cmd.truncate(24);
            let _ = self.tr.ctrl(&cmd, 24);
        }
    }

    fn mmap_for_file(&self, file: usize, offset: u64, len: u64) -> Option<(u64, u64)> {
        let c = self.clients.get(&file)?;
        for res_id in c.handles.values() {
            if let Some(r) = self.resources.get(res_id) {
                if r.mmap_offset == offset {
                    if !r.mappable {
                        return None;
                    }
                    let phys_base = if r.host3d_shared {
                        if self.tr.shm_phys == 0 {
                            return None;
                        }
                        self.tr.shm_phys + r.shm_offset
                    } else {
                        r.phys
                    };
                    let _ = len;
                    return Some((phys_base, r.size));
                }
            }
        }
        None
    }

    fn prime_phys(&self, res_id: u32) -> Option<(u64, u64)> {
        let r = self.resources.get(&res_id)?;
        if !r.mappable {
            return None;
        }
        let phys = if r.host3d_shared {
            self.tr.shm_phys + r.shm_offset
        } else {
            r.phys
        };
        Some((phys, r.size))
    }
}

fn init_capsets(g: &mut Gpu) {
    let count = g.tr.num_capsets.min(16);
    for idx in 0..count {
        let mut cmd = cmd_hdr(CMD_GET_CAPSET_INFO, 0);
        put_u32(&mut cmd, idx);
        put_u32(&mut cmd, 0);
        if let Ok(resp) = g.tr.ctrl(&cmd, 40) {
            if rd_u32(&resp, 0) == RESP_OK_CAPSET_INFO {
                let id = rd_u32(&resp, 24);
                let max_version = rd_u32(&resp, 28);
                let max_size = rd_u32(&resp, 32);
                g.capsets.push(CapsetInfo { id, max_version, max_size });
            }
        }
    }
    crate::log::kinfo!("virtgpu: {} capset(s) discovered", g.capsets.len());
}

fn capset_mask(g: &Gpu) -> u64 {
    let mut mask = 0u64;
    for c in &g.capsets {
        if c.id < 64 {
            mask |= 1u64 << c.id;
        }
    }
    mask
}

pub fn init() -> Option<VnodeRef> {
    let tr = probe_transport()?;
    let mut gpu = Gpu {
        tr,
        resources: BTreeMap::new(),
        clients: BTreeMap::new(),
        capsets: Vec::new(),
        next_res_id: 1,
        next_ctx_id: 1,
        next_name: 1,
        next_mmap_offset: 0,
        shm_bump: 0,
    };
    init_capsets(&mut gpu);
    if gpu.capsets.is_empty() {
        crate::log::kwarn!("virtgpu: no VirGL capset, render node not registered");
        return None;
    }
    GPU.lock().replace(gpu);
    crate::log::kinfo!("virtgpu: renderD128 online");
    Some(Arc::new(VirtGpuNode { file: 0 }))
}

struct VirtGpuNode {
    file: usize,
}
impl Drop for VirtGpuNode {
    fn drop(&mut self) {
        if self.file != 0 {
            let _ = with_gpu(|g| {
                g.destroy_client(self.file);
                Ok(())
            });
        }
    }
}

static NODE_MODE: AtomicU32 = AtomicU32::new(0o666);
static NODE_UID: AtomicU32 = AtomicU32::new(0);
static NODE_GID: AtomicU32 = AtomicU32::new(0);

impl Vnode for VirtGpuNode {
    fn kind(&self) -> NodeKind {
        NodeKind::CharDevice
    }
    fn mode(&self) -> u32 {
        NODE_MODE.load(Ordering::Relaxed)
    }
    fn uid(&self) -> u32 {
        NODE_UID.load(Ordering::Relaxed)
    }
    fn gid(&self) -> u32 {
        NODE_GID.load(Ordering::Relaxed)
    }
    fn set_mode(&self, mode: u32) -> Result<(), FsError> {
        NODE_MODE.store(mode & driver_common::S_PERM_MASK, Ordering::Relaxed);
        Ok(())
    }
    fn set_owner(&self, uid: u32, gid: u32) -> Result<(), FsError> {
        if uid != u32::MAX {
            NODE_UID.store(uid, Ordering::Relaxed);
        }
        if gid != u32::MAX {
            NODE_GID.store(gid, Ordering::Relaxed);
        }
        Ok(())
    }
    fn rdev(&self) -> u32 {
        (DRM_MAJOR << 8) | RENDER_MINOR
    }
    fn pollable(&self) -> bool {
        true
    }
    fn poll_events(&self, interest: u16) -> u16 {
        interest & driver_common::POLLOUT
    }
    fn mmap_phys_at(&self, _task: usize, offset: u64, len: u64) -> Option<(u64, u64)> {
        with_gpu(|g| Ok(g.mmap_for_file(self.file, offset, len)))
            .ok()
            .flatten()
    }
    fn ioctl_as(&self, task: usize, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        ioctl(self.file, task, cmd, data)
    }
}

fn copy_string(data: &mut [u8], len_off: usize, ptr_off: usize, string: &[u8]) {
    if data.len() < ptr_off + 8 {
        return;
    }
    let cap = rd_u32(data, len_off) as usize;
    let ptr = rd_u64(data, ptr_off);
    wr_u32(data, len_off, string.len() as u32);
    if ptr != 0 && cap > 0 {
        let n = cap.min(string.len());
        if let Some(user) = unsafe { crate::abi::user_ptr_bytes(ptr, n as u64) } {
            user.copy_from_slice(&string[..n]);
        }
    }
}

fn drm_version(data: &mut [u8]) -> Result<(), FsError> {
    if data.len() != core::mem::size_of::<uapi::DrmVersion>() {
        return Err(FsError::Invalid);
    }
    wr_i32(data, 0, 0); // major
    wr_i32(data, 4, 1); // minor
    wr_i32(data, 8, 0); // patchlevel
    // name_len@12, name_ptr@16, date_len@24, date_ptr@32, desc_len@40, desc_ptr@48
    copy_string(data, 12, 16, b"virtio_gpu");
    copy_string(data, 24, 32, b"20261228");
    copy_string(data, 40, 48, b"Samsara virtio-gpu (VirGL)");
    Ok(())
}

fn str_buf(data: &mut [u8], len_off: usize, ptr_off: usize, string: &[u8]) {
    copy_string(data, len_off, ptr_off, string);
}

fn ioctl(file: usize, task: usize, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
    use uapi::*;
    match cmd {
        IOCTL_VERSION => drm_version(data),
        IOCTL_GET_UNIQUE => {
            let unique = with_gpu(|g| Ok(g.tr.unique.clone()))?;
            // struct drm_unique { size_t unique_len; char *unique; }
            str_buf(data, 0, 8, &unique);
            Ok(())
        }
        IOCTL_SET_VERSION | IOCTL_SET_CLIENT_CAP => Ok(()),
        IOCTL_GET_CAP => {
            let cap = rd_u64(data, 0);
            let val: u64 = match cap {
                CAP_DUMB_BUFFER => 1,
                CAP_DUMB_PREFERRED_DEPTH => 32,
                CAP_DUMB_PREFER_SHADOW => 0,
                CAP_PRIME => 1,
                CAP_TIMESTAMP_MONOTONIC => 1,
                CAP_ADDFB2_MODIFIERS => 0,
                CAP_SYNCOBJ | CAP_SYNCOBJ_TIMELINE => 0,
                _ => 0,
            };
            wr_u64(data, 8, val);
            Ok(())
        }
        IOCTL_GET_MAGIC => {
            wr_u32(data, 0, 0);
            wr_u32(data, 4, 1);
            Ok(())
        }
        IOCTL_AUTH_MAGIC | IOCTL_SET_MASTER | IOCTL_DROP_MASTER => Ok(()),
        IOCTL_GEM_CLOSE => {
            let handle = rd_u32(data, 0);
            with_gpu(|g| {
                let res_id = g.res_of(file, handle).ok_or(FsError::Invalid)?;
                if let Some(c) = g.clients.get_mut(&file) {
                    c.handles.remove(&handle);
                }
                g.release_ref(res_id);
                Ok(())
            })
        }
        IOCTL_GEM_FLINK => {
            let handle = rd_u32(data, 0);
            let name = with_gpu(|g| {
                let res_id = g.res_of(file, handle).ok_or(FsError::Invalid)?;
                let existing = g.resources.get(&res_id).and_then(|r| r.flink_name);
                if let Some(n) = existing {
                    return Ok(n);
                }
                let name = g.next_name;
                g.next_name = g.next_name.wrapping_add(1).max(1);
                if g.next_name == 0 {
                    g.next_name = 1;
                }
                if let Some(r) = g.resources.get_mut(&res_id) {
                    r.flink_name = Some(name);
                    r.refs += 1;
                }
                Ok(name)
            })?;
            wr_u32(data, 4, name);
            Ok(())
        }
        IOCTL_GEM_OPEN => {
            let name = rd_u32(data, 0);
            let (handle, size) = with_gpu(|g| {
                let res_id = g
                    .resources
                    .iter()
                    .find(|(_, r)| r.flink_name == Some(name))
                    .map(|(id, _)| *id)
                    .ok_or(FsError::NotFound)?;
                let size = g.resources[&res_id].size;
                let h = g.add_handle(file, res_id, size);
                Ok((h, size))
            })?;
            wr_u32(data, 4, handle);
            wr_u64(data, 8, size);
            Ok(())
        }
        IOCTL_PRIME_HANDLE_TO_FD => {
            let handle = rd_u32(data, 0);
            let flags = rd_u32(data, 4);
            let res_id = with_gpu(|g| {
                let res_id = g.res_of(file, handle).ok_or(FsError::Invalid)?;
                if let Some(r) = g.resources.get_mut(&res_id) {
                    r.refs += 1;
                }
                Ok(res_id)
            })?;
            let size = with_gpu(|g| Ok(g.resources.get(&res_id).map(|r| r.size).unwrap_or(0)))?;
            let node: VnodeRef = Arc::new(PrimeNode { res_id, size });
            let cloexec = flags & DRM_CLOEXEC != 0;
            let fd = crate::vfs::fdtab::install_full_cloexec(
                task,
                node,
                crate::vfs::O_RDWR,
                0,
                cloexec,
            ) as i32;
            wr_i32(data, 8, fd);
            Ok(())
        }
        IOCTL_PRIME_FD_TO_HANDLE => {
            let fd = rd_i32(data, 8);
            if fd < 0 {
                return Err(FsError::Invalid);
            }
            let node = crate::vfs::fdtab::get(task, fd as usize)?;
            let res_id = node.prime_resource().ok_or(FsError::Invalid)?;
            let (handle, size) = with_gpu(|g| {
                let size = g.resources.get(&res_id).ok_or(FsError::Invalid)?.size;
                let h = g.add_handle(file, res_id, size);
                Ok((h, size))
            })?;
            wr_u32(data, 0, handle);
            let _ = size;
            Ok(())
        }
        IOCTL_VIRTGPU_GETPARAM => {
            let param = rd_u64(data, 0);
            let ptr = rd_u64(data, 8);
            let val: i32 = with_gpu(|g| {
                Ok(match param {
                    VIRTGPU_PARAM_3D_FEATURES => 1,
                    VIRTGPU_PARAM_CAPSET_QUERY_FIX => 1,
                    VIRTGPU_PARAM_RESOURCE_BLOB => {
                        if g.tr.has_blob { 1 } else { 0 }
                    }
                    VIRTGPU_PARAM_HOST_VISIBLE => {
                        if g.tr.shm_phys != 0 { 1 } else { 0 }
                    }
                    VIRTGPU_PARAM_CONTEXT_INIT => {
                        if g.tr.has_context_init { 1 } else { 0 }
                    }
                    VIRTGPU_PARAM_SUPPORTED_CAPSET_IDS => capset_mask(g) as i32,
                    VIRTGPU_PARAM_CROSS_DEVICE => 0,
                    _ => return Err(FsError::NotFound),
                })
            })?;
            if ptr == 0 {
                return Err(FsError::Invalid);
            }
            if let Some(user) = unsafe { crate::abi::user_bytes_mut(ptr, 4) } {
                user.copy_from_slice(&val.to_le_bytes());
            } else {
                return Err(FsError::AccessDenied);
            }
            Ok(())
        }
        IOCTL_VIRTGPU_CONTEXT_INIT => {
            if data.len() < 16 {
                return Err(FsError::Invalid);
            }
            let num = rd_u32(data, 0);
            let params_ptr = rd_u64(data, 8);
            if num > 4 {
                return Err(FsError::Invalid);
            }
            let mut capset_id: Option<u32> = None;
            for i in 0..num {
                let addr = params_ptr + i as u64 * 16;
                let bytes = unsafe { crate::abi::user_ptr_bytes(addr, 16) }
                    .ok_or(FsError::AccessDenied)?;
                let p = u64::from_le_bytes(bytes[0..8].try_into().unwrap());
                let v = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
                match p {
                    VIRTGPU_CONTEXT_PARAM_CAPSET_ID => {
                        if v > u32::MAX as u64 || capset_id.is_some() {
                            return Err(FsError::Invalid);
                        }
                        capset_id = Some(v as u32);
                    }
                    VIRTGPU_CONTEXT_PARAM_NUM_RINGS => {
                        if v > 64 {
                            return Err(FsError::Invalid);
                        }
                    }
                    VIRTGPU_CONTEXT_PARAM_POLL_RINGS_MASK => {}
                    VIRTGPU_CONTEXT_PARAM_DEBUG_NAME => {}
                    _ => return Err(FsError::Invalid),
                }
            }
            with_gpu(|g| {
                if g.clients.get(&file).map(|c| c.ctx_created).unwrap_or(false) {
                    return Err(FsError::Exists);
                }
                let cid = capset_id.unwrap_or_else(|| g.default_capset());
                if !g.capsets.iter().any(|c| c.id == cid) {
                    return Err(FsError::Invalid);
                }
                {
                    let c = g.client_mut(file);
                    if c.capset_id != 0 && c.capset_id != cid {
                        return Err(FsError::Invalid);
                    }
                    c.capset_id = cid;
                }
                g.ensure_context(file)?;
                Ok(())
            })
        }
        IOCTL_VIRTGPU_GET_CAPS => {
            if data.len() < 24 {
                return Err(FsError::Invalid);
            }
            let capset_id = rd_u32(data, 0);
            let capset_ver = rd_u32(data, 4);
            let addr = rd_u64(data, 8);
            let size = rd_u32(data, 16);
            if size == 0 || addr == 0 {
                return Err(FsError::Invalid);
            }
            with_gpu(|g| {
                let info = *g
                    .capsets
                    .iter()
                    .find(|c| c.id == capset_id)
                    .ok_or(FsError::Invalid)?;
                if info.max_version < capset_ver {
                    return Err(FsError::Invalid);
                }
                let max_size = info.max_size.min(16 * 1024 * 1024);
                let mut cmd = cmd_hdr(CMD_GET_CAPSET, 0);
                put_u32(&mut cmd, capset_id);
                put_u32(&mut cmd, capset_ver);
                let resp = g.tr.ctrl(&cmd, 24 + max_size as usize)?;
                if rd_u32(&resp, 0) != RESP_OK_CAPSET {
                    return Err(FsError::Invalid);
                }
                let copy = (size.min(max_size)) as usize;
                if let Some(user) = unsafe { crate::abi::user_bytes_mut(addr, copy as u64) } {
                    user.copy_from_slice(&resp[24..24 + copy]);
                } else {
                    return Err(FsError::AccessDenied);
                }
                Ok(())
            })
        }
        IOCTL_VIRTGPU_RESOURCE_CREATE => {
            if data.len() < 56 {
                return Err(FsError::Invalid);
            }
            let rc = data[..56].to_vec();
            let (handle, res_id) = with_gpu(|g| {
                let ctx_id = g.ensure_context(file)?;
                let _ = ctx_id;
                let res_id = g.next_res_id;
                g.next_res_id = g.next_res_id.wrapping_add(1).max(2);
                let requested = rd_u32(&rc, 48) as u64;
                let size = align_up(if requested == 0 { PAGE } else { requested }, PAGE);
                let (phys, pages) = g.alloc_backing(size)?;
                if let Err(e) = g.ctrl_create_3d(res_id, &rc) {
                    crate::memory::pmm::free_dma_pages(phys, pages);
                    return Err(e);
                }
                if let Err(e) = g.ctrl_attach_backing(res_id, phys, size) {
                    let mut cmd = cmd_hdr(CMD_RESOURCE_UNREF, 0);
                    put_u32(&mut cmd, res_id);
                    put_u32(&mut cmd, 0);
                    let _ = g.tr.ctrl(&cmd, 24);
                    crate::memory::pmm::free_dma_pages(phys, pages);
                    return Err(e);
                }
                let mmap_offset = g.alloc_mmap_offset(size);
                g.resources.insert(
                    res_id,
                    Resource {
                        res_id,
                        size,
                        phys,
                        pages,
                        mmap_offset,
                        refs: 0,
                        flink_name: None,
                        blob: false,
                        blob_mem: 0,
                        mappable: true,
                        attached: true,
                        host3d_shared: false,
                        shm_offset: 0,
                    },
                );
                let h = g.add_handle(file, res_id, size);
                Ok((h, res_id))
            })?;
            wr_u32(data, 40, handle);
            wr_u32(data, 44, res_id);
            Ok(())
        }
        IOCTL_VIRTGPU_RESOURCE_CREATE_BLOB => {
            if data.len() < 48 {
                return Err(FsError::Invalid);
            }
            let blob_mem = rd_u32(data, 0);
            let blob_flags = rd_u32(data, 4);
            let size_req = rd_u64(data, 16);
            let cmd_size = rd_u32(data, 28);
            let cmd_ptr = rd_u64(data, 32);
            let blob_id = rd_u64(data, 40);
            let inline_cmd: Vec<u8> = if cmd_size > 0 {
                if cmd_size > 16 * 1024 * 1024 || cmd_ptr == 0 {
                    return Err(FsError::Invalid);
                }
                let bytes = unsafe { crate::abi::user_ptr_bytes(cmd_ptr, cmd_size as u64) }
                    .ok_or(FsError::AccessDenied)?;
                bytes.to_vec()
            } else {
                Vec::new()
            };
            let allows_supported = blob_mem == BLOB_MEM_GUEST
                || blob_mem == BLOB_MEM_HOST3D
                || blob_mem == BLOB_MEM_HOST3D_GUEST;
            if !allows_supported {
                return Err(FsError::Invalid);
            }
            let (handle, res_id) = with_gpu(|g| {
                if !g.tr.has_blob {
                    return Err(FsError::Invalid);
                }
                let ctx_id = g.ensure_context(file)?;
                if !inline_cmd.is_empty() {
                    g.ctrl_submit(ctx_id, &inline_cmd)?;
                }
                let res_id = g.next_res_id;
                g.next_res_id = g.next_res_id.wrapping_add(1).max(2);
                let size = align_up(if size_req == 0 { PAGE } else { size_req }, PAGE);
                let mappable = blob_flags & BLOB_FLAG_USE_MAPPABLE != 0;
                let use_shared = blob_mem == BLOB_MEM_HOST3D
                    && mappable
                    && g.tr.shm_phys != 0
                    && g.tr.shm_len != 0;
                let mut phys = 0u64;
                let mut pages = 0usize;
                let mut host3d_shared = false;
                let mut shm_offset = 0u64;
                let mut send_mem: Option<(u64, u64)> = None;
                let internal_mem;
                if use_shared {
                    let off = align_up(g.shm_bump, PAGE);
                    if off.checked_add(size).map_or(true, |e| e > g.tr.shm_len) {
                        return Err(FsError::OutOfSpace);
                    }
                    g.shm_bump = off + size;
                    shm_offset = off;
                    host3d_shared = true;
                    internal_mem = BLOB_MEM_HOST3D;
                } else {
                    let (p, pg) = g.alloc_backing(size)?;
                    phys = p;
                    pages = pg;
                    send_mem = Some((p, size));
                    internal_mem = if blob_mem == BLOB_MEM_GUEST {
                        BLOB_MEM_GUEST
                    } else {
                        BLOB_MEM_HOST3D_GUEST
                    };
                }
                // RESOURCE_CREATE_BLOB
                let mut cmd = cmd_hdr(CMD_RESOURCE_CREATE_BLOB, ctx_id);
                put_u32(&mut cmd, res_id);
                put_u32(&mut cmd, internal_mem);
                put_u32(&mut cmd, blob_flags & !BLOB_FLAG_USE_MAPPABLE | if use_shared { BLOB_FLAG_USE_MAPPABLE } else { 0 });
                put_u32(&mut cmd, if send_mem.is_some() { 1 } else { 0 });
                put_u64(&mut cmd, blob_id);
                put_u64(&mut cmd, size);
                if let Some((p, sz)) = send_mem {
                    put_u64(&mut cmd, p);
                    put_u32(&mut cmd, sz as u32);
                    put_u32(&mut cmd, 0);
                }
                if let Err(e) = g.tr.ctrl(&cmd, 24) {
                    if pages > 0 {
                        crate::memory::pmm::free_dma_pages(phys, pages);
                    }
                    return Err(e);
                }
                if host3d_shared {
                    let mut mcmd = cmd_hdr(CMD_RESOURCE_MAP_BLOB, 0);
                    put_u32(&mut mcmd, res_id);
                    put_u32(&mut mcmd, 0);
                    put_u64(&mut mcmd, shm_offset);
                    if let Err(e) = g.tr.ctrl(&mcmd, 32) {
                        let mut ucmd = cmd_hdr(CMD_RESOURCE_UNREF, 0);
                        put_u32(&mut ucmd, res_id);
                        put_u32(&mut ucmd, 0);
                        let _ = g.tr.ctrl(&ucmd, 24);
                        return Err(e);
                    }
                }
                let mmap_offset = g.alloc_mmap_offset(size);
                g.resources.insert(
                    res_id,
                    Resource {
                        res_id,
                        size,
                        phys,
                        pages,
                        mmap_offset,
                        refs: 0,
                        flink_name: None,
                        blob: true,
                        blob_mem,
                        mappable: mappable,
                        attached: pages > 0,
                        host3d_shared,
                        shm_offset,
                    },
                );
                let h = g.add_handle(file, res_id, size);
                Ok((h, res_id))
            })?;
            wr_u32(data, 8, handle);
            wr_u32(data, 12, res_id);
            Ok(())
        }
        IOCTL_VIRTGPU_RESOURCE_INFO => {
            let handle = rd_u32(data, 0);
            with_gpu(|g| {
                let res_id = g.res_of(file, handle).ok_or(FsError::Invalid)?;
                let r = g.resources.get(&res_id).ok_or(FsError::Invalid)?;
                wr_u32(data, 0, handle);
                wr_u32(data, 4, res_id);
                wr_u32(data, 8, r.size as u32);
                wr_u32(data, 12, r.blob_mem);
                Ok(())
            })
        }
        IOCTL_VIRTGPU_MAP => {
            let handle = rd_u32(data, 8);
            with_gpu(|g| {
                let res_id = g.res_of(file, handle).ok_or(FsError::Invalid)?;
                let r = g.resources.get(&res_id).ok_or(FsError::Invalid)?;
                if !r.mappable {
                    return Err(FsError::Invalid);
                }
                wr_u64(data, 0, r.mmap_offset);
                Ok(())
            })
        }
        IOCTL_VIRTGPU_TRANSFER_TO_HOST | IOCTL_VIRTGPU_TRANSFER_FROM_HOST => {
            if data.len() < 44 {
                return Err(FsError::Invalid);
            }
            let to_host = cmd == IOCTL_VIRTGPU_TRANSFER_TO_HOST;
            let handle = rd_u32(data, 0);
            let x = rd_u32(data, 4);
            let y = rd_u32(data, 8);
            let z = rd_u32(data, 12);
            let w = rd_u32(data, 16);
            let h = rd_u32(data, 20);
            let d = rd_u32(data, 24);
            let level = rd_u32(data, 28);
            let offset = rd_u32(data, 32);
            let stride = rd_u32(data, 36);
            let layer_stride = rd_u32(data, 40);
            with_gpu(|g| {
                let res_id = g.res_of(file, handle).ok_or(FsError::Invalid)?;
                if !g.resources.contains_key(&res_id) {
                    return Err(FsError::Invalid);
                }
                let ctx_id = g.ensure_context(file)?;
                let mut cmd = cmd_hdr(
                    if to_host { CMD_TRANSFER_TO_HOST_3D } else { CMD_TRANSFER_FROM_HOST_3D },
                    ctx_id,
                );
                put_u32(&mut cmd, x);
                put_u32(&mut cmd, y);
                put_u32(&mut cmd, z);
                put_u32(&mut cmd, w);
                put_u32(&mut cmd, h);
                put_u32(&mut cmd, d);
                put_u64(&mut cmd, offset as u64);
                put_u32(&mut cmd, res_id);
                put_u32(&mut cmd, level);
                put_u32(&mut cmd, stride);
                put_u32(&mut cmd, layer_stride);
                g.tr.ctrl(&cmd, 24)?;
                Ok(())
            })
        }
        IOCTL_VIRTGPU_WAIT => {
            let handle = rd_u32(data, 0);
            let _flags = rd_u32(data, 4);
            with_gpu(|g| {
                let res_id = g.res_of(file, handle).ok_or(FsError::Invalid)?;
                if !g.resources.contains_key(&res_id) {
                    return Err(FsError::Invalid);
                }
                Ok(())
            })
        }
        IOCTL_VIRTGPU_EXECBUFFER => {
            if data.len() < 64 {
                return Err(FsError::Invalid);
            }
            let flags = rd_u32(data, 0);
            let size = rd_u32(data, 4);
            let cmd_ptr = rd_u64(data, 8);
            let handles_ptr = rd_u64(data, 16);
            let num_handles = rd_u32(data, 24);
            if flags & !(VIRTGPU_EXECBUF_FENCE_FD_IN | VIRTGPU_EXECBUF_FENCE_FD_OUT | VIRTGPU_EXECBUF_RING_IDX) != 0 {
                return Err(FsError::Invalid);
            }
            if num_handles > 65536 || size > 32 * 1024 * 1024 {
                return Err(FsError::Invalid);
            }
            let body: Vec<u8> = if size > 0 {
                if cmd_ptr == 0 {
                    return Err(FsError::Invalid);
                }
                let bytes = unsafe { crate::abi::user_ptr_bytes(cmd_ptr, size as u64) }
                    .ok_or(FsError::AccessDenied)?;
                bytes.to_vec()
            } else {
                Vec::new()
            };
            let mut handle_list = Vec::new();
            for i in 0..num_handles {
                let addr = handles_ptr + i as u64 * 4;
                let b = unsafe { crate::abi::user_ptr_bytes(addr, 4) }
                    .ok_or(FsError::AccessDenied)?;
                handle_list.push(u32::from_le_bytes(b[..4].try_into().unwrap()));
            }
            with_gpu(|g| {
                for h in &handle_list {
                    let res_id = g.res_of(file, *h).ok_or(FsError::Invalid)?;
                    if !g.resources.contains_key(&res_id) {
                        return Err(FsError::Invalid);
                    }
                }
                let ctx_id = g.ensure_context(file)?;
                if !body.is_empty() {
                    g.ctrl_submit(ctx_id, &body)?;
                }
                Ok(())
            })?;
            if flags & VIRTGPU_EXECBUF_FENCE_FD_OUT != 0 {
                let node: VnodeRef = Arc::new(FenceNode);
                let fd = crate::vfs::fdtab::install_full_cloexec(
                    task,
                    node,
                    crate::vfs::O_RDWR,
                    0,
                    true,
                ) as i32;
                wr_i32(data, 28, fd);
            }
            Ok(())
        }
        _ => Err(FsError::NotSupported),
    }
}

struct FenceNode;

impl Vnode for FenceNode {
    fn kind(&self) -> NodeKind {
        NodeKind::Pipe
    }
    fn pollable(&self) -> bool {
        true
    }
    fn waits_in_io(&self) -> bool {
        false
    }
    fn readable_now(&self) -> bool {
        true
    }
    fn writable_now(&self) -> bool {
        false
    }
    fn ioctl_as(&self, task: usize, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        match cmd {
            uapi::SYNC_IOC_MERGE => {
                if data.len() < 48 {
                    return Err(FsError::Invalid);
                }
                let node: VnodeRef = Arc::new(FenceNode);
                let fd = crate::vfs::fdtab::install_full_cloexec(
                    task,
                    node,
                    crate::vfs::O_RDWR,
                    0,
                    true,
                ) as i32;
                wr_i32(data, 36, fd);
                Ok(())
            }
            uapi::SYNC_IOC_FILE_INFO => {
                if data.len() < 56 {
                    return Err(FsError::Invalid);
                }
                wr_i32(data, 32, 0); // status: signaled
                wr_u32(data, 36, 0); // flags
                wr_u32(data, 40, 0); // num_fences
                wr_u32(data, 44, 0);
                Ok(())
            }
            _ => Err(FsError::NotSupported),
        }
    }
}

struct PrimeNode {
    res_id: u32,
    size: u64,
}
impl Drop for PrimeNode {
    fn drop(&mut self) {
        let _ = with_gpu(|g| {
            g.release_ref(self.res_id);
            Ok(())
        });
    }
}
impl Vnode for PrimeNode {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }
    fn size_hint(&self) -> u64 {
        self.size
    }
    fn file_size(&self) -> u64 {
        self.size
    }
    fn mmap_phys_at(&self, _task: usize, offset: u64, len: u64) -> Option<(u64, u64)> {
        if offset != 0 {
            return None;
        }
        let _ = len;
        with_gpu(|g| Ok(g.prime_phys(self.res_id)))
            .ok()
            .flatten()
    }
    fn prime_resource(&self) -> Option<u32> {
        Some(self.res_id)
    }
}

/// Give each open of the render node its own client state.
pub fn open_file(node: VnodeRef) -> VnodeRef {
    if node.kind() != NodeKind::CharDevice || node.rdev() != ((DRM_MAJOR << 8) | RENDER_MINOR) {
        return node;
    }
    Arc::new(VirtGpuNode {
        file: NEXT_FILE.fetch_add(1, Ordering::Relaxed),
    })
}

static NEXT_FILE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(1 << 29);

/// called when a render-node file is opened; returns the root node for `open_file`.
pub fn render_node() -> VnodeRef {
    Arc::new(VirtGpuNode { file: 0 })
}

/// resource lookup from a prime/import fd node.
pub fn prime_phys_for(res_id: u32) -> Option<(u64, u64)> {
    with_gpu(|g| Ok(g.prime_phys(res_id))).ok().flatten()
}

#[allow(dead_code)]
fn _unused(_: u32) {
    let _ = RESP_OK_NODATA;
}
