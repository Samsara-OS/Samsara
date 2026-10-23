// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! AP bring-up: the trampoline blob, per-CPU execution state, the INIT/SIPI

use super::{apic_id, cpu_count, index_of, APIC_ID_UNSET, MAX_CPUS};
use core::arch::asm;
use core::sync::atomic::{AtomicBool, Ordering};

extern "C" {
    /// Start / end of the `.apboot` section (linker script).
    static ap_boot_start: u8;
    static ap_boot_end: u8;
    /// Parameter block inside the blob; slot 0 is the kernel CR3, 1
    /// `ap_entry`, 2 the idle-stack base, 3 the idle-stack size.
    static ap_boot_params: u8;
    /// PML4 inside the blob; the position assert above pins it at +0x1000.
    static ap_boot_pml4: u8;
}

/// Destination of the copied blob: SIPI vector 8. Must match `boot/ap_boot.s`.
const BLOB_DEST: usize = 0x8000;

/// Reserved span around the blob (five pages of it, one of slack).
const BLOB_RESERVE_BYTES: usize = 0x6000;

/// Parameter slot indexes in `boot/ap_boot.s`'s `ap_boot_params`.
const PARAM_CR3: usize = 0;
const PARAM_ENTRY: usize = 1;
const PARAM_STACK_BASE: usize = 2;
const PARAM_STACK_SIZE: usize = 3;

// --- ICR delivery-mode constants (xAPIC) ------------------------------------

/// INIT delivery, level asserted.
const ICR_DM_INIT: u32 = 0x0000_4500;
/// Startup IPI: the vector field carries the 4 KiB page number.
const ICR_DM_STARTUP: u32 = 0x0000_0600;
/// SIPI vector page: `BLOB_DEST >> 12`.
const BLOB_VECTOR: u32 = (BLOB_DEST as u32) >> 12;

/// Per-CPU idle stack size, one per table slot in [`IDLE_STACKS`].
pub const IDLE_STACK_SIZE: usize = 16 * 1024;

type Stack = [u8; IDLE_STACK_SIZE];

/// One CPU's execution identity. Filled once by the BSP in [`prepare`], read
/// only by the target CPU afterwards: no locks because there is no sharing.
#[repr(C, align(16))]
struct CpuArea {
    /// GDT: null | kernel code 0x08 | kernel data 0x10 | user data 0x18 |
    gdt: [u64; 8],
    /// The TSS the 0x28 descriptor names.
    tss: crate::interrupts::gdt::TaskStateSegment,
}

impl CpuArea {
    const fn new() -> Self {
        Self {
            gdt: [0; 8],
            tss: crate::interrupts::gdt::TaskStateSegment::fresh(),
        }
    }
}

static mut CPU_AREAS: [CpuArea; MAX_CPUS] = [const { CpuArea::new() }; MAX_CPUS];
static mut IDLE_STACKS: [Stack; MAX_CPUS] = [[0; IDLE_STACK_SIZE]; MAX_CPUS];

/// Raw pointer to CPU `idx`'s per-CPU TSS.
pub fn cpu_tss(idx: usize) -> *mut crate::interrupts::gdt::TaskStateSegment {
    debug_assert!(idx > 0, "cpu 0 owns the boot GDT's static TSS");
    // SAFETY: static cell, read-only use as a raw pointer to its field.
    unsafe { &raw mut CPU_AREAS[idx].tss }
}

/// Double-fault (IST 1) stacks, one per CPU: IST entries resolve through the
/// CPU's *own* TSS, so a shared stack is a disguised single point of failure.
static mut DF_STACKS: [Stack; MAX_CPUS] = [[0; IDLE_STACK_SIZE]; MAX_CPUS];

static ONLINE: [AtomicBool; MAX_CPUS] = {
    #[allow(clippy::declare_interior_mutable_const)]
    const F: AtomicBool = AtomicBool::new(false);
    [F; MAX_CPUS]
};

