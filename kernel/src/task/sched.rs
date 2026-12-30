// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Preemptive multi-level feedback queue scheduler.

use super::context;
use super::{KSTACK_SIZE, State, Task, TaskId};
use crate::sync::Spinlock;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// feedback levels, 0 = highest priority.
pub const LEVELS: usize = 4;
/// time slice per level, in timer ticks.
pub const SLICES: [usize; LEVELS] = [1, 2, 4, 8];
/// a ready thread older than this gets promoted one level.
const AGING_TICKS: u64 = 100;

/// id for a cpu's scheduler/idle context; no task entry behind it.
pub const SCHEDULER_ID: usize = 0;

struct Scheduler {
    /// Boxed so the address of a task's fields never moves
    tasks: BTreeMap<TaskId, Box<Task>>,
    /// per-level fifo run queues; [0] is the head (next to run).
    queues: [Vec<TaskId>; LEVELS],
    /// (task, deadline tick) pairs for sleeping threads.
    sleepers: Vec<(TaskId, u64)>,
    /// dead children awaiting waitpid: child -> (parent, status).
    zombies: BTreeMap<TaskId, (TaskId, i32, u32, u32)>,
    /// (waiter, target) pairs for processes blocked in waitpid.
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
                if let Some(t) = self.tasks.get_mut(&id) {
                    // Ready and not live on a cpu. The second half is the invariant that stops two cpus
                    if matches!(t.state, State::Ready) && t.on_cpu.is_none() {
                        // live from here, under the same lock, so a kill defers to it.
                        t.state = State::Running;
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

/// true once the scheduler loop is parked and its bookkeeping is live.
static SCHED_ONLINE: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// diagnostic watchdog: tick of the last real context switch.
static LAST_SWITCH_TICK: AtomicU64 = AtomicU64::new(0);
static WATCHDOG_BUSY: AtomicBool = AtomicBool::new(false);
static WATCHDOG_LAST_DUMP: AtomicU64 = AtomicU64::new(0);
static WATCHDOG_DUMPS: AtomicU32 = AtomicU32::new(0);
static HEARTBEAT_DUMPS: AtomicU32 = AtomicU32::new(0);
static HEARTBEAT_BUCKET: AtomicU64 = AtomicU64::new(0);
const WATCHDOG_QUIET_TICKS: u64 = 200;
const WATCHDOG_INTERVAL_TICKS: u64 = 300;
const WATCHDOG_MAX_DUMPS: u32 = 4;
const HEARTBEAT_PERIOD_TICKS: u64 = 1000;
const HEARTBEAT_MAX_DUMPS: u32 = 60;

/// threads staged until their owner cpu finishes saving context.
static PARKED: Spinlock<Vec<(u8, TaskId, u64)>> = Spinlock::new(Vec::new());

/// stage a thread for release on the cpu it last ran on.
fn park_for_release(g: &mut Scheduler, id: TaskId) {
    let before = g.tasks.get(&id).map(|t| t.state).unwrap_or(State::Blocked);
    record_park(b'S', this_cpu(), id, before);
    // do_switch sets `parked` before switch_raw has written the outgoing context.
    let owner = g
        .tasks
        .get(&id)
        .map(|t| t.last_cpu)
        .unwrap_or_else(this_cpu)
        .min(crate::smp::MAX_CPUS - 1);
    // don't publish until its saved context is complete.
    PARKED.lock().push((owner as u8, id, crate::time::ticks()));
    let _ = g;
}
/// release body: push every id that is now ready, keep the rest.
fn release_one_locked(g: &mut Scheduler, id: TaskId, now: u64) {
    let state = g.tasks.get_mut(&id).map(|t| {
        if t.state == State::Ready && t.on_cpu.is_none() {
            t.slice_used = 0;
            t.enqueued_at = now;
            let lvl = t.level.min(LEVELS - 1);
            g.queues[lvl].push(id);
        }
        t.state
    });
    // state only feeds the forensic ring, not correctness.
    let _ = state;
}

/// release this cpu's staged tasks from before the current tick.
fn release_parked(cpu: usize) {
    let now = crate::time::ticks();
    // drain parked before taking sched, to preserve the lock order.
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

/// release this cpu's staged tasks while sched is held.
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
    }
}

// Per-CPU scheduling state

/// one machine word touched only by its owning cpu, interrupts off.
struct RawWord(UnsafeCell<usize>);
unsafe impl Sync for RawWord {}

/// per-cpu scheduler state, indexed by smp::this_cpu().
struct CpuSched {
    /// task id physically running on this cpu, or SCHEDULER_ID inside the scheduling-loop/idle context.
    current: AtomicUsize,
    /// cr3 currently loaded on this cpu, to skip needless tlb flushes.
    active_cr3: AtomicUsize,
    /// saved rsp of this cpu's scheduling-loop context.
    sched_rsp: RawWord,
    /// true while this cpu is executing an interruptible hlt wait.
    halted: AtomicBool,
    /// last timer tick observed on this cpu; stale value exposes an irq-off hang.
    last_tick: AtomicU64,
}

/// fresh per-cpu state for the const CPUS table.
const fn cpu_sched_new() -> CpuSched {
    CpuSched {
        current: AtomicUsize::new(SCHEDULER_ID),
        active_cr3: AtomicUsize::new(0),
        sched_rsp: RawWord(UnsafeCell::new(0)),
        halted: AtomicBool::new(false),
        last_tick: AtomicU64::new(0),
    }
}

/// per-cpu scheduler slots 0..MAX_CPUS.
#[allow(clippy::declare_interior_mutable_const)]
static CPUS: [CpuSched; crate::smp::MAX_CPUS] = {
    #[allow(clippy::declare_interior_mutable_const)]
    const S0: CpuSched = cpu_sched_new();
    [S0, S0, S0, S0, S0, S0, S0, S0]
};

/// this cpu's scheduler slot.
fn this_cpu_sched() -> &'static CpuSched {
    &CPUS[this_cpu()]
}

/// per-cpu syscall state, referenced directly by the entry assembly.
#[repr(C)]
pub struct PcpuSyscall {
    /// kernel stack top of the task currently running on this cpu.
    pub kstack: AtomicUsize,
    /// user rsp saved before switching to kstack.
    pub scratch: RawWord,
}

/// last cr3 loaded on cpu, none before its first switch.
pub fn active_root(cpu: usize) -> Option<usize> {
    let v = CPUS[cpu].active_cr3.load(Ordering::Acquire);
    if v == 0 {
        None
    } else {
        Some(v)
    }
}

/// the syscall plumbing table itself, read by the entry assembly.
pub static PCPU: [PcpuSyscall; crate::smp::MAX_CPUS] = {
    const S0: PcpuSyscall = PcpuSyscall {
        kstack: AtomicUsize::new(0),
        scratch: RawWord(UnsafeCell::new(0)),
    };
    [S0, S0, S0, S0, S0, S0, S0, S0]
};

/// scheduler slot physically running now (bsp = 0 before the lapic is live).
#[inline]
fn this_cpu() -> usize {
    crate::smp::this_cpu()
}

/// raw task id running on this cpu; SCHEDULER_ID inside the loop.
#[inline]
fn current_raw() -> usize {
    this_cpu_sched().current.load(Ordering::Relaxed)
}

/// kernel stack top of this cpu's running thread.
pub fn current_kstack_top() -> usize {
    PCPU[this_cpu()].kstack.load(Ordering::Relaxed)
}

/// mark this cpu as halted for diagnostics and wake knowing where to send IPIs.
fn mark_halted(cpu: usize, value: bool) {
    CPUS[cpu.min(crate::smp::MAX_CPUS - 1)]
        .halted
        .store(value, Ordering::Release);
}

/// one interruptible hlt with interrupts left disabled afterwards.
fn halt_once() {
    let cpu = this_cpu();
    mark_halted(cpu, true);
    unsafe {
        core::arch::asm!("sti; hlt; cli", options(nomem, nostack));
    }
    mark_halted(cpu, false);
}

/// restore Running when a task returns directly from its own halted context.
fn restore_after_direct_halt(cur: usize, count_spurious: bool, timed_out: bool) {
    let mut g = SCHED.lock();
    if let Some(t) = g.tasks.get_mut(&TaskId(cur)) {
        if t.state == State::Blocked && !t.parked {
            if count_spurious && !timed_out && !t.wake_pending {
                t.diag_spurious_halt.fetch_add(1, Ordering::Relaxed);
            }
            t.state = State::Running;
        }
        t.wake_pending = false;
    }
}

/// kick cpus parked in the scheduler loop or halted inside a blocking wait.
fn kick_idle() {
    let me = this_cpu();
    for idx in 0..crate::smp::cpu_count().min(crate::smp::MAX_CPUS) {
        if idx == me || !crate::smp::online(idx) {
            continue;
        }
        if CPUS[idx].current.load(Ordering::Acquire) == SCHEDULER_ID
            || CPUS[idx].halted.load(Ordering::Acquire)
        {
            crate::smp::kick(idx);
        }
    }
}

/// ask parked cpus to reschedule.
pub fn request_resched() {
    kick_idle();
}

/// recent syscalls per cpu, kept for diagnostics.
#[derive(Clone, Copy)]
struct SyscallRec {
    tick: u64,
    task: u64,
    nr: u64,
    linux: bool,
    a1: u64,
    a2: u64,
    a3: u64,
}

static SYSCALL_HISTORY: [Spinlock<([Option<SyscallRec>; 16], usize)>; crate::smp::MAX_CPUS] =
    [const { Spinlock::new(([None; 16], 0)) }; crate::smp::MAX_CPUS];

/// record syscall entry and stamp the calling task for the watchdog dump.
pub fn diag_syscall_enter(nr: u64, linux: bool, a1: u64, a2: u64, a3: u64) {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return;
    }
    let tick = crate::time::ticks();
    let cpu = this_cpu().min(crate::smp::MAX_CPUS - 1);
    if let Some(mut h) = SYSCALL_HISTORY[cpu].try_lock() {
        let idx = (h.1 % 16) as usize;
        h.1 = h.1.wrapping_add(1);
        h.0[idx] = Some(SyscallRec {
            tick,
            task: cur as u64,
            nr,
            linux,
            a1,
            a2,
            a3,
        });
    }
    if let Some(mut s) = SCHED.try_lock() {
        if let Some(t) = s.tasks.get_mut(&TaskId(cur)) {
            t.diag_syscall.store(nr, Ordering::Relaxed);
            t.diag_linux_abi.store(linux, Ordering::Relaxed);
            t.diag_in_syscall.store(true, Ordering::Relaxed);
        }
    }
}

/// stamp the syscall result when the handler returns.
pub fn diag_syscall_exit(ret: i64) {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return;
    }
    if let Some(mut s) = SCHED.try_lock() {
        if let Some(t) = s.tasks.get_mut(&TaskId(cur)) {
            t.diag_result.store(ret, Ordering::Relaxed);
            t.diag_in_syscall.store(false, Ordering::Relaxed);
        }
    }
}

/// record a poll-style wait entry for the watchdog dump.
pub fn diag_note_poll(task: usize, nfds: usize, tmo: i64) {
    if let Some(mut s) = SCHED.try_lock() {
        if let Some(t) = s.tasks.get_mut(&TaskId(task)) {
            t.diag_poll_count.fetch_add(1, Ordering::Relaxed);
            t.diag_poll_nfds.store(nfds as u64, Ordering::Relaxed);
            t.diag_poll_tmo.store(tmo, Ordering::Relaxed);
        }
    }
}

