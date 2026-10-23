// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! TTY line discipline for the PTY slave.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

const CANON_MAX: usize = 4096;
const READ_MAX: usize = 8192;

// --- termios `c_lflag` bits -----------------------------------------------
pub const ISIG: u32 = 0x0000_0001;
pub const ICANON: u32 = 0x0000_0002;
pub const ECHO: u32 = 0x0000_0008;
pub const ECHOE: u32 = 0x0000_0010;
pub const ECHOK: u32 = 0x0000_0020;
pub const ECHONL: u32 = 0x0000_0040;
pub const NOFLSH: u32 = 0x0000_0080;
pub const TOSTOP: u32 = 0x0000_0100;
pub const ECHOCTL: u32 = 0x0000_0200;
pub const ECHOPRT: u32 = 0x0000_0400;
pub const ECHOKE: u32 = 0x0000_0800;
pub const FLUSHO: u32 = 0x0000_1000;
pub const PENDIN: u32 = 0x0000_4000;
pub const IEXTEN: u32 = 0x0000_8000;

// --- termios `c_oflag` bits -----------------------------------------------
pub const OPOST: u32 = 0x0000_0001;
pub const OLCUC: u32 = 0x0000_0002;
pub const ONLCR: u32 = 0x0000_0004;
pub const OCRNL: u32 = 0x0000_0008;
pub const ONOCR: u32 = 0x0000_0010;
pub const ONLRET: u32 = 0x0000_0020;
pub const OFILL: u32 = 0x0000_0040;
pub const OFDEL: u32 = 0x0000_0080;

// --- termios `c_iflag` bits -----------------------------------------------
pub const IGNBRK: u32 = 0x0000_0001;
pub const BRKINT: u32 = 0x0000_0002;
pub const IGNPAR: u32 = 0x0000_0004;
pub const PARMRK: u32 = 0x0000_0008;
pub const INPCK: u32 = 0x0000_0010;
pub const ISTRIP: u32 = 0x0000_0020;
pub const INLCR: u32 = 0x0000_0040;
pub const IGNCR: u32 = 0x0000_0080;
pub const ICRNL: u32 = 0x0000_0100;
pub const IUCLC: u32 = 0x0000_0200;
pub const IXON: u32 = 0x0000_0400;
pub const IXANY: u32 = 0x0000_0800;
pub const IXOFF: u32 = 0x0000_1000;
pub const IMAXBEL: u32 = 0x0000_2000;
pub const IUTF8: u32 = 0x0000_4000;

// --- `c_cc` control-character indices (matches the libc abi-bits) ---------
pub const VINTR: usize = 0;
pub const VQUIT: usize = 1;
pub const VERASE: usize = 2;
pub const VKILL: usize = 3;
pub const VEOF: usize = 4;
pub const VTIME: usize = 5;
pub const VMIN: usize = 6;
pub const VSWTC: usize = 7;
pub const VSTART: usize = 8;
pub const VSTOP: usize = 9;
pub const VSUSP: usize = 10;
pub const VEOL: usize = 11;
pub const VREPRINT: usize = 12;
pub const VDISCARD: usize = 13;
pub const VWERASE: usize = 14;
pub const VLNEXT: usize = 15;
pub const VEOL2: usize = 16;

pub const SIGNAL_INT: u8 = 2; // SIGINT  (VINTR)
pub const SIGNAL_QUIT: u8 = 3; // SIGQUIT (VQUIT)
pub const SIGNAL_TSTP: u8 = 20; // SIGTSTP (VSUSP)

const BELL: u8 = 0x07;

pub struct LineDiscipline {
    termios: crate::Termios,
    read_buf: VecDeque<u8>,
    canon_buf: Vec<u8>,
    eof_pending: bool,
    output_stopped: bool,
    input_stopped: bool,
    pub held_output: Vec<u8>,
    literal_next: bool,
}

impl Default for LineDiscipline {
    fn default() -> Self {
        Self::new()
    }
}

