// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! PCI device abstraction for virtio devices using the kernel PCI subsystem.
//!
//! The virtio 1.0 PCI transport locates its config spaces (common config,
//! notify, ISR, device config) through the vendor-specific capability with
//! cap ID 0x09. Each capability names a BAR, an offset within that BAR, and
//! a length. This module parses those capabilities.

#![allow(missing_docs)]

extern crate alloc;

use alloc::vec::Vec;

/// PCI vendor ID for virtio devices (Red Hat / VirtIO).
pub const VIRTIO_VENDOR_ID: u16 = 0x1AF4;

/// Virtio device IDs.
pub mod device_id {
    /// Transitional virtio network device.
    pub const NET_LEGACY: u16 = 0x1000;
    /// Modern virtio network device (virtio 1.0+).
    pub const NET_MODERN: u16 = 0x1041;
}

/// Virtio PCI capability config types.
mod cap_type {
    pub const COMMON_CFG: u8 = 1;
    pub const NOTIFY_CFG: u8 = 2;
    pub const ISR_CFG: u8 = 3;
    pub const DEVICE_CFG: u8 = 4;
    pub const PCI_CFG: u8 = 5;
}

/// Vendor-specific capability ID for virtio.
const PCI_CAP_ID_VNDR: u8 = 0x09;

/// A location within a PCI BAR: (bar index, offset, length).
type BarLoc = (u8, u32, u32);

/// Parsed virtio PCI capabilities.
#[derive(Debug, Clone, Copy)]
pub struct VirtioCaps {
    /// Common configuration space.
    pub common: BarLoc,
    /// Notification space (per-queue notify registers).
    pub notify: BarLoc,
    /// Notify offset multiplier from the notify capability.
    pub notify_off_multiplier: u32,
    /// ISR status space.
    pub isr: Option<BarLoc>,
    /// Device-specific config space (virtio-net MAC/MTU for us).
    pub device: Option<BarLoc>,
}

/// PCI device representation for virtio.
#[derive(Debug, Clone)]
pub struct PciDevice {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u16,
    pub subclass: u8,
    pub prog_if: u8,
    pub revision: u8,
    pub bar: [u64; 6],
    pub bar_size: [u64; 6],
    pub irq_line: u8,
    pub irq_pin: u8,
}

impl PciDevice {
    /// Create a new PCI device from kernel PCI device info.
    pub fn from_kernel_device(info: &driver_common::PciDeviceInfo) -> Self {
        let mut bar = [0u64; 6];
        let mut bar_size = [0u64; 6];

        for i in 0..6 {
            if i < info.bar.len() {
                bar[i] = info.bar[i];
                bar_size[i] = info.bar_size[i];
            }
        }

        Self {
            bus: info.addr.0,
            device: info.addr.1,
            function: info.addr.2,
            vendor_id: info.vendor_id,
            device_id: info.device_id,
            class_code: info.class_code,
            subclass: info.subclass,
            prog_if: info.prog_if,
            revision: info.revision,
            bar,
            bar_size,
            irq_line: info.irq_line,
            irq_pin: info.irq_pin,
        }
    }

    /// Read a 32-bit value from PCI config space.
    pub fn read_config32(&self, offset: u8) -> u32 {
        unsafe {
            driver_common::pci_read_config32(self.bus, self.device, self.function, offset)
        }
    }

    /// Write a 32-bit value to PCI config space.
    pub fn write_config32(&self, offset: u8, value: u32) {
        unsafe {
            driver_common::pci_write_config32(
                self.bus,
                self.device,
                self.function,
                offset,
                value,
            );
        }
    }

    /// Read a 16-bit value from PCI config space.
    ///
    /// The kernel config access is 32-bit aligned, so read the containing
    /// word and shift.
    pub fn read_config16(&self, offset: u8) -> u16 {
        (self.read_config32(offset & !3) >> ((offset & 2) as u32 * 8)) as u16
    }

    /// Write a 16-bit value to PCI config space (read-modify-write).
    pub fn write_config16(&self, offset: u8, value: u16) {
        let aligned = offset & !3;
        let shift = (offset & 2) as u32 * 8;
        let word = self.read_config32(aligned);
        let masked = (word & !(0xFFFFu32 << shift)) | ((value as u32) << shift);
        self.write_config32(aligned, masked);
    }

