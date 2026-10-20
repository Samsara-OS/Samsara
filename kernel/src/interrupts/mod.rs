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

/// Bring up the complete interrupt and descriptor-table infrastructure.
///
/// Order matters: the HPET must be up before the TSC is calibrated, and the
/// TSC before the LAPIC timer can measure its bus frequency. With the local
/// APIC online the LAPIC timer drives the scheduler tick and the IO-APIC
/// forwards device edges; otherwise the kernel falls back to the legacy PIC
/// + PIT path.
pub fn init() {
    gdt::init();
    idt::init();
    crate::io::hpet::init();
    crate::log::kdebug!("int: hpet done");
    crate::io::tsc::init();
    crate::log::kdebug!("int: tsc done");
    // The 8259 is masked *before* the local APIC is enabled, never after.
    //
    // Enabling the LAPIC first leaves a window in which the APIC is live and
    // its `SVR` says "spurious vector 0xFF", while the 8259 is still taking
    // interrupts. Anything the firmware left pending on a PIC line then
    // reaches the APIC: `apic_check_pic` finds the PIC output asserted while
    // no LAPIC vector is pending, so `apic_irq_pending` returns -1, and QEMU
    // services that -1 as `intno`. `intno * 16 + 15` runs past the IDT limit,
    // so the delivery becomes a `#GP` whose error code is `-1 * 8 + 2 = -6` --
    // which is exactly the `err=0xfffffffa` and the garbage frame reported,
    // since no frame is pushed for an undeliverable vector.
    //
    // It only ever appeared once the clock was right: with the tick at ~820 Hz
    // (the mis-calibrated rate) a real timer vector was pending almost
    // immediately and won, so the spurious path was never taken. At a correct
    // ~100 Hz there is a real gap after `sti`, and the stray PIC line fills it.
    //
    // Masking the 8259 first closes the window in the one place it can be
    // closed: the PIC is never a valid source once the APIC is the interrupt
    // controller, so it must not be able to assert at all.
    pic::mask_all();
    let ok = apic::init();
    crate::log::kdebug!("int: apic done ok={}", ok);
    ioapic::init(ok);
    if !ok {
        // Timer, keyboard and mouse are the phase-current IRQ consumers. This
        // re-arms the three lines `mask_all` just masked, and is the only
        // case where the 8259 is meant to be live.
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

/// Invoke the periodic timer bookkeeping from the IRQ0 handler.
///
/// Every CPU arms its own LAPIC at the same period, so this runs 100 times a
/// second *per core*. The global tick count (`time::tick`) stays the wall
/// clock of the machine and is advanced by CPU 0 only — every CPU calling
/// would advance it N times faster and corrupt every deadline in the system.
/// The per-CPU part (slice accounting, aging, sleepers, preemption) happens
/// on every core via `sched::on_timer_tick`.
pub(crate) fn on_timer_irq() {
    if crate::smp::this_cpu() == 0 {
        time::tick();
    }
    crate::task::sched::on_timer_tick();
}

/// Acknowledge an interrupt. With the LAPIC online, its EOI broadcast
/// relevels every fixed-delivery IO-APIC line; otherwise the 8259 pair is
/// signalled directly for the offending IRQ.
pub(crate) fn eoi(irq: u8) {
    if apic::online() {
        apic::end_of_interrupt();
    } else {
        pic::end_of_interrupt(irq);
    }
}
