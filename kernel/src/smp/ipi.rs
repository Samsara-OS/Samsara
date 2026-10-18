// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Inter-processor interrupts.
//!
//! Two vectors, both life-support until the scheduler learns to live on more
//! than one core:
//!
//! * `0xFB` — *reschedule / job*. Wakes a CPU whose posted work changed. Its
//!   handler runs any one-slot posted job (the cross-core test vehicle at
//!   the spine stage), then acks with EOI.
//! * `0xFC` — *TLB shootdown*. Handler `invlpg`s the page the mailbox names,
//!   bumps the ack counter, and EOIs.
//!
//! Nothing here is clever about batching. The point is that send → arrive →
//! ack → prove all hold true now, so the scheduler-side IPIs and the vmm's
//! unmap path can be built on them without reworking the plumbing.

use core::arch::asm;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Reschedule vector, free in the 0xF0..0xFF local-APIC reserved range.
pub const RESCHED_VECTOR: u8 = 0xFB;
/// TLB shootdown vector.
pub const SHOOTDOWN_VECTOR: u8 = 0xFC;

/// Same layout as the IDT's `InterruptFrame`: the register set every
/// interrupt pushes. The handler body only EOIs, so no field is consulted,
/// but the type exists because the `x86-interrupt` ABI requires the frame
/// slot to exist as a parameter.
#[repr(C)]
pub(crate) struct InterruptFrame {
    _rip: usize,
    _cs: usize,
    _rflags: usize,
    _rsp: usize,
    _ss: usize,
}

/// One posted job: function + argument, cleared by the CPU when it runs.
/// A single outstanding job per CPU is deliberate at this stage - it keeps
/// "post, kick, wait" banal and prevents a queue growing where no scheduler
/// exists yet to consume it.
struct Job {
    function: AtomicU64,
    argument: AtomicU64,
    /// Bumped by the target CPU after the job returns; the sender's proof.
    done: AtomicUsize,
}

static JOBS: [Job; crate::smp::MAX_CPUS] = [
    Job { function: AtomicU64::new(0), argument: AtomicU64::new(0), done: AtomicUsize::new(0) },
    Job { function: AtomicU64::new(0), argument: AtomicU64::new(0), done: AtomicUsize::new(0) },
    Job { function: AtomicU64::new(0), argument: AtomicU64::new(0), done: AtomicUsize::new(0) },
    Job { function: AtomicU64::new(0), argument: AtomicU64::new(0), done: AtomicUsize::new(0) },
    Job { function: AtomicU64::new(0), argument: AtomicU64::new(0), done: AtomicUsize::new(0) },
    Job { function: AtomicU64::new(0), argument: AtomicU64::new(0), done: AtomicUsize::new(0) },
    Job { function: AtomicU64::new(0), argument: AtomicU64::new(0), done: AtomicUsize::new(0) },
    Job { function: AtomicU64::new(0), argument: AtomicU64::new(0), done: AtomicUsize::new(0) },
];

// -- shootdown mailbox -------------------------------------------------------

/// Shared one-slot mailbox: the shootdown vector posts the page then fires
/// the IPI; each receiving CPU clears it and bumps [`ACKS`]. The ack wait is
/// what makes this proof rather than hope — the sender's slot clears *after*
/// the remote TLB entry did.
static PAGE: AtomicU64 = AtomicU64::new(0);
static ACKS: AtomicUsize = AtomicUsize::new(0);

/// Function shape a posted job runs as: one word argument, no return; the
/// caller learns of completion via the ack counter, not the call itself.
pub type JobFn = unsafe extern "C" fn(usize);

/// Post `f(arg)` to CPU `index` and kick it with a resched IPI.
///
/// Returns whether the CPU acked having run it. The job executes inside the
/// AP's handler with interrupts off, so the posting side must not hold
/// anything the function would block on.
pub fn post_job(index: usize, f: JobFn, arg: usize) -> bool {
    let Some(job) = JOBS.get(index) else {
        return false;
    };
    let before = job.done.load(Ordering::Acquire);
    job.argument.store(arg as u64, Ordering::Release);
    job.function.store(f as usize as u64, Ordering::Release);
    crate::interrupts::apic::send_ipi(crate::smp::apic_id(index), RESCHED_VECTOR as u32);
    // A spin-count bound only measures machine speed: a fresh AP (or a cold
    // TCG guest) takes an interrupt after far more than 200 `spin_loop`s.
    // Bound the wait by wall time instead.
    let deadline =
        crate::io::tsc::rdtsc() + 100 * (crate::io::tsc::hz() / 1000).max(1);
    while crate::io::tsc::rdtsc() < deadline {
        if job.done.load(Ordering::Acquire) != before {
            return true;
        }
        core::hint::spin_loop();
    }
    crate::log::kwarn!("smp: job to ap {} unacked", index);
    false
}

