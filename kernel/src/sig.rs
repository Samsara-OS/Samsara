// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! signal numbers, per-process signal state and the delivery machinery.

use alloc::collections::BTreeMap;

use crate::sync::Spinlock;
use crate::task::TaskId;

// signal numbers

pub const SIGHUP: u32 = 1;
pub const SIGINT: u32 = 2;
pub const SIGQUIT: u32 = 3;
pub const SIGILL: u32 = 4;
pub const SIGTRAP: u32 = 5;
pub const SIGABRT: u32 = 6;
pub const SIGBUS: u32 = 7;
pub const SIGFPE: u32 = 8;
pub const SIGKILL: u32 = 9;
pub const SIGUSR1: u32 = 10;
pub const SIGSEGV: u32 = 11;
pub const SIGUSR2: u32 = 12;
pub const SIGPIPE: u32 = 13;
pub const SIGALRM: u32 = 14;
pub const SIGTERM: u32 = 15;
pub const SIGSTKFLT: u32 = 16;
pub const SIGCHLD: u32 = 17;
pub const SIGCONT: u32 = 18;
pub const SIGSTOP: u32 = 19;
pub const SIGTSTP: u32 = 20;
pub const SIGTTIN: u32 = 21;
pub const SIGTTOU: u32 = 22;
pub const SIGURG: u32 = 23;
pub const SIGXCPU: u32 = 24;
pub const SIGXFSZ: u32 = 25;
pub const SIGVTALRM: u32 = 26;
pub const SIGPROF: u32 = 27;
pub const SIGWINCH: u32 = 28;
pub const SIGIO: u32 = 29;
pub const SIGPWR: u32 = 30;
pub const SIGSYS: u32 = 31;

pub const SIG_MAX: u32 = 31;

pub const VALID_MASK: u64 = (1u64 << 32) - 2;

const STOP_PENDINGS: u64 =
    (1u64 << SIGSTOP) | (1u64 << SIGTSTP) | (1u64 << SIGTTIN) | (1u64 << SIGTTOU);

// abi structs and constants shared with user space (see `kernel/src/abi/mod.rs`)

pub const SIG_DFL: usize = 0;
pub const SIG_IGN: usize = 1;

pub const SA_ONSTACK: u32 = 1 << 0;
pub const SA_RESTART: u32 = 1 << 1;
pub const SA_NODEFER: u32 = 1 << 2;

pub const SS_ONSTACK: u32 = 1 << 0;
pub const SS_DISABLE: u32 = 1 << 1;
pub const SIGSTKSZ_MIN: usize = 512;
pub const SIGFRAME_TOTAL: usize = 200 + 8;

pub const SIG_BLOCK: u64 = 0;
pub const SIG_UNBLOCK: u64 = 1;
pub const SIG_SETMASK: u64 = 2;

/// a signal action installed by `sigaction`; layout must match the user-side
/// `SigAction`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SigAction {
    pub sa_handler: usize,
    pub sa_flags: u32,
    pub sa_restorer: usize,
    pub sa_mask: u64,
}

const DEFAULT_ACTION: SigAction = SigAction {
    sa_handler: 0,
    sa_flags: 0,
    sa_restorer: 0,
    sa_mask: 0,
};

/// alternate signal stack descriptor (mirrors `StackBuf` in `rt`); offsets
/// are fixed.
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(missing_docs)]
pub struct AltStack {
    pub ss_base: usize,
    pub ss_size: usize,
    pub ss_flags: u32,
}

