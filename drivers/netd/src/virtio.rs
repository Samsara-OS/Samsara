// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Generic virtio transport layer over PCI.
//!
//! Implements the virtio 1.0 modern PCI transport: feature negotiation,
//! virtqueue setup, device lifecycle, and config-space access. Device
//! agnostic — virtio-net, virtio-blk, etc. build on top.
//!
//! Config space locations come from the parsed virtio PCI capability
//! structure, not hard-coded BAR offsets.

#![allow(missing_docs)]

extern crate alloc;

use core::hint::spin_loop;
use core::ptr;
use core::sync::atomic::{AtomicU16, Ordering};

use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use driver_common::{DriverError, DriverResult, map_device_mmio};

// ---------------------------------------------------------------------------
// Register offsets within the common config space.
// ---------------------------------------------------------------------------

pub mod reg {
    /// Device feature select (write, u32): which 32-bit feature word to read.
    pub const DEVICE_FEATURE_SELECT: u64 = 0x00;
    /// Device feature (read, u32): feature bits for the selected word.
    pub const DEVICE_FEATURE: u64 = 0x04;
    /// Driver feature select (write, u32).
    pub const DRIVER_FEATURE_SELECT: u64 = 0x08;
    /// Driver feature (write, u32).
    pub const DRIVER_FEATURE: u64 = 0x0C;
    /// Queue select (write, u16): which queue to configure.
    pub const QUEUE_SELECT: u64 = 0x10;
    /// Queue size (read, u16): max descriptors for the selected queue.
    pub const QUEUE_SIZE: u64 = 0x12;
    /// Queue notify offset (read, u16): multiplier for the notify register.
    pub const QUEUE_NOTIFY_OFFSET: u64 = 0x14;
    /// Queue descriptor table address low (write, u32).
    pub const QUEUE_DESC_LOW: u64 = 0x16;
    /// Queue descriptor table address high (write, u32).
    pub const QUEUE_DESC_HIGH: u64 = 0x18;
    /// Queue available ring address low (write, u32).
    pub const QUEUE_DRIVER_LOW: u64 = 0x1A;
    /// Queue available ring address high (write, u32).
    pub const QUEUE_DRIVER_HIGH: u64 = 0x1C;
    /// Queue used ring address low (write, u32).
    pub const QUEUE_DEVICE_LOW: u64 = 0x1E;
    /// Queue used ring address high (write, u32).
    pub const QUEUE_DEVICE_HIGH: u64 = 0x20;
    /// Queue enable (write, u16): 1 = enable, 0 = disable.
    pub const QUEUE_ENABLE: u64 = 0x22;
    /// Interrupt status (read, u16): which queues have used buffers.
    pub const INTERRUPT_STATUS: u64 = 0x24;
    /// Interrupt acknowledge (write, u16).
    pub const INTERRUPT_ACK: u64 = 0x26;
    /// Device status (read/write, u8).
    pub const DEVICE_STATUS: u64 = 0x28;
    /// Config generation (read, u8): changes when device config is modified.
    pub const CONFIG_GENERATION: u64 = 0x29;
}

/// Offset of device-specific config space after common config (42 bytes).
pub const CONFIG_SPACE_OFFSET: u64 = 0x2A;

// ---------------------------------------------------------------------------
// Device status values.
// ---------------------------------------------------------------------------

pub mod status {
    pub const DEVICE_RESET: u8 = 0;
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
    /// Virtio 1.0: device is modern.
    pub const VIRTIO_F_VERSION_1: u64 = 1 << 32;
    /// Virtio-net: device can accept MAC address from driver.
    pub const VIRTIO_NET_F_MAC: u64 = 1 << 5;
    /// Virtio-net: device can accept MTU from driver.
    pub const VIRTIO_NET_F_MTU: u64 = 1 << 22;
}

// ---------------------------------------------------------------------------
// Descriptor flags.
// ---------------------------------------------------------------------------

pub mod desc_flags {
    /// Buffer continues via the next field.
    pub const NEXT: u16 = 0x1;
    /// Device writes to the buffer (device-to-driver).
    pub const WRITE: u16 = 0x2;
    /// Buffer contains an indirect descriptor list.
    pub const INDIRECT: u16 = 0x4;
}

