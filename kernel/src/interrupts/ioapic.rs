// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! IO-APIC driver.

use crate::memory;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const IOAPIC_PHYS: usize = 0xFEC0_0000;
const REGION_SIZE: usize = 0x20;

const REG_IOAPICID: u32 = 0x00;
const REG_IOAPICVER: u32 = 0x01;

const IOWIN_OFFSET: usize = 0x10;

const REDIR_BASE: u32 = 0x10;

const REDIR_MASKED: u32 = 1 << 16;

const VECTOR_BASE: u32 = 0x20;

static IOAPIC_VIRT: AtomicUsize = AtomicUsize::new(0);

static ONLINE: AtomicBool = AtomicBool::new(false);

static MAX_GSI: AtomicUsize = AtomicUsize::new(15);

/// The IO-APIC has one indirect index/data window.  Concurrent register
/// accesses from two cpus can otherwise select one register and write
/// another, so every access is serialised.
static IOAPIC_LOCK: crate::sync::Spinlock<()> = crate::sync::Spinlock::new(());

pub fn online() -> bool {
    ONLINE.load(Ordering::Relaxed)
}

fn base() -> *mut u32 {
    IOAPIC_VIRT.load(Ordering::Relaxed) as *mut u32
}

fn select(index: u32) {
    // SAFETY: base aliases the mapped, uncached IO-APIC window
    unsafe { ptr::write_volatile(base(), index) }
}

fn reg_raw(index: u32) -> u32 {
    select(index);
    // SAFETY: see select
    unsafe { ptr::read_volatile(base().add(IOWIN_OFFSET / 4)) }
}

fn set_reg_raw(index: u32, value: u32) {
    select(index);
    // SAFETY: see select
    unsafe { ptr::write_volatile(base().add(IOWIN_OFFSET / 4), value) }
}

fn reg(index: u32) -> u32 {
    let _guard = IOAPIC_LOCK.lock();
    reg_raw(index)
}

fn set_reg(index: u32, value: u32) {
    let _guard = IOAPIC_LOCK.lock();
    set_reg_raw(index, value)
}

fn redir_low(gsi: u32) -> u32 {
    reg(REDIR_BASE + 2 * gsi)
}

fn set_redir_low(gsi: u32, value: u32) {
    set_reg(REDIR_BASE + 2 * gsi, value)
}

fn set_redir_high(gsi: u32, value: u32) {
    set_reg(REDIR_BASE + 2 * gsi + 1, value)
}

pub(crate) fn diag_dump_redirs() {
    if !ONLINE.load(Ordering::Relaxed) {
        crate::log::kwarn!("ioapic: not online, skipping redir dump");
        return;
    }
    let max = MAX_GSI.load(Ordering::Relaxed);
    for gsi in 0..=max as u32 {
        crate::log::kwarn!("ioapic redir[{}] = {:#010x}", gsi, redir_low(gsi));
    }
}

fn dest_id() -> u32 {
    (super::apic::local_id() as u32) << 24
}

/// probe, map and mask the whole IO-APIC; skipped entirely without a local
pub fn init(lapic_ok: bool) {
    if !lapic_ok || ONLINE.load(Ordering::Relaxed) {
        return;
    }
    let virt = memory::map_device_mmio(IOAPIC_PHYS, REGION_SIZE);
    IOAPIC_VIRT.store(virt, Ordering::Release);

    let ver = reg(REG_IOAPICVER);
    let max_gsi = ((ver >> 16) & 0xFF) as usize;
    if ver == 0 || ver == 0xFFFF_FFFF || max_gsi == 0xFF {
        crate::log::kdebug!("ioapic: no controller at {:#x} (ver {:#x})", IOAPIC_PHYS, ver);
        return;
    }
    MAX_GSI.store(max_gsi, Ordering::Relaxed);

    let id = (reg(REG_IOAPICID) >> 24) & 0x0F;
    let dest = dest_id();
    for gsi in 0..=max_gsi as u32 {
        // fixed delivery, edge-triggered, active-high, physical destination
        // mode aimed at the BSP LAPIC; everything starts masked
        set_redir_high(gsi, dest);
        set_redir_low(gsi, VECTOR_BASE + gsi | REDIR_MASKED);
    }

    ONLINE.store(true, Ordering::Release);
    crate::log::kinfo!(
        "ioapic: at phys {:#x}, id {:#x}, {} redirections",
        IOAPIC_PHYS,
        id,
        max_gsi + 1
    );
}

pub fn mask(irq: u8) {
    if !ONLINE.load(Ordering::Relaxed) {
        return;
    }
    let gsi = irq as usize;
    if gsi > MAX_GSI.load(Ordering::Relaxed) {
        return;
    }
    let _guard = IOAPIC_LOCK.lock();
    let low = reg_raw(REDIR_BASE + 2 * gsi as u32);
    set_reg_raw(REDIR_BASE + 2 * gsi as u32, low | REDIR_MASKED);
}

pub fn unmask(irq: u8) {
    if !ONLINE.load(Ordering::Relaxed) {
        return;
    }
    let gsi = irq as usize;
    if gsi > MAX_GSI.load(Ordering::Relaxed) {
        return;
    }
    let _guard = IOAPIC_LOCK.lock();
    let low = reg_raw(REDIR_BASE + 2 * gsi as u32);
    set_reg_raw(REDIR_BASE + 2 * gsi as u32, low & !REDIR_MASKED);
}