fn state_word(state: State) -> &'static str {
    match state {
        State::Running => "RUN",
        State::Ready => "READY",
        State::Blocked => "BLOCK",
    }
}

fn linux_syscall_name(nr: u64) -> &'static str {
    match nr {
        0 => "read",
        1 => "write",
        2 => "open",
        3 => "close",
        4 => "stat",
        7 => "poll",
        8 => "lseek",
        9 => "mmap",
        11 => "munmap",
        12 => "brk",
        16 => "ioctl",
        17 => "pread64",
        20 => "writev",
        23 => "select",
        35 => "nanosleep",
        42 => "connect",
        43 => "accept",
        44 => "sendto",
        45 => "recvfrom",
        46 => "sendmsg",
        47 => "recvmsg",
        59 => "execve",
        72 => "fcntl",
        73 => "flock",
        77 => "ftruncate",
        202 => "futex",
        218 => "set_tid_address",
        230 => "clock_nanosleep",
        232 => "epoll_wait",
        233 => "epoll_ctl",
        270 => "pselect6",
        271 => "ppoll",
        281 => "epoll_pwait",
        290 => "eventfd2",
        291 => "epoll_create1",
        318 => "getrandom",
        332 => "statx",
        441 => "epoll_pwait2",
        452 => "fchmodat2",
        _ => "",
    }
}

#[derive(Clone, Copy)]
struct CpuSnap {
    cur: usize,
    halted: bool,
    last_tick: u64,
    active_cr3: usize,
}

struct TaskSnap {
    id: usize,
    tgid: usize,
    name: String,
    state: State,
    level: usize,
    slice: usize,
    parked: bool,
    wake_pending: bool,
    on_cpu: Option<usize>,
    last_cpu: usize,
    syscall: u64,
    result: i64,
    linux: bool,
    in_syscall: bool,
    poll_count: u64,
    poll_nfds: u64,
    poll_tmo: i64,
    spurious: u64,
}

fn diag_dump(reason: &str, now: u64, since_switch: u64, dump_no: u32, dump_cpu: usize) {
    let count = crate::smp::cpu_count().min(crate::smp::MAX_CPUS);
    let zero_cpu = CpuSnap {
        cur: 0,
        halted: false,
        last_tick: 0,
        active_cr3: 0,
    };
    let mut cpus = [zero_cpu; crate::smp::MAX_CPUS];
    for (i, slot) in cpus.iter_mut().enumerate().take(count) {
        *slot = CpuSnap {
            cur: CPUS[i].current.load(Ordering::Acquire),
            halted: CPUS[i].halted.load(Ordering::Acquire),
            last_tick: CPUS[i].last_tick.load(Ordering::Relaxed),
            active_cr3: CPUS[i].active_cr3.load(Ordering::Relaxed),
        };
    }

    let mut queues = [0usize; LEVELS];
    let mut sleepers = 0usize;
    let mut waiters = 0usize;
    let mut zombies = 0usize;
    let mut parked_len = 0usize;
    let mut parked_locked = false;
    let mut tasks: Vec<TaskSnap> = Vec::new();
    let sched_ok = if let Some(g) = SCHED.try_lock() {
        for (i, q) in g.queues.iter().enumerate() {
            queues[i] = q.len();
        }
        sleepers = g.sleepers.len();
        waiters = g.waiters.len();
        zombies = g.zombies.len();
        tasks = g
            .tasks
            .values()
            .map(|t| TaskSnap {
                id: t.id.0,
                tgid: t.tgid,
                name: t.name.clone(),
                state: t.state,
                level: t.level,
                slice: t.slice_used,
                parked: t.parked,
                wake_pending: t.wake_pending,
                on_cpu: t.on_cpu,
                last_cpu: t.last_cpu,
                syscall: t.diag_syscall.load(Ordering::Relaxed),
                result: t.diag_result.load(Ordering::Relaxed),
                linux: t.diag_linux_abi.load(Ordering::Relaxed),
                in_syscall: t.diag_in_syscall.load(Ordering::Relaxed),
                poll_count: t.diag_poll_count.load(Ordering::Relaxed),
                poll_nfds: t.diag_poll_nfds.load(Ordering::Relaxed),
                poll_tmo: t.diag_poll_tmo.load(Ordering::Relaxed),
                spurious: t.diag_spurious_halt.load(Ordering::Relaxed),
            })
            .collect();
        if let Some(p) = PARKED.try_lock() {
            parked_len = p.len();
            parked_locked = true;
        }
        true
    } else {
        false
    };

    let mut hist: Vec<(usize, SyscallRec)> = Vec::new();
    for c in 0..count {
        if let Some(h) = SYSCALL_HISTORY[c].try_lock() {
            let ring = h.0;
            let cnt = h.1;
            let start = cnt.saturating_sub(16);
            for k in start..cnt {
                if let Some(rec) = ring[(k % 16) as usize] {
                    hist.push((c, rec));
                }
            }
        }
    }

    crate::log::kwarn!(
        "DIAG watchdog[{}]: reason={} cpu={} tick={} since_switch={} sched={} cpus={}",
        dump_no,
        reason,
        dump_cpu,
        now,
        since_switch,
        if sched_ok { "ok" } else { "BUSY" },
        count
    );
    crate::log::kwarn!(
        "DIAG sched: q=[{}, {}, {}, {}] sleepers={} waiters={} zombies={} parked={}{} tasks={}",
        queues[0],
        queues[1],
        queues[2],
        queues[3],
        sleepers,
        waiters,
        zombies,
        parked_len,
        if parked_locked { "" } else { "?" },
        tasks.len()
    );
    for (i, c) in cpus.iter().enumerate().take(count) {
        let age = now.saturating_sub(c.last_tick);
        let cur_task = tasks.iter().find(|t| t.id == c.cur);
        match cur_task {
            Some(t) => crate::log::kwarn!(
                "DIAG cpu{}: cur={}(\"{}\") state={} halted={} tick_age={} cr3={:#x} parked={} wake={} on_cpu={:?}",
                i,
                c.cur,
                t.name,
                state_word(t.state),
                c.halted,
                age,
                c.active_cr3,
                t.parked,
                t.wake_pending,
                t.on_cpu
            ),
            None => crate::log::kwarn!(
                "DIAG cpu{}: cur={} halted={} tick_age={} cr3={:#x}",
                i,
                c.cur,
                c.halted,
                age,
                c.active_cr3
            ),
        }
    }
    for t in &tasks {
        let nr_name = if t.linux { linux_syscall_name(t.syscall) } else { "" };
        crate::log::kwarn!(
            "DIAG task id={} tgid={} name=\"{}\" state={} lvl={} slice={} parked={} wake={} on_cpu={:?} last_cpu={} sys={}({}) linux={} in_sys={} res={} polls={} nfds={} tmo={} spur={}",
            t.id,
            t.tgid,
            t.name,
            state_word(t.state),
            t.level,
            t.slice,
            t.parked,
            t.wake_pending,
            t.on_cpu,
            t.last_cpu,
            t.syscall,
            nr_name,
            t.linux,
            t.in_syscall,
            t.result,
            t.poll_count,
            t.poll_nfds,
            t.poll_tmo,
            t.spurious
        );
    }
    for (cpu, rec) in &hist {
        let nr_name = if rec.linux { linux_syscall_name(rec.nr) } else { "" };
        crate::log::kwarn!(
            "DIAG hist cpu={} tick={} task={} nr={}({}) linux={} a1={:#x} a2={:#x} a3={:#x}",
            cpu,
            rec.tick,
            rec.task,
            rec.nr,
            nr_name,
            rec.linux,
            rec.a1,
            rec.a2,
            rec.a3
        );
    }
    dump_switch_ring(16);
    dump_park_ring(24);
}

/// watchdog invoked from every timer tick; no SCHED blocking lock is used.
fn diag_watchdog(cpu: usize, now: u64) {
    let bucket = now / HEARTBEAT_PERIOD_TICKS;
    let quiet_due = || {
        let since = now.saturating_sub(LAST_SWITCH_TICK.load(Ordering::Relaxed));
        let last = WATCHDOG_LAST_DUMP.load(Ordering::Relaxed);
        let dumps = WATCHDOG_DUMPS.load(Ordering::Relaxed);
        since >= WATCHDOG_QUIET_TICKS
            && dumps < WATCHDOG_MAX_DUMPS
            && (last == 0 || now.saturating_sub(last) >= WATCHDOG_INTERVAL_TICKS)
    };
    let hb_due = bucket > 0
        && bucket != HEARTBEAT_BUCKET.load(Ordering::Relaxed)
        && HEARTBEAT_DUMPS.load(Ordering::Relaxed) < HEARTBEAT_MAX_DUMPS;
    if !quiet_due() && !hb_due {
        return;
    }
    if WATCHDOG_BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let quiet_now = quiet_due();
    let hb_now = bucket > 0
        && bucket != HEARTBEAT_BUCKET.load(Ordering::Relaxed)
        && HEARTBEAT_DUMPS.load(Ordering::Relaxed) < HEARTBEAT_MAX_DUMPS;
    if quiet_now || hb_now {
        let since = now.saturating_sub(LAST_SWITCH_TICK.load(Ordering::Relaxed));
        let (reason, n) = if quiet_now {
            ("quiet", WATCHDOG_DUMPS.fetch_add(1, Ordering::AcqRel) + 1)
        } else {
            HEARTBEAT_BUCKET.store(bucket, Ordering::Relaxed);
            (
                "heartbeat",
                HEARTBEAT_DUMPS.fetch_add(1, Ordering::AcqRel) + 1,
            )
        };
        WATCHDOG_LAST_DUMP.store(now, Ordering::Relaxed);
        diag_dump(reason, now, since, n, cpu);
    }
    WATCHDOG_BUSY.store(false, Ordering::Release);
}

/// dump scheduler state immediately, using only try-locks.
pub fn diag_dump_try(reason: &str) {
    let now = crate::time::ticks();
    let since = now.saturating_sub(LAST_SWITCH_TICK.load(Ordering::Relaxed));
    diag_dump(reason, now, since, 0, this_cpu());
}

/// recent context switches, kept for diagnostics.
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

/// dump the last n switch records (newest last) on a poisoned resume.
fn dump_switch_ring(n: usize) {
    let (ring, cnt) = { let r = SWITCH_RING.lock(); (r.0, r.1) };
    let start = cnt.saturating_sub(n);
    for k in start..cnt {
        if let Some(rec) = ring[(k % 32) as usize] {
            crate::log::kdebug!(
                "switch[{}] cpu={} next={} rsp={:#x} ktop={:#x} ret={:#x}",
                k, rec.cpu, TaskId(rec.next as usize).0, rec.rsp, rec.ktop, rec.ret
            );
        }
    }
}

/// recent task staging events, kept for diagnostics.
#[derive(Clone, Copy)]
struct ParkRec {
    kind: u8, // b'S', b'R', b'K'
    cpu: u8,
    id: u64,
    before: u8, // 1 running, 2 ready, 3 blocked
    tick: u64,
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
    let rec = ParkRec {
        kind,
        cpu: cpu as u8,
        id: id.0 as u64,
        before: state_num(before),
        tick: crate::time::ticks(),
    };
    let mut r = PARK_RING.lock();
    let idx = (r.1 % 64) as usize;
    r.1 += 1;
    r.0[idx] = Some(rec);
}

/// record a direct run-queue push for diagnostics.
fn record_push(kind: u8, cpu: usize, id: TaskId, state: State) {
    let rec = ParkRec {
        kind,
        cpu: cpu as u8,
        id: id.0 as u64,
        before: state_num(state),
        tick: crate::time::ticks(),
    };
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
            crate::log::kdebug!(
                "park[{}] cpu={} kind={} id={} state-before={} tick={}",
                k, rec.cpu, rec.kind as char, rec.id, rec.before, rec.tick
            );
        }
    }
}

