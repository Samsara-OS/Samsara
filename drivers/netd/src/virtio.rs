// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! generic virtio transport over pci (virtio 1.0 modern).

#![allow(missing_docs)]

extern crate alloc;

use core::hint::spin_loop;
use core::sync::atomic::{fence, Ordering};

use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use driver_common::{DriverError, DriverResult, map_device_mmio};

use crate::pci::PciDevice;

// common config register offsets (virtio 1.0 spec).

pub mod reg {
    pub const DEVICE_FEATURE_SELECT: u64 = 0x00;
    pub const DEVICE_FEATURE: u64 = 0x04;
    pub const DRIVER_FEATURE_SELECT: u64 = 0x08;
    pub const DRIVER_FEATURE: u64 = 0x0C;
    pub const MSIX_CONFIG: u64 = 0x10;
    pub const NUM_QUEUES: u64 = 0x12;
    pub const DEVICE_STATUS: u64 = 0x14;
    pub const CONFIG_GENERATION: u64 = 0x15;
    pub const QUEUE_SELECT: u64 = 0x16;
    pub const QUEUE_SIZE: u64 = 0x18;
    pub const QUEUE_MSIX_VECTOR: u64 = 0x1A;
    pub const QUEUE_ENABLE: u64 = 0x1C;
    pub const QUEUE_NOTIFY_OFF: u64 = 0x1E;
    pub const QUEUE_DESC: u64 = 0x20;
    pub const QUEUE_AVAIL: u64 = 0x28;
    pub const QUEUE_USED: u64 = 0x30;
}

// device status values.

pub mod status {
    pub const ACKNOWLEDGE: u8 = 1;
    pub const DRIVER: u8 = 2;
    pub const DRIVER_OK: u8 = 4;
    pub const FEATURES_OK: u8 = 8;
    pub const DRIVER_FAILED: u8 = 128;
}

// feature bits.

pub mod feature {
    pub const VIRTIO_F_VERSION_1: u64 = 1 << 32;
    pub const VIRTIO_NET_F_MAC: u64 = 1 << 5;
    pub const VIRTIO_NET_F_MTU: u64 = 1 << 3;
}

// descriptor flags.

pub mod desc_flags {
    pub const NEXT: u16 = 0x1;
    pub const WRITE: u16 = 0x2;
}

// virtqueue.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DescChain(pub u16);

