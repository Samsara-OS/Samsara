// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! structured kernel logging: level filtering, timestamps.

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
    /// prefix shown before the message. informational lines carry none, as in dmesg.
    fn prefix(self) -> &'static str {
        match self {
            Level::Emerg => "EMERG: ",
            Level::Error => "error: ",
            Level::Warn => "warning: ",
            Level::Info | Level::Debug => "",
        }
    }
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

    // plain `[  sec.msec] message`: no escape codes on the serial line.
    let _ = fmt::write(&mut lw, format_args!("[{:>5}.{:03}] ", sec, frac));
    let _ = lw.write_str(level.prefix());
    match core::str::from_utf8(&msg[..msg_len]) {
        Ok(s) => {
            let _ = lw.write_str(s);
        }
        Err(_) => {
            let _ = lw.write_str("<binary>");
        }
    }
    let _ = lw.write_str("\n");
    let line_len = lw.pos;

    // kernel diagnostics go to serial only: the framebuffer belongs to userspace
    crate::io::uart::write(&line[..line_len]);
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