/// switch this cpu to next (already running), saving the outgoing context.
fn do_switch(next: TaskId) {
    let cpu = this_cpu();
    // a timer interrupt must not nest another switch on this stack.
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
            next_fpu,
        ) = {
            let mut g = SCHED.lock();

            // fs belongs to the outgoing thread.
            if prev_id != SCHEDULER_ID {
                let requeue = if let Some(pt) = g.tasks.get_mut(&TaskId(prev_id)) {
                    pt.fs_base = context::read_fs_base();
                    // Save the outgoing thread's SIMD/x87 state before the next thread's state is restored
                    unsafe { context::save_fpu(pt.fpu.as_mut_ptr()) };
                    // This cpu no longer owns the task
                    pt.on_cpu = None;
                    pt.parked = true;
                    // The save below happens on this cpu, whatever cpu the task used to run
                    pt.last_cpu = cpu;

                    // A wake that arrived between the caller marking itself Blocked and this context save
                    if pt.state == State::Blocked && pt.wake_pending {
                        pt.wake_pending = false;
                        pt.state = State::Ready;
                        pt.slice_used = 0;
                        pt.enqueued_at = crate::time::ticks();
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if requeue {
                    // stage rather than push: this thread's saved context is complete now
                    park_for_release(&mut g, TaskId(prev_id));
                    record_push(b'w', cpu, TaskId(prev_id), State::Blocked);
                }
            }

            let (rsp, top, next_fpu) = {
                let nt = g.tasks.get_mut(&next).expect("switch to unknown task");
                // dequeue_best refuses a task that is already live
                debug_assert!(nt.on_cpu.is_none());
                nt.last_cpu = cpu;
                nt.on_cpu = Some(cpu);
                (
                    nt.saved_rsp.load(Ordering::Acquire),
                    nt.kstack_top(),
                    nt.fpu.as_ptr(),
                )
            };
            // next is live once selected.
            g.tasks.get_mut(&next).expect("switch to unknown task").parked = false;
            let next_as = g.tasks.get(&next).expect("switch to unknown task").as_root;
            let next_fs = g.tasks.get(&next).map(|t| t.fs_base).unwrap_or(0);
            let io = g
                .tasks
                .get(&next)
                .map(|t| t.io_allow)
                .unwrap_or([0xFFu8; 128]);
            // restore slot: the task's own frame
            let pslot: *mut usize = if prev_id == SCHEDULER_ID {
                // safety: interrupts off, this cpu owns the slot.
                unsafe { CPUS[cpu].sched_rsp.0.get() as *mut usize }
            } else {
                // a task is never removed while it is the running task on this cpu
                let pt = g
                    .tasks
                    .get_mut(&TaskId(prev_id))
                    .expect("unknown running task");
                pt.saved_rsp.as_ptr()
            };
            (rsp, top, pslot, next_as, next_fs, io, next_fpu)
        };

        // skip the tlb flush when this cpu already has the right root.
        let target_cr3 = next_as.unwrap_or_else(crate::memory::vmm::kernel_root);
        let active = CPUS[cpu].active_cr3.load(Ordering::Relaxed);
        if target_cr3 != active {
            unsafe {
                core::arch::asm!("mov cr3, {}", in(reg) target_cr3, options(nomem, nostack));
            }
            CPUS[cpu].active_cr3.store(target_cr3, Ordering::Release);
        }

        // a thread without tls must not inherit the previous fs base.
        if next_fs != context::read_fs_base() {
            // safety: ring 0, this cpu, interrupts off.
            unsafe { context::write_fs_base(next_fs) };
        }

        // ring-3 entries must land on the selected task's kernel stack.
        crate::interrupts::gdt::set_rsp0(next_kstack_top);
        crate::interrupts::gdt::set_io_bitmap(&next_io);
        PCPU[cpu].kstack.store(next_kstack_top, Ordering::Release);
        CPUS[cpu].current.store(next.0, Ordering::Release);
        LAST_SWITCH_TICK.store(crate::time::ticks(), Ordering::Relaxed);
        WATCHDOG_DUMPS.store(0, Ordering::Relaxed);
        WATCHDOG_LAST_DUMP.store(0, Ordering::Relaxed);

        // the saved context must lie inside the target task's stack.
        if next_rsp >= next_kstack_top
            || next_rsp < next_kstack_top - KSTACK_SIZE
        {
            panic!(
                "sched: switch to {:?} via saved_rsp {:#x} outside its kstack [{:#x},{:#x}) (prev={:#x} cpu={})",
                next, next_rsp, next_kstack_top - KSTACK_SIZE, next_kstack_top, prev_id, cpu
            );
        }

        // switch_raw must return into kernel text.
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

        // Restore the incoming thread's SIMD/x87 state.
        unsafe { context::restore_fpu(next_fpu) };

        // safety: interrupts off
        unsafe {
            context::switch_raw(prev_slot, next_rsp);
            // resumed here when this thread is switched back
            core::arch::asm!("push {0}; popfq", in(reg) flags, options(nomem));
        }
    } else {
        // same-task switch: nothing to do, restore the interrupted flag.
        unsafe {
            core::arch::asm!("push {0}; popfq", in(reg) flags, options(nomem));
        }
    }
}

/// dequeue the best runnable thread and mark it running; none when empty.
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

/// spawn a kernel thread running entry(arg) on its own stack.
pub fn spawn(name: &str, entry: fn(usize), arg: usize) -> TaskId {
    let mut s = SCHED.lock();
    let id = s.alloc_id();
    let mut task = Task::new(id, name, entry, arg);
    task.endpoint = crate::ipc::create_endpoint(id, name);
    s.tasks.insert(id, Box::new(task));
    let lvl = 0;
    s.queues[lvl].push(id);
    record_push(b's', this_cpu(), id, State::Blocked);
    crate::log::kdebug!("sched: spawned \"{}\" as {:?}", name, id);
    drop(s);
    request_resched();
    id
}

/// spawn a user thread in as_root with default args/env/cwd.
pub fn spawn_user(name: &str, as_root: usize, entry: usize, stack_top: usize) -> TaskId {
    crate::task::sched::spawn_user_ep(
        name,
        as_root,
        entry,
        stack_top,
        None,
        None,
        false,
        0,
        alloc::vec::Vec::new(),
        alloc::vec::Vec::new(),
        alloc::string::String::from("/"),
        alloc::string::String::from(name),
    )
}

/// spawn a user thread, optionally pinning its ipc endpoint to ep.
pub fn spawn_user_ep(
    name: &str,
    as_root: usize,
    entry: usize,
    stack_top: usize,
    fs_base: Option<usize>,
    ep: Option<crate::ipc::EndpointId>,
    linux_abi: bool,
    brk_start: usize,
    args: Vec<String>,
    env: Vec<String>,
    cwd: String,
    exe: String,
) -> TaskId {
    let mut s = SCHED.lock();
    let id = s.alloc_id();
    let fs = fs_base.unwrap_or(0);
    let mut task = Task::new_user(
        id, name, as_root, entry, stack_top, fs, linux_abi, brk_start,
    );
    task.args = args;
    task.env = env;
    task.cwd = cwd;
    task.exe = exe;
    // a newborn inherits its creator's process group and session, so terminal control follows.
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
            let _ = w;
            w
        }
        None => crate::ipc::create_endpoint(id, name),
    };
    let ep_id = task.endpoint;
    s.tasks.insert(id, Box::new(task));
    // a spawned process owns a fresh image; its break starts where the loader left it.
    if brk_start != 0 {
        init_brk(as_root, brk_start);
    }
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

/// whether the current task is executing an ELF that uses Linux syscall numbers.
pub fn current_uses_linux_abi() -> bool {
    let id = current_raw();
    SCHED
        .lock()
        .tasks
        .get(&TaskId(id))
        .is_some_and(|task| task.linux_abi)
}

/// Program break, keyed by the address space's root page table.
static BRK: Spinlock<BTreeMap<usize, (usize, usize)>> = Spinlock::new(BTreeMap::new());

/// record the initial break of a fresh address space.
pub fn init_brk(root: usize, start: usize) {
    BRK.lock().insert(root, (start, start));
}

/// give a cloned address space its parent's current break.
pub fn copy_brk(from: usize, to: usize) {
    let value = BRK.lock().get(&from).copied();
    if let Some(value) = value {
        BRK.lock().insert(to, value);
    }
}

/// the address space is gone; forget its break so a reused root starts clean.
pub fn forget_brk(root: usize) {
    BRK.lock().remove(&root);
}

pub fn current_brk() -> Option<(usize, usize)> {
    let id = current_raw();
    let (root, local) = {
        let scheduler = SCHED.lock();
        let task = scheduler.tasks.get(&TaskId(id))?;
        (task.as_root, (task.brk_start, task.brk_end))
    };
    if let Some(root) = root {
        if let Some(&value) = BRK.lock().get(&root) {
            return Some(value);
        }
    }
    Some(local)
}

pub fn current_fs_base() -> Option<usize> {
    let id = current_raw();
    SCHED.lock().tasks.get(&TaskId(id)).map(|task| task.fs_base)
}

pub fn set_current_fs_base(value: usize) -> bool {
    let id = current_raw();
    match SCHED.lock().tasks.get_mut(&TaskId(id)) {
        Some(task) => {
            task.fs_base = value;
            true
        }
        None => false,
    }
}

pub fn set_current_brk(value: usize) -> bool {
    let id = current_raw();
    let (root, start) = {
        let mut scheduler = SCHED.lock();
        match scheduler.tasks.get_mut(&TaskId(id)) {
            Some(task) => {
                task.brk_end = value;
                (task.as_root, task.brk_start)
            }
            None => return false,
        }
    };
    if let Some(root) = root {
        let mut brk = BRK.lock();
        // an existing entry is authoritative: `brk_start` is fixed at exec.
        let start = brk.get(&root).map(|entry| entry.0).unwrap_or(start);
        brk.insert(root, (start, value));
    }
    true
}

/// run the scheduler loop forever.
fn sched_loop(cpu: usize) -> ! {
    loop {
        // release anything this cpu staged since the last pass.
        release_parked(cpu);
        if let Some(id) = pick_next() {
            do_switch(id);
        } else {
            // nothing runnable anywhere. a kick_idle (from wake) or this cpu's own tick wakes us
            mark_halted(cpu, true);
            unsafe {
                core::arch::asm!("sti; hlt", options(nomem, nostack));
            }
            mark_halted(cpu, false);
        }
    }
}

/// enter the scheduler loop on the bootstrap processor.
pub fn enter_scheduler() -> ! {
    // record the kernel as the loaded mmu state before the first switch
    CPUS[0].active_cr3.store(crate::memory::vmm::kernel_root(), Ordering::Release);
    // from here the tick's idle branch may pick for this cpu: before it
    SCHED_ONLINE.store(true, Ordering::Release);
    LAST_SWITCH_TICK.store(crate::time::ticks(), Ordering::Relaxed);
    crate::log::kinfo!(
        "DIAG: scheduler watchdog armed (quiet={} ticks heartbeat={} ticks max_hb={})",
        WATCHDOG_QUIET_TICKS,
        HEARTBEAT_PERIOD_TICKS,
        HEARTBEAT_MAX_DUMPS
    );
    sched_loop(0)
}

