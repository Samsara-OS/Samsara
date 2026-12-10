// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! timerfd: a timer as a readable file. linux event loops (`kmscon`'s
//! `ev_timer`, `wayland`'s frame clock, `asyncio` backends) arm it with
//! `timerfd_settime` and park on it through `epoll`; `read` reports how
//! many expirations have happened since the last read.
//!
//! the node follows the *fd-driven readiness protocol* (see
//! `Vnode::waits_in_io`): a read before the deadline reports
//! `WouldBlock`, and `fdtab` owns the blocking wait. when a deadline
//! passes, the scheduler tick wakes every parked reader and poller.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::Spinlock;
use crate::task::TaskId;
use driver_common::{FsError, NodeKind, POLLIN, Vnode, VnodeRef};

/// `CLOCK_REALTIME`.
pub const CLOCK_REALTIME: u64 = 0;
/// `CLOCK_MONOTONIC`.
pub const CLOCK_MONOTONIC: u64 = 1;
/// `CLOCK_BOOTTIME`.
pub const CLOCK_BOOTTIME: u64 = 7;

/// `TFD_TIMER_ABSTIME`: the value already is a time, not a delay.
pub const TFD_TIMER_ABSTIME: u64 = 1;

/// the size of one `struct itimerspec` (two `struct timespec`s).
pub const ITIMERSPEC_SIZE: usize = 32;

struct Inner {
    /// which clock the absolute deadline is measured on.
    clock: u64,
    /// absolute deadline in the clock's milliseconds; `None` disarms.
    expiry: Option<u64>,
    /// periodic reload in milliseconds; `0` is a one-shot timer.
    interval: u64,
    /// parked readers and pollers waiting for the deadline.
    pollers: VecDeque<TaskId>,
}

struct Timerfd {
    state: Spinlock<Inner>,
}

struct TimerfdNode {
    id: u64,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(2 << 48);
static STATES: Spinlock<BTreeMap<u64, Arc<Timerfd>>> = Spinlock::new(BTreeMap::new());

/// create a disarmed timerfd on `clock`.
pub fn create(clock: u64) -> VnodeRef {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let state = Arc::new(Timerfd {
        state: Spinlock::new(Inner {
            clock,
            expiry: None,
            interval: 0,
            pollers: VecDeque::new(),
        }),
    });
    // the state map holds one reference and the node holds another, so the
    // registry entry survives until the last descriptor closes.
    STATES.lock().insert(id, state);
    Arc::new(TimerfdNode { id })
}

/// a timerfd is addressed by its node id (see `Vnode::special_id`).
pub fn state(id: u64) -> Option<Arc<Timerfd>> {
    STATES.lock().get(&id).cloned()
}

/// set the mask from `timerfd_settime`; returns the old specification.
pub fn setup(id: u64, now: u64, expiry: Option<u64>, interval: u64) -> Option<(u64, u64)> {
    let state = state(id)?;
    let mut g = state.state.lock();
    let old = match g.expiry {
        Some(deadline) => (deadline.saturating_sub(now), g.interval),
        None => (0, g.interval),
    };
    g.expiry = expiry;
    g.interval = interval;
    Some(old)
}

/// current specification: interval and remaining milliseconds.
pub fn current(id: u64, now: u64) -> Option<(u64, u64)> {
    let state = state(id)?;
    let g = state.state.lock();
    let remaining = match g.expiry {
        Some(deadline) => deadline.saturating_sub(now),
        None => 0,
    };
    Some((remaining, g.interval))
}

pub fn clock_now(clock: u64) -> u64 {
    match clock {
        CLOCK_REALTIME => crate::rtc::epoch_millis().max(0) as u64,
        CLOCK_BOOTTIME => crate::time::millis(),
        _ => crate::time::millis(),
    }
}

/// count the expirations that have happened since the deadline, then
/// advance the deadline past them for a periodic timer. one-shot timers
/// disarm once they have fired.
fn expire(g: &mut Inner, now: u64) -> u64 {
    let Some(deadline) = g.expiry else {
        return 0;
    };
    if now < deadline {
        return 0;
    }
    let count = if g.interval > 0 {
        1 + (now - deadline) / g.interval
    } else {
        1
    };
    if g.interval > 0 {
        g.expiry = Some(deadline.saturating_add(count.saturating_mul(g.interval)));
    } else {
        g.expiry = None;
    }
    count
}

/// the scheduler tick (100 Hz) wakes the readers and pollers whose deadline
/// has passed. called before the scheduler lock is taken.
pub fn tick() {
    let mut woken = Vec::new();
    {
        let states = STATES.lock();
        for state in states.values() {
            let mut g = state.state.lock();
            let Some(deadline) = g.expiry else {
                continue;
            };
            if clock_now(g.clock) < deadline {
                continue;
            }
            woken.extend(g.pollers.drain(..));
        }
    }
    for task in woken {
        crate::task::sched::wake(task);
    }
}

/// `timerfd_gettime`/`timerfd_settime` addresses the timer by fd; return
/// its registry id and clock if the fd really is a timerfd.
pub fn handle_of_fd(task: usize, fd: usize) -> Option<(u64, u64)> {
    let node = crate::vfs::fdtab::node_of(task, fd).ok()?;
    let id = node.special_id()?;
    let state = state(id)?;
    let clock = state.state.lock().clock;
    Some((id, clock))
}

impl Vnode for TimerfdNode {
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

    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        if buf.len() < 8 {
            return Err(FsError::Invalid);
        }
        let state = state(self.id).ok_or(FsError::BadDescriptor)?;
        let mut g = state.state.lock();
        let now = clock_now(g.clock);
        let count = expire(&mut g, now);
        if count == 0 {
            return Err(FsError::WouldBlock);
        }
        buf[..8].copy_from_slice(&count.to_le_bytes());
        Ok(8)
    }

    fn readable_now(&self) -> bool {
        let Some(state) = state(self.id) else {
            return false;
        };
        let g = state.state.lock();
        match g.expiry {
            Some(deadline) => clock_now(g.clock) >= deadline,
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
        if self.readable_now() {
            return true;
        }
        let Some(state) = state(self.id) else {
            return true;
        };
        let cur = TaskId(task);
        let mut g = state.state.lock();
        if !g.pollers.contains(&cur) {
            g.pollers.push_back(cur);
        }
        false
    }

    fn poll_cancel(&self, task: usize) {
        if let Some(state) = state(self.id) {
            state.state.lock().pollers.retain(|t| *t != TaskId(task));
        }
    }
}

impl Drop for TimerfdNode {
    fn drop(&mut self) {
        STATES.lock().remove(&self.id);
    }
}