pub(crate) fn online(index: usize) -> bool {
    ONLINE[index].load(Ordering::Acquire)
}

// -- bring-up ----------------------------------------------------------------

/// Copy the trampoline to its SIPI page and fill in the parameter block.
pub fn prepare(ap_count: usize) -> usize {
    // SAFETY: single BSP thread; every AP is still parked, so these statics
    // have exactly one writer.
    unsafe {
        let start = &ap_boot_start as *const u8 as usize;
        let end = &ap_boot_end as *const u8 as usize;
        let size = end - start;
        let code_page = &ap_boot_pml4 as *const u8 as usize - start;
        // The blob lives in the kernel image; nothing at 0x8000 needs a
        assert!(code_page == 0x1000, "apboot pml4 drifted to +{:#x}, trampoline expects +0x1000", code_page);
        assert!(
            size <= BLOB_RESERVE_BYTES,
            "apboot blob outgrew its planned five pages ({} bytes)",
            size
        );

        // Patch parameters into the *linked* blob: the copy below carries
        // them and the AP reads only its own copied page.
        let words = &ap_boot_params as *const u8 as *mut u64;
        *words.add(PARAM_CR3) = crate::memory::vmm::kernel_root() as u64;
        *words.add(PARAM_ENTRY) = ap_entry as usize as u64;
        *words.add(PARAM_STACK_BASE) = (&raw mut IDLE_STACKS[0] as *mut u8) as usize as u64;
        *words.add(PARAM_STACK_SIZE) = IDLE_STACK_SIZE as u64;
        crate::log::kdebug!(
            "smp: apboot params cr3 {:#x} entry {:#x} stacks {:#x} +{:#x}/cpu",
            *words.add(PARAM_CR3),
            *words.add(PARAM_ENTRY),
            *words.add(PARAM_STACK_BASE),
            *words.add(PARAM_STACK_SIZE)
        );

        // Per-CPU GDT+TSS areas assembled before any AP runs: `ap_entry`
        // then loads its own without taking a lock.
        for idx in 1..MAX_CPUS {
            let area = &raw mut CPU_AREAS[idx];
            let tss_addr = (&raw mut (*area).tss) as usize;
            (*area).tss.rsp[0] = (IDLE_STACKS[idx].as_mut_ptr() as usize) + IDLE_STACK_SIZE;
            (*area).tss.ist[0] = (DF_STACKS[idx].as_mut_ptr() as usize) + IDLE_STACK_SIZE;
            crate::interrupts::gdt::build_cpu_gdt(&mut (*area).gdt, tss_addr);
        }

        // Copy the blob to its SIPI page.
        let dest = crate::memory::phys_to_virt(BLOB_DEST) as *mut u8;
        let src = start as *const u8;
        core::ptr::copy_nonoverlapping(src, dest, size);
    }
    ap_count
}

/// Boot one AP. Returns whether it got through [`ap_entry`]'s online flag; a
/// core that misses is logged and the machine runs short of it.
pub fn wake(idx: usize) -> bool {
    let target = apic_id(idx);
    if target == APIC_ID_UNSET {
        return false;
    }
    unsafe {
        crate::interrupts::apic::send_ipi(target, ICR_DM_INIT);
        wait_ms(10);
        for _ in 0..2 {
            crate::interrupts::apic::send_ipi(target, ICR_DM_STARTUP | BLOB_VECTOR);
            if wait_online(idx, 100) {
                crate::log::kdebug!("smp: ap {} came up", idx);
                return true;
            }
            wait_ms(25);
        }
    }
    crate::log::kwarn!(
        "smp: ap {} (apic id {}) failed to start; running {} cpus",
        idx,
        target,
        cpu_count()
    );
    online(idx)
}