// ---------------------------------------------------------------------------
// Ring structures.
// ---------------------------------------------------------------------------

/// One entry in the virtqueue descriptor table (16 bytes, packed).
#[repr(C, packed)]
#[derive(Debug, Clone, Copy)]
pub struct Desc {
    /// Guest physical address of the buffer.
    pub addr: u64,
    /// Length of the buffer.
    pub len: u32,
    /// Flags (see desc_flags).
    pub flags: u16,
    /// Index into the descriptor table of the next descriptor (if flags & NEXT).
    pub next: u16,
}

/// Available ring header (driver writes descriptor IDs here).
#[repr(C, packed)]
#[derive(Debug)]
pub struct Avail {
    /// Flags (1 = suppress interrupt).
    pub flags: u16,
    /// Index of the next slot the driver will fill.
    pub idx: u16,
    /// Ring of descriptor indices (queue_size entries).
    pub ring: [u16; 0],
}

/// Used ring header (device writes completed descriptor IDs here).
#[repr(C, packed)]
#[derive(Debug)]
pub struct Used {
    /// Flags (1 = suppress interrupt).
    pub flags: u16,
    /// Index of the first slot the driver has not consumed.
    pub idx: u16,
    /// Ring of used entries (queue_size entries).
    pub ring: [UsedElem; 0],
}

/// One entry in the used ring.
#[repr(C, packed)]
#[derive(Debug, Clone, Copy)]
pub struct UsedElem {
    /// Index of the completed descriptor.
    pub id: u32,
    /// Total bytes written to the buffer (for device-to-driver buffers).
    pub len: u32,
}

// ---------------------------------------------------------------------------
// Virtqueue.
// ---------------------------------------------------------------------------

/// A virtqueue: descriptor table + available ring + used ring.
pub struct VirtQueue {
    /// Maximum number of descriptors.
    pub max_size: u16,
    /// Queue index this virtqueue was configured for.
    pub queue_index: u16,
    /// Physical address of the descriptor table.
    pub desc_table: u64,
    /// Physical address of the available ring.
    pub avail_ring: u64,
    /// Physical address of the used ring.
    pub used_ring: u64,
    /// Notify multiplier (from QUEUE_NOTIFY_OFFSET).
    pub notify_mult: u16,
    /// Next free descriptor index (driver side).
    pub next_desc: AtomicU16,
    /// Driver-side available ring index.
    pub avail_idx: AtomicU16,
    /// Driver-side used ring index.
    pub used_idx: AtomicU16,
}

