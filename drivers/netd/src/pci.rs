// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! pci plumbing for virtio devices over the kernel pci subsystem.

#![allow(missing_docs)]

extern crate alloc;

use alloc::vec::Vec;

pub const VIRTIO_VENDOR_ID: u16 = 0x1AF4;
pub const INTEL_VENDOR_ID: u16 = 0x8086;

pub mod device_id {
    pub const NET_LEGACY: u16 = 0x1000;
    pub const NET_MODERN: u16 = 0x1041;
}

mod cap_type {
    pub const COMMON_CFG: u8 = 1;
    pub const NOTIFY_CFG: u8 = 2;
    pub const ISR_CFG: u8 = 3;
    pub const DEVICE_CFG: u8 = 4;
    pub const PCI_CFG: u8 = 5;
}

const PCI_CAP_ID_VNDR: u8 = 0x09;

type BarLoc = (u8, u32, u32);

#[derive(Debug, Clone, Copy)]
pub struct VirtioCaps {
    pub common: BarLoc,
    pub notify: BarLoc,
    pub notify_off_multiplier: u32,
    pub isr: Option<BarLoc>,
    pub device: Option<BarLoc>,
}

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

    pub fn read_config32(&self, offset: u8) -> u32 {
        unsafe {
            driver_common::pci_read_config32(self.bus, self.device, self.function, offset)
        }
    }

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

    pub fn read_config16(&self, offset: u8) -> u16 {
        (self.read_config32(offset & !3) >> ((offset & 2) as u32 * 8)) as u16
    }

    pub fn write_config16(&self, offset: u8, value: u16) {
        let aligned = offset & !3;
        let shift = (offset & 2) as u32 * 8;
        let word = self.read_config32(aligned);
        let masked = (word & !(0xFFFFu32 << shift)) | ((value as u32) << shift);
        self.write_config32(aligned, masked);
    }

    pub fn read_config8(&self, offset: u8) -> u8 {
        (self.read_config32(offset & !3) >> ((offset & 3) as u32 * 8)) as u8
    }

    pub fn write_config8(&self, offset: u8, value: u8) {
        let aligned = offset & !3;
        let shift = (offset & 3) as u32 * 8;
        let word = self.read_config32(aligned);
        let masked = (word & !(0xFFu32 << shift)) | ((value as u32) << shift);
        self.write_config32(aligned, masked);
    }

    pub fn enable_dma_and_memory(&mut self) {
        let cmd = self.read_config16(0x04);
        self.write_config16(0x04, cmd | 0x0002 | 0x0004);
    }

    pub fn bar(&self, index: usize) -> u64 {
        self.bar[index]
    }

    pub fn bar_size(&self, index: usize) -> u64 {
        self.bar_size[index]
    }

    /// physical address of `loc` within a bar, if the bar is mmio-mappable.
    pub fn bar_phys(&self, loc: &BarLoc) -> Option<u64> {
        let idx = loc.0 as usize;
        if idx >= 6 {
            return None;
        }
        let addr = self.bar[idx];
        // bit 0 set means an io-port bar, which we can't mmio-map.
        if addr == 0 || addr & 1 != 0 {
            return None;
        }
        Some(addr + loc.1 as u64)
    }

    pub fn parse_virtio_caps(&self) -> Option<VirtioCaps> {
        let mut common: Option<BarLoc> = None;
        let mut notify: Option<BarLoc> = None;
        let mut notify_mult: u32 = 0;
        let mut isr: Option<BarLoc> = None;
        let mut device: Option<BarLoc> = None;

        // capability list pointer lives at 0x34 for header type 0.
        if self.read_config8(0x34) == 0 && self.read_config16(0x06) & 0x0010 == 0 {
            // no capability list (status register bit 4 clear).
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

            // virtiopcicap: cfg_type at +3, bar at +4, offset at +8, length at +12.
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

pub fn find_virtio_net_devices() -> Vec<PciDevice> {
    unsafe { driver_common::pci_find_class(0x0200) }
        .into_iter()
        .filter(|info| info.vendor_id == VIRTIO_VENDOR_ID)
        .map(|info| PciDevice::from_kernel_device(&info))
        .collect()
}

/// the 8254x/8257x ethernet family.  qemu's default nic is a 82540EM.
pub fn find_e1000_devices() -> Vec<PciDevice> {
    unsafe { driver_common::pci_find_class(0x0200) }
        .into_iter()
        .filter(|info| info.vendor_id == INTEL_VENDOR_ID && is_e1000_device(info.device_id))
        .map(|info| PciDevice::from_kernel_device(&info))
        .collect()
}

fn is_e1000_device(device_id: u16) -> bool {
    matches!(
        device_id,
        0x1000
            | 0x1001
            | 0x1004
            | 0x1008
            | 0x1009
            | 0x100C
            | 0x100D
            | 0x100E
            | 0x100F
            | 0x1010
            | 0x1011
            | 0x1012
            | 0x1013
            | 0x1015
            | 0x1016
            | 0x1017
            | 0x1018
            | 0x1019
            | 0x101A
            | 0x1026
            | 0x1027
            | 0x1028
            | 0x10D3
    )
}
