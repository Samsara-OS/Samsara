// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! CPU structure bring-up: GDT, TSS, IDT, interrupt controllers and timer.

pub mod gdt;
pub mod idt;
pub mod pic;
pub mod pit;
pub mod apic;
pub mod ioapic;

use crate::time;

pub fn init() {
    gdt::init();
    idt::init();
    crate::io::hpet::init();
    crate::log::kdebug!("int: hpet done");
    crate::io::tsc::init();
    crate::log::kdebug!("int: tsc done");
    // The 8259 is masked *before* the local APIC is enabled, never after.
    pic::mask_all();
    let ok = apic::init();
    crate::log::kdebug!("int: apic done ok={}", ok);
    ioapic::init(ok);
    if !ok {
        // Timer, keyboard and mouse are the phase-current IRQ consumers.
        pic::remap_and_mask(&[0, 1, 12]);
        pit::init(time::TIMER_HZ);
    }
    crate::log::kdebug!(
        "int: tss@{:#x} ist0={:#x}",
        gdt::tss_addr() as *const _ as usize,
        gdt::current_ist0()
    );
    unsafe {
        core::arch::asm!("sti", options(nomem, nostack));
    }
    crate::log::kdebug!("interrupts: online (apic={})", apic::online());
}

pub(crate) fn on_timer_irq() {
    if crate::smp::this_cpu() == 0 {
        time::tick();
    }
    crate::task::sched::on_timer_tick();
}

pub(crate) fn eoi(irq: u8) {
    if apic::online() {
        apic::end_of_interrupt();
    } else {
        pic::end_of_interrupt(irq);
    }
}
