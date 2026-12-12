// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! ap bring-up: trampoline blob, per-cpu execution state, init/sipi.

use super::{apic_id, cpu_count, index_of, APIC_ID_UNSET, MAX_CPUS};
use core::arch::asm;
use core::sync::atomic::{AtomicBool, Ordering};

extern "C" {
    /// start/end of the .apboot section (linker script).
    static ap_boot_start: u8;
    static ap_boot_end: u8;
    /// param block inside the blob: 0 = kernel cr3, 1 = ap_entry,
    /// 2 = idle-stack base, 3 = idle-stack size.
    static ap_boot_params: u8;
    /// pml4 inside the blob; the position assert pins it at +0x1000.
    static ap_boot_pml4: u8;
}

/// where the blob is copied: sipi vector 8. must match boot/ap_boot.s.
const BLOB_DEST: usize = 0x8000;

/// reserved span around the blob: five pages, one of slack.
const BLOB_RESERVE_BYTES: usize = 0x6000;

/// param slot indexes in boot/ap_boot.s's ap_boot_params.
const PARAM_CR3: usize = 0;
const PARAM_ENTRY: usize = 1;
const PARAM_STACK_BASE: usize = 2;
const PARAM_STACK_SIZE: usize = 3;

// --- ICR delivery-mode constants (xAPIC) ------------------------------------

/// init delivery, level asserted.
const ICR_DM_INIT: u32 = 0x0000_4500;
/// startup ipi: the vector field carries the 4k page number.
const ICR_DM_STARTUP: u32 = 0x0000_0600;
/// sipi vector page: BLOB_DEST >> 12.
const BLOB_VECTOR: u32 = (BLOB_DEST as u32) >> 12;

/// per-cpu idle stack size, one per table slot.
pub const IDLE_STACK_SIZE: usize = 16 * 1024;

type Stack = [u8; IDLE_STACK_SIZE];

/// one cpu's execution identity. written once by the bsp in prepare, read
/// only by the target cpu after that: no locks, because no sharing.
#[repr(C, align(16))]
struct CpuArea {
    /// this cpu's index, first so IA32_GS_BASE can point straight at it.
    index: u64,
    /// gdt: null | kernel code 0x08 | kernel data 0x10 | user data 0x18 | tss 0x28.
    gdt: [u64; 8],
    /// the tss the 0x28 descriptor names.
    tss: crate::interrupts::gdt::TaskStateSegment,
}

impl CpuArea {
    const fn new() -> Self {
        Self {
            index: 0,
            gdt: [0; 8],
            tss: crate::interrupts::gdt::TaskStateSegment::fresh(),
        }
    }
}

static mut CPU_AREAS: [CpuArea; MAX_CPUS] = [const { CpuArea::new() }; MAX_CPUS];
static mut IDLE_STACKS: [Stack; MAX_CPUS] = [[0; IDLE_STACK_SIZE]; MAX_CPUS];

/// base address of cpu idx's area; stored in IA32_GS_BASE.
pub fn area_base(idx: usize) -> usize {
    unsafe { (&raw const CPU_AREAS[idx]) as usize }
}

/// raw pointer to cpu idx's per-cpu tss.
pub fn cpu_tss(idx: usize) -> *mut crate::interrupts::gdt::TaskStateSegment {
    debug_assert!(idx > 0, "cpu 0 owns the boot GDT's static TSS");
    // safety: static cell, only used as a raw pointer to its field.
    unsafe { &raw mut CPU_AREAS[idx].tss }
}

/// double-fault (ist 1) stacks, one per cpu: ist entries resolve through the
/// cpu's own tss, so a shared stack is a disguised single point of failure.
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