impl DescChain {
    pub const fn head(&self) -> u16 {
        self.0
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Used {
    pub chain: DescChain,
    pub len: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Desc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

pub struct VirtQueue {
    index: u16,
    queue_size: u16,
    notify_off: u16,
    desc_phys: u64,
    avail_phys: u64,
    used_phys: u64,
    free_descs: Vec<u16>,
    last_used_idx: u16,
}

impl VirtQueue {
    fn desc_ptr(&self, index: u16) -> *mut Desc {
        let off = index as u64 * core::mem::size_of::<Desc>() as u64;
        unsafe { (driver_common::phys_to_virt(self.desc_phys + off)) as *mut Desc }
    }

    fn set_desc(&self, index: u16, addr: u64, len: u32, flags: u16, next: u16) {
        unsafe {
            core::ptr::write_volatile(
                self.desc_ptr(index),
                Desc {
                    addr,
                    len,
                    flags,
                    next,
                },
            );
        }
    }

    fn read_desc_flags(&self, index: u16) -> u16 {
        unsafe { core::ptr::read_volatile(&(*self.desc_ptr(index)).flags) }
    }

    fn read_desc_next(&self, index: u16) -> u16 {
        unsafe { core::ptr::read_volatile(&(*self.desc_ptr(index)).next) }
    }

    fn avail_idx_ptr(&self) -> *mut u16 {
        unsafe { driver_common::phys_to_virt(self.avail_phys + 2) as *mut u16 }
    }

    fn read_avail_idx(&self) -> u16 {
        unsafe { core::ptr::read_volatile(self.avail_idx_ptr()) }
    }

    fn write_avail_ring(&self, ring_idx: u16, head: u16) {
        let ptr = unsafe {
            driver_common::phys_to_virt(self.avail_phys + 4 + (ring_idx as u64 * 2)) as *mut u16
        };
        unsafe { core::ptr::write_volatile(ptr, head) };
    }

    fn device_used_idx(&self) -> u16 {
        unsafe {
            core::ptr::read_volatile(
                driver_common::phys_to_virt(self.used_phys + 2) as *const u16
            )
        }
    }

    fn read_used_elem(&self, ring_idx: u16) -> (u32, u32) {
        let ptr = unsafe {
            driver_common::phys_to_virt(self.used_phys + 4 + (ring_idx as u64 * 8)) as *const u32
        };
        unsafe {
            let id = core::ptr::read_volatile(ptr);
            let len = core::ptr::read_volatile(ptr.add(1));
            (id, len)
        }
    }

    pub fn add_buffer(&mut self, buffers: &[(u64, usize, bool)]) -> DriverResult<DescChain> {
        if buffers.is_empty() {
            return Err(DriverError::InvalidArgument);
        }
        if buffers.len() > self.free_descs.len() {
            return Err(DriverError::Busy);
        }

        let queue_size = self.queue_size;
        let mut descs = Vec::with_capacity(buffers.len());
        for _ in buffers {
            descs.push(self.free_descs.pop().ok_or(DriverError::Busy)?);
        }
        let head = descs[0];

        for (i, &(addr, len, write)) in buffers.iter().enumerate() {
            let mut flags = if write { desc_flags::WRITE } else { 0 };
            let next = if i + 1 < buffers.len() {
                flags |= desc_flags::NEXT;
                descs[i + 1]
            } else {
                0
            };
            self.set_desc(descs[i], addr, len as u32, flags, next);
        }

        // write the head descriptor index into the available ring.
        let avail_idx = self.read_avail_idx();
        self.write_avail_ring(avail_idx % queue_size, head);

        // descriptor writes must be visible before the index update.
        fence(Ordering::SeqCst);
        unsafe {
            core::ptr::write_volatile(self.avail_idx_ptr(), avail_idx.wrapping_add(1));
        }

        Ok(DescChain(head))
    }

    pub fn release_used_chain(&mut self, chain: DescChain) {
        let mut desc_idx = chain.0;
        loop {
            let flags = self.read_desc_flags(desc_idx);
            let next = self.read_desc_next(desc_idx);
            self.free_descs.push(desc_idx);
            if flags & desc_flags::NEXT == 0 {
                break;
            }
            desc_idx = next;
        }
    }

    pub fn has_used(&self) -> bool {
        self.device_used_idx() != self.last_used_idx
    }

    pub fn get_used(&mut self) -> Option<Used> {
        if !self.has_used() {
            return None;
        }

        fence(Ordering::SeqCst);
        let idx = self.last_used_idx % self.queue_size;
        let (id, len) = self.read_used_elem(idx);
        if id >= self.queue_size as u32 {
            return None;
        }
        self.last_used_idx = self.last_used_idx.wrapping_add(1);
        Some(Used {
            chain: DescChain(id as u16),
            len,
        })
    }

    pub fn index(&self) -> u16 {
        self.index
    }

    pub fn queue_size(&self) -> u16 {
        self.queue_size
    }
}

// virtio device.

pub struct VirtioDevice {
    common_regs: u64,
    notify_regs: u64,
    notify_off_multiplier: u32,
    device_regs: Option<u64>,
    features: u64,
}

impl VirtioDevice {
    fn read_status(&self) -> u8 {
        unsafe { core::ptr::read_volatile((self.common_regs + reg::DEVICE_STATUS) as *const u8) }
    }

    fn set_status(&self, status: u8) {
        unsafe {
            core::ptr::write_volatile(
                (self.common_regs + reg::DEVICE_STATUS) as *mut u8,
                status,
            );
        }
    }

    fn add_status(&self, status: u8) {
        self.set_status(self.read_status() | status);
    }

    fn device_feature_word(&self, select: u32) -> u32 {
        unsafe {
            core::ptr::write_volatile(
                (self.common_regs + reg::DEVICE_FEATURE_SELECT) as *mut u32,
                select,
            );
        }
        unsafe { core::ptr::read_volatile((self.common_regs + reg::DEVICE_FEATURE) as *const u32) }
    }

    fn set_driver_features_word(&self, select: u32, features: u32) {
        unsafe {
            core::ptr::write_volatile(
                (self.common_regs + reg::DRIVER_FEATURE_SELECT) as *mut u32,
                select,
            );
            core::ptr::write_volatile(
                (self.common_regs + reg::DRIVER_FEATURE) as *mut u32,
                features,
            );
        }
    }

    pub fn new(pci: &PciDevice) -> DriverResult<Self> {
        let caps = pci.parse_virtio_caps().ok_or(DriverError::NotFound)?;

        // the device must be able to dma and access its mmio bars.
        let mut pci = pci.clone();
        pci.enable_dma_and_memory();

        let common_phys = pci.bar_phys(&caps.common).ok_or(DriverError::NotFound)?;
        let notify_phys = pci.bar_phys(&caps.notify).ok_or(DriverError::NotFound)?;
        let device_phys = caps
            .device
            .and_then(|loc| pci.bar_phys(&loc));

        let common_regs = unsafe { map_device_mmio(common_phys, caps.common.2 as u64) }
            .ok_or(DriverError::OutOfMemory)?;
        let notify_regs = unsafe { map_device_mmio(notify_phys, caps.notify.2 as u64) }
            .ok_or(DriverError::OutOfMemory)?;
        let device_regs = match device_phys {
            Some(p) => Some(
                unsafe { map_device_mmio(p, caps.device.unwrap().2 as u64) }
                    .ok_or(DriverError::OutOfMemory)?,
            ),
            None => None,
        };

        let dev = Self {
            common_regs,
            notify_regs,
            notify_off_multiplier: caps.notify_off_multiplier,
            device_regs,
            features: 0,
        };

        // reset the device and wait for it to settle.
        dev.set_status(0);
        let mut spins = 0;
        while dev.read_status() != 0 {
            spin_loop();
            spins += 1;
            if spins > 1_000_000 {
                return Err(DriverError::IoError);
            }
        }

        dev.add_status(status::ACKNOWLEDGE);
        dev.add_status(status::DRIVER);

        Ok(dev)
    }

    pub fn negotiate_features(&mut self) -> DriverResult<()> {
        let dev_lo = self.device_feature_word(0);
        let dev_hi = self.device_feature_word(1);

        let mut driver_lo = 0u32;
        let mut driver_hi = 0u32;

        // virtio_f_version_1 is bit 0 of feature word 1.
        if dev_hi & 1 != 0 {
            driver_hi |= 1;
        }
        if dev_lo & feature::VIRTIO_NET_F_MAC as u32 != 0 {
            driver_lo |= feature::VIRTIO_NET_F_MAC as u32;
        }
        if dev_lo & feature::VIRTIO_NET_F_MTU as u32 != 0 {
            driver_lo |= feature::VIRTIO_NET_F_MTU as u32;
        }

        self.set_driver_features_word(0, driver_lo);
        self.set_driver_features_word(1, driver_hi);

        self.add_status(status::FEATURES_OK);
        if self.read_status() & status::FEATURES_OK == 0 {
            return Err(DriverError::NotSupported);
        }

        self.features =
            (driver_hi as u64) << 32 | driver_lo as u64;
        Ok(())
    }

    pub fn has_mac_feature(&self) -> bool {
        self.features & feature::VIRTIO_NET_F_MAC != 0
    }

    pub fn has_mtu_feature(&self) -> bool {
        self.features & feature::VIRTIO_NET_F_MTU != 0
    }

    pub fn mac_address(&self) -> [u8; 6] {
        let mut mac = [0u8; 6];
        if let Some(regs) = self.device_regs {
            for (i, b) in mac.iter_mut().enumerate() {
                *b = unsafe { core::ptr::read_volatile((regs + i as u64) as *const u8) };
            }
        }
        mac
    }

    pub fn mtu(&self) -> u16 {
        if let Some(regs) = self.device_regs {
            unsafe { core::ptr::read_volatile((regs + 6) as *const u16) }
        } else {
            1500
        }
    }

    pub fn num_queues(&self) -> u16 {
        unsafe { core::ptr::read_volatile((self.common_regs + reg::NUM_QUEUES) as *const u16) }
    }

    pub fn setup_queue(&mut self, queue_idx: u16) -> DriverResult<Arc<Mutex<VirtQueue>>> {
        unsafe {
            core::ptr::write_volatile(
                (self.common_regs + reg::QUEUE_SELECT) as *mut u16,
                queue_idx,
            );
        }

        let size = unsafe {
            core::ptr::read_volatile((self.common_regs + reg::QUEUE_SIZE) as *const u16)
        };
        if size == 0 {
            return Err(DriverError::NotFound);
        }

        // descriptor table: 16 bytes per entry.
        let desc_size = size as usize * 16;
        // available ring: flags + idx + ring + used_event.
        let avail_size = 4 + 2 * size as usize + 2;
        // the used ring must start on a four-byte boundary.
        let avail_space = (avail_size + 3) & !3;
        // used ring: flags + idx + ring + avail_event.
        let used_size = 4 + 8 * size as usize + 2;

        let total = desc_size + avail_space + used_size;
        let pages = total.div_ceil(4096);
        let phys = unsafe { driver_common::alloc_dma_pages(pages) }
            .ok_or(DriverError::OutOfMemory)?;

        // zero the whole region before handing it to the device.
        let virt = unsafe { driver_common::phys_to_virt(phys) } as *mut u8;
        unsafe { core::ptr::write_bytes(virt, 0, pages * 4096) };

        let desc = phys;
        let avail = phys + desc_size as u64;
        let used = phys + desc_size as u64 + avail_space as u64;

        unsafe {
            // queue size must be written before the addresses.
            core::ptr::write_volatile(
                (self.common_regs + reg::QUEUE_SIZE) as *mut u16,
                size,
            );
            core::ptr::write_volatile(
                (self.common_regs + reg::QUEUE_DESC) as *mut u64,
                desc,
            );
            core::ptr::write_volatile(
                (self.common_regs + reg::QUEUE_AVAIL) as *mut u64,
                avail,
            );
            core::ptr::write_volatile(
                (self.common_regs + reg::QUEUE_USED) as *mut u64,
                used,
            );
            core::ptr::write_volatile(
                (self.common_regs + reg::QUEUE_ENABLE) as *mut u16,
                1,
            );
        }

        let notify_off = unsafe {
            core::ptr::read_volatile((self.common_regs + reg::QUEUE_NOTIFY_OFF) as *const u16)
        };

        Ok(Arc::new(Mutex::new(VirtQueue {
            index: queue_idx,
            queue_size: size,
            notify_off,
            desc_phys: desc,
            avail_phys: avail,
            used_phys: used,
            free_descs: (0..size).rev().collect(),
            last_used_idx: 0,
        })))
    }

    pub fn notify_queue(&self, queue: &VirtQueue) {
        let offset = queue.notify_off as u64 * self.notify_off_multiplier as u64;
        unsafe {
            core::ptr::write_volatile(
                (self.notify_regs + offset) as *mut u16,
                queue.index(),
            );
        }
    }

    /// driver_ok; only after queues are set up and buffers queued.
    pub fn mark_ready(&self) {
        self.add_status(status::DRIVER_OK);
    }

    pub fn fail(&self) {
        self.set_status(status::DRIVER_FAILED);
    }
}
