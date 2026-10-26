// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Preemptive multi-level feedback queue scheduler.

use super::context;
use super::{KSTACK_SIZE, State, Task, TaskId};
use crate::sync::Spinlock;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicUsize, Ordering};

/// Number of feedback levels (0 is highest priority).
pub const LEVELS: usize = 4;
/// Time slice per level, in timer ticks.
pub const SLICES: [usize; LEVELS] = [1, 2, 4, 8];
/// A ready thread older than this is promoted one level.
const AGING_TICKS: u64 = 100;

/// Task id for a CPU's scheduler or idle context; it has no task entry.
pub const SCHEDULER_ID: usize = 0;

struct Scheduler {
    tasks: BTreeMap<TaskId, Task>,
    /// FIFO run queues per level; index 0 = head (next to run).
    queues: [Vec<TaskId>; LEVELS],
    /// `(task, deadline tick)` pairs for sleeping threads.
    sleepers: Vec<(TaskId, u64)>,
    /// Dead children awaiting `waitpid`: `child -> (parent, status)`.
    zombies: BTreeMap<TaskId, (TaskId, i32)>,
    /// `(waiter, target)` pairs for processes blocked in `waitpid`.
    waiters: Vec<(TaskId, TaskId)>,
    next_id: usize,
}

impl Scheduler {
    const fn new() -> Self {
        Self {
            tasks: BTreeMap::new(),
            queues: [Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            sleepers: Vec::new(),
            zombies: BTreeMap::new(),
            waiters: Vec::new(),
            next_id: 1,
        }
    }

    fn alloc_id(&mut self) -> TaskId {
        let id = TaskId(self.next_id);
        self.next_id += 1;
        id
    }

    fn enqueue(&mut self, id: TaskId) {
        let before = self.tasks.get(&id).map(|t| t.state).unwrap_or(State::Blocked);
        let lvl = match self.tasks.get_mut(&id) {
            Some(t) => {
                t.state = State::Ready;
                t.slice_used = 0;
                t.enqueued_at = crate::time::ticks();
                t.level.min(LEVELS - 1)
            }
            None => return,
        };
        self.queues[lvl].push(id);
        record_push(b'n', this_cpu(), id, before);
    }

    fn dequeue_best(&mut self) -> Option<TaskId> {
        for q in self.queues.iter_mut() {
            while !q.is_empty() {
                let id = q.remove(0);
                if let Some(t) = self.tasks.get(&id) {
                    if matches!(t.state, State::Ready) {
                        return Some(id);
                    }
                }
            }
        }
        None
    }

    fn apply_aging(&mut self, now: u64) {
        for lvl in (1..LEVELS).rev() {
            let mut promoted = Vec::new();
            self.queues[lvl].retain(|&id| {
                let aged = self
                    .tasks
                    .get(&id)
                    .map(|t| now.saturating_sub(t.enqueued_at) >= AGING_TICKS)
                    .unwrap_or(false);
                if aged {
                    promoted.push(id);
                    false
                } else {
                    true
                }
            });
            for id in promoted.drain(..) {
                if let Some(t) = self.tasks.get_mut(&id) {
                    t.level -= 1;
                    t.enqueued_at = now;
                    self.queues[t.level].push(id);
                    record_push(b'a', this_cpu(), id, State::Ready);
                }
            }
        }
    }
}

static SCHED: Spinlock<Scheduler> = Spinlock::new(Scheduler::new());

/// The scheduler loop is parked and its bookkeeping is live. The tick's idle
/// branch gates its pick on this: before `enter_scheduler`, the boot thread
/// is mid-spawn under a "current" that belongs to no task, and picking then
/// orphans the boot continuation; after it, the parked loop relies on the
/// tick to run a wake that the loop itself only honours on its own pass.
/// (Set plain rather than per-CPU: the BSP flips it once, and that is the
/// only path to `enter_scheduler`.)
static SCHED_ONLINE: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// TEMP trace: last pid the heartbeat printed (see on_timer_tick).
static HEARTBEAT_LAST: crate::sync::AtomicU64 = crate::sync::AtomicU64::new(u64::MAX);

/// Threads waiting for their owner CPU to finish saving context.
static PARKED: Spinlock<Vec<(u8, TaskId, u64)>> = Spinlock::new(Vec::new());

/// Stage a thread for release on this CPU's next tick. `SCHED` must be held.
fn park_for_release(g: &mut Scheduler, id: TaskId) {
    let before = g.tasks.get(&id).map(|t| t.state).unwrap_or(State::Blocked);
    record_park(b'S', this_cpu(), id, before);
    // Do not publish a task until its saved context is complete.
    PARKED.lock().push((this_cpu() as u8, id, crate::time::ticks()));
    let _ = g;
}
/// Shared release body: push every id that is now `Ready`, keep the rest.
fn release_one_locked(g: &mut Scheduler, id: TaskId, now: u64) {
    let state = g.tasks.get_mut(&id).map(|t| {
        if t.state == State::Ready {
            t.slice_used = 0;
            t.enqueued_at = now;
            let lvl = t.level.min(LEVELS - 1);
            g.queues[lvl].push(id);
        }
        t.state
    });
    // State only still matters for the forensic ring, not correctness.
    let _ = state;
}

/// Release this CPU's tasks staged before the current tick.
fn release_parked(cpu: usize) {
    let now = crate::time::ticks();
    // Drain PARKED before taking SCHED to preserve the lock order.
    let mine: Vec<TaskId> = {
        let mut staged = PARKED.lock();
        let mut keep: Vec<(u8, TaskId, u64)> = Vec::new();
        let mut mine: Vec<TaskId> = Vec::new();
        for (owner, id, at) in staged.drain(..) {
            if owner as usize == cpu && at < now {
                mine.push(id);
            } else {
                keep.push((owner, id, at));
            }
        }
        *staged = keep;
        mine
    };
    if mine.is_empty() {
        return;
    }
    let mut g = SCHED.lock();
    for id in mine {
        let before = g.tasks.get(&id).map(|t| t.state).unwrap_or(State::Blocked);
        record_park(b'R', cpu, id, before);
        release_one_locked(&mut g, id, now);
    }
    kick_idle();
}

/// Release this CPU's previously staged tasks while `SCHED` is held.
fn release_parked_locked(g: &mut Scheduler, now: u64) {
    let cpu = this_cpu() as u8;
    let mut keep: Vec<(u8, TaskId, u64)> = Vec::new();
    let ids: Vec<TaskId> = {
        let mut staged = PARKED.lock();
        let mut mine: Vec<TaskId> = Vec::new();
        for (owner, id, at) in staged.drain(..) {
            if owner == cpu && at < now {
                mine.push(id);
            } else {
                keep.push((owner, id, at));
            }
        }
        *staged = keep;
        mine
    };
    for id in ids {
        let before = g.tasks.get(&id).map(|t| t.state).unwrap_or(State::Blocked);
        let kind = if before == State::Ready { b'R' } else { b'K' };
        record_park(kind, this_cpu() as usize, id, before);
        release_one_locked(g, id, now);
        // Still-blocked tasks stay off the run queue.
    }
}

// Per-CPU scheduling state

/// One machine word touched only by its owning CPU with interrupts off.
struct RawWord(UnsafeCell<usize>);
unsafe impl Sync for RawWord {}

/// Per-CPU scheduler state ([`MAX_CPUS`] entries, indexed by `` [`smp::this_cpu`](crate::smp::this_cpu) ``).
struct CpuSched {
    /// Task id physically running on this CPU, or [`SCHEDULER_ID`] inside
    /// the scheduling-loop/idle context.
    current: AtomicUsize,
    /// CR3 value currently loaded on this CPU, used to avoid needless TLB
    /// flushes. Initialized from the kernel AS at that CPU's scheduler start.
    active_cr3: AtomicUsize,
    /// Saved stack pointer of this CPU's scheduling-loop context.
    sched_rsp: RawWord,
}

/// Zeroed per-CPU state (const context; see `CPUS`).
const fn cpu_sched_new() -> CpuSched {
    CpuSched {
        current: AtomicUsize::new(SCHEDULER_ID),
        active_cr3: AtomicUsize::new(0),
        sched_rsp: RawWord(UnsafeCell::new(0)),
    }
}

/// Per-CPU scheduler slots 0..MAX_CPUS.
#[allow(clippy::declare_interior_mutable_const)]
static CPUS: [CpuSched; crate::smp::MAX_CPUS] = {
    #[allow(clippy::declare_interior_mutable_const)]
    const S0: CpuSched = cpu_sched_new();
    [S0, S0, S0, S0, S0, S0, S0, S0]
};

/// Initializing an array of RawWord by cloning is unavailable in const, so
/// each slot is materialized again: see `cpu_sched_new`.
fn this_cpu_sched() -> &'static CpuSched {
    &CPUS[this_cpu()]
}