impl VirtQueue {
    /// Allocate and set up a virtqueue for the given queue index.
    pub fn new(
        common_regs: u64,
        queue_index: u16,
        notify_mult: u16,
    ) -> DriverResult<Arc<Mutex<Self>>> {
        // Select the queue.
        unsafe {
            core::ptr::write_volatile(
                (common_regs + reg::QUEUE_SELECT) as *mut u16,
                queue_index,
            );
        }

        let queue_size = unsafe {
            core::ptr::read_volatile((common_regs + reg::QUEUE_SIZE) as *const u16)
        };
        driver_common::kdebug!(
            "virtio: queue {} size={}",
            queue_index,
            queue_size
        );
        if queue_size == 0 {
            return Err(DriverError::NotFound);
        }

        // Descriptor table: queue_size * 16 bytes, 16-byte aligned.
        let desc_size = (queue_size as usize) * core::mem::size_of::<Desc>();
        // Available ring: 6 + 2*queue_size bytes, 2-byte aligned.
        let avail_size = 6 + (queue_size as usize) * 2;
        // Used ring: 6 + 8*queue_size bytes, 4-byte aligned.
        let used_size = 6 + (queue_size as usize) * 8;

        // Align each section to its natural alignment.
        let desc_start = 0;
        let avail_start = desc_size;
        let used_start = (avail_start + avail_size + 3) & !3;

        let total_size = used_start + used_size;
        let pages = total_size.div_ceil(4096);

        let phys = unsafe { driver_common::alloc_dma_pages(pages) }
            .ok_or(DriverError::OutOfMemory)?;

        let desc_table = phys + desc_start as u64;
        let avail_ring = phys + avail_start as u64;
        let used_ring = phys + used_start as u64;

        // Zero the memory.
        let virt = unsafe { driver_common::phys_to_virt(phys) } as *mut u8;
        unsafe { core::ptr::write_bytes(virt, 0, pages * 4096) };

        // Tell the device where the rings are.
        unsafe {
            core::ptr::write_volatile(
                (common_regs + reg::QUEUE_DESC_LOW) as *mut u32,
                desc_table as u32,
            );
            core::ptr::write_volatile(
                (common_regs + reg::QUEUE_DESC_HIGH) as *mut u32,
                (desc_table >> 32) as u32,
            );
            core::ptr::write_volatile(
                (common_regs + reg::QUEUE_DRIVER_LOW) as *mut u32,
                avail_ring as u32,
            );
            core::ptr::write_volatile(
                (common_regs + reg::QUEUE_DRIVER_HIGH) as *mut u32,
                (avail_ring >> 32) as u32,
            );
            core::ptr::write_volatile(
                (common_regs + reg::QUEUE_DEVICE_LOW) as *mut u32,
                used_ring as u32,
            );
            core::ptr::write_volatile(
                (common_regs + reg::QUEUE_DEVICE_HIGH) as *mut u32,
                (used_ring >> 32) as u32,
            );
        }

        // Enable the queue.
        unsafe {
            core::ptr::write_volatile(
                (common_regs + reg::QUEUE_ENABLE) as *mut u16,
                0x1,
            );
        }

        let queue = VirtQueue {
            max_size: queue_size,
            queue_index,
            desc_table,
            avail_ring,
            used_ring,
            notify_mult,
            next_desc: AtomicU16::new(0),
            avail_idx: AtomicU16::new(0),
            used_idx: AtomicU16::new(0),
        };

        Ok(Arc::new(Mutex::new(queue)))
    }

    /// Notify the device that this queue has new entries.
    pub fn notify(&self, notify_regs: u64) {
        // For modern virtio, the notify register for queue N is at:
        // notify_bar_base + queue_index * notify_mult
        // where notify_mult comes from QUEUE_NOTIFY_OFFSET.
        let notify_offset = self.notify_mult as u64 * self.queue_index as u64;
        unsafe {
            core::ptr::write_volatile(
                (notify_regs + notify_offset) as *mut u16,
                self.queue_index,
            );
        }
    }

    /// Write a descriptor at the given index.
    pub fn write_desc(&self, index: u16, desc: &Desc) {
        let desc_phys = self.desc_table + (index as u64 * core::mem::size_of::<Desc>() as u64);
        let desc_virt = unsafe { driver_common::phys_to_virt(desc_phys) as *mut Desc };
        unsafe {
            ptr::write(desc_virt, *desc);
        }
    }

    /// Get a pointer to the available ring for direct access.
    pub fn avail_ring_ptr(&self) -> *mut Avail {
        self.avail_ring as *mut Avail
    }

    /// Get a pointer to the used ring for direct access.
    pub fn used_ring_ptr(&self) -> *const Used {
        self.used_ring as *const Used
    }

    /// Submit a descriptor chain to the available ring and notify the device.
    pub fn submit(&self, notify_regs: u64, desc_index: u16) {
        let avail_idx = self.avail_idx.load(Ordering::Relaxed) as usize;
        // Use raw pointer arithmetic for the variable-length ring array.
        let ring_slot = unsafe {
            &mut *((self.avail_ring as *mut u8).add(6 + 2 * avail_idx) as *mut u16)
        };
        *ring_slot = desc_index;
        // Release: make the descriptor write visible before the avail index.
        self.avail_idx
            .store((avail_idx + 1) as u16, Ordering::Release);

        // Memory barrier.
        core::sync::atomic::fence(Ordering::Release);

        // Write avail index to device-visible location.
        unsafe {
            core::ptr::write_volatile(
                (self.avail_ring + 2) as *mut u16,
                self.avail_idx.load(Ordering::Relaxed),
            );
        }

        self.notify(notify_regs);
    }

