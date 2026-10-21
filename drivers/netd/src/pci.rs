// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! PCI device abstraction for virtio devices using the kernel PCI subsystem.

#![allow(missing_docs)]

extern crate alloc;

use alloc::vec::Vec;

/// PCI vendor ID for virtio devices (Red Hat / VirtIO).
pub const VIRTIO_VENDOR_ID: u16 = 0x1AF4;

/// Virtio device IDs.
pub mod device_id {
    /// Legacy virtio network device.
    pub const NET_LEGACY: u16 = 0x1000;
    /// Modern virtio network device (virtio 1.0+).
    pub const NET_MODERN: u16 = 0x1041;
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
    pub msi_cap_offset: Option<u8>,
    pub msix_cap_offset: Option<u8>,
    pub pcie_cap_offset: Option<u8>,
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
            msi_cap_offset: info.msi_cap_offset,
            msix_cap_offset: info.msix_cap_offset,
            pcie_cap_offset: info.pcie_cap_offset,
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
    pub fn read_config16(&self, offset: u8) -> u16 {
        self.read_config32(offset) as u16
    }

    /// Write a 16-bit value to PCI config space.
    pub fn write_config16(&self, offset: u8, value: u16) {
        self.write_config32(offset, value as u32);
    }

    /// Read an 8-bit value from PCI config space.
    pub fn read_config8(&self, offset: u8) -> u8 {
        self.read_config32(offset) as u8
    }

    /// Write an 8-bit value to PCI config space.
    pub fn write_config8(&self, offset: u8, value: u8) {
        self.write_config32(offset, value as u32);
    }

    /// Enable bus mastering.
    pub fn enable_bus_master(&mut self) {
        let cmd = self.read_config16(0x04);
        self.write_config16(0x04, cmd | 0x0004);
    }

    /// Enable memory space access.
    pub fn enable_memory_space(&mut self) {
        let cmd = self.read_config16(0x04);
        self.write_config16(0x04, cmd | 0x0002);
    }

    /// Get the MMIO BAR address for virtio config space.
/// For modern virtio devices this is typically BAR 0; for legacy devices
/// QEMU may expose MMIO on BAR 1 while BAR 0 is IO space.
pub fn mmio_bar(&self) -> Option<(u64, u64)> {
    driver_common::kdebug!(
        "virtio-pci: BAR0={:x} size={:x} BAR1={:x} size={:x}",
        self.bar[0],
        self.bar_size[0],
        self.bar[1],
        self.bar_size[1]
    );
    // Prefer BAR 1 if it looks like MMIO (non-zero, size > 0).
    if self.bar[1] != 0 && self.bar_size[1] != 0 && self.bar[1] & 1 == 0 {
        return Some((self.bar[1], self.bar_size[1]));
    }
    // Fall back to BAR 0 if it looks like MMIO.
    if self.bar[0] != 0 && self.bar_size[0] != 0 && self.bar[0] & 1 == 0 {
        return Some((self.bar[0], self.bar_size[0]));
    }
    None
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