/// Per-CPU syscall state, referenced directly by the entry assembly.
#[repr(C)]
pub struct PcpuSyscall {
    /// Kernel stack top for the currently running task on this CPU.
    pub kstack: AtomicUsize,
    /// User `%rsp` saved before switching to `kstack`.
    pub scratch: RawWord,
}

/// Last page-table root loaded by `cpu`, if it has switched at least once.
pub fn active_root(cpu: usize) -> Option<usize> {
    let v = CPUS[cpu].active_cr3.load(Ordering::Acquire);
    if v == 0 {
        None
    } else {
        Some(v)
    }
}

/// The syscall plumbing table itself (16-byte stride, `repr(C)`).
pub static PCPU: [PcpuSyscall; crate::smp::MAX_CPUS] = {
    const S0: PcpuSyscall = PcpuSyscall {
        kstack: AtomicUsize::new(0),
        scratch: RawWord(UnsafeCell::new(0)),
    };
    [S0, S0, S0, S0, S0, S0, S0, S0]
};

/// Which scheduler slot physically executes now (BSP = 0 before the LAPIC
/// is live).
#[inline]
fn this_cpu() -> usize {
    crate::smp::this_cpu()
}

/// Task id physically running on this CPU (raw; [`SCHEDULER_ID`] in the
/// scheduling loop).
#[inline]
fn current_raw() -> usize {
    this_cpu_sched().current.load(Ordering::Relaxed)
}

/// Kernel stack top for the currently running thread (this CPU's).
pub fn current_kstack_top() -> usize {
    PCPU[this_cpu()].kstack.load(Ordering::Relaxed)
}

/// Wake other CPUs that are parked in the scheduler loop.
fn kick_idle() {
    let me = this_cpu();
    for idx in 0..crate::smp::cpu_count().min(crate::smp::MAX_CPUS) {
        if idx == me || !crate::smp::online(idx) {
            continue;
        }
        if CPUS[idx].current.load(Ordering::Acquire) == SCHEDULER_ID {
            crate::smp::kick(idx);
        }
    }
}

/// Request rescheduling on parked CPUs.
pub fn request_resched() {
    kick_idle();
}

/// Recent context switches, retained for diagnostics.
struct SwitchRec {
    cpu: u8,
    next: u64,
    rsp: usize,
}
#[derive(Clone, Copy)]
struct RingRec {
    cpu: u8,
    next: u64,
    rsp: usize,
    ktop: usize,
    ret: usize,
}
static SWITCH_RING: Spinlock<([Option<RingRec>; 32], usize)> =
    Spinlock::new(([None; 32], 0));

fn record_switch(cpu: u8, next: TaskId, rsp: usize, ktop: usize, ret: usize) {
    let rec = RingRec { cpu, next: next.0 as u64, rsp, ktop, ret };
    let mut r = SWITCH_RING.lock();
    let idx = (r.1 % 32) as usize;
    r.1 += 1;
    r.0[idx] = Some(rec);
}

/// Dump the last `n` switch records (newest last) on a poisoned resume.
fn dump_switch_ring(n: usize) {
    let (ring, cnt) = { let r = SWITCH_RING.lock(); (r.0, r.1) };
    let start = cnt.saturating_sub(n);
    for k in start..cnt {
        if let Some(rec) = ring[(k % 32) as usize] {
            crate::log::kerror!(
                "switch[{}] cpu={} next={} rsp={:#x} ktop={:#x} ret={:#x}",
                k, rec.cpu, TaskId(rec.next as usize).0, rec.rsp, rec.ktop, rec.ret
            );
        }
    }
}

/// Recent task staging events, retained for diagnostics.
#[derive(Clone, Copy)]
struct ParkRec {
    kind: u8, // b'S', b'R', b'K'
    cpu: u8,
    id: u64,
    before: u8, // 1 running, 2 ready, 3 blocked
}
static PARK_RING: Spinlock<([Option<ParkRec>; 64], usize)> =
    Spinlock::new(([None; 64], 0));

fn state_num(state: State) -> u8 {
    match state {
        State::Running => 1,
        State::Ready => 2,
        State::Blocked => 3,
    }
}

fn record_park(kind: u8, cpu: usize, id: TaskId, before: State) {
    let rec = ParkRec { kind: kind, cpu: cpu as u8, id: id.0 as u64, before: state_num(before) };
    let mut r = PARK_RING.lock();
    let idx = (r.1 % 64) as usize;
    r.1 += 1;
    r.0[idx] = Some(rec);
}

/// Record a direct run-queue push for diagnostics.
fn record_push(kind: u8, cpu: usize, id: TaskId, state: State) {
    let rec = ParkRec { kind: kind, cpu: cpu as u8, id: id.0 as u64, before: state_num(state) };
    let mut r = PARK_RING.lock();
    let idx = (r.1 % 64) as usize;
    r.1 += 1;
    r.0[idx] = Some(rec);
}

fn dump_park_ring(n: usize) {
    let (ring, cnt) = { let r = PARK_RING.lock(); (r.0, r.1) };
    let start = cnt.saturating_sub(n);
    for k in start..cnt {
        if let Some(rec) = ring[(k % 64) as usize] {
            crate::log::kerror!(
                "park[{}] cpu={} kind={} id={} state-before={}",
                k, rec.cpu, rec.kind as char, rec.id, rec.before
            );
        }
    }
}

/// Switch this CPU to `next` (already `Running`), saving the current
fn do_switch(next: TaskId) {
    let cpu = this_cpu();
    // A timer interrupt must not nest another switch on this stack.
    let flags: usize;
    unsafe {
        core::arch::asm!("pushfq; pop {0}; cli", out(reg) flags, options(nomem));
    }

    let prev_id = CPUS[cpu].current.load(Ordering::Relaxed);
    if prev_id != next.0 {
        let (
            next_rsp,
            next_kstack_top,
            prev_slot,
            next_as,
            next_fs,
            next_io,
        ) = {
            let mut g = SCHED.lock();

            // `%fs` belongs to the outgoing thread.
            if prev_id != SCHEDULER_ID {
                if let Some(pt) = g.tasks.get_mut(&TaskId(prev_id)) {
                    pt.fs_base = context::read_fs_base();
                    // Dispatchers may publish this task once its context is saved.
                    pt.parked = true;
                }
            }

            let (rsp, top) = {
                let nt = g.tasks.get_mut(&next).expect("switch to unknown task");
                (nt.saved_rsp, nt.kstack_top())
            };
            // `next` is no longer parked once selected.
            g.tasks.get_mut(&next).expect("switch to unknown task").parked = false;
            let next_as = g.tasks.get(&next).expect("switch to unknown task").as_root;
            let next_fs = g.tasks.get(&next).map(|t| t.fs_base).unwrap_or(0);
            let io = g
                .tasks
                .get(&next)
                .map(|t| t.io_allow)
                .unwrap_or([0xFFu8; 128]);
            // The restore slot: the task's own frame, or the scheduling loop's
            // side stack when this CPU switched out from the loop.
            let pslot: *mut usize = if prev_id == SCHEDULER_ID {
                // SAFETY: interrupts off, this CPU owns the slot; only its
                unsafe { CPUS[cpu].sched_rsp.0.get() as *mut usize }
            } else {
                let pt = g
                    .tasks
                    .get_mut(&TaskId(prev_id))
                    .expect("unknown running task");
                &mut pt.saved_rsp as *mut usize
            };
            (rsp, top, pslot, next_as, next_fs, io)
        };

        // Avoid flushing the TLB when this CPU already has the right root.
        let target_cr3 = next_as.unwrap_or_else(crate::memory::vmm::kernel_root);
        let active = CPUS[cpu].active_cr3.load(Ordering::Relaxed);
        if target_cr3 != active {
            unsafe {
                core::arch::asm!("mov cr3, {}", in(reg) target_cr3, options(nomem, nostack));
            }
            CPUS[cpu].active_cr3.store(target_cr3, Ordering::Release);
        }

        // A thread without TLS must not inherit the previous `%fs` base.
        if next_fs != context::read_fs_base() {
            // SAFETY: ring 0, this CPU, interrupts off.
            unsafe { context::write_fs_base(next_fs) };
        }

        // Ring-3 entries must use the selected task's kernel stack.
        crate::interrupts::gdt::set_rsp0(next_kstack_top);
        crate::interrupts::gdt::set_io_bitmap(&next_io);
        PCPU[cpu].kstack.store(next_kstack_top, Ordering::Release);
        CPUS[cpu].current.store(next.0, Ordering::Release);

        // A saved context must stay within the target task's stack.
        if next_rsp >= next_kstack_top
            || next_rsp < next_kstack_top - KSTACK_SIZE
        {
            panic!(
                "sched: switch to {:?} via saved_rsp {:#x} outside its kstack [{:#x},{:#x}) (prev={:#x} cpu={})",
                next, next_rsp, next_kstack_top - KSTACK_SIZE, next_kstack_top, prev_id, cpu
            );
        }

        // `switch_raw` must return to kernel text.
        let ret_target = unsafe { core::ptr::read_volatile((next_rsp + 48) as *const usize) };
        record_switch(cpu as u8, next, next_rsp, next_kstack_top, ret_target);
        if ret_target < 0xffff8000_0000_0000usize {
            crate::log::kerror!(
                "sched: poisoned resume: next={:?} saved_rsp={:#x} ret={:#x} kstack_top={:#x} prev={:#x} cpu={}",
                next, next_rsp, ret_target, next_kstack_top, prev_id, cpu
            );
            for i in 0..8 {
                let v = unsafe { core::ptr::read_volatile((next_rsp + i * 8) as *const usize) };
                crate::log::kerror!("resume[{}] = {:#x}", i, v);
            }
            dump_switch_ring(32);
            dump_park_ring(64);
            panic!(
                "sched: resume of {:?} would ret into non-kernel text {:#x}",
                next, ret_target
            );
        }

        // SAFETY: interrupts are off and the collected pointers are stable
        // (no collection mutation happens while they are in use here).
        unsafe {
            context::switch_raw(prev_slot, next_rsp);
            // Resumed here when this thread is switched back to (first-run
            // threads resume in their trampoline and never reach this).
            core::arch::asm!("push {0}; popfq", in(reg) flags, options(nomem));
        }
    } else {
        // Same-task switch: nothing to do, restore the interrupted flag.
        unsafe {
            core::arch::asm!("push {0}; popfq", in(reg) flags, options(nomem));
        }
    }
}

