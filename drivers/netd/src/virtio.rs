// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Generic virtio transport layer over PCI (virtio 1.0 modern).
//!
//! Mirrors the reference virtio implementation: config spaces are located
//! through the parsed virtio PCI capabilities, common-config register offsets
//! follow the virtio 1.0 specification, and virtqueues are managed with a
//! free-descriptor list plus explicit available/used ring handling.

#![allow(missing_docs)]

extern crate alloc;

use core::hint::spin_loop;
use core::sync::atomic::{fence, Ordering};

use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use driver_common::{DriverError, DriverResult, map_device_mmio};

use crate::pci::PciDevice;

// ---------------------------------------------------------------------------
// Common config register offsets (virtio 1.0 specification).
// ---------------------------------------------------------------------------

pub mod reg {
    /// Device feature select (write, u32).
    pub const DEVICE_FEATURE_SELECT: u64 = 0x00;
    /// Device feature (read, u32).
    pub const DEVICE_FEATURE: u64 = 0x04;
    /// Driver feature select (write, u32).
    pub const DRIVER_FEATURE_SELECT: u64 = 0x08;
    /// Driver feature (write, u32).
    pub const DRIVER_FEATURE: u64 = 0x0C;
    /// MSI-X config vector (read/write, u16).
    pub const MSIX_CONFIG: u64 = 0x10;
    /// Number of queues (read, u16).
    pub const NUM_QUEUES: u64 = 0x12;
    /// Device status (read/write, u8).
    pub const DEVICE_STATUS: u64 = 0x14;
    /// Config generation (read, u8).
    pub const CONFIG_GENERATION: u64 = 0x15;
    /// Queue select (write, u16).
    pub const QUEUE_SELECT: u64 = 0x16;
    /// Queue size (read/write, u16).
    pub const QUEUE_SIZE: u64 = 0x18;
    /// Queue MSI-X vector (read/write, u16).
    pub const QUEUE_MSIX_VECTOR: u64 = 0x1A;
    /// Queue enable (read/write, u16).
    pub const QUEUE_ENABLE: u64 = 0x1C;
    /// Queue notify offset (read, u16).
    pub const QUEUE_NOTIFY_OFF: u64 = 0x1E;
    /// Queue descriptor table address (write, u64).
    pub const QUEUE_DESC: u64 = 0x20;
    /// Queue available ring address (write, u64).
    pub const QUEUE_AVAIL: u64 = 0x28;
    /// Queue used ring address (write, u64).
    pub const QUEUE_USED: u64 = 0x30;
}

// ---------------------------------------------------------------------------
// Device status values.
// ---------------------------------------------------------------------------

pub mod status {
    pub const ACKNOWLEDGE: u8 = 1;
    pub const DRIVER: u8 = 2;
    pub const DRIVER_OK: u8 = 4;
    pub const FEATURES_OK: u8 = 8;
    pub const DRIVER_FAILED: u8 = 128;
}

// ---------------------------------------------------------------------------
// Feature bits.
// ---------------------------------------------------------------------------

pub mod feature {
    /// Virtio 1.0: device is modern (bit 32 of the 64-bit feature space).
    pub const VIRTIO_F_VERSION_1: u64 = 1 << 32;
    /// Virtio-net: device provides the MAC address.
    pub const VIRTIO_NET_F_MAC: u64 = 1 << 5;
    /// Virtio-net: device provides the MTU.
    pub const VIRTIO_NET_F_MTU: u64 = 1 << 3;
}

// ---------------------------------------------------------------------------
// Descriptor flags.
// ---------------------------------------------------------------------------

pub mod desc_flags {
    /// Buffer continues via the next field.
    pub const NEXT: u16 = 0x1;
    /// Device writes to the buffer (device-to-driver).
    pub const WRITE: u16 = 0x2;
}

// ---------------------------------------------------------------------------
// Virtqueue.
// ---------------------------------------------------------------------------

/// An identifier for a submitted descriptor chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DescChain(pub u16);

impl DescChain {
    pub const fn head(&self) -> u16 {
        self.0
    }
}

/// A completed chain reported by the device.
#[derive(Debug, Clone, Copy)]
pub struct Used {
    pub chain: DescChain,
    pub len: u32,
}

/// One entry in the virtqueue descriptor table (16 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Desc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

/// A virtqueue: descriptor table + available ring + used ring.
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
    /// Read a descriptor entry through the identity-mapped DMA window.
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

    /// The device-side used ring index.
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

    /// Adds a buffer chain to the virtqueue.
    /// Each buffer is a tuple of (physical address, length, is_device_writable).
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

        // Write the head descriptor index into the available ring.
        let avail_idx = self.read_avail_idx();
        self.write_avail_ring(avail_idx % queue_size, head);

        // Descriptor writes must be visible before the index update.
        fence(Ordering::SeqCst);
        unsafe {
            core::ptr::write_volatile(self.avail_idx_ptr(), avail_idx.wrapping_add(1));
        }

        Ok(DescChain(head))
    }

    /// Returns a descriptor chain to the free list after the device used it.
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

    /// Checks if there are any used buffers available.
    pub fn has_used(&self) -> bool {
        self.device_used_idx() != self.last_used_idx
    }

    /// Gets the next used buffer chain and the bytes written to it.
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

    /// Queue index (used for notifications).
    pub fn index(&self) -> u16 {
        self.index
    }

    /// Queue size.
    pub fn queue_size(&self) -> u16 {
        self.queue_size
    }
}