/// Acquire-wait `ms` for one CPU's online flag. Polls a release-store the AP
/// sets as the last step of `ap_entry`, so a `true` answer claims full setup.
fn wait_online(idx: usize, ms: u64) -> bool {
    let deadline = crate::io::tsc::rdtsc() + ms * (crate::io::tsc::hz() / 1000).max(1);
    while crate::io::tsc::rdtsc() < deadline {
        if online(idx) {
            return true;
        }
        core::hint::spin_loop();
    }
    online(idx)
}

/// TSC-bounded milliseconds wait, for the INIT settle.
fn wait_ms(ms: u64) {
    let t0 = crate::io::tsc::rdtsc();
    let span = ms * (crate::io::tsc::hz() / 1000).max(1);
    while crate::io::tsc::rdtsc() - t0 < span {
        core::hint::spin_loop();
    }
}

/// The AP's landing point in the kernel.
unsafe extern "C" fn ap_entry(apic_id: u8) -> ! {
    // A CPU the table does not name cannot proceed: touching a shared
    // structure would scribble over another core's state. Sleep instead.
    let Some(idx) = index_of(apic_id) else {
        loop {
            asm!("cli", "hlt", options(nomem, nostack));
        }
    };

    // ---- per-CPU execution state --------------------------------------
    unsafe {
        let area = &raw mut CPU_AREAS[idx];
        let gp = PseudoDescriptor {
            limit: (core::mem::size_of::<[u64; 8]>() - 1) as u16,
            base: (*area).gdt.as_ptr() as usize,
        };
        let kcode: u16 = crate::interrupts::gdt::KERNEL_CODE;
        let data_sel: u16 = crate::interrupts::gdt::KERNEL_DATA;
        let tss_sel: u16 = crate::interrupts::gdt::TSS_SELECTOR;

        asm!(
            "cli",
            "lgdt [{gp}]",
            // Reload CS through a far return; the selector must actually be
            // loaded for the CPU to consider the new GDT live.
            "push {kcode}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            "mov ds, [{dptr}]",
            "mov es, [{dptr}]",
            "mov ss, [{dptr}]",
            "mov fs, [{dptr}]",
            "mov gs, [{dptr}]",
            "ltr [{tptr}]",
            gp = in(reg) &gp as *const PseudoDescriptor,
            kcode = in(reg) kcode as usize,
            tmp = out(reg) _,
            dptr = in(reg) &data_sel,
            tptr = in(reg) &tss_sel,
            options(nostack),
        );
    }

    // Shared IDT: gates are global; the table is loaded per CPU and each
    // CPU's exception gates resolve through ITS TSS's IST entries.
    crate::interrupts::idt::ap_load();

    // LAPIC up, and its periodic timer armed with the BSP-calibrated bus
    // frequency — the tick is a per-CPU facility now, not a BSP monopoly.
    if crate::interrupts::apic::ap_enable() {
        if crate::interrupts::apic::ap_arm_timer() {
            crate::log::kdebug!("smp: ap {} lapic up, tick armed", apic_id);
        } else {
            crate::log::kwarn!("smp: ap {} lapic up (no calibration tick)", apic_id);
        }
    } else {
        crate::log::kwarn!("smp: ap {} (apic id {}) has no usable LAPIC", idx, apic_id);
    }

    // Syscall/STAR/SFMASK/LSTAR live per-CPU as well: arm this CPU's stub.
    crate::abi::arm_syscall_cpu(idx);

    ONLINE[idx].store(true, Ordering::Release);
    crate::log::kinfo!("smp: ap {} (apic id {}) online", idx, apic_id);

    // Hand this CPU to the scheduler. IPIs (resched / shootdown) and the tick
    // arrive over the LAPIC from here on.
    crate::task::sched::ap_run(idx);
}

/// `lgdt`/`lidt` operand layout (also how `idt::load` and `gdt::init` build
#[repr(C, packed(2))]
struct PseudoDescriptor {
    limit: u16,
    base: usize,
}
