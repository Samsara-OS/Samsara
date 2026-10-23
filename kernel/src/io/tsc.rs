// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! TSC (Time Stamp Counter) based high-resolution clock.

use crate::io::{hpet, inb, io_wait, outb};
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

static TSC_HZ: AtomicU64 = AtomicU64::new(0);

#[inline(always)]
pub fn rdtsc() -> u64 {
    let lo: u32;
    let hi: u32;
    // SAFETY: rdtsc has no memory or register side effects beyond eax/edx.
    unsafe {
        asm!("lfence", "rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack));
    }
    ((hi as u64) << 32) | lo as u64
}

pub fn hz() -> u64 {
    TSC_HZ.load(Ordering::Relaxed)
}

pub fn nanos() -> u64 {
    let h = TSC_HZ.load(Ordering::Relaxed);
    if h == 0 {
        return 0;
    }
    (rdtsc() as u128 * 1_000_000_000 / h as u128) as u64
}

const PIT_BASE_HZ: u128 = 1_193_182;

const PIT_CAL_RELOAD: u16 = 1024;

const PIT_CAL_PERIODS: u32 = 50;

const HPET_WINDOW_FS: u128 = 2_000_000_000_000;
const HPET_SAMPLES: usize = 5;

const MIN_HZ: u128 = 10_000_000;
const MAX_HZ: u128 = 10_000_000_000;

fn plausible(hz: u128) -> bool {
    (MIN_HZ..=MAX_HZ).contains(&hz)
}

fn calibrate_via_hpet() -> Option<u64> {
    if !hpet::available() {
        return None;
    }
    // The counter must be free-running: any real HPET moves within a few
    // hundred microseconds of enabling.
    let probe_a = hpet::counter();
    let spin = rdtsc();
    while rdtsc() - spin < 200_000 {}
    let probe_b = hpet::counter();
    if probe_b == probe_a {
        crate::log::kdebug!("tsc: hpet counter stalled; calibrating without it");
        return None;
    }

    let period_fs = hpet::period_fs();
    let target_ticks = (HPET_WINDOW_FS / period_fs).max(1) as u64;

    // Measure several independent windows and keep the median.
    let mut samples: [u128; HPET_SAMPLES] = [0; HPET_SAMPLES];
    let mut n = 0usize;
    for _ in 0..HPET_SAMPLES {
        let h0 = hpet::counter();
        let t0 = rdtsc();
        let mut hend = hpet::counter();
        // Safety net: never spin more than ~100M counter reads.
        let mut guard = 0u32;
        while hend - h0 < target_ticks && guard < 100_000_000 {
            hend = hpet::counter();
            guard += 1;
        }
        let t1 = rdtsc();
        let elapsed_fs = (hend - h0) as u128 * period_fs;
        if elapsed_fs == 0 {
            continue;
        }
        // tsc_delta / elapsed_seconds, keeping the multiply in u128.
        let hz = (t1 - t0) as u128 * 1_000_000_000_000_000 / elapsed_fs;
        if plausible(hz) {
            samples[n] = hz;
            n += 1;
        }
    }
    if n == 0 {
        return None;
    }
    let ordered = &mut samples[..n];
    ordered.sort_unstable();
    // Median: an even sample count averages the middle pair.
    let best = if n % 2 == 1 {
        ordered[n / 2]
    } else {
        (ordered[n / 2 - 1] + ordered[n / 2]) / 2
    };
    if !plausible(best) {
        return None;
    }
    crate::log::kdebug!("tsc: calibrated {} Hz against hpet ({} samples)", best, n);
    Some(best as u64)
}

fn read_pit_latch() -> u16 {
    outb(0x43, 0x00); // channel 0, counter latch command
    // `pit::init` and `pic::init` both follow every `outb` to these ports with
    // `io_wait()`, so the device has settled before the data port is read.
    io_wait();
    let lo = inb(0x40);
    let hi = inb(0x40);
    u16::from_le_bytes([lo, hi])
}

fn wait_reload() -> Option<u64> {
    let mut last = read_pit_latch();
    for _ in 0..2_000_000 {
        let cur = read_pit_latch();
        if cur > last && (cur as u32).wrapping_sub(last as u32) > (PIT_CAL_RELOAD / 2) as u32 {
            return Some(rdtsc());
        }
        last = cur;
    }
    None
}

fn calibrate_via_pit() -> Option<u64> {
    // Channel 0, low+high access, mode 2, binary.
    outb(0x43, 0x34);
    io_wait();
    outb(0x40, (PIT_CAL_RELOAD & 0xFF) as u8);
    io_wait();
    outb(0x40, (PIT_CAL_RELOAD >> 8) as u8);
    io_wait();

    // One period is ~0.86 ms and `wait_reload` notices the wrap by polling, so
    let t0 = wait_reload()?;
    let t_end = (1..=PIT_CAL_PERIODS).try_fold(t0, |t, _| wait_reload().map(|n| n.max(t)))?;
    let delta = t_end - t0;
    if delta == 0 {
        return None;
    }
    let hz = delta as u128 * PIT_BASE_HZ / (PIT_CAL_RELOAD as u128 * PIT_CAL_PERIODS as u128);
    if !plausible(hz) {
        return None;
    }
    crate::log::kdebug!(
        "tsc: calibrated {} Hz against pit (reload {}, {} periods)",
        hz,
        PIT_CAL_RELOAD,
        PIT_CAL_PERIODS
    );
    Some(hz as u64)
}

/// Calibrate the TSC. Must run after the HPET is up (for the primary path)
pub fn init() {
    let hz = calibrate_via_hpet().or_else(calibrate_via_pit);
    match hz {
        Some(h) => TSC_HZ.store(h, Ordering::Relaxed),
        None => crate::log::kwarn!("tsc: calibration failed; keeping tick-based time"),
    }
}