    /// Check if the device has completed any buffers in this queue.
    /// Returns (desc_index, len) of the next completed buffer, or None.
    pub fn pop_used(&self) -> Option<(u16, u32)> {
        let used_idx = self.used_idx.load(Ordering::Relaxed) as usize;
        let device_used_idx = unsafe {
            core::ptr::read_volatile((self.used_ring + 2) as *const u16) as usize
        };

        if used_idx >= device_used_idx {
            return None;
        }

        // Read used ring entry using raw pointer arithmetic.
        let used_elem_ptr = unsafe {
            (self.used_ring as *const u8).add(6 + 8 * used_idx) as *const UsedElem
        };
        let elem = unsafe { ptr::read(used_elem_ptr) };
        self.used_idx.store((used_idx + 1) as u16, Ordering::Relaxed);

        Some((elem.id as u16, elem.len))
    }
}

// ---------------------------------------------------------------------------
// Virtio device.
// ---------------------------------------------------------------------------

/// A virtio device instance.
pub struct VirtioDevice {
    /// Virtual address of the common config space.
    common_regs: u64,
    /// Virtual address of the notify space.
    notify_regs: u64,
    /// Whether the device acknowledged VIRTIO_F_VERSION_1.
    is_modern: bool,
    /// Negotiated feature set.
    features: u64,
    /// Device status.
    status: AtomicU16,
    /// Notify multiplier for queue notifications.
    notify_mult: u16,
}

impl VirtioDevice {
    /// Read device feature bits for the given word index (0 or 1).
    fn device_feature_word(&self, word: u32) -> u32 {
        unsafe {
            core::ptr::write_volatile(
                (self.common_regs + reg::DEVICE_FEATURE_SELECT) as *mut u32,
                word,
            );
        }
        unsafe {
            core::ptr::read_volatile((self.common_regs + reg::DEVICE_FEATURE) as *const u32)
        }
    }

    /// Write driver feature bits for the given word index.
    fn set_driver_feature_word(&self, word: u32, value: u32) {
        unsafe {
            core::ptr::write_volatile(
                (self.common_regs + reg::DRIVER_FEATURE_SELECT) as *mut u32,
                word,
            );
        }
        unsafe {
            core::ptr::write_volatile(
                (self.common_regs + reg::DRIVER_FEATURE) as *mut u32,
                value,
            );
        }
    }

    /// Read the device status register.
    fn read_status_reg(&self) -> u8 {
        unsafe { core::ptr::read_volatile((self.common_regs + reg::DEVICE_STATUS) as *const u8) }
    }

    /// Write the device status register.
    fn write_status_reg(&self, value: u8) {
        unsafe {
            core::ptr::write_volatile((self.common_regs + reg::DEVICE_STATUS) as *mut u8, value);
        }
    }

    /// Read a byte from device-specific config space (after common config).
    fn read_config(&self, offset: u64) -> u8 {
        unsafe { core::ptr::read_volatile((self.common_regs + offset) as *const u8) }
    }

    /// Read a 16-bit value from device-specific config space.
    fn read_config16(&self, offset: u64) -> u16 {
        unsafe { core::ptr::read_volatile((self.common_regs + offset) as *const u16) }
    }

