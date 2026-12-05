// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! interval timers: the per-process `ITIMER_REAL` behind `setitimer`,
//! `getitimer` and `alarm`. an expiry raises `SIGALRM` for the owning
//! process; the periodic reload is driven by the scheduler tick, the same
//! way `timerfd` deadlines are.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::sync::Spinlock;

struct Timer {
    /// delay before the next expiry, in milliseconds.
    value_ms: u64,
    /// reload delay after an expiry, in milliseconds; `0` fires once.
    interval_ms: u64,
    /// absolute monotonic deadline, in milliseconds.
    deadline: u64,
}

static TIMERS: Spinlock<BTreeMap<usize, Timer>> = Spinlock::new(BTreeMap::new());

/// arm (or, with a zero `value_ms`, disarm) `pid`'s real-time timer.
/// returns the previous `(value_ms, interval_ms)` specification.
pub fn set(pid: usize, value_ms: u64, interval_ms: u64) -> (u64, u64) {
    let now = crate::time::millis();
    let mut g = TIMERS.lock();
    let old = match g.get(&pid) {
        Some(t) => (t.deadline.saturating_sub(now), t.interval_ms),
        None => (0, 0),
    };
    // a zero initial value disarms regardless of the interval, matching
    // `setitimer`/`alarm`.
    if value_ms == 0 {
        g.remove(&pid);
    } else {
        g.insert(
            pid,
            Timer {
                value_ms,
                interval_ms,
                deadline: now.saturating_add(value_ms),
            },
        );
    }
    old
}

/// current `(remaining_ms, interval_ms)` for `pid`; `(0, 0)` when disarmed.
pub fn current(pid: usize) -> (u64, u64) {
    let now = crate::time::millis();
    match TIMERS.lock().get(&pid) {
        Some(t) => (t.deadline.saturating_sub(now), t.interval_ms),
        None => (0, 0),
    }
}

/// forget `pid`'s timer (process teardown, or exec disarming it).
pub fn clear(pid: usize) {
    TIMERS.lock().remove(&pid);
}

/// expire every armed timer whose deadline has passed, rearming periodic
/// ones and raising `SIGALRM` for the owner.
pub fn tick() {
    let now = crate::time::millis();
    let mut fired: Vec<usize> = Vec::new();
    {
        let mut g = TIMERS.lock();
        for (&pid, t) in g.iter_mut() {
            if now < t.deadline {
                continue;
            }
            fired.push(pid);
            if t.interval_ms != 0 {
                t.value_ms = t.interval_ms;
                t.deadline = now.saturating_add(t.interval_ms);
            } else {
                t.value_ms = 0;
            }
        }
        g.retain(|_, t| t.value_ms != 0);
    }
    for pid in fired {
        crate::sig::raise_kernel(pid, crate::sig::SIGALRM);
    }
}
