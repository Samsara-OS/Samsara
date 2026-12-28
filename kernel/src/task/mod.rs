// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Threads: control blocks, scheduling states and per-thread stacks.

pub mod context;
pub mod sched;

use alloc::boxed::Box;
use alloc::string::String;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize};
use alloc::vec;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TaskId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// running on a cpu.
    Running,
    /// queued, waiting for a cpu.
    Ready,
    /// waiting on io or a deadline; not scheduled until woken.
    Blocked,
}

/// Size of each thread's dedicated kernel stack.
pub const KSTACK_SIZE: usize = 32 * 1024;

/// A clean FXSAVE image: MXCSR at offset 24 with all exceptions masked, x87 control word at offset 0.
fn clean_fpu() -> Box<[u8; 512]> {
    let mut b = Box::new([0u8; 512]);
    b[0..2].copy_from_slice(&0x037fu16.to_ne_bytes()); // x87 control word
    b[24..28].copy_from_slice(&0x1f80u32.to_ne_bytes()); // MXCSR
    b
}

pub struct Task {
    pub id: TaskId,
    /// thread-group id: the process id shared by every thread of a process.
    pub tgid: usize,
    pub name: String,
    pub state: State,
    /// set when wake runs before the target has parked; consumed at park time.
    pub wake_pending: bool,
    /// true once the task's saved context is complete and publishable.
    pub parked: bool,
    /// mlfq priority level this thread queues at (0 = highest).
    pub level: usize,
    /// Linux nice value, one per thread (-20..=19).
    pub nice: i32,
    /// ticks used of the current time slice.
    pub slice_used: usize,
    /// tick the thread was last enqueued, for aging.
    pub enqueued_at: u64,
    pub kstack: Box<[u8]>,
    /// rsp to resume at on the next switch, into kstack.
    pub saved_rsp: AtomicUsize,
    #[allow(dead_code)]
    /// entry fn for kernel threads; the staged frame carries it to the trampoline now.
    pub entry: Option<(fn(usize), usize)>,
    /// true once saved_rsp is a live context, not a fabricated first-run frame.
    pub started: bool,
    /// cpu this thread last ran
    pub last_cpu: usize,
    /// cpu currently executing this task, protected by the scheduler lock.
    pub on_cpu: Option<usize>,
    /// XMM/x87 state (FXSAVE image, 512 bytes) saved across context switches.
    pub fpu: Box<[u8; 512]>,
    /// cr3 of a user thread's address space.
    pub as_root: Option<usize>,
    /// the thread's ia32_fs_base, switched on every context switch.
    pub fs_base: usize,
    /// syscall-number personality selected by the loaded executable.
    pub linux_abi: bool,
    /// initial and current Linux `brk` addresses.
    pub brk_start: usize,
    pub brk_end: usize,

    /// clone(2) child's stack, when given one.
    pub user_stack: Option<usize>,

    /// clone(CLONE_CHILD_CLEARTID): user word cleared and woken on exit
    pub clear_child_tid: Option<usize>,

    /// set by a kill that found this thread live: exit with this status at the next safe point.
    pub doomed: Option<i32>,
    /// inside `exit_current`, so it no longer counts as a user of shared resources.
    pub exiting: bool,

