// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! intel 8254x (e1000) network driver.
//!
//! qemu's default `-nic` model is an 82540EM, so this is the device a plain
//! `qemu-system-x86_64` boot gets.  the driver polls the rings instead of
//! taking interrupts: the stack already pumps the wire from the timer tick.

#![allow(missing_docs)]

extern crate alloc;

use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};
use spin::Mutex;

use driver_common::{
    DeviceCapabilities, DeviceClass, DeviceId, DeviceInfo, DriverError, DriverResult, NetDevice,
    alloc_dma_pages, free_dma_pages, phys_to_virt,
};

/// one ethernet frame plus the vlan tag we never generate.
const MAX_FRAME_LEN: usize = 1518;

const RX_DESCS: usize = 32;
const TX_DESCS: usize = 16;

/// receive buffers hold a whole frame; the descriptor buffer size must match.
const RX_BUF_SIZE: usize = 2048;

// ---- registers ---------------------------------------------------------

const CTRL: usize = 0x0000;
const STATUS: usize = 0x0008;
const EERD: usize = 0x0014;
const ICR: usize = 0x00C0;
const IMC: usize = 0x00D8;
const RCTL: usize = 0x0100;
const TCTL: usize = 0x0400;
const TIPG: usize = 0x0410;
const RDBAL: usize = 0x2800;
const RDBAH: usize = 0x2804;
const RDLEN: usize = 0x2808;
const RDH: usize = 0x2810;
const RDT: usize = 0x2818;
const TDBAL: usize = 0x3800;
const TDBAH: usize = 0x3804;
const TDLEN: usize = 0x3808;
const TDH: usize = 0x3810;
const TDT: usize = 0x3818;
const MTA: usize = 0x5200;
const RAL: usize = 0x5400;
const RAH: usize = 0x5404;

const CTRL_LRST: u32 = 1 << 3;
const CTRL_ASDE: u32 = 1 << 5;
const CTRL_SLU: u32 = 1 << 6;
const CTRL_RST: u32 = 1 << 26;

const STATUS_LU: u32 = 1 << 1;

const RCTL_EN: u32 = 1 << 1;
const RCTL_BAM: u32 = 1 << 15;
const RCTL_SECRC: u32 = 1 << 26;

const TCTL_EN: u32 = 1 << 1;
const TCTL_PSP: u32 = 1 << 3;

/// standard collision threshold / distance and inter-packet gap for copper.
const TCTL_VALUE: u32 = TCTL_EN | TCTL_PSP | (15 << 4) | (64 << 12);
const TIPG_VALUE: u32 = 10 | (8 << 10) | (6 << 20);

const RAH_AV: u32 = 1 << 31;

const EERD_START: u32 = 1 << 0;
const EERD_DONE: u32 = 1 << 4;

const RX_STATUS_DD: u8 = 1 << 0;
const RX_STATUS_EOP: u8 = 1 << 1;

const TX_CMD_EOP: u8 = 1 << 0;
const TX_CMD_IFCS: u8 = 1 << 1;
const TX_CMD_RS: u8 = 1 << 3;
const TX_STATUS_DD: u8 = 1 << 0;