/// same, for an ap that finished ap_entry.
pub fn ap_run(cpu: usize) -> ! {
    // the trampoline loaded the kernel page tables
    CPUS[cpu].active_cr3.store(crate::memory::vmm::kernel_root(), Ordering::Release);
    CPUS[cpu].current.store(SCHEDULER_ID, Ordering::Release);
    sched_loop(cpu)
}

/// yield: requeue the current thread and switch to the best runnable one.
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
        match g.dequeue_best() {
            Some(n) => {
                // cur is still executing right now
                park_for_release(&mut g, id);
                Some(n)
            }
            None => {
                // nobody else runnable: this thread keeps the cpu.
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

/// mark the current thread blocked and switch to the best runnable thread.
pub fn block_current() {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return;
    }
    {
        let mut g = SCHED.lock();
        let t = g.tasks.get_mut(&TaskId(cur)).expect("unknown task");
        // a wake that raced ahead of this park already marked us runnable.
        if t.wake_pending {
            t.wake_pending = false;
            return;
        }
        t.state = State::Blocked;
    }
    if let Some(n) = pick_next() {
        do_switch(n);
    } else {
        // all threads blocked and no idle: wait for a wakeup.
        halt_once();
    }
    // resumed by a wake: drop the flag and restore Running when still on this cpu.
    restore_after_direct_halt(cur, true, false);
}

/// legacy cooperative probe, kept only for api compatibility.
pub fn pending() -> bool {
    false
}

/// park until wake, or the deadline tick.
pub fn block_until(deadline: Option<u64>) {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return;
    }
    {
        let mut g = SCHED.lock();
        let t = g.tasks.get_mut(&TaskId(cur)).expect("unknown task");
        // a wake that arrived between the caller's check and this park left wake_pending
        if t.wake_pending {
            t.wake_pending = false;
            return;
        }
        // a thread told to exit must not go back to sleep.
        if t.doomed.is_some() {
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
        halt_once();
    }
    // Resumed by a wake or the deadline: drop the flag and drop the sleeper entry.
    let timed_out = deadline.is_some_and(|at| crate::time::ticks() >= at);
    let mut g = SCHED.lock();
    if let Some(t) = g.tasks.get_mut(&TaskId(cur)) {
        if t.state == State::Blocked && !t.parked {
            if !timed_out && !t.wake_pending {
                t.diag_spurious_halt.fetch_add(1, Ordering::Relaxed);
            }
            t.state = State::Running;
        }
        t.wake_pending = false;
    }
    g.sleepers.retain(|(t, _)| *t != TaskId(cur));
}

/// drop the current thread's pending timeout-sleeper entry, if any.
pub fn clear_timeout() {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return;
    }
    let mut g = SCHED.lock();
    g.sleepers.retain(|(t, _)| *t != TaskId(cur));
}

/// park the current thread for at least ticks timer ticks.
pub fn sleep_ticks(ticks: u64) {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return;
    }
    let deadline = crate::time::ticks() + ticks.max(1);
    {
        let mut g = SCHED.lock();
        // drop any stale entry left by a previous sleep before re-arming.
        g.sleepers.retain(|(t, _)| *t != TaskId(cur));
        let t = g.tasks.get_mut(&TaskId(cur)).expect("unknown task");
        // a wake that raced ahead of this park means work is already waiting
        if t.wake_pending {
            t.wake_pending = false;
            return;
        }
        t.state = State::Blocked;
        g.sleepers.push((TaskId(cur), deadline));
    }
    if let Some(n) = pick_next() {
        do_switch(n);
    } else {
        // nothing else is runnable. syscalls execute with interrupts disabled
        halt_once();
    }
    // resumed by a wake or the deadline: clear the flag it left
    let mut g = SCHED.lock();
    if let Some(t) = g.tasks.get_mut(&TaskId(cur)) {
        t.wake_pending = false;
        if t.state == State::Blocked && !t.parked {
            t.state = State::Running;
        }
    }
}

/// like sleep_ticks, but returns true early on a deliverable signal.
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
            // nothing else runnable: park until the timer wakes us.
            halt_once();
        }
        // Have to clear the flag before the next iteration re-parks
        let mut g = SCHED.lock();
        if let Some(t) = g.tasks.get_mut(&TaskId(cur)) {
            t.wake_pending = false;
            if t.state == State::Blocked && !t.parked {
                t.state = State::Running;
            }
        }
    }
}

/// whether id is blocked and parked.
pub fn parked_wait(id: TaskId) -> bool {
    let g = SCHED.lock();
    g.tasks.get(&id).map_or(false, |t| t.state == State::Blocked && t.parked)
}

/// wake a blocked thread into its level's queue and request a reschedule.
pub fn wake(id: TaskId) {
    let mut owner = None;
    let mut kick_cpu = None;
    {
        let mut s = SCHED.lock();
        if let Some(t) = s.tasks.get_mut(&id) {
            // record the wake even if the target has not parked yet
            t.wake_pending = true;
            if t.state == State::Blocked {
                if t.parked {
                    t.state = State::Ready;
                    t.slice_used = 0;
                    t.enqueued_at = crate::time::ticks();
                    // not a shared-queue push: the target may still be mid-save on its cpu.
                    owner = Some(t.last_cpu);
                    park_for_release(&mut s, id);
                } else if let Some(cpu) = t.on_cpu {
                    // The target is still on its cpu in an interruptible hlt:
                    // poke that cpu so it returns from hlt and observes wake_pending.
                    kick_cpu = Some(cpu);
                }
            }
        }
    }
    // holding the lock across the send is fine (the handler never takes sched)
    kick_idle();
    if let Some(cpu) = owner {
        if cpu != this_cpu() && cpu < crate::smp::cpu_count() {
            crate::smp::kick(cpu);
        }
    }
    if let Some(cpu) = kick_cpu {
        if cpu != this_cpu() && cpu < crate::smp::cpu_count() {
            crate::smp::kick(cpu);
        }
    }
}

/// try_wake: never spins on a contended sched lock; false then.
pub fn try_wake(id: TaskId) -> bool {
    let mut s = match SCHED.try_lock() {
        Some(g) => g,
        None => return false,
    };
    let mut kick_cpu = None;
    if let Some(t) = s.tasks.get_mut(&id) {
        t.wake_pending = true;
        if t.state == State::Blocked {
            if t.parked {
                t.state = State::Ready;
                t.slice_used = 0;
                t.enqueued_at = crate::time::ticks();
                // same reasoning as wake: no direct shared-queue push.
                park_for_release(&mut s, id);
            } else if let Some(cpu) = t.on_cpu {
                kick_cpu = Some(cpu);
            }
        }
    }
    drop(s);
    kick_idle();
    if let Some(cpu) = kick_cpu {
        if cpu != this_cpu() && cpu < crate::smp::cpu_count() {
            crate::smp::kick(cpu);
        }
    }
    true
}