    /// created by clone(2), not fork.
    pub is_thread: bool,
    /// ring-3 entry point and stack top, user threads only.
    pub user: Option<UserState>,
    /// ipc endpoint the process answers on.
    pub endpoint: crate::ipc::EndpointId,
    /// creator task, if any; waitpid target.
    pub parent: Option<TaskId>,
    /// io port bitmap, bit p = port p allowed for ring-3; rolled into the tss on every context switch.
    pub io_allow: [u8; 128],
    /// argv, fixed at spawn/exec time; fork copies it, exec replaces it.
    pub args: Vec<String>,
    /// envp, staged on the initial user stack.
    pub env: Vec<String>,
    /// cwd, normalized absolute; resolves relative open/stat/chdir paths.
    pub cwd: String,
    /// executable path, absolute in the global namespace; reported by `/proc/<pid>/exe`.
    pub exe: String,
    /// filesystem root, normalized absolute; "/" unless chroot(2) changed it.
    pub root: String,
    /// Process group id.
    pub pgid: u32,
    /// Session id.
    pub sid: u32,
    /// session leader: sid equals its own pid.
    pub session_leader: bool,
    /// last syscall number entered by this task (diagnostics only).
    pub diag_syscall: AtomicU64,
    /// last syscall result recorded on return (diagnostics only).
    pub diag_result: AtomicI64,
    /// whether the last syscall used the Linux ABI (diagnostics only).
    pub diag_linux_abi: AtomicBool,
    /// true while this task is executing inside a syscall (diagnostics only).
    pub diag_in_syscall: AtomicBool,
    /// number of poll/epoll waits entered (diagnostics only).
    pub diag_poll_count: AtomicU64,
    /// descriptor count and timeout of the most recent poll-style wait.
    pub diag_poll_nfds: AtomicU64,
    pub diag_poll_tmo: AtomicI64,
    /// consecutive timer-tick returns from hlt without a wake (lost-wakeup detector).
    pub diag_spurious_halt: AtomicU64,
}

#[derive(Clone, Copy)]
pub struct UserState {
    pub entry: usize,
    pub stack_top: usize,
}

impl Task {
    pub fn new(id: TaskId, name: &str, entry: fn(usize), arg: usize) -> Self {
        let kstack = vec![0u8; KSTACK_SIZE].into_boxed_slice();
        let stack_end = kstack.as_ptr().addr() + KSTACK_SIZE;
        let saved_rsp = context::initial_saved_rsp(stack_end, entry, arg);
        Task {
            id,
            tgid: id.0,
            name: String::from(name),
            state: State::Ready,
            wake_pending: false,
            parked: false,
            level: 0,
            nice: 0,
            slice_used: 0,
            enqueued_at: 0,
            kstack,
            saved_rsp: AtomicUsize::new(saved_rsp),
            fpu: clean_fpu(),
            entry: Some((entry, arg)),
            started: false,
            last_cpu: 0,
            on_cpu: None,
            as_root: None,
            fs_base: 0,
            linux_abi: false,
            brk_start: 0,
            brk_end: 0,
            user_stack: None,
            clear_child_tid: None,
            doomed: None,
            exiting: false,
            is_thread: false,
            user: None,
            endpoint: 0,
            parent: None,
            io_allow: [0xFF; 128],
            args: Vec::new(),
            env: Vec::new(),
            pgid: 0,
            sid: 0,
            session_leader: false,
            cwd: String::from("/"),
            exe: String::new(),
            root: String::from("/"),
            diag_syscall: AtomicU64::new(0),
            diag_result: AtomicI64::new(0),
            diag_linux_abi: AtomicBool::new(false),
            diag_in_syscall: AtomicBool::new(false),
            diag_poll_count: AtomicU64::new(0),
            diag_poll_nfds: AtomicU64::new(0),
            diag_poll_tmo: AtomicI64::new(0),
            diag_spurious_halt: AtomicU64::new(0),
        }
    }

