// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! TSC (Time Stamp Counter) based high-resolution clock.
//!
//! `rdtsc` is a per-core, invariant (when CPUID.8000_0007.EDX[8] is set)
//! incrementing counter. Samsara calibrates its frequency against the HPET —
//! which is present and free-running on every supported target — and falls
//! back to measuring the 8254 PIT reload rate when no HPET was found.
//!
//! Once calibrated, [`nanos`] is the primary monotonic wall clock for logging,
//! `CLOCK_UPTIME_MS`, `/proc/uptime` and sleepers that need sub-tick
//! precision; the scheduler itself keeps using the coarser interrupt tick.
//!
//! Both paths take several samples and keep the median. A single measurement
//! here is not a measurement: each has an unquantified latency at both ends —
//! the wrap detection polls, and the counter reads bracket the window — and one
//! sample taken through that is off by whatever that latency happened to be.

use crate::io::{hpet, inb, io_wait, outb};
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

/// Calibrated TSC frequency in Hz; zero until [`init`] runs.
static TSC_HZ: AtomicU64 = AtomicU64::new(0);

/// Read the TSC.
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

/// Calibrated TSC frequency in Hz, or 0 if not yet calibrated.
pub fn hz() -> u64 {
    TSC_HZ.load(Ordering::Relaxed)
}

/// Monotonic nanoseconds since CPU reset, once calibrated (else 0).
pub fn nanos() -> u64 {
    let h = TSC_HZ.load(Ordering::Relaxed);
    if h == 0 {
        return 0;
    }
    (rdtsc() as u128 * 1_000_000_000 / h as u128) as u64
}

/// PIT channel-0 base frequency (8254 master clock).
const PIT_BASE_HZ: u128 = 1_193_182;

/// Channel-0 reload value used for TSC calibration; even (mode 2 requires an
/// even count) and fast enough that a full period is ~0.86 ms.
const PIT_CAL_RELOAD: u16 = 1024;

/// How many PIT periods the calibration spans. Enough that the polling latency
/// at each detected reload is a small fraction of the total, but still ~43 ms.
const PIT_CAL_PERIODS: u32 = 50;

/// Length of one HPET measurement window, in femtoseconds, and the number of
/// independent windows measured.
///
/// Femtoseconds because that is what `period_fs` is in, so the window is
/// converted to ticks by a single division with no unit of its own to get
/// wrong. 2 ms is deliberate: `period_fs` is 10_000_000 (10 ns) on every
/// current HPET, so this is 200_000 ticks -- millions of TSC counts -- and an
/// interrupt landing inside a window is then too small to matter. The obvious
/// `2_000_000_000` is 200 ticks, a 2 microsecond window, which is short enough
/// that the cost of reading the counter is a visible fraction of it.
const HPET_WINDOW_FS: u128 = 2_000_000_000_000;
const HPET_SAMPLES: usize = 5;

/// Sanity bounds for a believable TSC frequency.
const MIN_HZ: u128 = 10_000_000;
const MAX_HZ: u128 = 10_000_000_000;

fn plausible(hz: u128) -> bool {
    (MIN_HZ..=MAX_HZ).contains(&hz)
}

/// Calibrate TSC against the (already initialized) HPET: spin for a fixed
/// HPET elapsed interval, derive the TSC rate from the cycle delta.
///
/// Some emulated HPETs expose valid capability registers but never advance
/// their main counter; a short liveness probe plus a bounded window keep the
/// fallback path live instead of hanging the boot.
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
    //
    // The window used to be 1000 ticks -- `10_000_000_000 / period_fs`, where
    // the numerator was a figure in *nanoseconds* compared against a period in
    // *femtoseconds*. On a 10 ns HPET that is a 10 microsecond window, not the
    // 10 ms the comment claimed, and at ~3 GHz that is only ~30000 TSC counts to
    // divide: an interrupt landing inside the window, or the counter reads that
    // bracket it, moved the answer far more than the sampling error alone.
    //
    // And only the single largest of two samples was kept. On two samples the
    // maximum is not an estimate of anything -- it is the larger of two noises,
    // which is biased high by construction, so the reported rate could not
    // average out across boots even when both samples were individually good.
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

/// PIT channel-0 counter latch helper. Latching never reprograms the channel,
/// so a running 100 Hz scheduler clock is left untouched.
///
/// The command byte is `0x00`: channel 0, access mode 0 (latch the count). It
/// used to be `0xC2`, which is wrong in both halves.
///
/// The channel select is the top two bits, and `0xC2` has them set to `11` --
/// the read-back command, not channel 0. It also happened to leave the mode
/// bits at `010` and so looked plausible next to the `0x34` programmed below,
/// which is why it survived review.
///
/// Worse, the read-back command latches the *status* byte as well as the count,
/// so the first `inb` returned a status word rather than the low count byte.
/// The two reads therefore combined a status byte with one count byte, which is
/// a plausible-looking 16-bit number that had nothing to do with the counter:
/// this is where the derived frequency came from, and why it moved by a factor
/// of two between boots.
fn read_pit_latch() -> u16 {
    outb(0x43, 0x00); // channel 0, counter latch command
    // `pit::init` and `pic::init` both follow every `outb` to these ports with
    // `io_wait()`, so the device has settled before the data port is read.
    io_wait();
    let lo = inb(0x40);
    let hi = inb(0x40);
    u16::from_le_bytes([lo, hi])
}

/// Wait for a PIT counter reload: the counted value jumps from a small count
/// back up to its reload value, returning the TSC at that instant.
///
/// Mode 2 reloads every `PIT_CAL_RELOAD` ticks, so the wrap is unambiguous:
/// the counter is falling towards zero and a value larger than the previous one
/// by more than half the reload value can only be the reload.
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

/// Fallback when no usable HPET exists: reprogram channel 0 into a known,
/// fast mode-2 rate and derive the TSC rate from the countdown between two
/// consecutive reloads.
///
/// This runs before the scheduler PIT is armed (the PIC-or-APIC path programs
/// it afterwards), so taking over channel 0 here is safe.
fn calibrate_via_pit() -> Option<u64> {
    // Channel 0, low+high access, mode 2, binary.
    outb(0x43, 0x34);
    io_wait();
    outb(0x40, (PIT_CAL_RELOAD & 0xFF) as u8);
    io_wait();
    outb(0x40, (PIT_CAL_RELOAD >> 8) as u8);
    io_wait();

    // One period is ~0.86 ms and `wait_reload` notices the wrap by polling, so
    // the two instants it returns are each late by a different, unknown amount
    // of polling latency. A single period therefore carries up to a whole
    // period of error -- which is a factor of two, and is why this path could
    // report a rate that was consistently too low and never agreed with itself.
    //
    // Spanning several periods and dividing the total by the count means that
    // per-boundary error is divided by the same count, so it stops being the
    // dominant term.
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
/// and before the LAPIC timer is calibrated against this clock.
pub fn init() {
    let hz = calibrate_via_hpet().or_else(calibrate_via_pit);
    match hz {
        Some(h) => TSC_HZ.store(h, Ordering::Relaxed),
        None => crate::log::kwarn!("tsc: calibration failed; keeping tick-based time"),
    }
}