// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! wall clock substitute: pit-derived tick counter.

use core::sync::atomic::{AtomicU64, Ordering};

static TICKS: AtomicU64 = AtomicU64::new(0);

/// called once per tick from the timer irq.
pub fn tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

/// uptime in timer ticks.
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// timer frequency configured by [`crate::interrupts::pit`].
pub const TIMER_HZ: u64 = 100;

/// monotonic ms from a free-running clock, usable with interrupts disabled.
/// prefers the calibrated tsc, then the hpet counter.
pub fn monotonic_millis() -> Option<u64> {
    let ns = crate::io::tsc::nanos();
    if ns != 0 {
        return Some(ns / 1_000_000);
    }
    let ns = crate::io::hpet::nanos();
    if ns != 0 {
        return Some(ns / 1_000_000);
    }
    None
}

/// uptime in ms: tsc once calibrated, else the tick counter.
pub fn millis() -> u64 {
    let ns = crate::io::tsc::nanos();
    if ns != 0 {
        ns / 1_000_000
    } else {
        ticks() * (1000 / TIMER_HZ)
    }
}

/// periodic work from the idle loop each tick.
pub fn on_tick_housekeeping() {
    // scheduler preemption hooks go here.
}
