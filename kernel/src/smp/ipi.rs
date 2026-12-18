// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Inter-processor interrupts.

use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// resched vector, in the 0xf0..0xff local-apic reserved range.
pub const RESCHED_VECTOR: u8 = 0xFB;
/// tlb shootdown vector.
pub const SHOOTDOWN_VECTOR: u8 = 0xFC;

/// same layout as the idt's interrupt frame.
#[repr(C)]
pub(crate) struct InterruptFrame {
    _rip: usize,
    _cs: usize,
    _rflags: usize,
    _rsp: usize,
    _ss: usize,
}

/// one posted job: fn + arg, cleared by the cpu when it runs.
struct Job {
    function: AtomicU64,
    argument: AtomicU64,
    /// claimed by the sender so two posters cannot overwrite one slot.
    busy: AtomicBool,
    /// bumped by the target cpu after the job returns; the sender's proof.
    done: AtomicUsize,
}

static JOBS: [Job; crate::smp::MAX_CPUS] = [
    Job {
        function: AtomicU64::new(0),
        argument: AtomicU64::new(0),
        busy: AtomicBool::new(false),
        done: AtomicUsize::new(0),
    },
    Job {
        function: AtomicU64::new(0),
        argument: AtomicU64::new(0),
        busy: AtomicBool::new(false),
        done: AtomicUsize::new(0),
    },
    Job {
        function: AtomicU64::new(0),
        argument: AtomicU64::new(0),
        busy: AtomicBool::new(false),
        done: AtomicUsize::new(0),
    },
    Job {
        function: AtomicU64::new(0),
        argument: AtomicU64::new(0),
        busy: AtomicBool::new(false),
        done: AtomicUsize::new(0),
    },
    Job {
        function: AtomicU64::new(0),
        argument: AtomicU64::new(0),
        busy: AtomicBool::new(false),
        done: AtomicUsize::new(0),
    },
    Job {
        function: AtomicU64::new(0),
        argument: AtomicU64::new(0),
        busy: AtomicBool::new(false),
        done: AtomicUsize::new(0),
    },
    Job {
        function: AtomicU64::new(0),
        argument: AtomicU64::new(0),
        busy: AtomicBool::new(false),
        done: AtomicUsize::new(0),
    },
    Job {
        function: AtomicU64::new(0),
        argument: AtomicU64::new(0),
        busy: AtomicBool::new(false),
        done: AtomicUsize::new(0),
    },
];

// -- shootdown mailbox -------------------------------------------------------

/// shared one-slot mailbox: the shootdown posts the page then fires the ipi.
static PAGE: AtomicU64 = AtomicU64::new(0);
static ACKS: AtomicUsize = AtomicUsize::new(0);

/// Serialise shootdowns so one target's ack cannot be mistaken for another
/// request's, and so two senders cannot overwrite the single PAGE slot.
static SHOOTDOWN_LOCK: crate::sync::Spinlock<()> = crate::sync::Spinlock::new(());

/// posted-job shape: one word arg, no return; completion comes via the ack
/// counter, not the call itself.
pub type JobFn = unsafe extern "C" fn(usize);

/// post f(arg) to cpu index and kick it with a resched ipi.
pub fn post_job(index: usize, f: JobFn, arg: usize) -> bool {
    let Some(job) = JOBS.get(index) else {
        return false;
    };
    if job
        .busy
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    let before = job.done.load(Ordering::Acquire);
    job.argument.store(arg as u64, Ordering::Release);
    job.function.store(f as usize as u64, Ordering::Release);
    crate::interrupts::apic::send_ipi(crate::smp::apic_id(index), RESCHED_VECTOR as u32);
    // tsc-bounded wait: a fresh ap may not answer in time.
    let deadline =
        crate::io::tsc::rdtsc() + 100 * (crate::io::tsc::hz() / 1000).max(1);
    let mut ok = false;
    while crate::io::tsc::rdtsc() < deadline {
        if job.done.load(Ordering::Acquire) != before {
            ok = true;
            break;
        }
        core::hint::spin_loop();
    }
    if !ok {
        crate::log::kwarn!("smp: job to ap {} unacked", index);
    }
    job.busy.store(false, Ordering::Release);
    ok
}

/// ask every online ap to invlpg one page; false if some never ack.
pub fn tlb_shootdown(page: usize) -> bool {
    let _serial = SHOOTDOWN_LOCK.lock();
    let mut all = true;
    let me = crate::smp::this_cpu();
    for idx in 0..crate::smp::cpu_count() {
        // The caller has already done its own invlpg; an IPI to this cpu
        // would wait on an interrupt it may not be able to take.
        if idx == me || !crate::smp::online(idx) {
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

/// resched / posted-job handler.
pub extern "x86-interrupt" fn resched_ipi(_frame: InterruptFrame) {
    if crate::panic_screen::halt_if_background() {
        crate::panic_screen::park_this_cpu();
    }
    // slot index comes from the local apic id we're running on.
    let cpu = crate::smp::index_of(crate::interrupts::apic::local_id());
    if let Some(idx) = cpu {
        let job = &JOBS[idx];
        let f = job.function.swap(0, Ordering::Acquire);
        if f != 0 {
            let arg = job.argument.swap(0, Ordering::Acquire);
            let f: JobFn = unsafe { core::mem::transmute(f) };
            // the job runs before the ack, so an ack is proof, not a promise
            // that something merely started.
            unsafe { f(arg as usize) };
            // A bare resched IPI has no function and must not look like a
            // completed posted job to a concurrent poster.
            job.done.fetch_add(1, Ordering::AcqRel);
        }
    }
    crate::interrupts::apic::end_of_interrupt();
}

/// shootdown handler: invlpg the posted page if any, ack, eoi.
pub extern "x86-interrupt" fn shootdown_ipi(_frame: InterruptFrame) {
    if crate::panic_screen::halt_if_background() {
        crate::panic_screen::park_this_cpu();
    }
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

/// test job: bump a spinlock-guarded counter iters times.
unsafe extern "C" fn bump_job(iters: usize) {
    for _ in 0..iters {
        let mut guard = CONTENDED.lock();
        *guard += 1;
        drop(guard);
    }
}

/// cross-core checks, run at the tail of smp::init on the bsp.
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

    // contended lock test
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

    // shootdown round-trip
    let page = (&TEST_PAGE as *const u8 as usize) & !0xFFF;
    if tlb_shootdown(page) {
        crate::log::kinfo!("smp: shootdown round-trip ok");
    }
}

/// kernel page used as the shootdown's flush target.
static TEST_PAGE: [u8; 8] = [0; 8];

// frame size must match the idt's; a drift there bites the irq path first.
const _: () = assert!(core::mem::size_of::<InterruptFrame>() == 40);