/// timer tick: bookkeeping + preemption.
pub fn on_timer_tick() {
    let cpu = this_cpu();
    let now = crate::time::ticks();
    CPUS[cpu.min(crate::smp::MAX_CPUS - 1)]
        .last_tick
        .store(now, Ordering::Relaxed);
    diag_watchdog(cpu, now);

    // drain the legacy input controllers, cpu 0 only, and only when their irqs are not routed
    if cpu == 0 {
        if !crate::interrupts::idt::irq_routed(12) {
            crate::devices::mouse::poll();
        }
        if !crate::interrupts::idt::irq_routed(1) {
            crate::devices::keyboard::poll();
        }
    }

    // poll-style device readers (nics, see vfs::nic) get a tick-driven re-probe here.
    crate::vfs::nic::nudge();

    // the ipv4 stack has no interrupt of its own: move its wire on the tick.
    if cpu == 0 {
        crate::inet::pump_irq();
    }

    // timers are tick-driven too
    crate::timerfd::tick();

    // real-time interval timers (`setitimer`/`alarm`) fire SIGALRM.
    crate::itimer::tick();

    // slice accounting + preemption decision, per cpu.
    let switch_to = {
        let mut s = match SCHED.try_lock() {
            Some(g) => g,
            None => return,
        };
        // release this cpu's staged threads first
        release_parked_locked(&mut s, now);

        // user-half page-table roots whose owning process ended get reaped on the tick.
        crate::memory::user_map::reap_dead_user_roots(now);

        // wake expired sleepers: shared table, any tick may do it.
        let due: Vec<TaskId> = s
            .sleepers
            .iter()
            .filter(|(_, at)| *at <= now)
            .map(|(id, _)| *id)
            .collect();
        // a task between `state = Blocked` and its context save is not enqueuable yet.
        let deferred: Vec<TaskId> = due
            .iter()
            .copied()
            .filter(|id| {
                s.tasks
                    .get(id)
                    .map(|t| t.state == State::Blocked && !t.parked)
                    .unwrap_or(false)
            })
            .collect();
        if !due.is_empty() {
            s.sleepers
                .retain(|(id, at)| *at > now || deferred.contains(id));
        }
        for id in due {
            let ready = if let Some(t) = s.tasks.get_mut(&id) {
                if t.state == State::Blocked {
                    // the sleeper may already be runnable (a wake raced the tick)
                    t.wake_pending = true;
                    if t.parked {
                        t.state = State::Ready;
                        t.slice_used = 0;
                        t.enqueued_at = now;
                        true
                    } else {
                        // blocked but never parked: the context save is still in flight
                        false
                    }
                } else {
                    // already running or ready: a stale deadline must not poison the next genuine park
                    false
                }
            } else {
                false
            };
            if ready {
                // same publication rule as wake
                park_for_release(&mut s, id);
                record_push(b'd', cpu, id, State::Blocked);
            }
        }

        s.apply_aging(now);

        let cur = CPUS[cpu].current.load(Ordering::Relaxed);
        let mut switch_to: Option<TaskId> = None;
        if cur != SCHEDULER_ID {
            let t = match s.tasks.get_mut(&TaskId(cur)) {
                Some(t) => t,
                None => {
                    // The running task vanished mid-run - it was reaped by a
                    crate::log::kdebug!("sched: tick raced exit on pid {}", cur);
                    return;
                }
            };
            // only a thread that is running may be preempted.
            if t.state != State::Running {
                return;
            }
            t.slice_used += 1;
            if t.slice_used >= SLICES[t.level.min(LEVELS - 1)] {
                if t.level < LEVELS - 1 {
                    t.level += 1;
                }
                t.state = State::Ready;
                t.enqueued_at = now;
                let lvl = t.level.min(LEVELS - 1);
                let _ = lvl;
                // Preempt WITHOUT the old `s.queues[lvl].push(cur)`.
                match s.dequeue_best() {
                    Some(i) => {
                        // Stage only when another thread will run
                        park_for_release(&mut s, TaskId(cur));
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
            // the scheduling loop owns the cpu, nothing running to account.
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

    // sleepers/aging may have queued work even without an exhausted slice.
    if let Some(n) = switch_to {
        let running = current_raw();
        if running != n.0 {
            do_switch(n);
        }
    }
}

/// snapshot (id, name, state, level) of all threads, by id.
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

/// id of the currently executing thread, if any.
pub fn current_task_id() -> Option<TaskId> {
    let id = current_raw();
    if id == SCHEDULER_ID {
        None
    } else {
        Some(TaskId(id))
    }
}

pub fn current_parent() -> Option<TaskId> {
    let id = current_raw();
    let g = SCHED.lock();
    let t = g.tasks.get(&TaskId(id))?;
    // A thread has no wait(2) parent of its own; its process's leader does.
    t.parent
        .or_else(|| g.tasks.get(&TaskId(t.tgid)).and_then(|leader| leader.parent))
}

/// whether pid is a live task.
pub fn task_alive(pid: usize) -> bool {
    SCHED.lock().tasks.contains_key(&TaskId(pid))
}

/// whether pid is a zombie awaiting waitpid.
pub fn is_zombie(pid: usize) -> bool {
    SCHED.lock().zombies.contains_key(&TaskId(pid))
}

/// cr3 of task pid, if it has one.
pub fn as_root_of(pid: usize) -> Option<usize> {
    SCHED
        .lock()
        .tasks
        .get(&TaskId(pid))
        .and_then(|t| t.as_root)
}

/// How many live tasks still use this address space.
pub fn count_users_of_root(root: usize) -> usize {
    SCHED
        .lock()
        .tasks
        .values()
        .filter(|t| t.as_root == Some(root))
        .count()
}

/// terminate task pid with status, from another task.
/// threads marked to exit; lets the common path skip the scheduler lock.
static DOOMED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// the status the current thread has been told to exit with, if a kill is pending.
pub fn doomed_status() -> Option<i32> {
    if DOOMED.load(Ordering::Acquire) == 0 {
        return None;
    }
    // Not SCHED: signal checks run with that lock already held.
    DOOMED_STATUS.lock().get(&current_raw()).copied()
}

/// pending kill statuses by task id. Lock order: SCHED, then this.
static DOOMED_STATUS: Spinlock<alloc::collections::BTreeMap<usize, i32>> =
    Spinlock::new(alloc::collections::BTreeMap::new());

/// forget a removed task's pending kill.
fn forget_doomed(id: usize) {
    DOOMED_STATUS.lock().remove(&id);
    DOOMED.fetch_sub(1, Ordering::Release);
}

/// A thread that is live on a cpu cannot be removed: that cpu still saves into it and
/// switches by its id. Mark it instead, and let it exit itself. False if it is not live.
fn doom_if_live(id: TaskId, status: i32) -> bool {
    {
        let mut g = SCHED.lock();
        let Some(t) = g.tasks.get_mut(&id) else {
            return false;
        };
        // `Running` covers the gap between being dequeued and being switched to.
        if t.on_cpu.is_none() && t.state != State::Running {
            return false;
        }
        if t.doomed.is_none() {
            t.doomed = Some(status);
            DOOMED_STATUS.lock().insert(id.0, status);
            DOOMED.fetch_add(1, Ordering::Release);
        }
    }
    // interrupts a blocking syscall, or an idle wait, so it gets to its exit.
    wake(id);
    true
}

pub fn terminate(pid: usize, status: i32) {
    let id = TaskId(pid);
    let cur = current_raw();
    if cur == SCHEDULER_ID || cur == pid {
        return; // self-termination goes through exit_current
    }
    if doom_if_live(id, status) {
        return;
    }

    purge_futex(id);
    crate::vfs::fdtab::close_all(pid);
    let exit_uid = crate::cred::get(pid).uid;
    crate::cred::drop_creds(pid);
    crate::sig::drop_state(pid);
    // interval timers belong to the process, not one thread of it.
    if !is_thread(pid) {
        crate::itimer::clear(pid);
    }
    // The user address space is reaped here too, but only when this task is its last user.
    if let Some(root) = as_root_of(pid) {
        if count_users_of_root(root) <= 1 {
            // deferred teardown: the target may still be scheduled on another cpu.
            crate::memory::user_map::destroy_user_as_deferred_root(root);
        }
    }

    let mut g = SCHED.lock();
    if !g.tasks.contains_key(&id) {
        return; // already gone (raced a concurrent exit or another kill)
    }
    let (parent, pgid) = g
        .tasks
        .get(&id)
        .map(|t| (t.parent, t.pgid))
        .unwrap_or((None, 0));
    // the target may still be executing on another cpu, on this very kstack
    if let Some(t) = g.tasks.remove(&id) {
        if t.doomed.is_some() {
            forget_doomed(t.id.0);
        }
        core::mem::forget(t.kstack);
    }
    g.sleepers.retain(|(t, _)| *t != id);
    // the victim can no longer be waiting on anyone.
    g.waiters.retain(|(waiter, _)| *waiter != id);

    // zombie record, for a possibly later waitpid.
    if let Some(p) = parent {
        g.zombies.insert(id, (p, status, pgid, exit_uid));
    }
    // wake waiters on this pid, and any-child waiters parked on usize::MAX.
    let woken: Vec<TaskId> = {
        let mut w = Vec::new();
        let pending: Vec<(TaskId, TaskId)> = g.waiters.clone();
        g.waiters.clear();
        for (waiter, target) in pending {
            let waiter_tgid = g
                .tasks
                .get(&waiter)
                .map(|t| TaskId(t.tgid))
                .unwrap_or(waiter);
            if (target == id || target == TaskId(usize::MAX))
                && parent == Some(waiter_tgid)
            {
                w.push(waiter);
            } else {
                g.waiters.push((waiter, target));
            }
        }
        w
    };
    for waiter in woken {
        wake_locked(&mut g, waiter);
    }
    // purge queued references so no later dequeue can observe it.
    for q in g.queues.iter_mut() {
        q.retain(|t| *t != id);
    }
    drop(g);

    // wake pidfd pollers and tell the parent, after the scheduler lock is gone
    crate::pidfd::notify_exit(pid);
    if let Some(p) = parent {
        crate::sig::child_exit(p.0, pid);
    }
}

/// terminate every task in `tgid`'s thread group, from another task.
pub fn terminate_group(tgid: usize, status: i32) {
    let cur = current_raw();
    for id in thread_group(tgid) {
        if id.0 == cur {
            continue;
        }
        terminate(id.0, status);
    }
}

/// exit the calling thread's whole thread group, then this thread.
pub fn exit_group(status: i32) -> ! {
    let cur = current_raw();
    assert!(cur != SCHEDULER_ID, "scheduler context cannot exit");
    let tgid = tgid_of(cur);
    // The leader's zombie is what waitpid() must observe.
    for id in thread_group(tgid) {
        if id.0 == cur {
            continue;
        }
        terminate(id.0, status);
    }
    exit_current(status)
}

/// name of the currently executing thread.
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

/// ipc endpoint of the currently executing process, if any.
pub fn current_endpoint() -> Option<crate::ipc::EndpointId> {
    let id = current_raw();
    if id == SCHEDULER_ID {
        return None;
    }
    let s = SCHED.lock();
    s.tasks.get(&TaskId(id)).map(|t| t.endpoint)
}

/// record parent as child's creator, for waitpid reaping; unknown tasks are ignored.
pub fn set_parent(child: TaskId, parent: TaskId) {
    let mut s = SCHED.lock();
    if let Some(t) = s.tasks.get_mut(&child) {
        t.parent = Some(parent);
    }
}

/// record the user word clone(CLONE_CHILD_CLEARTID) asked to have cleared.
pub fn set_clear_child_tid(task: TaskId, address: usize) {
    let mut s = SCHED.lock();
    if let Some(t) = s.tasks.get_mut(&task) {
        t.clear_child_tid = Some(address);
    }
}

/// mutate the currently executing process's state.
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

/// tasks sharing a parent's fd table: task -> the key it opens fds under.
static FDTAB_KEYS: Spinlock<BTreeMap<usize, usize>> = Spinlock::new(BTreeMap::new());

/// whether task is a thread of a process, not a process of its own.
pub fn is_thread(task: usize) -> bool {
    SCHED.lock().tasks.get(&TaskId(task)).is_some_and(|t| t.is_thread)
}

/// thread-group id (the process id) of task.
pub fn tgid_of(task: usize) -> usize {
    SCHED
        .lock()
        .tasks
        .get(&TaskId(task))
        .map(|t| t.tgid)
        .unwrap_or(task)
}

/// every live task in tgid's thread group.
pub fn thread_group(tgid: usize) -> Vec<TaskId> {
    SCHED
        .lock()
        .tasks
        .iter()
        .filter(|(_, t)| t.tgid == tgid)
        .map(|(id, _)| *id)
        .collect()
}

/// the key task's descriptors live under.
pub fn fdtab_key(task: usize) -> usize {
    FDTAB_KEYS.lock().get(&task).copied().unwrap_or(task)
}

/// Forget the fd-table sharing bookkeeping for a task and its group key.
pub fn forget_fdtab_key(task: usize, group: usize) {
    FDTAB_KEYS
        .lock()
        .retain(|&t, &mut owner| t != task && owner != group);
}

/// clone(2): create a task sharing this one's memory and/or descriptors.
pub fn clone_current(
    child_stack: usize,
    tls: usize,
    share_memory: bool,
    share_files: bool,
    is_thread: bool,
    clear_child_tid: Option<usize>,
) -> Result<TaskId, i64> {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return Err(crate::abi::errno::EPERM);
    }

    let (name, as_root, io, args, env, cwd, exe, root, pgid, sid, fs_base, linux_abi, brk_start, brk_end, tgid, nice) = {
        let g = SCHED.lock();
        let t = g.tasks.get(&TaskId(cur)).expect("unknown running task");
        (
            t.name.clone(),
            t.as_root,
            t.io_allow,
            t.args.clone(),
            t.env.clone(),
            t.cwd.clone(),
            t.exe.clone(),
            t.root.clone(),
            t.pgid,
            t.sid,
            t.fs_base,
            t.linux_abi,
            t.brk_start,
            t.brk_end,
            t.tgid,
            t.nice,
        )
    };

    // clone_vm: the child runs in this address space, so it is handed the root as-is.
    let cr3 = match as_root {
        Some(root) if share_memory => root,
        Some(root) => crate::memory::user_map::clone_user_as(root).map_err(|e| e)?,
        None => return Err(crate::abi::errno::EPERM),
    };
    // `brk` belongs to the address space: a CLONE_VM thread shares the parent's break
    if share_memory {
        let mut brk = BRK.lock();
        brk.entry(cr3).or_insert((brk_start, brk_end));
    } else if let Some(root) = as_root {
        copy_brk(root, cr3);
    }

    // the creator may itself share another task's table: record the table's real owner,
    // not the creator, or threads started by threads get a table of their own.
    let files_owner = fdtab_key(cur);
    let mut g = SCHED.lock();
    let id = g.alloc_id();
    if share_files {
        // only known once the scheduler has handed out an id.
        FDTAB_KEYS.lock().insert(id.0, files_owner);
    }
    let mut task = Task::new_forked(id, &name, cr3);
    // Thread-group membership: a CLONE_THREAD child is another thread of the creator's process
    task.tgid = if is_thread { tgid } else { id.0 };

    // the child resumes by replaying a copy of this thread's own syscall frame.
    let frame = task.kstack_top() - context::SYSCALL_FRAME_SIZE;
    let src = current_kstack_top() - context::SYSCALL_FRAME_SIZE;
    // safety: both kernel stacks are this kernel's own heap memory
    unsafe {
        core::ptr::copy_nonoverlapping(
            src as *const u8,
            frame as *mut u8,
            context::SYSCALL_FRAME_SIZE,
        );
        // zero is what the child sees as the result of the call.
        *(frame as *mut usize) = 0;
        // A zero stack with fork-like clone means "use the caller's stack"
        if child_stack != 0 {
            *((frame + context::USER_RSP_SLOT * 8) as *mut usize) = child_stack;
        }
    }

    task.io_allow = io;
    task.linux_abi = linux_abi;
    task.nice = nice;
    task.brk_start = brk_start;
    task.brk_end = brk_end;
    task.args = args;
    task.env = env;
    task.cwd = cwd;
    task.exe = exe;
    task.root = root;
    // A thread is the same process as its creator
    crate::cred::fork_creds(cur, id.0);
    // Threads share signal dispositions with their process (CLONE_SIGHAND)
    crate::sig::fork_state(cur, id.0);
    // A non-thread clone child that does not share CLONE_FILES gets its own descriptor table
    if !is_thread && !share_files {
        crate::vfs::fdtab::copy_table(cur, id.0);
    }

    task.pgid = pgid;
    task.sid = sid;
    // the point of the extra arguments: a thread's stack is the caller's
    if is_thread {
        task.fs_base = tls;
    } else {
        task.fs_base = fs_base;
    }
    task.user_stack = Some(child_stack);
    task.is_thread = is_thread;
    // Record this before the task is queued
    task.clear_child_tid = clear_child_tid;
    // Only the group leader is a waitpid() target.
    if !is_thread {
        // wait(2) is a process-level operation
        task.parent = Some(TaskId(tgid));
    }
    g.tasks.insert(id, Box::new(task));
    // runnable, and asking to be run now.
    g.queues[0].push(id);
    record_push(b't', this_cpu(), id, State::Blocked);
    drop(g);
    // only read once the lock is gone.
    request_resched();
    Ok(id)
}

/// One parked futex waiter. The bitset is FUTEX_WAIT_BITSET's filter
#[derive(Clone, Copy)]
struct FutexWaiter {
    task: TaskId,
    bitset: u32,
    /// Waiter's address space, so a copy-on-write break can move its entry.
    root: usize,
}

/// futex waiters, keyed by the word's physical address.
static FUTEX_WAITS: Spinlock<BTreeMap<u64, Vec<FutexWaiter>>> =
    Spinlock::new(BTreeMap::new());

/// Result of a futex wait. A boolean could not tell a genuine wake from the deadline expiring
pub enum FutexWait {
    Woken,
    TimedOut,
    ValueChanged,
}

/// Park the calling task on the futex word at `phys` until woken or the monotonic deadline tick passes.
pub fn futex_wait(phys: u64, expected: u32, deadline: Option<u64>, bitset: u32) -> FutexWait {
    let cur_id = current_raw();
    if cur_id == SCHEDULER_ID {
        return FutexWait::ValueChanged;
    }
    let cur = TaskId(cur_id);
    let root = current_as_root().unwrap_or(0);
    let mut waits = FUTEX_WAITS.lock();
    let current =
        unsafe { (crate::memory::phys_to_virt(phys as usize) as *const u32).read_volatile() };
    if current != expected {
        return FutexWait::ValueChanged;
    }
    waits
        .entry(phys)
        .or_default()
        .push(FutexWaiter {
            task: cur,
            bitset,
            root,
        });
    drop(waits);
    block_until(deadline);
    // If the entry is still here, no waker removed it. Search every word: a requeue or a
    // copy-on-write break may have moved it off `phys`.
    let still_waiting = {
        let mut g = FUTEX_WAITS.lock();
        let mut present = false;
        g.retain(|_, v| {
            present |= v.iter().any(|w| w.task == cur);
            v.retain(|w| w.task != cur);
            !v.is_empty()
        });
        present
    };
    if still_waiting
        && deadline.is_some_and(|at| crate::time::ticks() >= at)
    {
        FutexWait::TimedOut
    } else {
        FutexWait::Woken
    }
}

/// Address space `root` swapped frame `old` for a private copy `new` (copy-on-write).
/// Its waiters must follow, or a later wake on the copy would never find them.
pub fn futex_rekey(root: usize, old: u64, new: u64) {
    let mut g = FUTEX_WAITS.lock();
    let words: Vec<u64> = g.range(old..old + 4096).map(|(&k, _)| k).collect();
    for word in words {
        let Some(mut waiters) = g.remove(&word) else {
            continue;
        };
        let mut moved = Vec::new();
        waiters.retain(|w| {
            if w.root == root {
                moved.push(*w);
            }
            w.root != root
        });
        if !waiters.is_empty() {
            g.insert(word, waiters);
        }
        if !moved.is_empty() {
            g.entry(new + (word - old)).or_default().extend(moved);
        }
    }
}

/// Forget every futex on which `id` is waiting.
pub fn purge_futex(id: TaskId) {
    let mut g = FUTEX_WAITS.lock();
    g.retain(|_, v| {
        v.retain(|w| w.task != id);
        !v.is_empty()
    });
}

/// wake up to count tasks waiting on the futex word at phys.
pub fn futex_wake(phys: u64, count: i64, bitset: u32) -> usize {
    if count <= 0 {
        return 0;
    }
    let mut wakers: Vec<TaskId> = {
        let mut g = FUTEX_WAITS.lock();
        let Some(v) = g.get_mut(&phys) else {
            return 0;
        };
        let want = count as usize;
        let mut wakers = Vec::new();
        let mut i = 0;
        while i < v.len() && wakers.len() < want {
            if v[i].bitset & bitset != 0 {
                wakers.push(v.remove(i).task);
            } else {
                i += 1;
            }
        }
        if v.is_empty() {
            g.remove(&phys);
        }
        wakers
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

/// Move waiters from one futex word to another, waking at most `wake` of them first.
pub fn futex_requeue(
    src: u64,
    dst: u64,
    wake_count: i64,
    requeue_count: i64,
    expected: Option<u32>,
) -> Option<usize> {
    if wake_count <= 0 && requeue_count <= 0 {
        return Some(0);
    }
    let wake_n = if wake_count <= 0 { 0 } else { wake_count as usize };
    let move_n = if requeue_count <= 0 {
        0
    } else {
        requeue_count as usize
    };
    let (wakers, moved) = {
        let mut g = FUTEX_WAITS.lock();
        if let Some(want) = expected {
            let current = unsafe {
                (crate::memory::phys_to_virt(src as usize) as *const u32).read_volatile()
            };
            if current != want {
                return None;
            }
        }
        let mut wakers = Vec::new();
        let mut moved = Vec::new();
        if let Some(v) = g.get_mut(&src) {
            let n = wake_n.min(v.len());
            wakers.extend(v.drain(..n).map(|w| w.task));
            if src != dst {
                let m = move_n.min(v.len());
                moved.extend(v.drain(..m));
            }
            if v.is_empty() {
                g.remove(&src);
            }
        }
        if src != dst && !moved.is_empty() {
            g.entry(dst).or_default().extend(moved.iter().copied());
        }
        (wakers, moved)
    };
    let _ = moved;
    let n = wakers.len();
    for t in wakers {
        wake(t);
    }
    Some(n)
}

/// stub; kept for api shape, wakes nobody.
pub fn wake_futex_waiters(_phys: usize) -> usize {
    0
}

/// cr3 of the running task's address space.
pub fn current_as_root() -> Option<usize> {
    let id = current_raw();
    if id == SCHEDULER_ID {
        return None;
    }
    let s = SCHED.lock();
    s.tasks.get(&TaskId(id)).and_then(|t| t.as_root)
}

/// push the current process's io bitmap into the tss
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

/// destroy the currently running process and record its status for waitpid; never returns.
pub fn exit_current(status: i32) -> ! {
    let cur = current_raw();
    assert!(cur != SCHEDULER_ID, "scheduler context cannot exit");
    let id = TaskId(cur);
    // No later futex wake should find this id in a wait list.
    purge_futex(id);

    // pthread_join waits on the word named by CLONE_CHILD_CLEARTID
    let clear_child_tid = SCHED
        .lock()
        .tasks
        .get(&id)
        .and_then(|task| task.clear_child_tid);
    if let Some(address) = clear_child_tid {
        // Touch the word first
        if let Some(bytes) = unsafe { crate::abi::user_bytes_mut(address as u64, 4) } {
            bytes.fill(0);
        }
        let phys = crate::memory::vmm::AddressSpace::current_user_aspace_phys(address);
        if let Some(phys) = phys {
            futex_wake(phys as u64, i64::MAX, !0);
        }
    }

    // Process-wide resources
    // Decided and recorded under one lock: threads of a killed process exit at the same
    // time, and each counting the others would leave nobody to release what they share.
    let tgid = tgid_of(cur);
    let root = as_root_of(cur);
    let (last_in_group, last_on_root) = {
        let mut g = SCHED.lock();
        if let Some(t) = g.tasks.get_mut(&id) {
            t.exiting = true;
        }
        let live = || g.tasks.values().filter(|t| !t.exiting);
        (
            !live().any(|t| t.tgid == tgid),
            !live().any(|t| t.as_root == root),
        )
    };
    // per-task signal state and credential copy go away with every thread.
    crate::sig::drop_state(cur);
    let exit_uid = crate::cred::get(cur).uid;
    crate::cred::drop_creds(cur);
    if last_in_group {
        // release the open file descriptions before tearing down the process.
        crate::vfs::fdtab::close_all(cur);
        crate::itimer::clear(cur);
    }

    // Tear down the user address space only when this is the last live task using it.
    if let Some(root) = root {
        if last_on_root {
            crate::memory::user_map::destroy_user_as_deferred_root(root);
        }
    }

    // remove the process from every scheduler structure, then find the successor.
    let mut g = SCHED.lock();
    // release this cpu's staged threads before picking the successor
    release_parked_locked(&mut g, crate::time::ticks());
    let (parent, pgid) = g
        .tasks
        .get(&id)
        .map(|t| (t.parent, t.pgid))
        .unwrap_or((None, 0));
    if let Some(t) = g.tasks.remove(&id) {
        if t.doomed.is_some() {
            forget_doomed(t.id.0);
        }
        // we are still executing on this very stack; freeing it here would pull the floor out.
        core::mem::forget(t.kstack);
    }
    g.sleepers.retain(|(t, _)| *t != id);

    // zombie record, for a possibly later waitpid.
    if let Some(p) = parent {
        g.zombies.insert(id, (p, status, pgid, exit_uid));
    }
    // wake waiters on this pid, and any-child waiters parked on usize::MAX.
    let woken: Vec<TaskId> = {
        let mut w = Vec::new();
        let pending: Vec<(TaskId, TaskId)> = g.waiters.clone();
        g.waiters.clear();
        for (waiter, target) in pending {
            let waiter_tgid = g
                .tasks
                .get(&waiter)
                .map(|t| TaskId(t.tgid))
                .unwrap_or(waiter);
            if (target == id || target == TaskId(usize::MAX))
                && parent == Some(waiter_tgid)
            {
                w.push(waiter);
            } else {
                g.waiters.push((waiter, target));
            }
        }
        w
    };
    for waiter in woken {
        wake_locked(&mut g, waiter);
    }

    // present this cpu as ownerless for the remainder of the teardown.
    CPUS[this_cpu()].current.store(SCHEDULER_ID, Ordering::Release);
    let staged_next: Option<(usize, usize, Option<usize>, [u8; 128], usize, usize, *const u8)> = {
        match g.dequeue_best() {
            Some(n) => {
                let (rsp, top) = {
                    let nt = g.tasks.get_mut(&n).unwrap();
                    (nt.saved_rsp.load(Ordering::Acquire), nt.kstack_top())
                };
                let (as_root, fs, fpu) = {
                    let nt = g.tasks.get(&n).unwrap();
                    (nt.as_root, nt.fs_base, nt.fpu.as_ptr())
                };
                let io = g.tasks.get(&n).map(|t| t.io_allow).unwrap_or([0xFF; 128]);
                let nt = g.tasks.get_mut(&n).unwrap();
                nt.state = State::Running;
                // this cpu is taking the context directly, without do_switch
                nt.on_cpu = Some(this_cpu());
                nt.last_cpu = this_cpu();
                Some((rsp, top, as_root, io, n.0, fs, fpu))
            }
            None => None,
        }
    };
    drop(g);

    // wake pidfd pollers and tell the parent after the scheduler lock is gone
    crate::pidfd::notify_exit(cur);
    if let Some(p) = parent {
        crate::sig::child_exit(p.0, cur);
    }

    let Some((next_rsp, next_kstack_top, next_as, next_io, next_id, next_fs, next_fpu)) =
        staged_next
    else {
        // nothing left runnable at all: park the cpu until an interrupt.
        unsafe {
            core::arch::asm!("sti", options(nomem, nostack));
            loop {
                core::arch::asm!("hlt", options(nomem, nostack));
            }
        }
    };

    // the cpu index is stable to the end of this function: the dying task owns this stack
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

    // the dead process's thread pointer dies with it; hand the cpu the next task's
    if next_fs != context::read_fs_base() {
        // safety: ring 0, this cpu, interrupts off.
        unsafe { context::write_fs_base(next_fs) };
    }

    // The dying thread never resumes; restore the successor's SIMD state.
    unsafe { context::restore_fpu(next_fpu) };

    // safety: interrupts off, dead task gone, switch target fully armed.
    unsafe {
        context::switch_to_thread(next_rsp);
    }
    unreachable!()
}

/// wake under a held scheduler lock (see wake).
fn wake_locked(g: &mut Scheduler, id: TaskId) {
    if let Some(t) = g.tasks.get_mut(&id) {
        if t.state == State::Blocked {
            t.wake_pending = true;
            if t.parked {
                t.state = State::Ready;
                t.slice_used = 0;
                t.enqueued_at = crate::time::ticks();
                // no direct shared-queue push (see wake): the target's own cpu must publish it.
                park_for_release(g, id);
            }
        }
    }
}

// fork / exec / waitpid

/// duplicate the currently running process.
pub fn fork_current() -> Result<TaskId, i64> {
    fork_current_with_stack(None)
}

/// duplicate the current process, optionally starting the child on a caller supplied user stack.
pub fn fork_current_with_stack(child_stack: Option<usize>) -> Result<TaskId, i64> {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return Err(crate::abi::errno::EPERM);
    }

    let (name, as_root, io, args, env, cwd, exe, root, pgid, sid, fs_base, linux_abi, brk_start, brk_end, nice) = {
        let g = SCHED.lock();
        let t = g.tasks.get(&TaskId(cur)).expect("unknown running task");
        (
            t.name.clone(),
            t.as_root,
            t.io_allow,
            t.args.clone(),
            t.env.clone(),
            t.cwd.clone(),
            t.exe.clone(),
            t.root.clone(),
            t.pgid,
            t.sid,
            t.fs_base,
            t.linux_abi,
            t.brk_start,
            t.brk_end,
            t.nice,
        )
    };
    let cr3 = match as_root {
        Some(root) => crate::memory::user_map::clone_user_as(root).map_err(|e| e)?,
        None => {
            crate::log::kwarn!("fork: caller has no address space to clone");
            return Err(crate::abi::errno::EPERM);
        }
    };
    // the child's heap starts where the parent's is now
    if let Some(root) = as_root {
        copy_brk(root, cr3);
    }

    // the child belongs to the whole process, so any of its threads can wait for it.
    let parent = TaskId(tgid_of(cur));
    let mut g = SCHED.lock();
    let id = g.alloc_id();
    let mut task = Task::new_forked(id, &name, cr3);
    task.io_allow = io;
    task.linux_abi = linux_abi;
    task.nice = nice;
    task.brk_start = brk_start;
    task.brk_end = brk_end;
    task.args = args;
    task.env = env;
    task.cwd = cwd;
    task.exe = exe;
    task.root = root;
    // the cloned address space keeps the same tls address valid.
    task.fs_base = fs_base;
    // children inherit the parent's process group and session.
    task.pgid = pgid;
    task.sid = sid;
    task.session_leader = false;
    task.parent = Some(parent);
    task.endpoint = crate::ipc::create_endpoint(id, &name);

    // copy the live syscall frame so the child returns from fork with 0.
    let frame = task.kstack_top() - context::SYSCALL_FRAME_SIZE;
    let src = current_kstack_top() - context::SYSCALL_FRAME_SIZE;
    // safety: both kernel stacks are this kernel's own heap memory
    unsafe {
        core::ptr::copy_nonoverlapping(src as *const u8, frame as *mut u8, context::SYSCALL_FRAME_SIZE);
        *(frame as *mut usize) = 0;
        if let Some(stack) = child_stack {
            // The child resumes from the syscall instruction with its own user rsp
            *((frame + context::USER_RSP_SLOT * 8) as *mut usize) = stack;
        }
    }
    if let Some(stack) = child_stack {
        task.user_stack = Some(stack);
    }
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

    // copy the parent's open file descriptors now that the child has an id.
    crate::vfs::fdtab::copy_table(cur, id.0);
    // the child inherits the parent's identity and umask.
    crate::cred::fork_creds(cur, id.0);
    // ... and its signal actions / blocked mask / alternate stack.
    crate::sig::fork_state(cur, id.0);

    g.tasks.insert(id, Box::new(task));
    g.queues[0].push(id);
    record_push(b'f', this_cpu(), id, State::Blocked);
    crate::log::kdebug!(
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
    Reaped(TaskId, i32),
    /// live child; caller blocked, will retry after a wake.
    Wait,
    /// WNOHANG: a live child exists but the caller must not be parked.
    StillRunning,
    Err(i64),
}

/// reap cpid when it exits, or block the caller until then.
pub fn waitpid(cpid: usize, no_hang: bool) -> WaitResult {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return WaitResult::Err(crate::abi::errno::EPERM);
    }
    let self_id = TaskId(cur);
    // A child belongs to the creator's whole thread group.
    let self_tgid = TaskId(tgid_of(cur));
    // pid > 0: one child. pid == 0: children in the caller's group. pid == -1
    let signed = cpid as isize;
    let any_child = signed == -1;
    let group_child = if signed == 0 {
        Some(current_pgid())
    } else if signed < -1 {
        Some((-signed) as u32)
    } else {
        None
    };
    let specific = !any_child && group_child.is_none();
    let target = TaskId(cpid);
    let matches = |tid: &TaskId, t: &crate::task::Task| {
        if t.parent != Some(self_tgid) {
            return false;
        }
        if any_child {
            true
        } else if let Some(pg) = group_child {
            t.pgid == pg
        } else {
            *tid == target
        }
    };

    let mut g = SCHED.lock();
    if specific {
        if let Some(&(owner, status, _, _)) = g.zombies.get(&target) {
            if owner == self_tgid {
                g.zombies.remove(&target);
                return WaitResult::Reaped(target, status);
            }
            return WaitResult::Err(crate::abi::errno::ECHILD);
        }
        let wants_child = g
            .tasks
            .get(&target)
            .map(|t| t.parent == Some(self_tgid))
            .unwrap_or(false);
        if !wants_child {
            // POSIX/Linux waitpid reports ECHILD for any pid that is not a
            // child of the caller (including one already reaped), never ESRCH.
            return WaitResult::Err(crate::abi::errno::ECHILD);
        }
    }

    // reap an existing zombie before blocking for any/group child.
    if !specific {
        let zombie = g
            .zombies
            .iter()
            .find(|(_, &(owner, _, zpgid, _))| {
                owner == self_tgid && (any_child || group_child == Some(zpgid))
            })
            .map(|(&tid, &(_, status, _, _))| (tid, status));
        if let Some((tid, status)) = zombie {
            g.zombies.remove(&tid);
            return WaitResult::Reaped(tid, status);
        }
    }
    let child = g
        .tasks
        .iter()
        .find_map(|(&tid, t)| matches(&tid, t).then_some(tid));

    let Some(child) = child else {
        return WaitResult::Err(crate::abi::errno::ECHILD);
    };
    // A live child with WNOHANG is answered immediately; never park.
    if no_hang {
        return WaitResult::StillRunning;
    }
    let parked_on = if specific {
        child
    } else {
        TaskId(usize::MAX)
    };
    g.tasks.get_mut(&self_id).expect("unknown task").state = State::Blocked;
    // a task can have only one active wait entry.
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
        // no runnable task yet; wait for an interrupt before retrying.
        halt_once();
    }
    // consume a wake that arrived before the task could park.
    restore_after_direct_halt(self_id.0, true, false);
    WaitResult::Wait
}

/// Outcome of one `waitid` step.
pub enum WaitIdResult {
    Event { pid: usize, uid: u32, status: i32 },
    StillRunning,
    Wait,
    Err(i64),
}

/// waitid(2): wait for a child state change selected by `which`/`id`/`options`.
/// Returns the event fields and reaps the zombie unless WNOWAIT was set.
pub fn waitid(which: u64, id: usize, options: u64) -> WaitIdResult {
    const P_ALL: u64 = 0;
    const P_PID: u64 = 1;
    const P_PGID: u64 = 2;
    const WNOHANG: u64 = 1;
    const WEXITED: u64 = 4;
    const WNOWAIT: u64 = 0x0100_0000;

    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return WaitIdResult::Err(crate::abi::errno::EPERM);
    }
    let self_id = TaskId(cur);
    let self_tgid = TaskId(tgid_of(cur));
    let w_exited = options & WEXITED != 0;
    let any = which == P_ALL;
    let pid_filter = if which == P_PID { Some(TaskId(id)) } else { None };
    let pgid_filter = if which == P_PGID {
        Some(if id == 0 { current_pgid() } else { id as u32 })
    } else {
        None
    };
    let matches_live = |tid: &TaskId, t: &Task| -> bool {
        if t.parent != Some(self_tgid) {
            return false;
        }
        if any {
            true
        } else if let Some(target) = pid_filter {
            *tid == target
        } else if let Some(pg) = pgid_filter {
            t.pgid == pg
        } else {
            false
        }
    };

    let mut g = SCHED.lock();
    let zombie = if w_exited {
        g.zombies
            .iter()
            .find(|(&tid, &(owner, _, zpgid, _))| {
                owner == self_tgid
                    && if any {
                        true
                    } else if let Some(target) = pid_filter {
                        tid == target
                    } else if let Some(pg) = pgid_filter {
                        zpgid == pg
                    } else {
                        false
                    }
            })
            .map(|(&tid, &(_, status, _, uid))| (tid, uid, status))
    } else {
        None
    };
    if let Some((tid, uid, status)) = zombie {
        if options & WNOWAIT == 0 {
            g.zombies.remove(&tid);
        }
        return WaitIdResult::Event {
            pid: tid.0,
            uid,
            status,
        };
    }

    let child = g
        .tasks
        .iter()
        .find_map(|(&tid, t)| matches_live(&tid, t).then_some(tid));
    let Some(child) = child else {
        return WaitIdResult::Err(crate::abi::errno::ECHILD);
    };
    if options & WNOHANG != 0 {
        return WaitIdResult::StillRunning;
    }
    let parked_on = if pid_filter.is_some() { child } else { TaskId(usize::MAX) };
    g.tasks.get_mut(&self_id).expect("unknown task").state = State::Blocked;
    g.waiters.retain(|&(w, _)| w != self_id);
    g.waiters.push((self_id, parked_on));
    drop(g);
    if let Some(n) = pick_next() {
        do_switch(n);
    } else {
        halt_once();
    }
    restore_after_direct_halt(self_id.0, true, false);
    WaitIdResult::Wait
}

fn with_program_name(name: &str, args: Vec<String>) -> Vec<String> {
    if args.is_empty() {
        alloc::vec![String::from(name)]
    } else {
        args
    }
}

/// replace the calling process with image, keeping its environment.
pub fn exec_path(image: Vec<u8>, args: Vec<String>, name: &str) -> Result<(), i64> {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return Err(crate::abi::errno::EPERM);
    }
    let args = with_program_name(name, args);
    let env = task_env(cur);
    let cwd = current_visible_cwd();
    let env = if env.is_empty() {
        crate::user::default_env(&cwd)
    } else {
        env
    };
    let loaded = {
        let c = crate::cred::current();
        crate::user::build_image_bytes(&image, name, &args, &env, [c.uid, c.euid, c.gid, c.egid])?
    };
    exec_finish(cur, loaded, args, env, name, name, None)
}

/// replace the calling process with image and the supplied environment.
pub fn exec_path_with_env(
    image: Vec<u8>,
    args: Vec<String>,
    name: &str,
    exe: &str,
    env: Vec<String>,
    setid: Option<(u32, u32, u32)>,
) -> Result<(), i64> {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return Err(crate::abi::errno::EPERM);
    }
    let args = with_program_name(name, args);
    let cwd = current_visible_cwd();
    let env = if env.is_empty() {
        crate::user::default_env(&cwd)
    } else {
        env
    };
    let loaded = {
        // the auxv is built before the switch, so apply the file's set-id bits to a copy.
        let mut c = crate::cred::current();
        if let Some((uid, gid, mode)) = setid {
            c.exec_setid(uid, gid, mode & driver_common::S_ISUID != 0, mode & driver_common::S_ISGID != 0);
        }
        crate::user::build_image_bytes(&image, name, &args, &env, [c.uid, c.euid, c.gid, c.egid])?
    };
    exec_finish(cur, loaded, args, env, name, exe, setid)
}

/// install a loaded image and enter it in ring 3.
fn exec_finish(
    cur: usize,
    loaded: crate::elf::Loaded,
    args: Vec<String>,
    env: Vec<String>,
    name: &str,
    exe: &str,
    setid: Option<(u32, u32, u32)>,
) -> Result<(), i64> {
    let (cr3, entry, rsp) = (loaded.cr3, loaded.entry, loaded.rsp);
    // the new image starts with a clean signal state.
    crate::sig::exec_reset(cur);
    // exec disarms interval timers (see setitimer(2)), unlike fork
    crate::itimer::clear(cur);
    crate::vfs::fdtab::close_cloexec(cur);
    // execve(2): honour setuid/setgid bits on binaries, and reset saved ids.
    let _ = crate::cred::update(cur, |c| {
        if let Some((uid, gid, mode)) = setid {
            c.exec_setid(
                uid,
                gid,
                mode & driver_common::S_ISUID != 0,
                mode & driver_common::S_ISGID != 0,
            );
        } else {
            c.exec_setid(c.euid, c.egid, false, false);
        }
        Ok(())
    });

    // swap the task's image state; capture the old address space for teardown.
    let (old_root, new_saved) = {
        let mut g = SCHED.lock();
        let t = g.tasks.get_mut(&TaskId(cur)).expect("unknown running task");
        let old = t.as_root;
        // frame staged onto the new image's stack once and for all
        let new_saved =
            context::initial_user_saved_rsp(t.kstack_top(), entry, rsp, loaded.fs_base);
        t.as_root = Some(cr3);
        // like linux: the old image's CLEARTID address means nothing in the new one.
        t.clear_child_tid = None;
        // the thread pointer belongs to the new image's thread block.
        t.fs_base = loaded.fs_base;
        t.linux_abi = loaded.linux_abi;
        t.brk_start = loaded.brk_start;
        t.brk_end = loaded.brk_start;
        // the new image replaces the old address space's break.
        init_brk(cr3, loaded.brk_start);
        // the exec'd image gets the new argv; cwd and envp carry across.
        t.args = args;
        // the task now runs the new image: log lines and well-known names answer with it
        t.name = String::from(name);
        t.exe = String::from(exe);
        if !env.is_empty() {
            t.env = env;
        }
        t.user = Some(crate::task::UserState {
            entry,
            stack_top: rsp,
        });
        t.saved_rsp.store(new_saved, Ordering::Release);
        t.started = false;
        (old, new_saved)
    };

    let ktop = current_kstack_top();
    if let Some(old) = old_root {
        if old != cr3 {
            // a sibling thread of this process may still be running on the old space
            crate::memory::user_map::destroy_user_as_deferred_root(old);
        }
    }

    // from here the old image can never run again: re-point the tss, switch page tables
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

/// the current thread's working directory, normalized absolute.
pub fn current_cwd() -> String {
    let cur = current_raw();
    SCHED
        .lock()
        .tasks
        .get(&TaskId(cur))
        .map(|t| t.cwd.clone())
        .unwrap_or_else(|| alloc::string::String::from("/"))
}

/// the current thread's filesystem root, normalized absolute.
pub fn current_root() -> String {
    let cur = current_raw();
    SCHED
        .lock()
        .tasks
        .get(&TaskId(cur))
        .map(|t| t.root.clone())
        .unwrap_or_else(|| alloc::string::String::from("/"))
}

/// the current thread's cwd as the task sees it through its root.
pub fn current_visible_cwd() -> String {
    let root = current_root();
    let cwd = current_cwd();
    if root == "/" {
        return cwd;
    }
    if cwd == root {
        return alloc::string::String::from("/");
    }
    match cwd.strip_prefix(&root) {
        Some(rest) if rest.starts_with('/') => alloc::string::String::from(rest),
        _ => alloc::string::String::from("/"),
    }
}

/// executable path of task `task`, as an absolute path in the global namespace.
pub fn task_exe(task: usize) -> Option<String> {
    SCHED
        .lock()
        .tasks
        .get(&TaskId(task))
        .map(|t| t.exe.clone())
        .filter(|exe| !exe.is_empty())
}

/// filesystem root of task `task`.
pub fn task_root(task: usize) -> String {
    SCHED
        .lock()
        .tasks
        .get(&TaskId(task))
        .map(|t| t.root.clone())
        .unwrap_or_else(|| alloc::string::String::from("/"))
}

/// set the current thread's filesystem root.
pub fn set_current_root(root: String) {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return;
    }
    if let Some(task) = SCHED.lock().tasks.get_mut(&TaskId(cur)) {
        task.root = root;
    }
}

/// argv of kernel task `task`.
pub fn task_args(task: usize) -> alloc::vec::Vec<String> {
    SCHED
        .lock()
        .tasks
        .get(&TaskId(task))
        .map(|t| t.args.clone())
        .unwrap_or_default()
}

/// envp of kernel task `task`.
pub fn task_env(task: usize) -> alloc::vec::Vec<String> {
    SCHED
        .lock()
        .tasks
        .get(&TaskId(task))
        .map(|t| t.env.clone())
        .unwrap_or_default()
}

/// Summary used to generate `/proc/<pid>` entries.
pub struct ProcTaskInfo {
    pub pid: usize,
    pub tgid: usize,
    pub name: String,
    pub state: &'static str,
    pub ppid: i64,
    pub pgid: u32,
    pub sid: u32,
    pub kthread: bool,
}

/// Look up a task's `/proc/<pid>` metadata.
pub fn proc_task_info(pid: usize) -> Option<ProcTaskInfo> {
    let g = SCHED.lock();
    let t = g.tasks.get(&TaskId(pid))?;
    let state = match t.state {
        State::Running | State::Ready => "R",
        State::Blocked => "S",
    };
    Some(ProcTaskInfo {
        pid: t.id.0,
        tgid: t.tgid,
        name: t.name.clone(),
        state,
        ppid: t.parent.map_or(0, |p| p.0 as i64),
        pgid: t.pgid,
        sid: t.sid,
        kthread: t.as_root.is_none(),
    })
}

/// All live task ids, for `/proc` and cgroup listings.
pub fn proc_task_pids() -> Vec<usize> {
    SCHED.lock().tasks.keys().map(|id| id.0).collect()
}

/// cwd of kernel task `task`.
pub fn task_cwd(task: usize) -> String {
    SCHED
        .lock()
        .tasks
        .get(&TaskId(task))
        .map(|t| t.cwd.clone())
        .unwrap_or_else(|| alloc::string::String::from("/"))
}

/// the calling process's env, for get_env and seeding a newborn.
pub fn current_env() -> alloc::vec::Vec<String> {
    let cur = current_raw();
    if cur == SCHEDULER_ID {
        return alloc::vec::Vec::new();
    }
    task_env(cur)
}

// process groups and sessions

/// the calling process's group id; equals its pid when it leads the group.
pub fn current_pgid() -> u32 {
    let cur = current_raw();
    SCHED
        .lock()
        .tasks
        .get(&TaskId(cur))
        .map(|t| t.pgid)
        .unwrap_or(0)
}

/// (sid, pgid, session-leader) of task id.
pub fn task_session_info(id: usize) -> Option<(u32, u32, bool)> {
    let g = SCHED.lock();
    let t = g.tasks.get(&TaskId(id))?;
    Some((t.sid, t.pgid, t.session_leader))
}

/// the calling process's session id.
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
    pub pgid: u32,
    pub sid: u32,
}