/// Dequeue the best runnable thread, marking it `Running`, or `None` if the
/// queues are empty.
fn pick_next() -> Option<TaskId> {
    let mut g = SCHED.lock();
    match g.dequeue_best() {
        Some(id) => {
            let t = g.tasks.get_mut(&id).expect("dequeued unknown task");
            t.state = State::Running;
            Some(id)
        }
        None => None,
    }
}

/// Spawn a thread whose `entry(arg)` runs on its own dedicated stack.
pub fn spawn(name: &str, entry: fn(usize), arg: usize) -> TaskId {
    let mut s = SCHED.lock();
    let id = s.alloc_id();
    let mut task = Task::new(id, name, entry, arg);
    task.endpoint = crate::ipc::create_endpoint(id, name);
    s.tasks.insert(id, task);
    let lvl = 0;
    s.queues[lvl].push(id);
    record_push(b's', this_cpu(), id, State::Blocked);
    crate::log::kdebug!("sched: spawned \"{}\" as {:?}", name, id);
    drop(s);
    request_resched();
    id
}

/// Spawn a user-mode thread running `entry` in address space `as_root` with
pub fn spawn_user(name: &str, as_root: usize, entry: usize, stack_top: usize) -> TaskId {
    crate::task::sched::spawn_user_ep(
        name,
        as_root,
        entry,
        stack_top,
        None,
        None,
        alloc::vec::Vec::new(),
        alloc::vec::Vec::new(),
        alloc::string::String::from("/"),
    )
}

/// Spawn a user-mode thread, optionally pinning its IPC endpoint to the
pub fn spawn_user_ep(
    name: &str,
    as_root: usize,
    entry: usize,
    stack_top: usize,
    fs_base: Option<usize>,
    ep: Option<crate::ipc::EndpointId>,
    args: Vec<String>,
    env: Vec<String>,
    cwd: String,
) -> TaskId {
    let mut s = SCHED.lock();
    let id = s.alloc_id();
    let fs = fs_base.unwrap_or(0);
    let mut task = Task::new_user(id, name, as_root, entry, stack_top, fs);
    task.args = args;
    task.env = env;
    task.cwd = cwd;
    // A newborn starts in its creator's process group and session, so terminal
    let (pgid, sid) = match current_raw() {
        SCHEDULER_ID => (id.0 as u32, id.0 as u32),
        parent => match s.tasks.get(&TaskId(parent)) {
            Some(p) => (p.pgid, p.sid),
            None => (id.0 as u32, id.0 as u32),
        },
    };
    task.pgid = pgid;
    task.sid = sid;
    task.session_leader = sid == id.0 as u32;
    task.endpoint = match ep {
        Some(w) => {
            crate::ipc::register_well_known(w, name);
            // The task's endpoint id equals the well-known id.
            let _ = w;
            w
        }
        None => crate::ipc::create_endpoint(id, name),
    };
    let ep_id = task.endpoint;
    s.tasks.insert(id, task);
    let lvl = 0;
    s.queues[lvl].push(id);
    record_push(b'u', this_cpu(), id, State::Blocked);
    crate::log::kdebug!(
        "sched: spawned user \"{}\" as {:?} (cr3={:#x}, entry={:#x}, ep={})",
        name,
        id,
        as_root,
        entry,
        ep_id
    );
    drop(s);
    request_resched();
    id
}

/// Run the scheduler forever.
fn sched_loop(cpu: usize) -> ! {
    loop {
        // Release anything this cpu parked since the last pass: a staged
        release_parked(cpu);
        if let Some(id) = pick_next() {
            do_switch(id);
        } else {
            // Nothing runnable anywhere. A `kick_idle` (from `wake`) or this
            // CPU's own tick wakes us up to look again — so no flag polling.
            unsafe {
                core::arch::asm!("sti; hlt", options(nomem, nostack));
            }
        }
    }
}

/// Run the scheduler forever on the bootstrap processor.
pub fn enter_scheduler() -> ! {
    // Record the kernel AS as the currently loaded MMU state before the
    // first switch, so CR3 is only rewritten when it actually changes.
    CPUS[0].active_cr3.store(crate::memory::vmm::kernel_root(), Ordering::Release);
    // The tick's idle branch may pick for this CPU from here on: before this
    // point its "current" is the boot thread's mid-spawn continuation, which
    // no task owns, and picking would orphan it (see on_timer_tick).
    SCHED_ONLINE.store(true, Ordering::Release);
    sched_loop(0)
}

/// Same, for an application processor that just finished `ap_entry`.
pub fn ap_run(cpu: usize) -> ! {
    // The trampoline loaded the kernel page tables; advertise them to this
    // CPU's CR3 cache so its first switch only fires on divergence.
    CPUS[cpu].active_cr3.store(crate::memory::vmm::kernel_root(), Ordering::Release);
    CPUS[cpu].current.store(SCHEDULER_ID, Ordering::Release);
    sched_loop(cpu)
}

/// Cooperative yield: requeue the current thread to the back of its queue and
/// switch to the best runnable thread.
pub fn yield_now() {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return;
    }
    let next = {
        let mut g = SCHED.lock();
        let id = {
            let t = g.tasks.get_mut(&TaskId(cur)).expect("unknown task");
            t.state = State::Ready;
            t.slice_used = 0;
            t.enqueued_at = crate::time::ticks();
            TaskId(cur)
        };
        // `cur` is still executing *right now*; pushing it on the shared
        park_for_release(&mut g, id);
        match g.dequeue_best() {
            Some(n) => Some(n),
            None => {
                // Nobody else runnable: this thread keeps the cpu.
                let t = g.tasks.get_mut(&id).expect("unknown task");
                t.state = State::Running;
                t.slice_used = 0;
                None
            }
        }
    };
    if let Some(n) = next {
        {
            let mut g = SCHED.lock();
            let t = g.tasks.get_mut(&n).expect("unknown task");
            t.state = State::Running;
        }
        do_switch(n);
    }
}