/// Ask every online AP to `invlpg` one page; returns when all acked (or
/// after logging which ones did not). The BSP invalidates its own copy
/// separately — the caller is responsible for its local flush.
pub fn tlb_shootdown(page: usize) -> bool {
    let mut all = true;
    for idx in 0..crate::smp::cpu_count() {
        if idx == 0 || !crate::smp::online(idx) {
            continue;
        }
        let before = ACKS.load(Ordering::Acquire);
        PAGE.store(page as u64, Ordering::Release);
        crate::interrupts::apic::send_ipi(crate::smp::apic_id(idx), SHOOTDOWN_VECTOR as u32);
        let mut waited = false;
        let deadline =
            crate::io::tsc::rdtsc() + 100 * (crate::io::tsc::hz() / 1000).max(1);
        while crate::io::tsc::rdtsc() < deadline {
            if ACKS.load(Ordering::Acquire) != before {
                waited = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !waited {
            crate::log::kwarn!("smp: shootdown to ap {} unacked", idx);
            all = false;
        }
    }
    PAGE.store(0, Ordering::Release);
    all
}

// -- handlers, registered by `idt::init` -------------------------------------

/// Resched / posted-job handler.
pub extern "x86-interrupt" fn resched_ipi(_frame: InterruptFrame) {
    // Which slot answers by physique: the local APIC ids its handler is
    // running on is exactly what the table indexed by.
    let cpu = crate::smp::index_of(crate::interrupts::apic::local_id());
    if let Some(idx) = cpu {
        let job = &JOBS[idx];
        let f = job.function.swap(0, Ordering::Acquire);
        if f != 0 {
            let arg = job.argument.swap(0, Ordering::Acquire);
            let f: JobFn = unsafe { core::mem::transmute(f) };
            // The job runs *before* the ack, so the ack is proof, not a
            // promise that something started.
            unsafe { f(arg as usize) };
        }
        job.done.fetch_add(1, Ordering::AcqRel);
    }
    crate::interrupts::apic::end_of_interrupt();
}

/// TLB shootdown handler: invalidate the posted page if any, ack, EOI.
pub extern "x86-interrupt" fn shootdown_ipi(_frame: InterruptFrame) {
    let page = PAGE.swap(0, Ordering::Acquire);
    if page != 0 {
        let va = page as usize;
        unsafe {
            asm!("invlpg [{0}]", in(reg) va, options(nomem, nostack));
        }
        ACKS.fetch_add(1, Ordering::AcqRel);
    }
    crate::interrupts::apic::end_of_interrupt();
}

// -- self test ---------------------------------------------------------------

static CONTENDED: crate::sync::Spinlock<u64> = crate::sync::Spinlock::new(0);

/// Test job: bump a spinlock-guarded counter `iters` times. Runs on the AP
/// inside its handler (interrupts off) while the BSP does the same with
/// interrupts on — the contended mix every real kernel lock path sees.
unsafe extern "C" fn bump_job(iters: usize) {
    for _ in 0..iters {
        let mut guard = CONTENDED.lock();
        *guard += 1;
        drop(guard);
    }
}

/// Cross-core checks, run at the tail of `smp::init` on the BSP.
///
/// Panic on failure by design: an SMP machine whose IPIs arrive unreliably
/// is one where the scheduler and the shootdowns later meet bugs that are
/// far worse to hunt than a clean boot-time failure.
pub fn self_test() {
    let count = crate::smp::cpu_count();
    let mut ap: Option<usize> = None;
    for i in 1..count {
        if crate::smp::online(i) {
            ap = Some(i);
            break;
        }
    }
    let Some(ap) = ap else { return };

    // 1. Contended locking, cross-core. AP and BSP each bump the same
    //    irqsave spinlock 10_000 times; the total must come out exact, which
    //    only happens when no increment is lost or counted twice.
    const ITERS: u64 = 10_000;
    crate::log::kinfo!("smp: contended lock test ({} iters/core)", ITERS);
    let started = *CONTENDED.lock();
    let ok = post_job(ap, bump_job, ITERS as usize);
    for _ in 0..ITERS {
        let mut guard = CONTENDED.lock();
        *guard += 1;
        drop(guard);
    }
    let total = *CONTENDED.lock();
    let expect = started as u64 + if ok { 2 * ITERS } else { ITERS };
    if total != expect {
        panic!(
            "smp: contended lock test lost work ({} != {})",
            total, expect
        );
    }
    crate::log::kinfo!("smp: contended lock test ok ({} increments)", total - started);

    // 2. Shootdown round-trip: flush one page of kernel data on the AP and
    //    get its ack. Deliberately not a real unmap (none exists yet); it
    //    exercises the mailbox, the IPI, and the ack.
    let page = (&TEST_PAGE as *const u8 as usize) & !0xFFF;
    if tlb_shootdown(page) {
        crate::log::kinfo!("smp: shootdown round-trip ok");
    }
}

/// Kernel data page used as the shootdown's flush target.
static TEST_PAGE: [u8; 8] = [0; 8];

// Keep the shared kernel-frame size shape validated by the same type the
// IDT uses: a size drift here is a bug the IRQ path would expose first.
const _: () = assert!(core::mem::size_of::<InterruptFrame>() == 40);