    /// Read an 8-bit value from PCI config space.
    ///
    /// The kernel config access is 32-bit aligned, so read the containing
    /// word and shift.
    pub fn read_config8(&self, offset: u8) -> u8 {
        (self.read_config32(offset & !3) >> ((offset & 3) as u32 * 8)) as u8
    }

    /// Write an 8-bit value to PCI config space (read-modify-write).
    pub fn write_config8(&self, offset: u8, value: u8) {
        let aligned = offset & !3;
        let shift = (offset & 3) as u32 * 8;
        let word = self.read_config32(aligned);
        let masked = (word & !(0xFFu32 << shift)) | ((value as u32) << shift);
        self.write_config32(aligned, masked);
    }

    /// Enable bus mastering and memory space access.
    pub fn enable_dma_and_memory(&mut self) {
        let cmd = self.read_config16(0x04);
        self.write_config16(0x04, cmd | 0x0002 | 0x0004);
    }

    /// Get BAR address.
    pub fn bar(&self, index: usize) -> u64 {
        self.bar[index]
    }

    /// Get BAR size.
    pub fn bar_size(&self, index: usize) -> u64 {
        self.bar_size[index]
    }

    /// Physical address of `loc` within a BAR, if the BAR is a valid MMIO BAR.
    pub fn bar_phys(&self, loc: &BarLoc) -> Option<u64> {
        let idx = loc.0 as usize;
        if idx >= 6 {
            return None;
        }
        let addr = self.bar[idx];
        // Bit 0 set means an I/O-port BAR, which we cannot MMIO-map.
        if addr == 0 || addr & 1 != 0 {
            return None;
        }
        Some(addr + loc.1 as u64)
    }

    /// Walk the PCI capability list and parse the virtio capabilities.
    pub fn parse_virtio_caps(&self) -> Option<VirtioCaps> {
        let mut common: Option<BarLoc> = None;
        let mut notify: Option<BarLoc> = None;
        let mut notify_mult: u32 = 0;
        let mut isr: Option<BarLoc> = None;
        let mut device: Option<BarLoc> = None;

        // Capability list pointer lives at 0x34 for header type 0.
        if self.read_config8(0x34) == 0 && self.read_config16(0x06) & 0x0010 == 0 {
            // No capability list (status register bit 4 clear).
            return None;
        }

        let mut cap_offset = self.read_config8(0x34);
        let mut hops = 0;
        while cap_offset != 0 && hops < 48 {
            hops += 1;
            if self.read_config8(cap_offset) != PCI_CAP_ID_VNDR {
                cap_offset = self.read_config8(cap_offset + 1);
                continue;
            }

            // VirtioPciCap layout:
            // 0: cap_vndr, 1: cap_next, 2: cap_len, 3: cfg_type,
            // 4: bar, 8: offset (u32), 12: length (u32).
            let cfg_type = self.read_config8(cap_offset + 3);
            let bar = self.read_config8(cap_offset + 4);
            let offset = self.read_config32(cap_offset + 8);
            let length = self.read_config32(cap_offset + 12);

            match cfg_type {
                cap_type::COMMON_CFG => common = Some((bar, offset, length)),
                cap_type::NOTIFY_CFG => {
                    notify = Some((bar, offset, length));
                    // notify_off_multiplier follows the 16-byte cap struct.
                    notify_mult = self.read_config32(cap_offset + 16);
                }
                cap_type::ISR_CFG => isr = Some((bar, offset, length)),
                cap_type::DEVICE_CFG => device = Some((bar, offset, length)),
                _ => {}
            }

            cap_offset = self.read_config8(cap_offset + 1);
        }

        Some(VirtioCaps {
            common: common?,
            notify: notify?,
            notify_off_multiplier: if notify_mult == 0 { 1 } else { notify_mult },
            isr,
            device,
        })
    }
}

/// Find virtio network devices by PCI class (0x0200 = network controller).
pub fn find_virtio_net_devices() -> Vec<PciDevice> {
    unsafe { driver_common::pci_find_class(0x0200) }
        .into_iter()
        .filter(|info| info.vendor_id == VIRTIO_VENDOR_ID)
        .map(|info| PciDevice::from_kernel_device(&info))
        .collect()
}