/// Mark the current thread blocked and switch to the best runnable thread.
pub fn block_current() {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return;
    }
    {
        let mut g = SCHED.lock();
        let t = g.tasks.get_mut(&TaskId(cur)).expect("unknown task");
        // A `wake` that raced ahead of this park already marked us runnable;
        if t.wake_pending {
            t.wake_pending = false;
            return;
        }
        t.state = State::Blocked;
    }
    if let Some(n) = pick_next() {
        do_switch(n);
    } else {
        // All threads blocked and no idle: wait for a wakeup.
        unsafe {
            core::arch::asm!("sti", options(nomem, nostack));
            core::arch::asm!("hlt", options(nomem, nostack));
            core::arch::asm!("cli", options(nomem, nostack));
        }
    }
    // We were resumed by a wake: drop the flag it set so a later park can
    // actually block.
    SCHED
        .lock()
        .tasks
        .get_mut(&TaskId(cur))
        .expect("unknown task")
        .wake_pending = false;
}

/// Legacy cooperative probe: with preemptive threads nothing needs to skip a
/// step, so this is retained only for API compatibility.
pub fn pending() -> bool {
    false
}

/// Park the current thread until [`wake`] is called on it, or — when `deadline`
pub fn block_until(deadline: Option<u64>) {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return;
    }
    {
        let mut g = SCHED.lock();
        let t = g.tasks.get_mut(&TaskId(cur)).expect("unknown task");
        // A wake that arrived between the caller's readiness check and this
        if t.wake_pending {
            t.wake_pending = false;
            return;
        }
        t.state = State::Blocked;
        if let Some(at) = deadline {
            g.sleepers.push((TaskId(cur), at));
        }
    }
    if let Some(n) = pick_next() {
        do_switch(n);
    } else {
        unsafe {
            core::arch::asm!("sti", options(nomem, nostack));
            core::arch::asm!("hlt", options(nomem, nostack));
            core::arch::asm!("cli", options(nomem, nostack));
        }
    }
    // Resumed by a wake: drop the flag it set, so the next park in this loop
    SCHED
        .lock()
        .tasks
        .get_mut(&TaskId(cur))
        .expect("unknown task")
        .wake_pending = false;
}

/// Drop the current thread's pending timeout-sleeper entry (if any).
pub fn clear_timeout() {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return;
    }
    let mut g = SCHED.lock();
    g.sleepers.retain(|(t, _)| *t != TaskId(cur));
}

/// Park the current thread for at least `ticks` timer ticks.
pub fn sleep_ticks(ticks: u64) {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return;
    }
    let deadline = crate::time::ticks() + ticks.max(1);
    {
        let mut g = SCHED.lock();
        g.tasks.get_mut(&TaskId(cur)).expect("unknown task").state = State::Blocked;
        g.sleepers.push((TaskId(cur), deadline));
    }
    if let Some(n) = pick_next() {
        do_switch(n);
    }
}

/// Sleep like [`sleep_ticks`] but abort early (returning `true`) once a
pub fn sleep_ticks_interruptible(ticks: u64) -> bool {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return false;
    }
    let deadline = crate::time::ticks() + ticks.max(1);
    loop {
        {
            let mut g = SCHED.lock();
            g.sleepers.retain(|(t, _)| *t != TaskId(cur));
            if crate::time::ticks() >= deadline {
                return false;
            }
            if crate::sig::deliverable_now() {
                return true;
            }
            g.tasks.get_mut(&TaskId(cur)).expect("unknown task").state = State::Blocked;
            g.sleepers.push((TaskId(cur), deadline));
        }
        if let Some(n) = pick_next() {
            do_switch(n);
        } else {
            // Nothing else runnable: park until the timer wakes us.
            unsafe {
                core::arch::asm!("sti", options(nomem, nostack));
                core::arch::asm!("hlt", options(nomem, nostack));
                core::arch::asm!("cli", options(nomem, nostack));
            }
        }
    }
}

/// Whether `id` is Blocked *and parked* in [`block_until`].
pub fn parked_wait(id: TaskId) -> bool {
    let g = SCHED.lock();
    g.tasks.get(&id).map_or(false, |t| t.state == State::Blocked && t.parked)
}

/// Wake a blocked thread into its level's queue and request a reschedule.
pub fn wake(id: TaskId) {
    let staged = {
        let mut s = SCHED.lock();
        let mut staged = false;
        if let Some(t) = s.tasks.get_mut(&id) {
            // Record the wake even if the target has not parked yet: the ensuing
            // `block_current` observes this and returns instead of sleeping.
            t.wake_pending = true;
            if t.state == State::Blocked {
                if t.parked {
                    t.state = State::Ready;
                    t.slice_used = 0;
                    t.enqueued_at = crate::time::ticks();
                    // NOT a shared-queue push: the target may still be inside the
                    park_for_release(&mut s, id);
                    staged = true;
                }
                // `parked == false`: the target is Blocked *and idle* as the
            }
        }
        staged
    };
    let _ = staged;
    // The lock is fine to hold across the send (the handler never takes
    // SCHED): a parked CPU must hear about the queue before its next tick.
    kick_idle();
}

/// Interrupt-context variant of [`wake`]: never spins on a contended
pub fn try_wake(id: TaskId) -> bool {
    let mut s = match SCHED.try_lock() {
        Some(g) => g,
        None => return false,
    };
    let mut staged = false;
    if let Some(t) = s.tasks.get_mut(&id) {
        t.wake_pending = true;
        if t.state == State::Blocked {
            if t.parked {
                t.state = State::Ready;
                t.slice_used = 0;
                t.enqueued_at = crate::time::ticks();
                // Same reasoning as `wake`: no direct shared-queue push from the
                park_for_release(&mut s, id);
                staged = true;
            }
        }
    }
    drop(s);
    let _ = staged;
    kick_idle();
    true
}

/// Timer tick bookkeeping + preemption.
pub fn on_timer_tick() {
    let cpu = this_cpu();
    let now = crate::time::ticks();

    // Drain the legacy input controllers — on CPU 0 only.
    if cpu == 0 {
        crate::devices::mouse::poll();
        if !crate::interrupts::idt::irq_is_bound(1) {
            crate::devices::keyboard::poll();
        }
    }

    // Poll-style device readers (the NICs — see vfs::nic): their drivers have
    crate::vfs::nic::nudge();

    // TEMP trace (see sys_poll in abi): print the running task whenever it
    // changes, so a serial log of a frozen session shows the task in the
    // saddle at the moment of the stall. Cheap: one atomic compare.
    {
        let cur_hb = current_raw();
        let last = HEARTBEAT_LAST.load(Ordering::Relaxed);
        if cur_hb as u64 != last {
            HEARTBEAT_LAST.store(cur_hb as u64, Ordering::Relaxed);
            let name = if cur_hb == SCHEDULER_ID {
                String::from("scheduler")
            } else if let Some(s) = SCHED.try_lock() {
                match s.tasks.get(&TaskId(cur_hb)) {
                    Some(t) => t.name.clone(),
                    None => String::from("unknown"),
                }
            } else {
                String::from("(contended)")
            };
            crate::log::kdebug!("HB {} {} at {}", name, cur_hb, now);
        }
    }

    // Slice accounting + preemption decision, per CPU: the tick that runs here
    let switch_to = {
        let mut s = match SCHED.try_lock() {
            Some(g) => g,
            None => return,
        };
        // Release this cpu's staged threads first, so the accounting and the
        release_parked_locked(&mut s, now);

        // User-half page-table roots whose owning process just ended wait
        crate::memory::user_map::reap_dead_user_roots(now);

        // Wake expired sleepers: shared table; any tick can do it, whoever
        let due: Vec<TaskId> = s
            .sleepers
            .iter()
            .filter(|(_, at)| *at <= now)
            .map(|(id, _)| *id)
            .collect();
        if !due.is_empty() {
            s.sleepers.retain(|(_, at)| *at > now);
        }
        for id in due {
            if let Some(t) = s.tasks.get_mut(&id) {
                // The sleeper may already be runnable (a wake raced the tick);
                // the wake won that race through wake_pending, preserved here.
                t.wake_pending = true;
                if t.state == State::Blocked {
                    if t.parked {
                        let lvl_wake = t.level.min(LEVELS - 1);
                        t.state = State::Ready;
                        t.slice_used = 0;
                        t.enqueued_at = now;
                        // Deadline wake: the sleeper parked a tick or more ago (its
                        s.queues[lvl_wake].push(id);
                        record_push(b'd', cpu, id, State::Blocked);
                    } else {
                        // The sleeper is Blocked but never parked: it is STILL
                    }
                }
            }
        }

        s.apply_aging(now);

        let cur = CPUS[cpu].current.load(Ordering::Relaxed);
        let mut switch_to: Option<TaskId> = None;
        if cur != SCHEDULER_ID {
            let t = match s.tasks.get_mut(&TaskId(cur)) {
                Some(t) => t,
                None => {
                    // The running task vanished mid-run — it was reaped by a
                    crate::log::kdebug!("sched: tick raced exit on pid {}", cur);
                    return;
                }
            };
            t.slice_used += 1;
            if t.slice_used >= SLICES[t.level.min(LEVELS - 1)] {
                if t.level < LEVELS - 1 {
                    t.level += 1;
                }
                t.state = State::Ready;
                t.enqueued_at = now;
                let lvl = t.level.min(LEVELS - 1);
                let _ = lvl;
                // Preempt WITHOUT the old `s.queues[lvl].push(cur)`: the
                park_for_release(&mut s, TaskId(cur));
                match s.dequeue_best() {
                    Some(i) => {
                        s.tasks.get_mut(&i).expect("dequeued unknown").state =
                            State::Running;
                        switch_to = Some(i);
                    }
                    None => {
                        // Nobody else runnable: let this thread keep the cpu.
                        let t = s.tasks.get_mut(&TaskId(cur)).expect("unknown task");
                        t.state = State::Running;
                        t.slice_used = 0;
                        switch_to = None;
                    }
                }
            }
        } else {
            // The scheduling loop owns the CPU (nothing running to account).
            // Before `enter_scheduler`, that "owner" is the boot thread mid-
            // spawn — switching away from it orphans its continuation (no
            // task owns it, so no wake ever resumes it, and the machine
            // halts mid-boot). After `enter_scheduler`, the loop is parked in
            // its own frame and a task can exit into that state from
            // `exit_current`'s own hlt park; the tick is then the only thing
            // that runs a freshly released wake, so it picks again here.
            if SCHED_ONLINE.load(Ordering::Acquire) {
                match s.dequeue_best() {
                    Some(i) => {
                        s.tasks.get_mut(&i).expect("dequeued unknown").state =
                            State::Running;
                        switch_to = Some(i);
                    }
                    None => {}
                }
            }
        }
        switch_to
    };

    // Sleepers/aging may have queued work even without an exhausted slice:
    if let Some(n) = switch_to {
        let running = current_raw();
        if running != n.0 {
            do_switch(n);
        }
    }
}

