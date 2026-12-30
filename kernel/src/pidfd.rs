// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! pidfd: a process handle whose readability signals process exit.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::Spinlock;
use crate::task::TaskId;
use driver_common::{FsError, NodeKind, POLLIN, Vnode, VnodeRef};

struct Inner {
    /// task id this descriptor refers to.
    target: usize,
    /// set once `target` has exited; stays set even after it is reaped.
    exited: bool,
    /// tasks parked in poll/epoll waiting for the exit event.
    pollers: VecDeque<TaskId>,
}

struct PidfdNode {
    id: u64,
}

const ID_BASE: u64 = 5 << 48;

static NEXT_ID: AtomicU64 = AtomicU64::new(ID_BASE);
static STATES: Spinlock<BTreeMap<u64, Arc<Spinlock<Inner>>>> = Spinlock::new(BTreeMap::new());

/// create a pidfd referring to `target`.
pub fn create(target: usize, exited: bool) -> VnodeRef {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let state = Arc::new(Spinlock::new(Inner {
        target,
        exited,
        pollers: VecDeque::new(),
    }));
    STATES.lock().insert(id, state);
    Arc::new(PidfdNode { id })
}

fn state(id: u64) -> Option<Arc<Spinlock<Inner>>> {
    if id >> 48 != ID_BASE >> 48 {
        return None;
    }
    STATES.lock().get(&id).cloned()
}

/// resolve `fd` to the `(pid, exited)` it refers to, or `EBADF`.
pub fn lookup_fd(task: usize, fd: usize) -> Result<(usize, bool), FsError> {
    let node = crate::vfs::fdtab::node_of(task, fd)?;
    let id = node.special_id().ok_or(FsError::BadDescriptor)?;
    let state = state(id).ok_or(FsError::BadDescriptor)?;
    let g = state.lock();
    Ok((g.target, g.exited))
}

/// mark every pidfd watching `pid` readable and wake its pollers.
pub fn notify_exit(pid: usize) {
    let mut woken: Vec<TaskId> = Vec::new();
    {
        let states = STATES.lock();
        for state in states.values() {
            let mut g = state.lock();
            if g.target == pid && !g.exited {
                g.exited = true;
                while let Some(poller) = g.pollers.pop_front() {
                    woken.push(poller);
                }
            }
        }
    }
    for task in woken {
        crate::task::sched::wake(task);
    }
}

impl Vnode for PidfdNode {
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
        false
    }

    fn read_at(&self, _offset: u64, _buf: &mut [u8]) -> Result<usize, FsError> {
        Err(FsError::Invalid)
    }

    fn write_at(&self, _offset: u64, _buf: &[u8]) -> Result<usize, FsError> {
        Err(FsError::Invalid)
    }

    fn readable_now(&self) -> bool {
        state(self.id).is_some_and(|state| state.lock().exited)
    }

    fn poll_events(&self, _interest: u16) -> u16 {
        if self.readable_now() {
            POLLIN
        } else {
            0
        }
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        let Some(state) = state(self.id) else {
            return true;
        };
        let cur = TaskId(task);
        let mut g = state.lock();
        if g.exited {
            return interest & POLLIN != 0;
        }
        if interest & POLLIN == 0 {
            return false;
        }
        if !g.pollers.contains(&cur) {
            g.pollers.push_back(cur);
        }
        false
    }

    fn poll_cancel(&self, task: usize) {
        if let Some(state) = state(self.id) {
            let cur = TaskId(task);
            state.lock().pollers.retain(|t| *t != cur);
        }
    }
}

impl Drop for PidfdNode {
    fn drop(&mut self) {
        STATES.lock().remove(&self.id);
    }
}