// ---------------------------------------------------------------------------
// Virtio device.
// ---------------------------------------------------------------------------

/// A virtio device instance over the modern PCI transport.
pub struct VirtioDevice {
    /// Virtual address of the common config space.
    common_regs: u64,
    /// Virtual address of the notify space.
    notify_regs: u64,
    /// Notify offset multiplier (bytes between per-queue notify registers).
    notify_off_multiplier: u32,
    /// Virtual address of the device-specific config space, if present.
    device_regs: Option<u64>,
    /// Negotiated feature set.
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

    /// Create a new VirtioDevice from a PCI device.
    ///
    /// Locates the config spaces through the parsed virtio PCI capabilities,
    /// resets the device, and acknowledges it.
    pub fn new(pci: &PciDevice) -> DriverResult<Self> {
        let caps = pci.parse_virtio_caps().ok_or(DriverError::NotFound)?;

        // The device must be able to DMA and access its MMIO BARs.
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

        // Reset the device and wait for it to settle.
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

    /// Negotiate features: keep VERSION_1 plus the virtio-net features the
    /// device offers, then set FEATURES_OK and verify acceptance.
    pub fn negotiate_features(&mut self) -> DriverResult<()> {
        let dev_lo = self.device_feature_word(0);
        let dev_hi = self.device_feature_word(1);

        let mut driver_lo = 0u32;
        let mut driver_hi = 0u32;

        // VIRTIO_F_VERSION_1 is bit 0 of feature word 1.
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

    /// Whether the MAC feature was negotiated.
    pub fn has_mac_feature(&self) -> bool {
        self.features & feature::VIRTIO_NET_F_MAC != 0
    }

    /// Whether the MTU feature was negotiated.
    pub fn has_mtu_feature(&self) -> bool {
        self.features & feature::VIRTIO_NET_F_MTU != 0
    }

    /// Read the MAC address from device config space (offset 0).
    pub fn mac_address(&self) -> [u8; 6] {
        let mut mac = [0u8; 6];
        if let Some(regs) = self.device_regs {
            for (i, b) in mac.iter_mut().enumerate() {
                *b = unsafe { core::ptr::read_volatile((regs + i as u64) as *const u8) };
            }
        }
        mac
    }

    /// Read the MTU from device config space (offset 6).
    pub fn mtu(&self) -> u16 {
        if let Some(regs) = self.device_regs {
            unsafe { core::ptr::read_volatile((regs + 6) as *const u16) }
        } else {
            1500
        }
    }

    /// Number of queues the device offers.
    pub fn num_queues(&self) -> u16 {
        unsafe { core::ptr::read_volatile((self.common_regs + reg::NUM_QUEUES) as *const u16) }
    }

    /// Set up a virtqueue: select it, allocate the rings, hand them to the
    /// device, and enable it. The returned queue records its per-queue notify
    /// offset.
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

        // Descriptor table: 16 bytes per entry.
        let desc_size = size as usize * 16;
        // Available ring: flags + idx + ring + used_event.
        let avail_size = 4 + 2 * size as usize + 2;
        // Used ring: flags + idx + ring + avail_event.
        let used_size = 4 + 8 * size as usize + 2;

        let total = desc_size + avail_size + used_size;
        let pages = total.div_ceil(4096);
        let phys = unsafe { driver_common::alloc_dma_pages(pages) }
            .ok_or(DriverError::OutOfMemory)?;

        // Zero the whole region before handing it to the device.
        let virt = unsafe { driver_common::phys_to_virt(phys) } as *mut u8;
        unsafe { core::ptr::write_bytes(virt, 0, pages * 4096) };

        let desc = phys;
        let avail = phys + desc_size as u64;
        let used = phys + desc_size as u64 + avail_size as u64;

        unsafe {
            // Queue size must be written before the addresses.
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

    /// Notify the device that this queue has new entries.
    pub fn notify_queue(&self, queue: &VirtQueue) {
        let offset = queue.notify_off as u64 * self.notify_off_multiplier as u64;
        unsafe {
            core::ptr::write_volatile(
                (self.notify_regs + offset) as *mut u16,
                queue.index(),
            );
        }
    }

    /// Mark the device as ready (DRIVER_OK). Must be called after all
    /// virtqueues have been configured and their buffers submitted.
    pub fn mark_ready(&self) {
        self.add_status(status::DRIVER_OK);
    }

    /// Mark the device as failed (used on teardown).
    pub fn fail(&self) {
        self.set_status(status::DRIVER_FAILED);
    }
}