/// Snapshot `(id, name, state-name, level)` of all threads, by ID.
pub fn snapshot() -> Vec<(usize, String, &'static str, usize)> {
    let s = SCHED.lock();
    s.tasks
        .values()
        .map(|t| {
            (
                t.id.0,
                t.name.clone(),
                match t.state {
                    State::Running => "running",
                    State::Ready => "ready",
                    State::Blocked => "blocked",
                },
                t.level,
            )
        })
        .collect()
}

/// Identifier of the currently executing thread, if any.
pub fn current_task_id() -> Option<TaskId> {
    let id = current_raw();
    if id == SCHEDULER_ID {
        None
    } else {
        Some(TaskId(id))
    }
}

/// True if `pid` is a live task in the scheduler.
pub fn task_alive(pid: usize) -> bool {
    SCHED.lock().tasks.contains_key(&TaskId(pid))
}

/// True if `pid` is a zombie awaiting `waitpid`.
pub fn is_zombie(pid: usize) -> bool {
    SCHED.lock().zombies.contains_key(&TaskId(pid))
}

/// Forcibly terminate the *non-current* process `pid`, recording its exit
fn as_root_of(pid: usize) -> Option<usize> {
    SCHED
        .lock()
        .tasks
        .get(&TaskId(pid))
        .and_then(|t| t.as_root)
}

/// Terminate task `pid` with `status`, from another task.
pub fn terminate(pid: usize, status: i32) {
    let id = TaskId(pid);
    let cur = current_raw();
    if cur == SCHEDULER_ID || cur == pid {
        return; // self-termination uses exit_current
    }

    crate::vfs::fdtab::close_all(pid);
    crate::cred::drop_creds(pid);
    crate::sig::drop_state(pid);
    // The user address space goes back to the allocator here too.
    if let Some(root) = as_root_of(pid) {
        // The target may still be scheduled on another CPU, and a CPU is
        crate::memory::user_map::destroy_user_as_deferred_root(root);
    }

    let mut g = SCHED.lock();
    if !g.tasks.contains_key(&id) {
        return; // already gone (raced a concurrent exit or another kill)
    }
    let parent = g.tasks.get(&id).and_then(|t| t.parent);
    // The target may still be executing on another CPU under this very
    if let Some(t) = g.tasks.remove(&id) {
        core::mem::forget(t.kstack);
    }
    g.sleepers.retain(|(t, _)| *t != id);
    // The victim can no longer be waiting on anyone.
    g.waiters.retain(|(waiter, _)| *waiter != id);

    // Record the zombie so a (possibly later) waitpid can reap it.
    if let Some(p) = parent {
        g.zombies.insert(id, (p, status));
    }
    // Wake any process blocked waiting on this pid -- and processes parked on
    let woken: Vec<TaskId> = {
        let mut w = Vec::new();
        g.waiters.retain(|&(waiter, target)| {
            if target == id
                || (target == TaskId(usize::MAX) && parent == Some(waiter))
            {
                w.push(waiter);
                false
            } else {
                true
            }
        });
        w
    };
    for waiter in woken {
        wake_locked(&mut g, waiter);
    }
    // Drop any queued references to the removed task so no later dequeue can
    // observe it.
    for q in g.queues.iter_mut() {
        q.retain(|t| *t != id);
    }
}

/// Name of the currently executing thread.
pub fn current_name() -> String {
    let id = current_raw();
    if id == SCHEDULER_ID {
        return String::from("scheduler");
    }
    let s = SCHED.lock();
    match s.tasks.get(&TaskId(id)) {
        Some(t) => t.name.clone(),
        None => String::from("none"),
    }
}

/// IPC endpoint of the currently executing process, if any.
pub fn current_endpoint() -> Option<crate::ipc::EndpointId> {
    let id = current_raw();
    if id == SCHEDULER_ID {
        return None;
    }
    let s = SCHED.lock();
    s.tasks.get(&TaskId(id)).map(|t| t.endpoint)
}

/// TEMP freeze-debug: the parked context base of a task, so a sys_futex
/// storm-sampler outside the scheduler can resolve the caller's user stack.
pub fn debug_saved_rsp() -> Option<usize> {
    let id = current_raw();
    let s = SCHED.lock();
    s.tasks.get(&TaskId(id)).map(|t| t.saved_rsp)
}

/// Record `parent` as the creator of `child` so it can reap the child's exit
/// status with `waitpid`. Ignored silently for unknown tasks.
pub fn set_parent(child: TaskId, parent: TaskId) {
    let mut s = SCHED.lock();
    if let Some(t) = s.tasks.get_mut(&child) {
        t.parent = Some(parent);
    }
}

/// Mutate the currently executing process's state.
pub fn with_current<F: FnOnce(&mut Task)>(f: F) {
    let id = current_raw();
    if id == SCHEDULER_ID {
        return;
    }
    let mut s = SCHED.lock();
    if let Some(t) = s.tasks.get_mut(&TaskId(id)) {
        f(t);
    }
}

/// Physical root (CR3) of the currently executing process's address space,
static FDTAB_KEYS: Spinlock<BTreeMap<usize, usize>> = Spinlock::new(BTreeMap::new());

/// Whether `task` is a thread of a process rather than a process of its own.
pub fn is_thread(task: usize) -> bool {
    SCHED.lock().tasks.get(&TaskId(task)).is_some_and(|t| t.is_thread)
}

/// The key `task`'s descriptors live under. See [`FDTAB_KEYS`].
pub fn fdtab_key(task: usize) -> usize {
    FDTAB_KEYS.lock().get(&task).copied().unwrap_or(task)
}

