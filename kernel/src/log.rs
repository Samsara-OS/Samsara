// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! structured kernel logging: level filtering, timestamps, colors.

use core::fmt::{self, Write as _};
use core::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Level {
    Emerg = 0,
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Emerg => "EMERG",
            Level::Error => "ERROR",
            Level::Warn => " WARN",
            Level::Info => " INFO",
            Level::Debug => "DEBUG",
        }
    }

    fn ansi(self) -> &'static str {
        match self {
            Level::Emerg => "\x1b[1;97;41m", // white on red
            Level::Error => "\x1b[91m",      // red
            Level::Warn => "\x1b[95m",       // purple
            Level::Info => "\x1b[97m",       // white
            Level::Debug => "\x1b[34m",      // dark blue
        }
    }
}

const TS_START: (u8, u8, u8) = (0x00, 0x00, 0x80);
const TS_END: (u8, u8, u8) = (0x00, 0x00, 0xC8);

fn timestamp_color(i: usize, len: usize) -> (u8, u8, u8) {
    if len <= 1 {
        return TS_START;
    }
    let n = len - 1;
    let lerp = |a: u8, b: u8| {
        let d = ((b as i32 - a as i32) * i as i32) / n as i32;
        (a as i32 + d) as u8
    };
    (
        lerp(TS_START.0, TS_END.0),
        lerp(TS_START.1, TS_END.1),
        lerp(TS_START.2, TS_END.2),
    )
}

static MAX_LEVEL: AtomicU8 = AtomicU8::new(Level::Info as u8);

pub fn init(max: Level) {
    MAX_LEVEL.store(max as u8, Ordering::Relaxed);
}

fn enabled(level: Level) -> bool {
    (level as u8) <= MAX_LEVEL.load(Ordering::Relaxed)
}

struct BufWriter<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl fmt::Write for BufWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let b = s.as_bytes();
        let room = self.buf.len().saturating_sub(self.pos);
        let k = b.len().min(room);
        self.buf[self.pos..self.pos + k].copy_from_slice(&b[..k]);
        self.pos += k;
        Ok(())
    }
}

pub fn log(level: Level, args: fmt::Arguments<'_>) {
    if !enabled(level) {
        return;
    }
    let ms = crate::time::millis();
    let sec = ms / 1000;
    let frac = ms % 1000;

    // format the caller's message into a bounded buffer.
    let mut msg = [0u8; 384];
    let mut w = BufWriter { buf: &mut msg, pos: 0 };
    let _ = fmt::write(&mut w, args);
    let msg_len = w.pos;

    let mut line = [0u8; 1024];
    let mut lw = BufWriter { buf: &mut line, pos: 0 };

    // timestamp: one truecolor escape per char, dark blue fading to a lighter blue.
    let mut ts = [0u8; 24];
    let mut tw = BufWriter { buf: &mut ts, pos: 0 };
    let _ = fmt::write(&mut tw, format_args!("[{:>7}.{:03}]", sec, frac));
    let ts_len = tw.pos;
    for (i, &c) in ts[..ts_len].iter().enumerate() {
        let (r, g, b) = timestamp_color(i, ts_len);
        let _ = fmt::write(
            &mut lw,
            format_args!("\x1b[38;2;{};{};{}m{}", r, g, b, c as char),
        );
    }

    // level tag and message in the level color, then reset.
    let _ = lw.write_str("\x1b[0m ");
    let _ = lw.write_str(level.ansi());
    let _ = lw.write_str(level.as_str());
    let _ = lw.write_str(": ");
    match core::str::from_utf8(&msg[..msg_len]) {
        Ok(s) => {
            let _ = lw.write_str(s);
        }
        Err(_) => {
            let _ = lw.write_str("<binary>");
        }
    }
    let _ = lw.write_str("\x1b[0m\n");
    let line_len = lw.pos;

    // mirror to serial when a framebuffer console is active.
    if crate::console::active() {
        crate::io::uart::write(&line[..line_len]);
    }
    crate::console::write(&line[..line_len]);
}

macro_rules! kemerg {
    ($($arg:tt)*) => {
        $crate::log::log($crate::log::Level::Emerg, format_args!($($arg)*))
    };
}

macro_rules! kerror {
    ($($arg:tt)*) => {
        $crate::log::log($crate::log::Level::Error, format_args!($($arg)*))
    };
}

macro_rules! kwarn {
    ($($arg:tt)*) => {
        $crate::log::log($crate::log::Level::Warn, format_args!($($arg)*))
    };
}

macro_rules! kinfo {
    ($($arg:tt)*) => {
        $crate::log::log($crate::log::Level::Info, format_args!($($arg)*))
    };
}

macro_rules! kdebug {
    ($($arg:tt)*) => {
        $crate::log::log($crate::log::Level::Debug, format_args!($($arg)*))
    };
}

pub(crate) use {kdebug, kemerg, kerror, kinfo, kwarn};