impl LineDiscipline {
    pub fn new() -> Self {
        Self {
            termios: crate::Termios::default(),
            read_buf: VecDeque::with_capacity(1024),
            canon_buf: Vec::with_capacity(128),
            eof_pending: false,
            output_stopped: false,
            input_stopped: false,
            held_output: Vec::new(),
            literal_next: false,
        }
    }

    pub fn get_termios(&self) -> crate::Termios {
        self.termios
    }

    pub fn set_termios(&mut self, termios: crate::Termios) {
        let was_canon = self.is_canon();
        self.termios = termios;
        if was_canon && !self.is_canon() && !self.canon_buf.is_empty() {
            let pending = core::mem::take(&mut self.canon_buf);
            self.push_read(pending);
        }
    }

    fn cc(&self, idx: usize) -> u8 {
        match self.termios.c_cc.get(idx) {
            Some(&b) => b,
            None => 0,
        }
    }

    fn is_set(flags: u32, bit: u32) -> bool {
        flags & bit != 0
    }
    fn is_canon(&self) -> bool {
        Self::is_set(self.termios.c_lflag, ICANON)
    }
    fn is_echo(&self) -> bool {
        Self::is_set(self.termios.c_lflag, ECHO)
    }
    fn is_echoe(&self) -> bool {
        Self::is_set(self.termios.c_lflag, ECHOE)
    }
    fn is_echok(&self) -> bool {
        Self::is_set(self.termios.c_lflag, ECHOK)
    }
    fn is_echonl(&self) -> bool {
        Self::is_set(self.termios.c_lflag, ECHONL)
    }
    fn is_iexten(&self) -> bool {
        Self::is_set(self.termios.c_lflag, IEXTEN)
    }
    fn is_isig(&self) -> bool {
        Self::is_set(self.termios.c_lflag, ISIG)
    }
    fn is_icrnl(&self) -> bool {
        Self::is_set(self.termios.c_iflag, ICRNL)
    }
    fn is_inlcr(&self) -> bool {
        Self::is_set(self.termios.c_iflag, INLCR)
    }
    fn is_igncr(&self) -> bool {
        Self::is_set(self.termios.c_iflag, IGNCR)
    }
    fn is_istrip(&self) -> bool {
        Self::is_set(self.termios.c_iflag, ISTRIP)
    }
    fn is_iulcl(&self) -> bool {
        Self::is_set(self.termios.c_iflag, IUCLC)
    }
    fn is_ignpar(&self) -> bool {
        Self::is_set(self.termios.c_iflag, IGNPAR)
    }
    fn is_imaxbel(&self) -> bool {
        Self::is_set(self.termios.c_iflag, IMAXBEL)
    }
    fn is_ixon(&self) -> bool {
        Self::is_set(self.termios.c_iflag, IXON)
    }
    fn is_opost(&self) -> bool {
        Self::is_set(self.termios.c_oflag, OPOST)
    }
    fn is_onlcr(&self) -> bool {
        Self::is_set(self.termios.c_oflag, ONLCR)
    }
    fn is_ocrnl(&self) -> bool {
        Self::is_set(self.termios.c_oflag, OCRNL)
    }
    fn is_onocr(&self) -> bool {
        Self::is_set(self.termios.c_oflag, ONOCR)
    }
    fn is_onlret(&self) -> bool {
        Self::is_set(self.termios.c_oflag, ONLRET)
    }
    fn is_olcuc(&self) -> bool {
        Self::is_set(self.termios.c_oflag, OLCUC)
    }

    pub fn output_stopped(&self) -> bool {
        self.output_stopped
    }

    pub fn set_stopped(&mut self, stopped: bool) {
        self.output_stopped = stopped;
    }

    pub fn hold_output(&mut self, data: &[u8]) {
        // Bound the backlog: a peer that never resumes must not be able to make
        const HELD_MAX: usize = 8192;
        for b in data {
            if self.held_output.len() >= HELD_MAX {
                self.held_output.remove(0);
            }
            self.held_output.push(*b);
        }
    }

    pub fn stop_input(&mut self) {
        self.input_stopped = true;
    }

    pub fn resume_input(&mut self) {
        self.input_stopped = false;
    }