/// Create a task that shares this one's memory and/or descriptors when asked.
pub fn clone_current(
    child_stack: usize,
    tls: usize,
    share_memory: bool,
    share_files: bool,
) -> Result<TaskId, i64> {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return Err(crate::abi::errno::EPERM);
    }

    let (name, as_root, io, args, env, cwd, pgid, sid, _fs) = {
        let g = SCHED.lock();
        let t = g.tasks.get(&TaskId(cur)).expect("unknown running task");
        (
            t.name.clone(),
            t.as_root,
            t.io_allow,
            t.args.clone(),
            t.env.clone(),
            t.cwd.clone(),
            t.pgid,
            t.sid,
            t.fs_base,
        )
    };

    // `CLONE_VM`: the child runs *in this address space*, so it is handed the
    let cr3 = match as_root {
        Some(root) if share_memory => root,
        Some(root) => crate::memory::user_map::clone_user_as(root).map_err(|e| e)?,
        None => return Err(crate::abi::errno::EPERM),
    };

    let mut g = SCHED.lock();
    let id = g.alloc_id();
    if share_files {
        // The child's own id is only known once the scheduler has handed one
        FDTAB_KEYS.lock().insert(id.0, cur);
    }
    let mut task = Task::new_forked(id, &name, cr3);
    // TEMP trace (see sys_poll in abi): thread bookkeeping near the freeze.
    crate::log::kdebug!(
        "TR thread {} -> {} ({})",
        cur,
        id.0,
        name
    );

    // The child resumes by replaying a copy of this thread's own syscall frame,
    let frame = task.kstack_top() - context::SYSCALL_FRAME_SIZE;
    let src = current_kstack_top() - context::SYSCALL_FRAME_SIZE;
    // SAFETY: both kernel stacks are this kernel's own heap memory, and the
    // single CPU guarantees this thread's frame is stable while we copy it.
    unsafe {
        core::ptr::copy_nonoverlapping(
            src as *const u8,
            frame as *mut u8,
            context::SYSCALL_FRAME_SIZE,
        );
        // Zero is what the child sees as the result of the call, and the
        *(frame as *mut usize) = 0;
        // On top of that, a thread starts on the stack its creator gave it.
        *((frame + context::USER_RSP_SLOT * 8) as *mut usize) = child_stack;
    }

    task.io_allow = io;
    task.args = args;
    task.env = env;
    task.cwd = cwd;
    task.pgid = pgid;
    task.sid = sid;
    // The whole point of the extra arguments: a thread's stack is the caller's,
    // and its thread-local block is the caller's to name.
    task.fs_base = tls;
    task.user_stack = Some(child_stack);
    task.is_thread = true;
    g.tasks.insert(id, task);
    // Runnable, and asking to be run now.
    g.queues[0].push(id);
    record_push(b't', this_cpu(), id, State::Blocked);
    drop(g);
    // Only meaningful once the lock is gone: the reschedule request is read
    // without it.
    request_resched();
    Ok(id)
}

/// Tasks waiting on a futex word, keyed by the word's physical address.
static FUTEX_WAITS: Spinlock<BTreeMap<u64, Vec<TaskId>>> =
    Spinlock::new(BTreeMap::new());

/// Park the calling task on the futex word at `phys` until it is woken.
pub fn futex_wait(phys: u64) {
    let cur_id = current_raw();
    if cur_id == SCHEDULER_ID {
        return;
    }
    let cur = TaskId(cur_id);
    FUTEX_WAITS.lock().entry(phys).or_default().push(cur);
    block_until(None);
    let mut g = FUTEX_WAITS.lock();
    if let Some(v) = g.get_mut(&phys) {
        v.retain(|t| *t != cur);
        if v.is_empty() {
            g.remove(&phys);
        }
    }
}

/// Wake up to `count` tasks waiting on the futex word at `phys`.
pub fn futex_wake(phys: u64, count: i64) -> usize {
    if count <= 0 {
        return 0;
    }
    let mut wakers: Vec<TaskId> = {
        let mut g = FUTEX_WAITS.lock();
        let Some(v) = g.get_mut(&phys) else {
            return 0;
        };
        let n = (count as usize).min(v.len());
        v.drain(..n).collect()
    };
    if wakers.is_empty() {
        return 0;
    }
    let woken = wakers.len();
    for t in wakers.drain(..) {
        wake(t);
    }
    woken
}

/// Wake tasks blocked on the futex word at physical address `phys`.
pub fn wake_futex_waiters(_phys: usize) -> usize {
    0
}

/// The physical page-table root of the running task's address space.
pub fn current_as_root() -> Option<usize> {
    let id = current_raw();
    if id == SCHEDULER_ID {
        return None;
    }
    let s = SCHED.lock();
    s.tasks.get(&TaskId(id)).and_then(|t| t.as_root)
}

/// Copy the current process's I/O permission bitmap into the TSS so ring-3
/// `in`/`out` reflects the latest grants immediately.
pub fn refresh_io_bitmap() {
    let id = current_raw();
    if id == SCHEDULER_ID {
        return;
    }
    let s = SCHED.lock();
    if let Some(t) = s.tasks.get(&TaskId(id)) {
        crate::interrupts::gdt::set_io_bitmap(&t.io_allow);
    }
}

/// Destroy the currently running process, record its exit status for any
pub fn exit_current(status: i32) -> ! {
    let cur = current_raw();
    assert!(cur != SCHEDULER_ID, "scheduler context cannot exit");
    let id = TaskId(cur);

    // A thread owns neither the memory nor the descriptors it is running on --
    if !is_thread(cur) {
        // Release the process's open file descriptions before tearing down its
        crate::vfs::fdtab::close_all(cur);
        crate::cred::drop_creds(cur);
        crate::sig::drop_state(cur);
    }

    // Free the user address space, while this process is still running in it.
    if !is_thread(cur) {
        if let Some(root) = as_root_of(cur) {
            // This CPU, and possibly a sibling thread's, is still walking
            crate::memory::user_map::destroy_user_as_deferred_root(root);
        }
    }

    // Remove the process from every scheduler structure, then find the next
    let mut g = SCHED.lock();
    // TEMP trace (see sys_poll in abi): ends a task; near the freeze window.
    let name = g.tasks.get(&id).map(|t| t.name.clone()).unwrap_or_default();
    crate::log::kdebug!("TR exit pid={} {} status={}", cur, name, status);
    // Release this cpu's staged threads before picking the successor: a
    // thread this cpu yielded/preempted may be the one that should run next.
    release_parked_locked(&mut g, crate::time::ticks());
    let parent = g.tasks.get(&id).and_then(|t| t.parent);
    if let Some(t) = g.tasks.remove(&id) {
        // We are still executing on this very stack; freeing it here
        core::mem::forget(t.kstack);
    }
    g.sleepers.retain(|(t, _)| *t != id);

    // Record the zombie so a (possibly later) waitpid can reap it.
    if let Some(p) = parent {
        g.zombies.insert(id, (p, status));
    }
    // Wake any process blocked waiting on this pid -- and processes
    let woken: Vec<TaskId> = {
        let mut w = Vec::new();
        g.waiters.retain(|&(waiter, target)| {
            if target == id
                || (target == TaskId(usize::MAX) && parent == Some(waiter))
            {
                w.push(waiter);
                false
            } else {
                true
            }
        });
        w
    };
    for waiter in woken {
        wake_locked(&mut g, waiter);
    }

    // Present this CPU as ownerless for the remainder of the teardown, exactly
    CPUS[this_cpu()].current.store(SCHEDULER_ID, Ordering::Release);
    let staged_next: Option<(usize, usize, Option<usize>, [u8; 128], usize, usize)> = {
        match g.dequeue_best() {
            Some(n) => {
                let (rsp, top) = {
                    let nt = g.tasks.get_mut(&n).unwrap();
                    (nt.saved_rsp, nt.kstack_top())
                };
                let (as_root, fs) = {
                    let nt = g.tasks.get(&n).unwrap();
                    (nt.as_root, nt.fs_base)
                };
                let io = g.tasks.get(&n).map(|t| t.io_allow).unwrap_or([0xFF; 128]);
                let nt = g.tasks.get_mut(&n).unwrap();
                nt.state = State::Running;
                Some((rsp, top, as_root, io, n.0, fs))
            }
            None => None,
        }
    };
    drop(g);

    let Some((next_rsp, next_kstack_top, next_as, next_io, next_id, next_fs)) =
        staged_next
    else {
        // Nothing left runnable at all: park the CPU until an interrupt
        unsafe {
            core::arch::asm!("sti", options(nomem, nostack));
            loop {
                core::arch::asm!("hlt", options(nomem, nostack));
            }
        }
    };

    // The CPU index is stable to the end of this function: the dying task
    // owns this stack, and nothing preempts between here and the switch.
    let cpu = this_cpu();
    let target_cr3 = next_as.unwrap_or_else(crate::memory::vmm::kernel_root);
    let active = CPUS[cpu].active_cr3.load(Ordering::Relaxed);
    if target_cr3 != active {
        unsafe {
            core::arch::asm!("mov cr3, {}", in(reg) target_cr3, options(nomem, nostack));
        }
        CPUS[cpu].active_cr3.store(target_cr3, Ordering::Release);
    }

    crate::interrupts::gdt::set_rsp0(next_kstack_top);
    crate::interrupts::gdt::set_io_bitmap(&next_io);
    PCPU[cpu].kstack.store(next_kstack_top, Ordering::Release);
    CPUS[cpu].current.store(next_id, Ordering::Release);

    // The dead process's thread pointer dies with it; hand the CPU the next
    // task's. Same per-CPU-register care as in `do_switch`.
    if next_fs != context::read_fs_base() {
        // SAFETY: ring 0, this CPU, interrupts off.
        unsafe { context::write_fs_base(next_fs) };
    }

    // SAFETY: interrupts are off, the dead task is gone, and the switch
    // target state has been fully armed.
    unsafe {
        context::switch_to_thread(next_rsp);
    }
    unreachable!()
}

