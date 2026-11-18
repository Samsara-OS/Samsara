// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! wall-clock time from the mc146818 real-time clock.

use core::sync::atomic::{AtomicI64, Ordering};

const CMOS_INDEX: u16 = 0x70;
const CMOS_DATA: u16 = 0x71;

const REG_SECONDS: u8 = 0x00;
const REG_MINUTES: u8 = 0x02;
const REG_HOURS: u8 = 0x04;
const REG_DAY: u8 = 0x07;
const REG_MONTH: u8 = 0x08;
const REG_YEAR: u8 = 0x09;
const REG_STATUS_A: u8 = 0x0A;
const REG_STATUS_B: u8 = 0x0B;
const REG_STATUS_D: u8 = 0x0D;
const REG_CENTURY: u8 = 0x32;

const A_DATA_BINARY: u8 = 0x40;
const A_UPDATE_INHIBIT: u8 = 0x80;
const B_24_HOUR: u8 = 0x40;

static EPOCH_SECS: AtomicI64 = AtomicI64::new(0);
static VALID: AtomicBool = AtomicBool::new(false);

use core::sync::atomic::AtomicBool;

fn read_reg(reg: u8) -> u8 {
    let flags: usize;
    // safety: cpl 0, interrupts off for the whole select-then-read pair.
    unsafe {
        core::arch::asm!("pushfq; pop {0}; cli", out(reg) flags, options(nomem));
    }
    // safety: port i/o to the cmos pair at cpl 0.
    let v = unsafe {
        crate::io::outb(CMOS_INDEX, reg);
        crate::io::inb(CMOS_DATA)
    };
    // restore the interrupt flag only if it was set on entry.
    if flags & (1 << 9) != 0 {
        // safety: re-enabling interrupts that were on before the access.
        unsafe { core::arch::asm!("sti", options(nomem, nostack)) };
    }
    v
}

fn write_reg(reg: u8, data: u8) {
    let flags: usize;
    // safety: as `read_reg`.
    unsafe {
        core::arch::asm!("pushfq; pop {0}; cli", out(reg) flags, options(nomem));
    }
    // safety: as `read_reg`.
    unsafe {
        crate::io::outb(CMOS_INDEX, reg);
        crate::io::outb(CMOS_DATA, data);
    }
    if flags & (1 << 9) != 0 {
        // safety: as `read_reg`.
        unsafe { core::arch::asm!("sti", options(nomem, nostack)) };
    }
}

fn decode(raw: u8, binary: bool) -> u64 {
    if binary {
        raw as u64
    } else {
        // bcd: low nibble is the units digit, high nibble the tens.
        let hi = (raw >> 4) as u64;
        let lo = (raw & 0xF) as u64;
        if hi > 9 || lo > 9 {
            raw as u64
        } else {
            hi * 10 + lo
        }
    }
}

fn decode_epoch(
    raw: &RawTime,
    binary: bool,
    hour24: bool,
) -> Option<i64> {
    let sec = decode(raw.sec, binary) as i64;
    let min = decode(raw.min, binary) as i64;
    let mut hour = decode(raw.hour, binary) as i64;
    let day = decode(raw.day, binary) as i64;
    let mon = decode(raw.mon, binary) as i64;
    let year2 = decode(raw.year, binary) as i64;

    if !(0..=59).contains(&sec) || !(0..=59).contains(&min) {
        return None;
    }
    if hour24 {
        if !(0..=23).contains(&hour) {
            return None;
        }
    } else {
        // 12-hour mode: bit 7 of the hours register is the pm flag.
        let pm = hour & 0x80 != 0;
        hour &= 0x7F;
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = if pm || hour == 12 { hour % 12 + 12 } else { hour };
    }
    if !(1..=12).contains(&mon) || !(1..=31).contains(&day) {
        return None;
    }

    // two-digit year plus century.
    let cent_raw = raw.cent;
    let century_known = cent_raw != 0 && cent_raw != 0xFF;
    let century = if century_known {
        decode(cent_raw, binary) as i64
    } else {
        (year2 / 100) * 100
    };
    let full_year = century * 100 + (year2 % 100);
    // a dying battery can make the century register disagree wildly with
    // the year register, landing the date centuries away; reject those.
    if century_known && (century < 19 || century > 21) {
        return None;
    }
    if full_year < 1970 && !century_known {
        // no century register and a year below 70: the 20th century is the
        // only reading that makes this a plausible present-day clock.
        let y = full_year + 100;
        if y < 1970 || y > 2099 {
            return None;
        }
        return finish(y, mon, day, hour, min, sec);
    }
    finish(full_year, mon, day, hour, min, sec)
}

fn finish(year: i64, mon: i64, day: i64, hour: i64, min: i64, sec: i64) -> Option<i64> {
    // reject days that do not exist.
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let mdays = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if day > mdays[(mon - 1) as usize] {
        return None;
    }
    let days = days_from_civil(year, mon, day);
    // the rtc keeps utc.
    Some(days * 86400 + hour * 3600 + min * 60 + sec)
}

struct RawTime {
    sec: u8,
    min: u8,
    hour: u8,
    day: u8,
    mon: u8,
    year: u8,
    cent: u8,
}
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = (m + 9) % 12; // march = 0
    let doy = (153 * mp + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146097 + doe - 719468
}