    /// Bytes a reader can take right now. Zero means the reader must wait.
    pub fn available(&self) -> usize {
        self.read_buf.len()
    }

    pub fn flush_input(&mut self) {
        self.read_buf.clear();
        self.canon_buf.clear();
        self.eof_pending = false;
    }

    pub fn flush_output(&mut self) {
        self.held_output.clear();
    }

    pub fn is_readable(&self) -> bool {
        if self.eof_pending {
            return true;
        }
        if self.is_canon() {
            !self.read_buf.is_empty()
        } else {
            self.read_buf.len() >= self.wakemin()
        }
    }

    fn wakemin(&self) -> usize {
        let min = self.cc(VMIN);
        if min == 0 {
            1
        } else {
            min as usize
        }
    }

    pub fn read_into(&mut self, buf: &mut [u8]) -> usize {
        if self.eof_pending {
            self.eof_pending = false;
            return 0;
        }
        let mut n = 0;
        while n < buf.len() {
            match self.read_buf.pop_front() {
                Some(b) => {
                    buf[n] = b;
                    n += 1;
                }
                None => break,
            }
        }
        n
    }

    fn push_read(&mut self, bytes: impl IntoIterator<Item = u8>) {
        for b in bytes {
            if self.read_buf.len() < READ_MAX {
                self.read_buf.push_back(b);
            } else {
                break;
            }
        }
    }

    pub fn process_output(&self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        let mut last_was_cr = false;
        for &b in data {
            self.expand_output_byte(b, &mut last_was_cr, &mut out);
        }
        out
    }

    pub fn input_consumed_for(&self, data: &[u8], out_len: usize) -> usize {
        let mut scratch: Vec<u8> = Vec::with_capacity(2);
        let mut last_was_cr = false;
        let mut produced = 0;
        let mut consumed = 0;

        for &b in data {
            if produced >= out_len {
                break;
            }
            scratch.clear();
            self.expand_output_byte(b, &mut last_was_cr, &mut scratch);
            if produced + scratch.len() > out_len {
                break;
            }
            produced += scratch.len();
            consumed += 1;
        }

        consumed
    }

    pub fn expand_output_byte(&self, b: u8, last_was_cr: &mut bool, out: &mut Vec<u8>) {
        if !self.is_opost() {
            out.push(b);
        } else if self.is_onocr() && b == b'\n' && *last_was_cr {
            out.push(b);
        } else if self.is_onlcr() && b == b'\n' {
            out.push(b'\r');
            out.push(b'\n');
        } else if self.is_ocrnl() && b == b'\r' {
            out.push(b'\n');
        } else if self.is_onlret() && b == b'\n' {
            out.push(b'\r');
        } else if self.is_olcuc() && b.is_ascii_uppercase() {
            out.push(b.to_ascii_lowercase());
        } else {
            out.push(b);
        }
        *last_was_cr = b == b'\r';
    }