    /// Create a new VirtioDevice from a PCI device.
    pub fn new(pci: &crate::pci::PciDevice) -> DriverResult<Self> {
        // Get common config space location from BAR 0 (QEMU modern virtio-pci).
        let (bar_addr, bar_size) = match pci.common_bar() {
            Some(b) => b,
            None => return Err(DriverError::NotFound),
        };

        driver_common::kdebug!(
            "virtio: common config at BAR0 addr={:#x}",
            bar_addr
        );

        let common_regs = match unsafe { map_device_mmio(bar_addr, bar_size.min(0x1000)) } {
            Some(v) => v,
            None => return Err(DriverError::NotFound),
        };

        // Notify space is on BAR 1.
        let notify_space = match pci.notify_bar() {
            Some((naddr, nsize)) => match unsafe { map_device_mmio(naddr, nsize.min(0x1000)) } {
                Some(v) => v,
                None => return Err(DriverError::NotFound),
            },
            None => {
                // Fall back to notify within common config BAR at offset 0x1000.
                common_regs + 0x1000
            }
        };

        let mut pci = pci.clone();
        pci.enable_memory_space();
        pci.enable_bus_master();

        let mut dev = Self {
            common_regs,
            notify_regs: notify_space,
            is_modern: false,
            features: 0,
            status: AtomicU16::new(0),
            notify_mult: 1,
        };

        // Reset the device.
        dev.write_status_reg(status::DEVICE_RESET);
        spin_loop();

        // Acknowledge: we've found the device.
        dev.write_status_reg(status::ACKNOWLEDGE);

        // Driver: we know how to drive it.
        dev.write_status_reg(status::DRIVER);

        // Feature negotiation.
        let device_features_lo = dev.device_feature_word(0);
        let device_features_hi = dev.device_feature_word(1);
        let device_features =
            (device_features_hi as u64) << 32 | (device_features_lo as u64);

        let mut driver_features: u64 = 0;

        // Always request VERSION_1 if the device offers it.
        if device_features & feature::VIRTIO_F_VERSION_1 != 0 {
            driver_features |= feature::VIRTIO_F_VERSION_1;
            dev.is_modern = true;
        }

        // For virtio-net, request MAC and MTU features.
        if device_features & feature::VIRTIO_NET_F_MAC != 0 {
            driver_features |= feature::VIRTIO_NET_F_MAC;
        }
        if device_features & feature::VIRTIO_NET_F_MTU != 0 {
            driver_features |= feature::VIRTIO_NET_F_MTU;
        }

        // Write driver features.
        dev.set_driver_feature_word(0, driver_features as u32);
        dev.set_driver_feature_word(1, (driver_features >> 32) as u32);

        // Set FEATURES_OK: feature negotiation complete.
        dev.write_status_reg(status::FEATURES_OK);

        // Verify the device accepted our features.
        let acked_lo = dev.device_feature_word(0);
        let acked_hi = dev.device_feature_word(1);
        let acked = (acked_hi as u64) << 32 | (acked_lo as u64);

        if (acked & driver_features) != driver_features {
            driver_common::kerror!(
                "virtio: features not acked: driver={:#x} acked={:#x}",
                driver_features,
                acked
            );
            return Err(DriverError::IoError);
        }

        // Get the notify multiplier from the device.
        let notify_mult = unsafe {
            core::ptr::read_volatile(
                (dev.common_regs + reg::QUEUE_NOTIFY_OFFSET) as *const u16
            )
        };
        let notify_mult = if notify_mult == 0 { 1 } else { notify_mult };

        dev.notify_mult = notify_mult;
        dev.features = driver_features;

        Ok(dev)
    }

    /// Read the MAC address from device config space (virtio-net offset 0).
    pub fn mac_address(&self) -> [u8; 6] {
        let mut mac = [0u8; 6];
        // Virtio-net config space starts after common config (0x2A = 42 bytes).
        let config_start = CONFIG_SPACE_OFFSET;
        for i in 0..6u64 {
            mac[i as usize] = self.read_config(config_start + i);
        }
        mac
    }

    /// Read the MTU from device config space (virtio-net offset 6).
    pub fn mtu(&self) -> u16 {
        let config_start = CONFIG_SPACE_OFFSET;
        self.read_config16(config_start + 6)
    }

    /// Set up a virtqueue for the given queue index.
    pub fn setup_queue(&self, queue_index: u16) -> DriverResult<Arc<Mutex<VirtQueue>>> {
        VirtQueue::new(self.common_regs, queue_index, self.notify_mult)
    }

    /// Mark the device as ready (DRIVER_OK). Must be called after all
    /// virtqueues have been configured, per the virtio spec.
    pub fn mark_ready(&self) {
        self.write_status_reg(status::DRIVER_OK);
        driver_common::kdebug!("virtio: driver ok done");
    }

    /// Write the device status register (public for driver use).
    pub fn write_status(&self, value: u8) {
        self.write_status_reg(value);
    }

    /// Common config register address (for direct register access by drivers).
    pub fn common_regs(&self) -> u64 {
        self.common_regs
    }

    /// Notify register address.
    pub fn notify_regs(&self) -> u64 {
        self.notify_regs
    }
}

impl Clone for VirtioDevice {
    fn clone(&self) -> Self {
        VirtioDevice {
            common_regs: self.common_regs,
            notify_regs: self.notify_regs,
            is_modern: self.is_modern,
            features: self.features,
            status: AtomicU16::new(self.status.load(Ordering::Relaxed)),
            notify_mult: self.notify_mult,
        }
    }
}