pub fn read_epoch() -> Option<i64> {
    let status_a = read_reg(REG_STATUS_A);
    let status_b = read_reg(REG_STATUS_B);

    // read until two consecutive snapshots agree (update races).
    let mut last: Option<RawTime> = None;
    for _ in 0..4 {
        let snap = RawTime {
            sec: read_reg(REG_SECONDS),
            min: read_reg(REG_MINUTES),
            hour: read_reg(REG_HOURS),
            day: read_reg(REG_DAY),
            mon: read_reg(REG_MONTH),
            year: read_reg(REG_YEAR),
            cent: read_reg(REG_CENTURY),
        };
        if last.as_ref().map(|p| {
            (p.sec, p.min, p.hour, p.day, p.mon, p.year, p.cent)
                == (snap.sec, snap.min, snap.hour, snap.day, snap.mon, snap.year, snap.cent)
        }) == Some(true) {
            break;
        }
        last = Some(snap);
    }
    let raw = last?;

    // status d bit 7 means "the contents are valid".
    let valid = read_reg(REG_STATUS_D) & 0x80 != 0;

    // try the mode the status registers advertise, then the alternatives.
    let advertised = (status_a & A_DATA_BINARY != 0, status_b & B_24_HOUR != 0);
    let mut order = [advertised, (true, true), (true, false), (false, true), (false, false)];
    // the advertised pair is already first; drop duplicates.
    let mut seen = 0u8;
    let mut trials: [(bool, bool); 4] = [(false, false); 4];
    for (b, h) in order.iter() {
        let key = ((*b as u8) << 1) | (*h as u8);
        if seen & (1 << key) == 0 {
            seen |= 1 << key;
            trials[seen.count_ones() as usize - 1] = (*b, *h);
        }
    }
    for (b, h) in trials.iter().take(seen.count_ones() as usize) {
        if let Some(v) = decode_epoch(&raw, *b, *h) {
            if !valid {
                crate::log::kwarn!("rtc: status D reports invalid; using the reading anyway");
            }
            return Some(v);
        }
    }
    None
}

pub fn epoch_secs() -> i64 {
    if let Some(v) = read_epoch() {
        EPOCH_SECS.store(v, Ordering::Relaxed);
        VALID.store(true, Ordering::Release);
    } else if !VALID.load(Ordering::Acquire) {
        // no reading yet and none available.
        return 0;
    }
    EPOCH_SECS.load(Ordering::Relaxed)
}

pub fn diag_dump() {
    let a = read_reg(REG_STATUS_A);
    let b = read_reg(REG_STATUS_B);
    let d = read_reg(REG_STATUS_D);
    crate::log::kdebug!(
        "rtc: raw A={:#04x} B={:#04x} D={:#04x} says_binary={} says_hour24={} valid={}",
        a,
        b,
        d,
        a & A_DATA_BINARY != 0,
        b & B_24_HOUR != 0,
        d & 0x80 != 0
    );
    crate::log::kdebug!(
        "rtc: raw sec={} min={} hour={:#04x} day={} mon={} year={} cent={:#04x}",
        read_reg(REG_SECONDS),
        read_reg(REG_MINUTES),
        read_reg(REG_HOURS),
        read_reg(REG_DAY),
        read_reg(REG_MONTH),
        read_reg(REG_YEAR),
        read_reg(REG_CENTURY)
    );
    match read_epoch() {
        Some(v) => crate::log::kdebug!("rtc: epoch {} (readable)", v),
        None => crate::log::kdebug!("rtc: read_epoch() rejected the contents"),
    }
}

pub fn epoch_millis() -> i64 {
    if let Some(v) = read_epoch() {
        EPOCH_SECS.store(v, Ordering::Relaxed);
        VALID.store(true, Ordering::Release);
    }
    if !VALID.load(Ordering::Acquire) {
        return 0;
    }
    // millisecond resolution is more than the rtc has. adding uptime would
    // give a number that looks precise and is not; whole seconds is the truth.
    EPOCH_SECS.load(Ordering::Relaxed).saturating_mul(1000)
}

pub fn is_valid() -> bool {
    VALID.load(Ordering::Acquire)
}

pub fn set_epoch(secs: i64) {
    // inverse of `days_from_civil`, plus the time of day.
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    let (hh, mm, ss) = (rem / 3600, (rem % 3600) / 60, rem % 60);

    let status_a = read_reg(REG_STATUS_A);
    let binary = status_a & A_DATA_BINARY != 0;
    let hour24 = read_reg(REG_STATUS_B) & B_24_HOUR != 0;
    let enc = |v: i64| -> u8 {
        if binary {
            v as u8
        } else {
            (((v / 10) as u8) << 4) | ((v % 10) as u8)
        }
    };

    // status a bit 7 is the update-inhibit flag: stops the chip from
    // updating registers mid-write.
    write_reg(REG_STATUS_A, status_a | A_UPDATE_INHIBIT);
    write_reg(REG_YEAR, enc(y % 100));
    write_reg(REG_CENTURY, enc((y / 100) % 100));
    write_reg(REG_MONTH, enc(m));
    write_reg(REG_DAY, enc(d));
    write_reg(REG_HOURS, enc(if hour24 { hh } else { hh % 12 }));
    write_reg(REG_MINUTES, enc(mm));
    write_reg(REG_SECONDS, enc(ss));
    write_reg(REG_STATUS_A, status_a);

    // adopt it immediately rather than waiting for the next read.
    EPOCH_SECS.store(secs, Ordering::Relaxed);
    VALID.store(true, Ordering::Release);
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}