    pub fn input_char(&mut self, byte: u8) -> (Vec<u8>, Option<u8>) {
        let mut echo = Vec::new();
        // `IXOFF`: the far side asked us to stop sending, so drop input.
        if self.input_stopped {
            return (echo, None);
        }
        let mut byte = byte;

        // `ISTRIP` masks the parity/high bit before anything else looks at it.
        if self.is_istrip() {
            byte &= 0x7f;
        }
        // `IUCLC`: fold upper case to lower on input.
        if self.is_iulcl() && byte.is_ascii_uppercase() {
            byte = byte.to_ascii_lowercase();
        }

        // XON/XOFF flow control.
        if self.is_ixon() {
            let vstop = self.cc(VSTOP);
            let vstart = self.cc(VSTART);
            if vstop != 0 && byte == vstop {
                self.output_stopped = true;
                return (echo, None);
            }
            if vstart != 0 && byte == vstart {
                self.output_stopped = false;
                return (echo, None);
            }
            if Self::is_set(self.termios.c_iflag, IXANY) && self.output_stopped {
                self.output_stopped = false;
            }
        }

        // `^V` (VLNEXT) makes the next byte literal: it bypasses every
        // interpretation below and is inserted as-is.
        if self.is_iexten() {
            let vlnext = self.cc(VLNEXT);
            if vlnext != 0 && !self.literal_next && byte == vlnext {
                self.literal_next = true;
                if self.is_echo() {
                    echo.push(b'\\');
                    echo.push(b' ');
                }
                return (echo, None);
            }
        }
        if self.literal_next {
            self.literal_next = false;
            self.deliver_literal(byte, &mut echo);
            return (echo, None);
        }

        // CR/NL input translation (ICRNL/INLCR/IGNCR).
        if byte == b'\r' {
            if self.is_igncr() {
                return (echo, None);
            }
            if self.is_icrnl() {
                byte = b'\n';
            }
        } else if byte == b'\n' && self.is_inlcr() {
            byte = b'\r';
        }

        // `IGNPAR`/`PARMRK` exist for a real UART's framing errors. A pty
        // cannot produce one, so there is no parity to ignore or mark.
        let _ = self.is_ignpar();

        // Signal generation (ISIG): VINTR/VQUIT/VSUSP.
        if self.is_isig() {
            let sig = if self.cc(VINTR) != 0 && byte == self.cc(VINTR) {
                Some(SIGNAL_INT)
            } else if self.cc(VQUIT) != 0 && byte == self.cc(VQUIT) {
                Some(SIGNAL_QUIT)
            } else if self.cc(VSUSP) != 0 && byte == self.cc(VSUSP) {
                Some(SIGNAL_TSTP)
            } else {
                None
            };
            if let Some(sig) = sig {
                // Echo in caret notation, but only when ECHOCTL is also set:
                // that is the flag that says "render control characters as ^X".
                if self.is_echo() && Self::is_set(self.termios.c_lflag, ECHOCTL) {
                    let label: &[u8] = match sig {
                        SIGNAL_INT => b"^C\n",
                        SIGNAL_QUIT => b"^\\\n",
                        _ => b"^Z\n",
                    };
                    echo.extend_from_slice(&self.process_output(label));
                }
                // A pending ^D is abandoned: the line is being interrupted.
                self.eof_pending = false;
                return (echo, Some(sig));
            }
        }

        if self.is_canon() {
            self.input_canon(byte, &mut echo);
        } else {
            self.input_raw(byte, &mut echo);
        }
        // While output is stopped (`^S` or `TCXONC(TCOOFF)`) the terminal
        if self.output_stopped {
            echo.clear();
        }
        (echo, None)
    }

    fn deliver_literal(&mut self, byte: u8, echo: &mut Vec<u8>) {
        if self.is_canon() {
            if self.canon_buf.len() < CANON_MAX {
                self.canon_buf.push(byte);
            }
            if self.is_echo() {
                echo.extend_from_slice(&self.process_output(&[byte]));
            }
            // A literal newline still ends the line.
            if byte == b'\n' {
                let flushed = core::mem::take(&mut self.canon_buf);
                self.push_read(flushed);
            }
        } else {
            self.push_read([byte]);
            if self.is_echo() {
                echo.extend_from_slice(&self.process_output(&[byte]));
            }
        }
    }