// ---- rings -------------------------------------------------------------

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct RxDesc {
    addr: u64,
    length: u16,
    checksum: u16,
    status: u8,
    errors: u8,
    special: u16,
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct TxDesc {
    addr: u64,
    length: u16,
    cso: u8,
    cmd: u8,
    status: u8,
    css: u8,
    special: u16,
}

const _: () = assert!(core::mem::size_of::<RxDesc>() == 16);
const _: () = assert!(core::mem::size_of::<TxDesc>() == 16);

struct Inner {
    mmio: *mut u8,
    rx_ring: *mut RxDesc,
    tx_ring: *mut TxDesc,
    rx_ring_phys: u64,
    tx_ring_phys: u64,
    rx_bufs: Vec<u64>,
    tx_bufs: Vec<u64>,
    rx_next: usize,
    tx_head: usize,
    tx_tail: usize,
    tx_used: usize,
}

// the ring and mmio pointers are owned by the device, which serialises every
// access through the mutex.
unsafe impl Send for Inner {}

impl Inner {
    #[inline]
    fn read(&self, reg: usize) -> u32 {
        unsafe { core::ptr::read_volatile(self.mmio.add(reg) as *const u32) }
    }

    #[inline]
    fn write(&self, reg: usize, value: u32) {
        unsafe { core::ptr::write_volatile(self.mmio.add(reg) as *mut u32, value) }
    }

    /// return descriptors the hardware has finished with to the tx tail.
    fn reap_tx(&mut self) {
        if self.tx_used == 0 {
            return;
        }
        fence(Ordering::SeqCst);
        while self.tx_used > 0 {
            let desc = unsafe { &mut *self.tx_ring.add(self.tx_head) };
            let status = unsafe {
                core::ptr::read_volatile(&desc.status as *const u8)
            };
            if status & TX_STATUS_DD == 0 {
                break;
            }
            desc.status = 0;
            desc.addr = 0;
            self.tx_head = (self.tx_head + 1) % TX_DESCS;
            self.tx_used -= 1;
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // stop the engine before its rings disappear.
        if !self.mmio.is_null() {
            self.write(RCTL, 0);
            self.write(TCTL, 0);
        }
        unsafe {
            if self.rx_ring_phys != 0 {
                free_dma_pages(self.rx_ring_phys, 1);
            }
            if self.tx_ring_phys != 0 {
                free_dma_pages(self.tx_ring_phys, 1);
            }
            for phys in self.rx_bufs.drain(..) {
                free_dma_pages(phys, 1);
            }
            for phys in self.tx_bufs.drain(..) {
                free_dma_pages(phys, 1);
            }
        }
    }
}

pub struct E1000Device {
    inner: Mutex<Inner>,
    mac: [u8; 6],
    mtu: u16,
    vendor_id: u16,
    device_id: u16,
}

impl E1000Device {
    pub fn new(pci: &crate::pci::PciDevice) -> DriverResult<Self> {
        let mut pci = pci.clone();
        pci.enable_dma_and_memory();

        let bar = pci.bar(0);
        if bar == 0 || bar & 1 != 0 {
            return Err(DriverError::NotSupported);
        }
        let bar_size = pci.bar_size(0).max(0x20000);
        let mmio = unsafe { driver_common::map_device_mmio(bar, bar_size) }
            .ok_or(DriverError::IoError)? as *mut u8;

        let mut dev = Inner {
            mmio,
            rx_ring: core::ptr::null_mut(),
            tx_ring: core::ptr::null_mut(),
            rx_ring_phys: 0,
            tx_ring_phys: 0,
            rx_bufs: Vec::new(),
            tx_bufs: Vec::new(),
            rx_next: 0,
            tx_head: 0,
            tx_tail: 0,
            tx_used: 0,
        };

        // a full reset clears the rings and any stale eeprom state.
        dev.write(IMC, 0xFFFF_FFFF);
        dev.write(CTRL, dev.read(CTRL) | CTRL_RST);
        for _ in 0..1_000_000 {
            if dev.read(CTRL) & CTRL_RST == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        // mask everything and drain a pending interrupt.
        dev.write(IMC, 0xFFFF_FFFF);
        let _ = dev.read(ICR);

        let mac = read_mac(&dev);

        // route all multicasts to the array; nothing there accepts anything.
        for i in 0..128 {
            dev.write(MTA + i * 4, 0);
        }
        dev.write(RAL, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
        dev.write(
            RAH,
            RAH_AV | u32::from_le_bytes([mac[4], mac[5], 0, 0]),
        );

        // ---- receive ring ------------------------------------------------
        dev.rx_ring_phys = unsafe { alloc_dma_pages(1) }.ok_or(DriverError::OutOfMemory)?;
        dev.rx_ring = unsafe { phys_to_virt(dev.rx_ring_phys) } as *mut RxDesc;
        unsafe { core::ptr::write_bytes(dev.rx_ring as *mut u8, 0, 4096) };

        for i in 0..RX_DESCS {
            let phys = unsafe { alloc_dma_pages(1) }.ok_or(DriverError::OutOfMemory)?;
            unsafe {
                core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, 4096);
                let desc = &mut *dev.rx_ring.add(i);
                desc.addr = phys;
                desc.status = 0;
            }
            dev.rx_bufs.push(phys);
        }

        dev.write(RDBAL, (dev.rx_ring_phys & 0xFFFF_FFFF) as u32);
        dev.write(RDBAH, (dev.rx_ring_phys >> 32) as u32);
        dev.write(RDLEN, (RX_DESCS * 16) as u32);
        dev.write(RDH, 0);
        dev.write(RDT, (RX_DESCS - 1) as u32);
        dev.write(
            RCTL,
            RCTL_EN | RCTL_BAM | RCTL_SECRC | bsize(RX_BUF_SIZE),
        );

        // ---- transmit ring -----------------------------------------------
        dev.tx_ring_phys = unsafe { alloc_dma_pages(1) }.ok_or(DriverError::OutOfMemory)?;
        dev.tx_ring = unsafe { phys_to_virt(dev.tx_ring_phys) } as *mut TxDesc;
        unsafe { core::ptr::write_bytes(dev.tx_ring as *mut u8, 0, 4096) };

        for _ in 0..TX_DESCS {
            let phys = unsafe { alloc_dma_pages(1) }.ok_or(DriverError::OutOfMemory)?;
            unsafe { core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, 4096) };
            dev.tx_bufs.push(phys);
        }

        dev.write(TDBAL, (dev.tx_ring_phys & 0xFFFF_FFFF) as u32);
        dev.write(TDBAH, (dev.tx_ring_phys >> 32) as u32);
        dev.write(TDLEN, (TX_DESCS * 16) as u32);
        dev.write(TDH, 0);
        dev.write(TDT, 0);
        dev.write(TIPG, TIPG_VALUE);
        dev.write(TCTL, TCTL_VALUE);

        // link up, and make sure the reset-latched mode bits are clear.
        let mut ctrl = dev.read(CTRL);
        ctrl &= !CTRL_LRST;
        ctrl |= CTRL_SLU | CTRL_ASDE;
        dev.write(CTRL, ctrl);

        // give the phy a moment to report link, without holding boot up.
        for _ in 0..100_000 {
            if dev.read(STATUS) & STATUS_LU != 0 {
                break;
            }
            core::hint::spin_loop();
        }

        Ok(Self {
            inner: Mutex::new(dev),
            mac,
            mtu: 1500,
            vendor_id: pci.vendor_id,
            device_id: pci.device_id,
        })
    }
}

/// rctl's buffer-size field counts *down* from 2048: 0 is 2048 bytes, 1 is
/// 1024, and so on.  larger buffers are not encodable.
fn bsize(bytes: usize) -> u32 {
    match bytes {
        256 => 3 << 16,
        512 => 2 << 16,
        1024 => 1 << 16,
        _ => 0,
    }
}

fn read_mac(inner: &Inner) -> [u8; 6] {
    let ral = inner.read(RAL);
    let rah = inner.read(RAH);
    let high = (rah & 0xFFFF) as u16;
    if rah & RAH_AV != 0 && (ral != 0 || high != 0) {
        let low = ral.to_le_bytes();
        let high = high.to_le_bytes();
        return [low[0], low[1], low[2], low[3], high[0], high[1]];
    }

    // qemu leaves the eeprom readable even when the address registers are
    // empty; the 8254x stores the mac as the first three words.
    let mut words = [0u16; 3];
    let mut complete = true;
    for (i, word) in words.iter_mut().enumerate() {
        match eeprom_read(inner, i as u8) {
            Some(v) => *word = v,
            None => {
                complete = false;
                break;
            }
        }
    }
    if complete && words.iter().any(|&w| w != 0) {
        let [w0, w1, w2] = words;
        return [
            (w0 & 0xFF) as u8,
            (w0 >> 8) as u8,
            (w1 & 0xFF) as u8,
            (w1 >> 8) as u8,
            (w2 & 0xFF) as u8,
            (w2 >> 8) as u8,
        ];
    }

    // qemu's default e1000 address, if the device left nothing readable.
    [0x52, 0x54, 0x00, 0x12, 0x34, 0x56]
}

fn eeprom_read(inner: &Inner, addr: u8) -> Option<u16> {
    inner.write(EERD, EERD_START | ((addr as u32) << 8));
    for _ in 0..100_000 {
        let v = inner.read(EERD);
        if v & EERD_DONE != 0 {
            return Some((v >> 16) as u16);
        }
        core::hint::spin_loop();
    }
    None
}

impl NetDevice for E1000Device {
    fn transmit(&self, frame: &[u8]) -> DriverResult<usize> {
        if frame.is_empty() || frame.len() > MAX_FRAME_LEN {
            return Err(DriverError::InvalidArgument);
        }

        let mut g = self.inner.lock();
        g.reap_tx();
        if g.tx_used == TX_DESCS {
            return Err(DriverError::NotReady);
        }

        let slot = g.tx_tail;
        let phys = g.tx_bufs[slot];
        unsafe {
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                phys_to_virt(phys) as *mut u8,
                frame.len(),
            );
            let desc = &mut *g.tx_ring.add(slot);
            desc.addr = phys;
            desc.length = frame.len() as u16;
            desc.cso = 0;
            desc.cmd = TX_CMD_EOP | TX_CMD_IFCS | TX_CMD_RS;
            desc.status = 0;
            desc.css = 0;
            desc.special = 0;
        }
        // publish the descriptor before the hardware sees the new tail.
        fence(Ordering::SeqCst);
        g.tx_tail = (slot + 1) % TX_DESCS;
        g.tx_used += 1;
        g.write(TDT, g.tx_tail as u32);

        Ok(frame.len())
    }

    fn receive(&self, buf: &mut [u8]) -> DriverResult<usize> {
        let mut g = self.inner.lock();
        let slot = g.rx_next;
        let desc = unsafe { &mut *g.rx_ring.add(slot) };
        fence(Ordering::SeqCst);
        let status = unsafe { core::ptr::read_volatile(&desc.status as *const u8) };
        if status & RX_STATUS_DD == 0 {
            return Err(DriverError::NotReady);
        }

        let len = desc.length as usize;
        let errors = desc.errors;
        let frame_len = len.min(RX_BUF_SIZE);
        let n = frame_len.min(buf.len());
        unsafe {
            core::ptr::copy_nonoverlapping(
                phys_to_virt(g.rx_bufs[slot]) as *const u8,
                buf.as_mut_ptr(),
                n,
            );
        }

        // hand the descriptor back and move the tail past the one just read.
        desc.status = 0;
        desc.addr = g.rx_bufs[slot];
        g.rx_next = (slot + 1) % RX_DESCS;
        fence(Ordering::SeqCst);
        g.write(RDT, slot as u32);

        if errors != 0 || status & RX_STATUS_EOP == 0 {
            return Err(DriverError::IoError);
        }
        Ok(n)
    }

    fn has_rx(&self) -> bool {
        let g = self.inner.lock();
        let desc = unsafe { &*g.rx_ring.add(g.rx_next) };
        fence(Ordering::SeqCst);
        unsafe { core::ptr::read_volatile(&desc.status as *const u8) & RX_STATUS_DD != 0 }
    }

    fn mac_address(&self) -> [u8; 6] {
        self.mac
    }

    fn mtu(&self) -> u16 {
        self.mtu
    }

    fn device_info(&self) -> DeviceInfo {
        DeviceInfo {
            id: DeviceId::new(0, 0, 0),
            class: DeviceClass::Network,
            vendor_id: self.vendor_id,
            device_id: self.device_id,
            revision: 1,
            capabilities: DeviceCapabilities::READ
                | DeviceCapabilities::WRITE
                | DeviceCapabilities::DMA,
            name: alloc::format!(
                "e1000 ({:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x})",
                self.mac[0], self.mac[1], self.mac[2],
                self.mac[3], self.mac[4], self.mac[5]
            ),
            driver_name: Some(alloc::string::String::from("netd")),
        }
    }
}
