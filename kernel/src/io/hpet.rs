// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! High Precision Event Timer (HPET) driver.

use crate::memory;
use crate::sync::OnceCell;
use core::ptr;

pub const HPET_PHYS_BASE: usize = 0xFED0_0000;
const REGION_SIZE: usize = 0x400;

const CAP_ID: usize = 0x00;
const CAP_PERIOD_FS: usize = 0x04;
const CFG: usize = 0x10;
const CFG_ENABLE: u32 = 1 << 0;
/// Configuration bit: legacy-replacement routing (never enabled).
const CFG_LEGACY_ROUTE: u32 = 1 << 1;
const COUNTER_LO: usize = 0xF0;
const COUNTER_HI: usize = 0xF4;

struct Hpet {
    base: usize,
    period_fs: u128,
}

impl Hpet {
    /// Read one 32-bit register through a volatile alias.
    fn read32(&self, offset: usize) -> u32 {
        // SAFETY: `base` aliases a mapped, uncached device window covering
        // the register block.
        unsafe { ptr::read_volatile((self.base as *mut u32).add(offset / 4)) }
    }

    /// Write one 32-bit register through a volatile alias.
    fn write32(&self, offset: usize, value: u32) {
        // SAFETY: see `read32`.
        unsafe { ptr::write_volatile((self.base as *mut u32).add(offset / 4), value) }
    }

    fn counter(&self) -> u64 {
        loop {
            let hi = self.read32(COUNTER_HI) as u64;
            let lo = self.read32(COUNTER_LO) as u64;
            // If the low half overflowed between the reads, the high half we
            // captured may be one short; re-read until both halves agree.
            if hi == self.read32(COUNTER_HI) as u64 {
                return (hi << 32) | lo;
            }
        }
    }

    fn nanos(&self) -> u64 {
        let ticks = self.counter() as u128;
        (ticks * self.period_fs / 1_000_000) as u64
    }
}

static HPET: OnceCell<Hpet> = OnceCell::new();

pub fn available() -> bool {
    HPET.get().is_some()
}

pub fn init() {
    if HPET.get().is_some() {
        return;
    }
    let virt = memory::map_device_mmio(HPET_PHYS_BASE, REGION_SIZE);
    let base = virt as usize;

    // SAFETY: the window is mapped (see `memory::map_device_mmio`).
    let id = unsafe { ptr::read_volatile(base as *mut u32) };
    let period_fs = unsafe { ptr::read_volatile((base as *mut u32).add(CAP_PERIOD_FS / 4)) } as u64 as u128;
    if id == 0 || id == 0xFFFF_FFFF || period_fs == 0 {
        crate::log::kdebug!("hpet: no timer at {:#x} (id {:#x})", HPET_PHYS_BASE, id);
        return;
    }

    let hpet = Hpet { base, period_fs };
    // Clear legacy-replacement routing, enable the free-running counter.
    let cfg = (hpet.read32(CFG) & !CFG_LEGACY_ROUTE) | CFG_ENABLE;
    hpet.write32(CFG, cfg);

    if HPET.set(hpet).is_ok() {
        let period_ns = period_fs as u64 / 1_000_000;
        crate::log::kinfo!(
            "hpet: id {:#x}, {} ns/ticks, revision {:#x}",
            id,
            period_ns,
            id & 0xFF
        );
    }
}

pub fn period_fs() -> u128 {
    HPET.get().map(|h| h.period_fs).unwrap_or(0)
}

pub fn counter() -> u64 {
    HPET.get().map(|h| h.counter()).unwrap_or(0)
}

pub fn nanos() -> u64 {
    HPET.get().map(|h| h.nanos()).unwrap_or(0)
}