    fn input_canon(&mut self, byte: u8, echo: &mut Vec<u8>) {
        // Erase: the configured VERASE character, plus the two conventional
        let erase = self.cc(VERASE);
        if (erase != 0 && byte == erase) || byte == 0x08 || byte == 0x7f {
            if self.canon_buf.pop().is_some() && self.is_echo() && self.is_echoe() {
                echo.extend_from_slice(&self.process_output(b"\x08 \x08"));
            }
            return;
        }

        if self.cc(VKILL) != 0 && byte == self.cc(VKILL) {
            // ^U erases the whole line. With ECHOKE set the display is
            // corrected in one jump; otherwise it walks back a byte at a time.
            if self.is_echo() && self.is_echok() {
                if Self::is_set(self.termios.c_lflag, ECHOKE) {
                    for _ in 0..self.canon_buf.len() {
                        echo.extend_from_slice(&self.process_output(b"\x08 \x08"));
                    }
                }
            } else if self.is_echo() {
                for _ in 0..self.canon_buf.len() {
                    echo.extend_from_slice(&self.process_output(b"\x08 \x08"));
                }
            }
            self.canon_buf.clear();
            return;
        }

        if self.is_iexten() {
            // ^W erases the previous whitespace-delimited word.
            let werase = self.cc(VWERASE);
            if werase != 0 && byte == werase {
                self.erase_word(echo);
                return;
            }
            // ^R reprints the pending line.
            let reprint = self.cc(VREPRINT);
            if reprint != 0 && byte == reprint {
                if self.is_echo() {
                    echo.extend_from_slice(&self.process_output(b"\n"));
                    echo.extend_from_slice(&self.process_output(&self.canon_buf.clone()));
                }
                return;
            }
            // ^O discards the pending line without delivering it.
            let discard = self.cc(VDISCARD);
            if discard != 0 && byte == discard {
                if self.is_echo() && self.is_echok() {
                    for _ in 0..self.canon_buf.len() {
                        echo.extend_from_slice(&self.process_output(b"\x08 \x08"));
                    }
                }
                self.canon_buf.clear();
                return;
            }
        }

        if self.cc(VEOF) != 0 && byte == self.cc(VEOF) {
            // ^D on a line with content: deliver what is typed without waiting
            // for a newline, which is what makes `cat` usable interactively.
            if self.canon_buf.is_empty() {
                // ^D on an empty line is the end-of-file request. It is
                // consumed by the next read, which returns 0.
                self.eof_pending = true;
            } else {
                let flushed = core::mem::take(&mut self.canon_buf);
                self.push_read(flushed);
            }
            return;
        }

        if self.is_echoe() && Self::is_set(self.termios.c_lflag, ECHOCTL) && byte < 0x20 && byte != b'\t' {
            // Render a control character as ^X rather than letting it move the
            // cursor somewhere unintended.
            echo.extend_from_slice(&self.process_output(&[b'^', byte + b'@']));
        } else if self.is_echo() {
            echo.extend_from_slice(&self.process_output(&[byte]));
        }

        let overflow = self.canon_buf.len() >= CANON_MAX;
        if !overflow {
            self.canon_buf.push(byte);
        }

        if overflow {
            // The line is full. POSIX says deliver it and ring the bell.
            if self.is_imaxbel() && self.is_echo() {
                echo.push(BELL);
            }
            let flushed = core::mem::take(&mut self.canon_buf);
            self.push_read(flushed);
            return;
        }

        // Line terminator: newline, or whichever of VEOL/VEOL2 is configured.
        let veol = self.cc(VEOL);
        let veol2 = self.cc(VEOL2);
        let terminator = byte == b'\n'
            || (veol != 0 && byte == veol)
            || (veol2 != 0 && byte == veol2);
        if terminator {
            let flushed = core::mem::take(&mut self.canon_buf);
            self.push_read(flushed);
            if byte == b'\n' && self.is_echonl() && !self.is_echo() {
                // ECHONL echoes the newline even with ECHO off.
                echo.extend_from_slice(&self.process_output(b"\n"));
            }
        }
    }

    fn erase_word(&mut self, echo: &mut Vec<u8>) {
        let removed = self.canon_buf.len();
        // Trailing spaces are not part of the word.
        while self.canon_buf.last().map(|b| b.is_ascii_whitespace()) == Some(true) {
            self.canon_buf.pop();
        }
        // Then the word itself.
        while self
            .canon_buf
            .last()
            .map(|b| !b.is_ascii_whitespace())
            == Some(true)
        {
            self.canon_buf.pop();
        }
        let removed = removed - self.canon_buf.len();
        if removed > 0 && self.is_echo() && self.is_echoe() {
            for _ in 0..removed {
                echo.extend_from_slice(&self.process_output(b"\x08 \x08"));
            }
        }
    }

    fn input_raw(&mut self, byte: u8, echo: &mut Vec<u8>) {
        self.push_read([byte]);
        if self.is_echo() {
            echo.extend_from_slice(&self.process_output(&[byte]));
        }
    }
}