/// the trap frame the `syscall` stub builds on the kernel stack; offsets are
/// fixed.
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(missing_docs)]
pub struct TrapFrame {
    pub rax: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub rbx: u64,
    pub rbp: u64,
    pub nr: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

const TRAP_FRAME_SIZE: usize = core::mem::size_of::<TrapFrame>();

const SIGFRAME_MAGIC: u64 = u64::from_le_bytes(*b"SAMS_SIG");

/// one delivered signal's saved state, written to the recipient's stack.
#[repr(C)]
#[derive(Clone, Copy)]
struct SigFrame {
    magic: u64,
    flags: u64,
    mask: u64,
    sig: u32,
    pad: u32,
    ucontext: [u8; TRAP_FRAME_SIZE],
}

const _: () = assert!(
    core::mem::size_of::<SigFrame>() == 8 + 8 + 8 + 4 + 4 + 160,
    "SigFrame layout changed; delivery offsets depend on it"
);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Disposition {
    Default,
    Ignore,
    Handler(usize),
    Stop,
}

fn default_continues(sig: u32) -> bool {
    matches!(
        sig,
        SIGCHLD | SIGCONT | SIGSTOP | SIGTSTP | SIGTTIN | SIGTTOU | SIGURG | SIGWINCH
    )
}

fn disposition(st: &SigState, sig: u32) -> Disposition {
    if sig == SIGKILL {
        return Disposition::Default;
    }
    if sig == SIGSTOP {
        return Disposition::Stop;
    }
    match st.actions[sig as usize].sa_handler {
        SIG_DFL => {
            if default_continues(sig) {
                Disposition::Ignore
            } else {
                Disposition::Default
            }
        }
        SIG_IGN => Disposition::Ignore,
        h => Disposition::Handler(h),
    }
}

// per-process signal state

#[derive(Clone)]
struct SigState {
    actions: [SigAction; 32],
    pending: u64,
    /// pid of the last sender for each pending signal, as signalfd's
    /// `ssi_pid` reports it.
    senders: [u32; 32],
    blocked: u64,
    deferred: u64,
    alt_stack: Option<AltStack>,
    frame_base: Option<usize>,
    suspended: bool,
    suspend_prev: u64,
}

fn default_state() -> SigState {
    SigState {
        actions: [DEFAULT_ACTION; 32],
        pending: 0,
        senders: [0; 32],
        blocked: 0,
        deferred: 0,
        alt_stack: None,
        frame_base: None,
        suspended: false,
        suspend_prev: 0,
    }
}

static STATES: Spinlock<BTreeMap<usize, SigState>> = Spinlock::new(BTreeMap::new());

fn actionable(st: &SigState) -> u64 {
    let candidates = st.pending & !st.blocked & !st.deferred;
    let mut out = 0u64;
    let mut c = candidates;
    while c != 0 {
        let b = c & c.wrapping_neg();
        let sig = b.trailing_zeros() as u32;
        if sig > 0
            && sig <= SIG_MAX
            && !matches!(disposition(st, sig), Disposition::Ignore | Disposition::Stop)
        {
            out |= b;
        }
        c &= !b;
    }
    out
}

#[allow(clippy::needless_returns)]
pub fn deliverable_set() -> u64 {
    let id = match crate::task::sched::current_task_id() {
        Some(t) => t.0,
        None => return 0,
    };
    STATES
        .lock()
        .get(&id)
        .map(actionable)
        .unwrap_or_default()
}

pub fn deliverable_now() -> bool {
    deliverable_set() != 0
}

pub fn should_restart() -> bool {
    let id = match crate::task::sched::current_task_id() {
        Some(t) => t.0,
        None => return false,
    };
    let d = deliverable_set();
    if d == 0 {
        return false;
    }
    let st = match STATES.lock().get(&id) {
        Some(st) => st.clone(),
        None => return false,
    };
    let mut c = d;
    while c != 0 {
        let b = c & c.wrapping_neg();
        let sig = b.trailing_zeros() as u32;
        let a = st.actions[sig as usize];
        if a.sa_handler <= 1 || (a.sa_flags & SA_RESTART) == 0 {
            return false;
        }
        c &= !b;
    }
    true
}

pub fn defer_pending() {
    let id = match crate::task::sched::current_task_id() {
        Some(t) => t.0,
        None => return,
    };
    let d = deliverable_set();
    if d != 0 {
        if let Some(st) = STATES.lock().get_mut(&id) {
            st.deferred |= d;
        }
    }
}

// lifecycle

pub fn seed(task: usize) {
    STATES.lock().insert(task, default_state());
}

pub fn fork_state(src: usize, dst: usize) {
    let mut s = STATES.lock();
    let mut st = s.get(&src).cloned().unwrap_or_else(default_state);
    st.pending = 0;
    st.senders = [0; 32];
    st.deferred = 0;
    st.frame_base = None;
    st.suspended = false;
    st.suspend_prev = 0;
    s.insert(dst, st);
}

pub fn exec_reset(task: usize) {
    if let Some(st) = STATES.lock().get_mut(&task) {
        st.actions = [DEFAULT_ACTION; 32];
        st.pending = 0;
        st.senders = [0; 32];
        st.blocked = 0;
        st.deferred = 0;
        st.alt_stack = None;
        st.frame_base = None;
        st.suspended = false;
    }
}

pub fn drop_state(task: usize) {
    STATES.lock().remove(&task);
}

// `kill`, `sigaction`, `sigprocmask`, `sigsuspend`, `sigaltstack`, `sigreturn`

pub fn kill(pid: u64, sig: u32) -> i64 {
    if sig > SIG_MAX {
        return crate::abi::errno::EINVAL;
    }
    let sender = match crate::task::sched::current_task_id() {
        Some(t) => t.0,
        None => return crate::abi::errno::EPERM,
    };

    // A zero or negative pid addresses a process group, not one task.
    // Shells and job control use this for Ctrl-C and SIGTERM forwarding.
    let signed = pid as i64;
    if signed == 0 || signed < -1 {
        let pgid = if signed == 0 {
            crate::task::sched::current_pgid()
        } else {
            (-signed) as u32
        };
        let members = crate::task::sched::tasks_in_group(pgid);
        if members.is_empty() {
            return crate::abi::errno::ESRCH;
        }
        let mut delivered = 0;
        for member in members {
            if kill(member as u64, sig) == 0 {
                delivered += 1;
            }
        }
        return if delivered > 0 {
            0
        } else {
            crate::abi::errno::ESRCH
        };
    }

    let alive = crate::task::sched::task_alive(pid as usize)
        // The group leader may already have exited while worker threads are
        // still running; its pid (the tgid) must stay a valid signal target.
        || !crate::task::sched::thread_group(pid as usize).is_empty();
    let zombie = crate::task::sched::is_zombie(pid as usize);
    if !alive && !zombie {
        return crate::abi::errno::ESRCH;
    }

    // permission gate. zombies retain no credential state, so (documented
    // simplification) signaling one succeeds as long as it exists.
    if alive {
        let sender_cred = crate::cred::get(sender);
        let target_cred = crate::cred::get(pid as usize);
        if !crate::cred::may_signal(&sender_cred, target_cred.uid, target_cred.suid) {
            return crate::abi::errno::EPERM;
        }
    }

    if sig == 0 || zombie {
        return 0;
    }

    let (wake, kill_now) = queue(pid as usize, sig, sender as u32);
    if kill_now {
        // wait(2) signal status: the signal number lives in the low 7 bits.
        let status = sig as i32;
        // An unhandled fatal signal is process-directed: it takes down the
        // entire thread group, not just the tid that happened to be named.
        if crate::task::sched::tgid_of(pid as usize)
            == crate::task::sched::tgid_of(sender)
        {
            crate::task::sched::exit_group(status)
        }
        let tgid = crate::task::sched::tgid_of(pid as usize);
        crate::task::sched::terminate_group(tgid, status);
        crate::log::kinfo!(
            "sig: pid {} (group {}) terminated by kill({}, {})",
            pid,
            tgid,
            pid,
            sig
        );
        return 0;
    }
    if wake {
        crate::task::sched::wake(TaskId(pid as usize));
    }
    0
}

/// queue `sig` for `pid`, returning `(needs_wake, fatal_now)`.
fn queue(pid: usize, sig: u32, sender: u32) -> (bool, bool) {
    let mut kill_now = false;
    let mut wake = false;
    let mut queued = false;
    {
        let mut map = STATES.lock();
        let st = map.entry(pid).or_insert_with(default_state);
        let bit = 1u64 << sig;
        st.pending |= bit;
        st.senders[sig as usize] = sender;
        if sig == SIGCONT {
            // a continue clears the (dropped) stop pendings.
            st.pending &= !STOP_PENDINGS;
        }
        let disp = disposition(st, sig);
        if disp == Disposition::Stop {
            // accepted-and-dropped: never even stays pending.
            st.pending &= !bit;
        } else if disp == Disposition::Ignore {
            // An explicit SIG_IGN discards the signal outright.  A signal
            // whose *default* action is ignore (SIGCHLD and friends) is
            // still queued while it is blocked, so a signalfd can read it.
            let explicit_ignore = st.actions[sig as usize].sa_handler == SIG_IGN;
            let blocked = (st.blocked & bit) != 0;
            if explicit_ignore || !blocked {
                st.pending &= !bit;
            }
        }
        // immediate termination only when the signal is unblocked *and* has
        // no handler: a blocked or caught signal must pend until it is due.
        let deliverable = (st.blocked & bit) == 0;
        kill_now = deliverable && disp == Disposition::Default;
        wake = actionable(st) != 0;
        queued = (st.pending & bit) != 0;
    }
    if queued {
        crate::signalfd::notify(pid, sig);
    }
    (wake, kill_now)
}

/// queue a kernel-originated signal: no sender, no permission check. the
/// target picks it up on its next return to user mode, which applies the
/// handler or the default action.
pub fn raise_kernel(pid: usize, sig: u32) {
    if sig == 0 || sig > SIG_MAX || !crate::task::sched::task_alive(pid) {
        return;
    }
    let (wake, _) = queue(pid, sig, 0);
    if wake {
        crate::task::sched::wake(TaskId(pid));
    }
}

/// the pending mask a signalfd may read (still only valid signals).
pub fn pending(task: usize) -> u64 {
    STATES
        .lock()
        .get(&task)
        .map(|s| s.pending & VALID_MASK)
        .unwrap_or(0)
}

/// consume one pending occurrence of `sig` for a signalfd read, returning
/// the pid of the last sender.
pub fn take_signal(task: usize, sig: u32) -> Option<u32> {
    if sig == 0 || sig > 31 {
        return None;
    }
    let mut s = STATES.lock();
    let st = s.get_mut(&task)?;
    let bit = 1u64 << sig;
    if st.pending & bit == 0 {
        return None;
    }
    st.pending &= !bit;
    st.deferred &= !bit;
    Some(st.senders[sig as usize])
}

/// a child of `parent` has exited: queue the default-ignore SIGCHLD so a
/// blocked signalfd/wait loop can observe it, exactly as linux does.
pub fn child_exit(parent: usize, child: usize) {
    let bit = 1u64 << SIGCHLD;
    let mut queued = false;
    let mut wake = false;
    {
        let mut s = STATES.lock();
        let st = s.entry(parent).or_insert_with(default_state);
        if st.actions[SIGCHLD as usize].sa_handler == SIG_IGN {
            return;
        }
        st.pending |= bit;
        st.senders[SIGCHLD as usize] = child as u32;
        let blocked = (st.blocked & bit) != 0;
        if !blocked && matches!(disposition(st, SIGCHLD), Disposition::Ignore) {
            st.pending &= !bit;
        }
        queued = (st.pending & bit) != 0;
        wake = actionable(st) != 0;
    }
    if queued {
        crate::signalfd::notify(parent, SIGCHLD);
    }
    if wake {
        crate::task::sched::wake(TaskId(parent));
    }
}

pub fn sigaction(
    task: usize,
    sig: u32,
    act: Option<&SigAction>,
    oldact: Option<&mut SigAction>,
) -> i64 {
    if sig < 1 || sig > SIG_MAX || sig == SIGKILL || sig == SIGSTOP {
        return crate::abi::errno::EINVAL;
    }
    let idx = sig as usize;
    if let Some(old) = oldact {
        let cur = STATES.lock().get(&task).cloned().unwrap_or_else(default_state);
        *old = cur.actions[idx];
    }
    if let Some(a) = act {
        // CLONE_SIGHAND: a disposition installed by one thread is the whole
        // process's.  Updating only the caller left sibling threads running
        // the old handler, including the default action for SIGSEGV.
        let tgid = crate::task::sched::tgid_of(task);
        let mut group = crate::task::sched::thread_group(tgid);
        if !group.iter().any(|t| t.0 == task) {
            group.push(TaskId(task));
        }
        let mut s = STATES.lock();
        for id in group {
            let st = s.entry(id.0).or_insert_with(default_state);
            st.actions[idx] = *a;
            if a.sa_handler == SIG_IGN {
                // posix: ignoring a signal discards its pending occurrences.
                st.pending &= !(1u64 << sig);
            }
        }
    }
    0
}

pub fn sigprocmask(task: usize, how: u64, set: Option<u64>, old: Option<&mut u64>) -> i64 {
    if how > SIG_SETMASK {
        return crate::abi::errno::EINVAL;
    }
    let mut s = STATES.lock();
    let st = s.entry(task).or_insert_with(default_state);
    if let Some(o) = old {
        *o = st.blocked;
    }
    if let Some(v) = set {
        let v = v & VALID_MASK;
        st.blocked = match how {
            SIG_BLOCK => st.blocked | v,
            SIG_UNBLOCK => st.blocked & !v,
            _ => v,
        };
    }
    0
}

pub fn sigpending(task: usize) -> u64 {
    STATES
        .lock()
        .get(&task)
        .map(|s| s.pending & VALID_MASK)
        .unwrap_or(0)
}

pub fn sigsuspend(mask: u64) -> i64 {
    let cur = match crate::task::sched::current_task_id() {
        Some(t) => t.0,
        None => return crate::abi::errno::EPERM,
    };
    {
        let mut s = STATES.lock();
        let st = s.entry(cur).or_insert_with(default_state);
        st.suspend_prev = st.blocked;
        st.blocked = mask & VALID_MASK;
        st.suspended = true;
    }
    loop {
        if deliverable_now() {
            break;
        }
        // parked until `kill` wakes us (a deliverable signal makes a blocked
        // task wakable). re-check after every wake.
        crate::task::sched::block_current();
    }
    {
        let mut s = STATES.lock();
        if let Some(st) = s.get_mut(&cur) {
            st.blocked = st.suspend_prev;
            st.suspended = false;
        }
    }
    crate::abi::errno::EINTR
}

pub fn sigaltstack(task: usize, ss: Option<&AltStack>, old: Option<&mut AltStack>) -> i64 {
    if let Some(o) = old {
        let cur = STATES.lock().get(&task).cloned().unwrap_or_else(default_state);
        *o = cur.alt_stack.unwrap_or(AltStack {
            ss_base: 0,
            ss_size: 0,
            ss_flags: SS_DISABLE,
        });
    }
    if let Some(a) = ss {
        if a.ss_flags & !(SS_DISABLE) != 0 {
            return crate::abi::errno::EINVAL;
        }
        if (a.ss_flags & SS_DISABLE) == 0 && a.ss_size < SIGSTKSZ_MIN {
            return crate::abi::errno::EINVAL;
        }
        let mut s = STATES.lock();
        let st = s.entry(task).or_insert_with(default_state);
        st.alt_stack = if (a.ss_flags & SS_DISABLE) != 0 {
            None
        } else {
            Some(*a)
        };
    }
    0
}

pub fn sigreturn() -> i64 {
    let cur = match crate::task::sched::current_task_id() {
        Some(t) => t.0,
        None => return crate::abi::errno::EPERM,
    };
    let fb = match STATES.lock().get(&cur).and_then(|st| st.frame_base) {
        Some(fb) => fb,
        None => return crate::abi::errno::EINVAL,
    };
    if !region_mapped(fb, core::mem::size_of::<SigFrame>()) {
        return crate::abi::errno::EINVAL;
    }
    let sf = unsafe { (fb as *const SigFrame).read() };
    if sf.magic != SIGFRAME_MAGIC {
        return crate::abi::errno::EINVAL;
    }
    // overwrite the current (trampoline) trap frame with the saved context.
    let kframe =
        crate::task::sched::current_kstack_top() - crate::task::context::SYSCALL_FRAME_SIZE;
    unsafe {
        core::ptr::copy_nonoverlapping(sf.ucontext.as_ptr(), kframe as *mut u8, TRAP_FRAME_SIZE);
    }
    // hand the restored `rax` back to the syscall stub: it stashes the
    // syscall result in the original-rax slot.
    let saved_rax = u64::from_le_bytes(sf.ucontext[..8].try_into().unwrap());
    {
        let mut s = STATES.lock();
        if let Some(st) = s.get_mut(&cur) {
            st.blocked = sf.mask & VALID_MASK;
            st.deferred = 0;
            st.frame_base = None;
            st.suspended = false;
        }
    }
    saved_rax as i64
}

// delivery

fn region_mapped(addr: usize, len: usize) -> bool {
    // Also brings in lazily reserved stack pages: signal delivery writes the
    // frame directly, and a not-present page would fault in ring 0.
    crate::memory::user_map::ensure_user_range(addr, len)
}

fn stack_slot(st: &SigState, frame: &TrapFrame, want_alt: bool) -> Option<(usize, bool)> {
    let try_alt = |st: &SigState| -> Option<usize> {
        let alt = st.alt_stack?;
        if (alt.ss_flags & SS_DISABLE) != 0 || alt.ss_size < SIGFRAME_TOTAL + 8 {
            return None;
        }
        let x = (alt.ss_base + alt.ss_size - SIGFRAME_TOTAL - 8) & !7;
        if region_mapped(x - 8, SIGFRAME_TOTAL) {
            Some(x)
        } else {
            None
        }
    };
    if want_alt {
        if let Some(x) = try_alt(st) {
            return Some((x, true));
        }
    }
    let x = (frame.rsp as usize - SIGFRAME_TOTAL - 8) & !7;
    if region_mapped(x - 8, SIGFRAME_TOTAL) {
        return Some((x, false));
    }
    if let Some(x) = try_alt(st) {
        return Some((x, true));
    }
    None
}

fn deliver(st: &mut SigState, frame: &mut TrapFrame, sig: u32, handler: usize) -> bool {
    let action = st.actions[sig as usize];
    let (fbase, on_alt) = match stack_slot(st, frame, (action.sa_flags & SA_ONSTACK) != 0) {
        Some(v) => v,
        None => {
            crate::log::kwarn!(
                "sig: no stack to deliver sig {} to pid {}",
                sig,
                current_id_msg()
            );
            return false;
        }
    };
    let old_blocked = st.blocked;
    let handler_mask = if (action.sa_flags & SA_NODEFER) != 0 {
        old_blocked
    } else {
        old_blocked | (1u64 << sig)
    };
    st.blocked = handler_mask;
    st.frame_base = Some(fbase);

    // layout is the linux rt_sigframe shape, and the shape is not cosmetic:
    // the rt stub reads these offsets.
    let saved: &[u8] = unsafe { core::slice::from_raw_parts(frame as *const TrapFrame as *const u8, TRAP_FRAME_SIZE) };
    unsafe {
        let f = fbase as *mut SigFrame;
        core::ptr::addr_of_mut!((*f).magic).write(SIGFRAME_MAGIC);
        core::ptr::addr_of_mut!((*f).flags).write(if on_alt { SS_ONSTACK as u64 } else { 0 });
        core::ptr::addr_of_mut!((*f).mask).write(old_blocked);
        core::ptr::addr_of_mut!((*f).sig).write(sig);
        core::ptr::addr_of_mut!((*f).pad).write(0);
        let uc = core::ptr::addr_of_mut!((*f).ucontext) as *mut u8;
        core::ptr::copy_nonoverlapping(saved.as_ptr(), uc, TRAP_FRAME_SIZE);
        *((fbase - 8) as *mut u64) = action.sa_restorer as u64;
    }
    // land in the handler: rdi = signal number, rsp = 8 below the frame with
    // the restorer in the first slot.
    frame.rax = 0;
    frame.rdi = sig as u64;
    frame.rip = handler as u64;
    frame.rsp = (fbase - 8) as u64;
    true
}

fn current_id_msg() -> usize {
    crate::task::sched::current_task_id()
        .map(|t| t.0)
        .unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn samsara_post_syscall(frame: *mut TrapFrame) -> i64 {
    let cur = match crate::task::sched::current_task_id() {
        Some(t) => t.0,
        None => return unsafe { (*frame).rax as i64 },
    };
    let mut st = STATES.lock().get(&cur).cloned().unwrap_or_else(default_state);
    // the interrupted (or completed) syscall is over: "deferred" signals
    // from an SA_RESTART retry are deliverable again.
    st.deferred = 0;

    loop {
        let act = actionable(&st);
        if act == 0 {
            break;
        }
        let sig = act.trailing_zeros() as u32;
        let bit = 1u64 << sig;
        match disposition(&st, sig) {
            Disposition::Default => {
                // fatal default: the whole thread group dies here (never
                // returns).  wait(2) signal status: the signal number lives
                // in the low 7 bits.
                let status = sig as i32;
                crate::log::kinfo!(
                    "sig: pid {} killed by sig {} (status {})",
                    cur,
                    sig,
                    status
                );
                crate::task::sched::exit_group(status)
            }
            Disposition::Ignore | Disposition::Stop => {
                st.pending &= !bit;
            }
            Disposition::Handler(addr) => {
                if st.frame_base.is_some() {
                    // a handler is already in flight: nest nothing; deliver
                    // after its `sigreturn`.
                    break;
                }
                st.pending &= !bit;
                if deliver(&mut st, unsafe { &mut *frame }, sig, addr) {
                    break;
                }
                // no stack: the bit was cleared, so the signal is dropped.
            }
        }
    }

    if let Some(s) = STATES.lock().get_mut(&cur) {
        *s = st;
    }
    unsafe { (*frame).rax as i64 }
}