/// copy the trampoline to its sipi page and fill in the parameter block.
pub fn prepare(ap_count: usize) -> usize {
    // safety: single bsp thread and every ap still parked, so these statics
    // have exactly one writer.
    unsafe {
        let start = &ap_boot_start as *const u8 as usize;
        let end = &ap_boot_end as *const u8 as usize;
        let size = end - start;
        let code_page = &ap_boot_pml4 as *const u8 as usize - start;
        // the blob lives in the kernel image; the assert pins its layout.
        assert!(code_page == 0x1000, "apboot pml4 drifted to +{:#x}, trampoline expects +0x1000", code_page);
        assert!(
            size <= BLOB_RESERVE_BYTES,
            "apboot blob outgrew its planned five pages ({} bytes)",
            size
        );

        // patch params into the linked blob: the copy below carries them and
        // the ap reads only its own copied page.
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

        // per-cpu gdt+tss areas built before any ap runs: ap_entry then loads
        // its own without taking a lock.
        for idx in 1..MAX_CPUS {
            let area = &raw mut CPU_AREAS[idx];
            (*area).index = idx as u64;
            let tss_addr = (&raw mut (*area).tss) as usize;
            (*area).tss.rsp[0] = (IDLE_STACKS[idx].as_mut_ptr() as usize) + IDLE_STACK_SIZE;
            // idt::set_entry routes every fault through IST 1.  Leaving that
            // slot zero on an AP sends the first exception through a null
            // stack and triple-faults the machine.
            let df_top = (DF_STACKS[idx].as_mut_ptr() as usize) + IDLE_STACK_SIZE;
            (*area).tss.ist[0] = df_top;
            (*area).tss.ist[1] = df_top;
            crate::interrupts::gdt::build_cpu_gdt(&mut (*area).gdt, tss_addr);
        }

        // copy the blob to its sipi page.
        let dest = crate::memory::phys_to_virt(BLOB_DEST) as *mut u8;
        let src = start as *const u8;
        core::ptr::copy_nonoverlapping(src, dest, size);
    }
    ap_count
}

/// boot one ap. false unless it got through ap_entry's online flag; a core
/// that misses is logged and the machine runs short of it.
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

/// tsc-wait up to ms for a cpu's online flag. the ap stores it release-style
/// as the last step of ap_entry, so true claims full setup.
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

/// tsc-bounded millisecond wait, for the init settle.
fn wait_ms(ms: u64) {
    let t0 = crate::io::tsc::rdtsc();
    let span = ms * (crate::io::tsc::hz() / 1000).max(1);
    while crate::io::tsc::rdtsc() - t0 < span {
        core::hint::spin_loop();
    }
}

/// the ap's landing point in the kernel.
unsafe extern "C" fn ap_entry(apic_id: u8) -> ! {
    // a cpu the table does not name cannot proceed: touching shared state
    // would scribble over another core's. sleep instead.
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
            // reload cs via a far return; the cpu only considers the new gdt
            // live once cs is actually loaded.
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

        // Publish this cpu's index: smp::this_cpu reads it through GS from
        // here on, including inside the timer and scheduler paths.
        let area_base = super::startup::area_base(idx) as u64;
        asm!(
            "wrmsr",
            in("ecx") 0xC000_0101u32, // IA32_GS_BASE
            in("eax") area_base as u32,
            in("edx") (area_base >> 32) as u32,
            options(nostack),
        );
    }

    // shared idt: gates are global, the table is loaded per cpu, and each
    // cpu's exception gates resolve through its own tss's ist entries.
    crate::interrupts::idt::ap_load();

    // lapic up, periodic timer armed with the bsp-calibrated bus frequency:
    // the tick is a per-cpu facility now, not a bsp monopoly.
    if crate::interrupts::apic::ap_enable() {
        if crate::interrupts::apic::ap_arm_timer() {
            crate::log::kdebug!("smp: ap {} lapic up, tick armed", apic_id);
        } else {
            crate::log::kwarn!("smp: ap {} lapic up (no calibration tick)", apic_id);
        }
    } else {
        crate::log::kwarn!("smp: ap {} (apic id {}) has no usable LAPIC", idx, apic_id);
    }

    // star/sfmask/lstar are per-cpu too: arm this cpu's stub.
    crate::abi::arm_syscall_cpu(idx);

    ONLINE[idx].store(true, Ordering::Release);
    crate::log::kinfo!("smp: ap {} (apic id {}) online", idx, apic_id);

    // hand this cpu to the scheduler. ipis (resched / shootdown) and the tick
    // arrive over the lapic from here on.
    crate::task::sched::ap_run(idx);
}

/// lgdt/lidt operand layout, as idt::load and gdt::init build it too.
#[repr(C, packed(2))]
struct PseudoDescriptor {
    limit: u16,
    base: usize,
}