/// group and session of kernel task `task`.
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

/// move target into process group pgid.
pub fn setpgid(target: usize, pgid: u32) -> bool {
    let cur = current_raw();
    if cur == SCHEDULER_ID || target == SCHEDULER_ID {
        return false;
    }
    let tgid = tgid_of(cur);
    let mut g = SCHED.lock();
    let (t_sid, t_pgid) = match g.tasks.get(&TaskId(target)) {
        Some(t) => (t.sid, t.pgid),
        None => return false,
    };
    // only the process itself or its parent may move it.
    if target != cur {
        let parent = g
            .tasks
            .get(&TaskId(target))
            .map(|p| p.parent == Some(TaskId(tgid)))
            .unwrap_or(false);
        if !parent {
            return false;
        }
    }
    // the destination group must be in the target's session.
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

    // posix: a group leader may not be moved into another group.
    if target != cur && t_pgid == target as u32 {
        return false;
    }

    if let Some(t) = g.tasks.get_mut(&TaskId(target)) {
        t.pgid = pgid;
        // not touching session_leader.
        let _ = t_pgid;
    }
    true
}

/// setsid: new session with the calling process as its leader.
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
    // posix: a group leader may not call setsid.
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

/// nice value of live task `id`.
pub fn task_nice(id: usize) -> Option<i32> {
    SCHED.lock().tasks.get(&TaskId(id)).map(|t| t.nice)
}

/// update nice value of live task `id`; false if it has exited.
pub fn set_task_nice(id: usize, nice: i32) -> bool {
    match SCHED.lock().tasks.get_mut(&TaskId(id)) {
        Some(t) => {
            t.nice = nice;
            true
        }
        None => false,
    }
}

/// task ids belonging to process group pgid.
pub fn tasks_in_group(pgid: u32) -> alloc::vec::Vec<usize> {
    SCHED
        .lock()
        .tasks
        .values()
        .filter(|t| t.pgid == pgid)
        .map(|t| t.id.0)
        .collect()
}

/// does any process in pgid still exist?
pub fn group_alive(pgid: u32) -> bool {
    if pgid == 0 {
        return false;
    }
    SCHED.lock().tasks.values().any(|t| t.pgid == pgid)
}

/// set the current thread's cwd. the caller passes an absolute, already normalized path
pub fn set_current_cwd(cwd: String) {
    let cur = current_raw();
    SCHED
        .lock()
        .tasks
        .get_mut(&TaskId(cur))
        .expect("unknown running task")
        .cwd = cwd;
}