/// Enqueue a blocked thread under a held scheduler lock (see [`wake`]).
fn wake_locked(g: &mut Scheduler, id: TaskId) {
    if let Some(t) = g.tasks.get_mut(&id) {
        if t.state == State::Blocked {
            t.wake_pending = true;
            if t.parked {
                t.state = State::Ready;
                t.slice_used = 0;
                t.enqueued_at = crate::time::ticks();
                // No direct shared-queue push (see `wake`): the target's own
                park_for_release(g, id);
            }
        }
    }
}

// fork / exec / waitpid

/// Duplicate the currently running process.
pub fn fork_current() -> Result<TaskId, i64> {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return Err(crate::abi::errno::EPERM);
    }

    let (name, as_root, io, args, env, cwd, pgid, sid, fs_base) = {
        let g = SCHED.lock();
        let t = g.tasks.get(&TaskId(cur)).expect("unknown running task");
        (
            t.name.clone(),
            t.as_root,
            t.io_allow,
            t.args.clone(),
            t.env.clone(),
            t.cwd.clone(),
            t.pgid,
            t.sid,
            t.fs_base,
        )
    };
    let cr3 = match as_root {
        Some(root) => crate::memory::user_map::clone_user_as(root).map_err(|e| e)?,
        None => {
            crate::log::kwarn!("fork: caller has no address space to clone");
            return Err(crate::abi::errno::EPERM);
        }
    };

    let mut g = SCHED.lock();
    let id = g.alloc_id();
    let mut task = Task::new_forked(id, &name, cr3);
    task.io_allow = io;
    task.args = args;
    task.env = env;
    task.cwd = cwd;
    // The cloned address space keeps the same TLS address valid.
    task.fs_base = fs_base;
    // Children inherit their parent's process group and session.
    task.pgid = pgid;
    task.sid = sid;
    task.session_leader = false;
    task.parent = Some(TaskId(cur));
    task.endpoint = crate::ipc::create_endpoint(id, &name);

    // Copy the live syscall frame so the child returns from `fork` with 0.
    let frame = task.kstack_top() - context::SYSCALL_FRAME_SIZE;
    let src = current_kstack_top() - context::SYSCALL_FRAME_SIZE;
    // SAFETY: both kernel stacks are this kernel's own heap memory, and the
    // single CPU guarantees the parent's frame is stable throughout.
    unsafe {
        core::ptr::copy_nonoverlapping(src as *const u8, frame as *mut u8, context::SYSCALL_FRAME_SIZE);
        *(frame as *mut usize) = 0;
    }
    // The child resumes from its private copy of the frame.
    crate::log::kdebug!(
        "fork: child frame @{:#x} rip={:#x} rsp={:#x} rax={} r0..3={:x} {:x} {:x} {:x}",
        frame,
        unsafe { *((frame + 120) as *const usize) },
        unsafe { *((frame + 144) as *const usize) },
        unsafe { *(frame as *const usize) },
        unsafe { *((frame + 0) as *const usize) },
        unsafe { *((frame + 8) as *const usize) },
        unsafe { *((frame + 16) as *const usize) },
        unsafe { *((frame + 24) as *const usize) },
    );
    task.user = Some(crate::task::UserState {
        entry: frame,
        stack_top: 0,
    });

    // Copy the parent's open file descriptors now that the child has an id.
    crate::vfs::fdtab::copy_table(cur, id.0);
    // The child inherits the parent's identity and umask.
    crate::cred::fork_creds(cur, id.0);
    // ... and its signal actions / blocked mask / alternate stack.
    crate::sig::fork_state(cur, id.0);

    g.tasks.insert(id, task);
    g.queues[0].push(id);
    record_push(b'f', this_cpu(), id, State::Blocked);
    crate::log::kinfo!(
        "sched: fork \"{}\" {:?} -> child {:?} (cr3={:#x})",
        name,
        TaskId(cur),
        id,
        cr3
    );
    drop(g);
    request_resched();
    Ok(id)
}

/// Outcome of one `waitpid` step.
pub enum WaitResult {
    /// Reaped child and exit status.
    Reaped(TaskId, i32),
    /// Target is a live child; the caller was blocked and will retry.
    Wait,
    /// Errored with an errno.
    Err(i64),
}

/// Reap `cpid` when it exits, or block the caller until then.
pub fn waitpid(cpid: usize) -> WaitResult {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return WaitResult::Err(crate::abi::errno::EPERM);
    }
    let self_id = TaskId(cur);
    let any_child = cpid == usize::MAX; // -1: any child, as POSIX spells it.
    let target = TaskId(cpid);

    let mut g = SCHED.lock();
    if let Some(&(owner, status)) = g.zombies.get(&target) {
        if owner == self_id {
            g.zombies.remove(&target);
            return WaitResult::Reaped(target, status);
        }
        return WaitResult::Err(crate::abi::errno::ECHILD);
    }

    let wants_child = g
        .tasks
        .get(&target)
        .map(|t| t.parent == Some(self_id))
        .unwrap_or(false);
    if !wants_child && !any_child {
        return if cpid == cur {
            WaitResult::Err(crate::abi::errno::ECHILD)
        } else {
            WaitResult::Err(crate::abi::errno::ESRCH)
        };
    }

    // Reap an existing zombie before blocking for any child.
    if any_child {
        if let Some((&tid, &(owner, status))) = g
            .zombies
            .iter()
            .find(|(_t, &(owner, _))| owner == self_id)
        {
            g.zombies.remove(&tid);
            return WaitResult::Reaped(tid, status);
        }
    }
    let child = if any_child {
        g.tasks
            .iter()
            .find_map(|(&tid, t)| (t.parent == Some(self_id)).then_some(tid))
    } else {
        g.tasks
            .get(&target)
            .map(|t| t.parent == Some(self_id))
            .unwrap_or(false)
            .then_some(target)
    };

    // `usize::MAX` marks a wait for any child.
    let Some(child) = child else {
        return WaitResult::Err(crate::abi::errno::ECHILD);
    };
    let parked_on = if any_child { TaskId(usize::MAX) } else { child };
    g.tasks.get_mut(&self_id).expect("unknown task").state = State::Blocked;
    // A task can have only one active wait entry.
    g.waiters.retain(|&(w, _)| w != self_id);
    g.waiters.push((self_id, parked_on));
    drop(g);
    crate::log::kdebug!(
        "sched: waitpid {:?} blocking on kernel task {:?}",
        self_id,
        target
    );
    if let Some(n) = pick_next() {
        crate::log::kdebug!("sched: waitpid picked {:?} for {:?}", n, self_id);
        do_switch(n);
    } else {
        // No runnable task yet; wait for an interrupt before retrying.
        unsafe {
            core::arch::asm!("sti", options(nomem, nostack));
            core::arch::asm!("hlt", options(nomem, nostack));
            core::arch::asm!("cli", options(nomem, nostack));
        }
    }
    // Consume a wake that arrived before the task could park.
    SCHED
        .lock()
        .tasks
        .get_mut(&self_id)
        .expect("unknown task")
        .wake_pending = false;
    WaitResult::Wait
}

/// Supply `argv[0]` when the caller passed no arguments.
fn with_program_name(name: &str, args: Vec<String>) -> Vec<String> {
    if args.is_empty() {
        alloc::vec![String::from(name)]
    } else {
        args
    }
}

/// Replace the calling process with `image`, keeping its environment.
pub fn exec_path(image: Vec<u8>, args: Vec<String>, name: &str) -> Result<(), i64> {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return Err(crate::abi::errno::EPERM);
    }
    let args = with_program_name(name, args);
    let env = task_env(cur);
    let cwd = current_cwd();
    let env = if env.is_empty() {
        crate::user::default_env(&cwd)
    } else {
        env
    };
    let loaded = crate::user::build_image_bytes(&image, name, &args, &env)?;
    exec_finish(cur, loaded, args, env)
}

