// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! signalfd: signals as a readable file

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::Spinlock;
use crate::task::TaskId;
use driver_common::{FsError, NodeKind, POLLIN, Vnode, VnodeRef};

/// `struct signalfd_siginfo` is 128 bytes on x86-64.
pub const SIGINFO_SIZE: usize = 128;

/// linux silently drops these from the accepted mask: they cannot be blocked
const UNBLOCKABLE: u64 = (1 << 8) | (1 << 18); // SIGKILL, SIGSTOP

struct State {
    mask: Spinlock<u64>,
    pollers: Spinlock<VecDeque<TaskId>>,
}

struct SignalfdNode {
    id: u64,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1 << 48);
static STATES: Spinlock<BTreeMap<u64, Arc<State>>> = Spinlock::new(BTreeMap::new());

/// create a signalfd accepting `mask`.
///
/// Like Linux, the descriptor carries only the mask: reads and polls inspect
/// the signal state of the calling task, so a signalfd inherited across fork
/// observes the child's signals.
pub fn create(mask: u64) -> VnodeRef {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let state = Arc::new(State {
        mask: Spinlock::new(sanitize_mask(mask)),
        pollers: Spinlock::new(VecDeque::new()),
    });
    STATES.lock().insert(id, state);
    Arc::new(SignalfdNode { id })
}

/// the state behind a [`Vnode::special_id`].
pub fn state(id: u64) -> Option<Arc<State>> {
    STATES.lock().get(&id).cloned()
}

/// linux's accepted mask: only valid signal numbers, minus the two signals that cannot be blocked.
pub fn sanitize_mask(mask: u64) -> u64 {
    (mask & crate::sig::VALID_MASK) & !UNBLOCKABLE
}

/// replace the accepted mask of an existing signalfd.
pub fn set_mask(id: u64, mask: u64) -> bool {
    match state(id) {
        Some(state) => {
            *state.mask.lock() = sanitize_mask(mask);
            true
        }
        None => false,
    }
}

/// a signal was queued for `task`
pub fn notify(task: usize, sig: u32) {
    if sig == 0 || sig > 64 {
        return;
    }
    let bit = 1u64 << (sig - 1);
    let target = TaskId(task);
    let mut woken = Vec::new();
    {
        let states = STATES.lock();
        for state in states.values() {
            if *state.mask.lock() & bit == 0 {
                continue;
            }
            let mut pollers = state.pollers.lock();
            let mut keep = VecDeque::new();
            while let Some(poller) = pollers.pop_front() {
                if poller == target {
                    woken.push(poller);
                } else {
                    keep.push_back(poller);
                }
            }
            *pollers = keep;
        }
    }
    for task in woken {
        crate::task::sched::wake(task);
    }
}

impl Vnode for SignalfdNode {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn pollable(&self) -> bool {
        true
    }

    fn special_id(&self) -> Option<u64> {
        Some(self.id)
    }

    fn waits_in_io(&self) -> bool {
        // the wait belongs to `fdtab::read`; a read with nothing pending reports EAGAIN
        false
    }

    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        if buf.len() < SIGINFO_SIZE {
            return Err(FsError::Invalid);
        }
        let state = state(self.id).ok_or(FsError::BadDescriptor)?;
        let task = crate::task::sched::current_task_id().ok_or(FsError::WouldBlock)?;
        let mask = *state.mask.lock();
        let pending = crate::sig::pending(task.0) & mask;
        if pending == 0 {
            return Err(FsError::WouldBlock);
        }
        let signo = pending.trailing_zeros() + 1;
        let sender = crate::sig::take_signal(task.0, signo).ok_or(FsError::WouldBlock)?;

        let mut info = [0u8; SIGINFO_SIZE];
        info[0..4].copy_from_slice(&signo.to_le_bytes());
        // ssi_pid (offset 12), ssi_uid (16): the sender as linux reports.
        info[12..16].copy_from_slice(&sender.to_le_bytes());
        buf[..SIGINFO_SIZE].copy_from_slice(&info);
        Ok(SIGINFO_SIZE)
    }

    fn readable_now(&self) -> bool {
        let Some(task) = crate::task::sched::current_task_id() else {
            return false;
        };
        match state(self.id) {
            Some(state) => {
                let mask = *state.mask.lock();
                crate::sig::pending(task.0) & mask != 0
            }
            None => false,
        }
    }

    fn poll_events(&self, _interest: u16) -> u16 {
        if self.readable_now() {
            POLLIN
        } else {
            0
        }
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        if interest & POLLIN == 0 {
            return true;
        }
        let Some(state) = state(self.id) else {
            return true;
        };
        if crate::sig::pending(task) & *state.mask.lock() != 0 {
            return true;
        }
        let cur = TaskId(task);
        let mut pollers = state.pollers.lock();
        if !pollers.contains(&cur) {
            pollers.push_back(cur);
        }
        false
    }

    fn poll_cancel(&self, task: usize) {
        if let Some(state) = state(self.id) {
            state.pollers.lock().retain(|t| *t != TaskId(task));
        }
    }
}

impl Drop for SignalfdNode {
    fn drop(&mut self) {
        STATES.lock().remove(&self.id);
    }
}