    /// user thread: fresh kernel stack fabricated to drop to ring 3 first run
    pub fn new_user(
        id: TaskId,
        name: &str,
        as_root: usize,
        entry: usize,
        stack_top: usize,
        fs_base: usize,
        linux_abi: bool,
        brk_start: usize,
    ) -> Self {
        let kstack = vec![0u8; KSTACK_SIZE].into_boxed_slice();
        let stack_end = kstack.as_ptr().addr() + KSTACK_SIZE;
        let saved_rsp = context::initial_user_saved_rsp(stack_end, entry, stack_top, fs_base);
        Task {
            id,
            tgid: id.0,
            name: String::from(name),
            state: State::Ready,
            wake_pending: false,
            parked: false,
            level: 0,
            nice: 0,
            slice_used: 0,
            enqueued_at: 0,
            kstack,
            saved_rsp: AtomicUsize::new(saved_rsp),
            fpu: clean_fpu(),
            entry: None,
            started: false,
            last_cpu: 0,
            on_cpu: None,
            as_root: Some(as_root),
            fs_base,
            linux_abi,
            brk_start,
            brk_end: brk_start,
            user_stack: None,
            clear_child_tid: None,
            doomed: None,
            exiting: false,
            is_thread: false,
            user: Some(UserState {
                entry,
                stack_top,
            }),
            endpoint: 0,
            parent: None,
            io_allow: [0xFF; 128],
            args: Vec::new(),
            env: Vec::new(),
            pgid: 0,
            sid: 0,
            session_leader: false,
            cwd: String::from("/"),
            exe: String::new(),
            root: String::from("/"),
            diag_syscall: AtomicU64::new(0),
            diag_result: AtomicI64::new(0),
            diag_linux_abi: AtomicBool::new(false),
            diag_in_syscall: AtomicBool::new(false),
            diag_poll_count: AtomicU64::new(0),
            diag_poll_nfds: AtomicU64::new(0),
            diag_poll_tmo: AtomicI64::new(0),
            diag_spurious_halt: AtomicU64::new(0),
        }
    }

    /// forked user thread: the scheduler stages a copy of the parent's ring-3 syscall frame.
    pub fn new_forked(id: TaskId, name: &str, as_root: usize) -> Self {
        let kstack = vec![0u8; KSTACK_SIZE].into_boxed_slice();
        let stack_end = kstack.as_ptr().addr() + KSTACK_SIZE;
        let saved_rsp = context::initial_fork_saved_rsp(stack_end);
        Task {
            id,
            tgid: id.0,
            name: String::from(name),
            state: State::Ready,
            wake_pending: false,
            parked: false,
            level: 0,
            nice: 0,
            slice_used: 0,
            enqueued_at: 0,
            kstack,
            saved_rsp: AtomicUsize::new(saved_rsp),
            fpu: clean_fpu(),
            entry: None,
            // load-bearing: the fork child resumes straight into its trampoline.
            started: true,
            last_cpu: 0,
            on_cpu: None,
            as_root: Some(as_root),
            fs_base: 0,
            linux_abi: false,
            brk_start: 0,
            brk_end: 0,
            user_stack: None,
            clear_child_tid: None,
            doomed: None,
            exiting: false,
            is_thread: false,
            user: None,
            endpoint: 0,
            parent: None,
            io_allow: [0xFF; 128],
            args: Vec::new(),
            env: Vec::new(),
            pgid: 0,
            sid: 0,
            session_leader: false,
            cwd: String::from("/"),
            exe: String::new(),
            root: String::from("/"),
            diag_syscall: AtomicU64::new(0),
            diag_result: AtomicI64::new(0),
            diag_linux_abi: AtomicBool::new(false),
            diag_in_syscall: AtomicBool::new(false),
            diag_poll_count: AtomicU64::new(0),
            diag_poll_nfds: AtomicU64::new(0),
            diag_poll_tmo: AtomicI64::new(0),
            diag_spurious_halt: AtomicU64::new(0),
        }
    }

    /// kernel stack top, for tss rsp0.
    pub fn kstack_top(&self) -> usize {
        self.kstack.as_ptr().addr() + self.kstack.len()
    }

    /// allow io ports lo..=hi (bitmap bit = allowed).
    pub fn grant_io_ports(&mut self, lo: u16, hi: u16) {
        for p in lo..=hi {
            let b = (p & 7) as u8;
            self.io_allow[(p as usize) >> 3] &= !(1u8 << b);
        }
    }

    pub fn grant_io_port(&mut self, p: u16) {
        self.grant_io_ports(p, p);
    }
}