/// Replace the calling process with `image` and the supplied environment.
pub fn exec_path_with_env(
    image: Vec<u8>,
    args: Vec<String>,
    name: &str,
    env: Vec<String>,
) -> Result<(), i64> {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return Err(crate::abi::errno::EPERM);
    }
    let args = with_program_name(name, args);
    let cwd = current_cwd();
    let env = if env.is_empty() {
        crate::user::default_env(&cwd)
    } else {
        env
    };
    let loaded = crate::user::build_image_bytes(&image, name, &args, &env)?;
    // TEMP trace (see sys_poll in abi): image load volume near the freeze.
    crate::log::kdebug!(
        "TR exec pid={} {} image={}b",
        cur,
        name,
        image.len()
    );
    exec_finish(cur, loaded, args, env)
}

/// Install a loaded image and enter it in ring 3.
fn exec_finish(
    cur: usize,
    loaded: crate::elf::Loaded,
    args: Vec<String>,
    env: Vec<String>,
) -> Result<(), i64> {
    let (cr3, entry, rsp) = (loaded.cr3, loaded.entry, loaded.rsp);
    // The new image starts with a clean signal state.
    crate::sig::exec_reset(cur);

    // Swap the task's image state; capture the old address space for teardown.
    let (old_root, new_saved) = {
        let mut g = SCHED.lock();
        let t = g.tasks.get_mut(&TaskId(cur)).expect("unknown running task");
        let old = t.as_root;
        // Frame staged onto the new image's stack once and for all: on SMP a
        // first run can no longer rest on a pre-switch global stage.
        let new_saved =
            context::initial_user_saved_rsp(t.kstack_top(), entry, rsp, loaded.fs_base);
        t.as_root = Some(cr3);
        // The thread pointer belongs to the new image's thread block, not to the
        t.fs_base = loaded.fs_base;
        // The exec'd image receives the new argv; cwd and envp carry across.
        t.args = args;
        if !env.is_empty() {
            t.env = env;
        }
        t.user = Some(crate::task::UserState {
            entry,
            stack_top: rsp,
        });
        t.saved_rsp = new_saved;
        t.started = false;
        (old, new_saved)
    };

    let ktop = current_kstack_top();
    if let Some(old) = old_root {
        if old != cr3 {
            // A sibling thread of this process may still be running on
            crate::memory::user_map::destroy_user_as_deferred_root(old);
        }
    }

    // From here on the old image can never run again: re-point the TSS, switch
    // page tables, stage a fresh ring-3 entry and take off without returning.
    crate::interrupts::gdt::set_rsp0(ktop);
    let active = CPUS[this_cpu()].active_cr3.load(Ordering::Relaxed);
    if cr3 != active {
        unsafe {
            core::arch::asm!("mov cr3, {}", in(reg) cr3, options(nomem, nostack));
        }
        CPUS[this_cpu()].active_cr3.store(cr3, Ordering::Release);
    }
    unsafe {
        context::switch_to_thread(new_saved);
    }
    unreachable!()
}

/// Read the current thread's working directory (a normalized absolute path).
pub fn current_cwd() -> String {
    let cur = current_raw();
    SCHED
        .lock()
        .tasks
        .get(&TaskId(cur))
        .map(|t| t.cwd.clone())
        .unwrap_or_else(|| alloc::string::String::from("/"))
}

/// Read the argument vector recorded on kernel task `task`.
pub fn task_args(task: usize) -> alloc::vec::Vec<String> {
    SCHED
        .lock()
        .tasks
        .get(&TaskId(task))
        .map(|t| t.args.clone())
        .unwrap_or_default()
}

/// Read the environment recorded on kernel task `task`.
pub fn task_env(task: usize) -> alloc::vec::Vec<String> {
    SCHED
        .lock()
        .tasks
        .get(&TaskId(task))
        .map(|t| t.env.clone())
        .unwrap_or_default()
}

/// Read the working directory recorded on kernel task `task`.
pub fn task_cwd(task: usize) -> String {
    SCHED
        .lock()
        .tasks
        .get(&TaskId(task))
        .map(|t| t.cwd.clone())
        .unwrap_or_else(|| alloc::string::String::from("/"))
}

/// Read the calling process's environment, for `GET_ENV` and for seeding a
/// newborn. Empty when there is no current user task.
pub fn current_env() -> alloc::vec::Vec<String> {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return alloc::vec::Vec::new();
    }
    task_env(cur)
}

// --- process groups and sessions ------------------------------------------

/// The calling process's group id. Equals its pid when it leads its group.
pub fn current_pgid() -> u32 {
    let cur = current_raw();
    SCHED
        .lock()
        .tasks
        .get(&TaskId(cur))
        .map(|t| t.pgid)
        .unwrap_or(0)
}

/// Task `id`'s session, process group, and whether it leads its session.
pub fn task_session_info(id: usize) -> Option<(u32, u32, bool)> {
    let g = SCHED.lock();
    let t = g.tasks.get(&TaskId(id))?;
    Some((t.sid, t.pgid, t.session_leader))
}

/// The calling process's session id.
pub fn current_sid() -> u32 {
    let cur = current_raw();
    SCHED
        .lock()
        .tasks
        .get(&TaskId(cur))
        .map(|t| t.sid)
        .unwrap_or(0)
}

/// Group and session of kernel task `task`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Groups {
    /// Process group the task belongs to.
    pub pgid: u32,
    /// Session the task belongs to.
    pub sid: u32,
}

/// Group and session of kernel task `task`.
pub fn task_groups(task: usize) -> Groups {
    SCHED
        .lock()
        .tasks
        .get(&TaskId(task))
        .map(|t| Groups {
            pgid: t.pgid,
            sid: t.sid,
        })
        .unwrap_or(Groups { pgid: 0, sid: 0 })
}

/// Move `target` into process group `pgid`.
pub fn setpgid(target: usize, pgid: u32) -> bool {
    let cur = current_raw();
    if cur == SCHEDULER_ID || target == SCHEDULER_ID {
        return false;
    }
    let mut g = SCHED.lock();
    let (t_sid, t_pgid) = match g.tasks.get(&TaskId(target)) {
        Some(t) => (t.sid, t.pgid),
        None => return false,
    };
    // Only the process itself or its parent may move it.
    if target != cur {
        let parent = g
            .tasks
            .get(&TaskId(target))
            .map(|p| p.parent == Some(TaskId(cur)))
            .unwrap_or(false);
        if !parent {
            return false;
        }
    }
    // The destination group must be in the same session as the target.
    if pgid == target as u32 {
        if g
            .tasks
            .values()
            .any(|t| t.pgid == pgid && t.sid != t_sid)
        {
            return false;
        }
    } else {
        let dest_sid = g
            .tasks
            .values()
            .find(|t| t.pgid == pgid)
            .map(|t| t.sid);
        match dest_sid {
            Some(sid) if sid == t_sid => {}
            _ => return false,
        }
    }

    // POSIX: a process group leader may not be moved into another group, which
    if target != cur && t_pgid == target as u32 {
        return false;
    }

    if let Some(t) = g.tasks.get_mut(&TaskId(target)) {
        t.pgid = pgid;
        // Deliberately *not* touching `session_leader`.
        let _ = t_pgid;
    }
    true
}

/// Create a new session with the calling process as its leader, detached from
pub fn setsid() -> Result<u32, i64> {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return Err(crate::abi::errno::EPERM);
    }
    let mut g = SCHED.lock();
    let already_leader = match g.tasks.get(&TaskId(cur)) {
        Some(t) => t.session_leader,
        None => return Err(crate::abi::errno::EPERM),
    };
    // POSIX: a process group leader may not call setsid.
    if already_leader {
        return Err(crate::abi::errno::EPERM);
    }
    let pid = cur as u32;
    if let Some(t) = g.tasks.get_mut(&TaskId(cur)) {
        t.sid = pid;
        t.pgid = pid;
        t.session_leader = true;
    }
    Ok(pid)
}

/// Task ids belonging to process group `pgid`.
pub fn tasks_in_group(pgid: u32) -> alloc::vec::Vec<usize> {
    SCHED
        .lock()
        .tasks
        .values()
        .filter(|t| t.pgid == pgid)
        .map(|t| t.id.0)
        .collect()
}

/// Does any process in `pgid` still exist? A terminal uses this to stop
/// reporting a dead job as the foreground group.
pub fn group_alive(pgid: u32) -> bool {
    if pgid == 0 {
        return false;
    }
    SCHED.lock().tasks.values().any(|t| t.pgid == pgid)
}

/// Replace the current thread's working directory. The caller passes an
/// absolute, already-normalized path that has been validated as a directory.
pub fn set_current_cwd(cwd: String) {
    let cur = current_raw();
    SCHED
        .lock()
        .tasks
        .get_mut(&TaskId(cur))
        .expect("unknown running task")
        .cwd = cwd;
}
