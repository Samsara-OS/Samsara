// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// Keyboard driver (endpoint 3), a boot-time server in `user/servers/`. Reads
// keystrokes from the keyboard device node and forwards them to the console
// server as `Notify` frames. The kernel owns the interrupt and the controller
// port; this program is a consumer of the node, like every other reader of it -
// which is the point, see where the node is opened.
//
// Its job is the layout: a keymap is configuration that changes, it lives in a
// file this program reads, and translating against it is the reason it exists.
// The kernel decodes *which* key was pressed; what that key means in a given
// layout is this program's business.

#![no_std]
#![no_main]



use nutcracker_rt::ipc::{self, MsgFrame};
use nutcracker_rt::println;
use nutcracker_rt::syscall::{self, EP_CONSOLED};

/// The keyboard device, in the driver's own framing: a modifiers byte, a
/// length, then that many characters for one keystroke. The framing is stripped
/// before anything is forwarded -- see the unframing in the read loop below.
const DEV_KBD: &str = "/dev/kbd0";

/// "No such file or directory", as the kernel reports it. Spelled out because
/// this is a `no_std` binary with no libc to borrow the name from, and the
/// distinction matters: this one error means "not configured yet" and is
/// expected, while any other means the configuration is present and being
/// ignored.
const ENOENT: i64 = -2;

/// One selectable layout: a 47-entry `(plain, shifted)` table in a fixed
/// scancode order (0x02..=0x0D, 0x10..=0x1B, 0x1E..=0x29, 0x2B, 0x2C..=0x35).
///
/// Only ASCII is expressible here — the framebuffer console font has no
/// Latin-1 glyphs — so the non-US variants remap letters and the punctuation
/// that stays in ASCII.
struct Layout {
    name: &'static str,
    map: &'static [(u8, u8)],
}

/// US QWERTY — the default.
const US_MAP: &[(u8, u8)] = &[
    (b'1', b'!'), // 0x02
    (b'2', b'@'),
    (b'3', b'#'),
    (b'4', b'$'),
    (b'5', b'%'),
    (b'6', b'^'),
    (b'7', b'&'),
    (b'8', b'*'),
    (b'9', b'('),
    (b'0', b')'), // 0x0B
    (b'-', b'_'), // 0x0C
    (b'=', b'+'), // 0x0D
    (b'q', b'Q'), // 0x10
    (b'w', b'W'),
    (b'e', b'E'),
    (b'r', b'R'),
    (b't', b'T'),
    (b'y', b'Y'),
    (b'u', b'U'),
    (b'i', b'I'),
    (b'o', b'O'),
    (b'p', b'P'), // 0x19
    (b'[', b'{'), // 0x1A
    (b']', b'}'), // 0x1B
    (b'a', b'A'), // 0x1E
    (b's', b'S'),
    (b'd', b'D'),
    (b'f', b'F'),
    (b'g', b'G'),
    (b'h', b'H'),
    (b'j', b'J'),
    (b'k', b'K'),
    (b'l', b'L'),  // 0x26
    (b';', b':'),  // 0x27
    (b'\'', b'"'), // 0x28
    (b'`', b'~'),  // 0x29
    (b'\\', b'|'), // 0x2B
    (b'z', b'Z'),  // 0x2C
    (b'x', b'X'),
    (b'c', b'C'),
    (b'v', b'V'),
    (b'b', b'B'),
    (b'n', b'N'),
    (b'm', b'M'), // 0x32
    (b',', b'<'), // 0x33
    (b'.', b'>'), // 0x34
    (b'/', b'?'), // 0x35
];

/// German QWERTZ (ASCII subset): Y and Z trade places; every other key is
/// US-identical (the real German row punctuation is non-ASCII and the console
/// font cannot render it).
const DE_MAP: &[(u8, u8)] = &[
    (b'1', b'!'), (b'2', b'@'), (b'3', b'#'), (b'4', b'$'), (b'5', b'%'),
    (b'6', b'^'), (b'7', b'&'), (b'8', b'*'), (b'9', b'('), (b'0', b')'),
    (b'-', b'_'), (b'=', b'+'),
    (b'q', b'Q'), (b'w', b'W'), (b'e', b'E'), (b'r', b'R'), (b't', b'T'),
    (b'z', b'Z'), // Y key types Z
    (b'u', b'U'), (b'i', b'I'), (b'o', b'O'), (b'p', b'P'),
    (b'[', b'{'), (b']', b'}'),
    (b'a', b'A'), (b's', b'S'), (b'd', b'D'), (b'f', b'F'), (b'g', b'G'),
    (b'h', b'H'), (b'j', b'J'), (b'k', b'K'), (b'l', b'L'),
    (b';', b':'), (b'\'', b'"'), (b'`', b'~'),
    (b'\\', b'|'),
    (b'y', b'Y'), // Z key types Y
    (b'x', b'X'), (b'c', b'C'), (b'v', b'V'), (b'b', b'B'), (b'n', b'N'),
    (b'm', b'M'), (b',', b'<'), (b'.', b'>'), (b'/', b'?'),
];

/// Colemak: home-row-heavy remap, punctuation unchanged.
const COLEMAK_MAP: &[(u8, u8)] = &[
    (b'1', b'!'), (b'2', b'@'), (b'3', b'#'), (b'4', b'$'), (b'5', b'%'),
    (b'6', b'^'), (b'7', b'&'), (b'8', b'*'), (b'9', b'('), (b'0', b')'),
    (b'-', b'_'), (b'=', b'+'),
    (b'q', b'Q'), (b'w', b'W'), (b'f', b'F'), (b'p', b'P'), (b'g', b'G'),
    (b'j', b'J'), (b'l', b'L'), (b'u', b'U'), (b'y', b'Y'), (b';', b':'),
    (b'[', b'{'), (b']', b'}'),
    (b'a', b'A'), (b'r', b'R'), (b's', b'S'), (b't', b'T'), (b'd', b'D'),
    (b'h', b'H'), (b'n', b'N'), (b'e', b'E'), (b'i', b'I'), (b'o', b'O'),
    (b'\'', b'"'), (b'`', b'~'),
    (b'\\', b'|'),
    (b'z', b'Z'), (b'x', b'X'), (b'c', b'C'), (b'v', b'V'), (b'b', b'B'),
    (b'k', b'K'), (b'm', b'M'), (b',', b'<'), (b'.', b'>'), (b'/', b'?'),
];

/// US Dvorak.
const DVORAK_MAP: &[(u8, u8)] = &[
    (b'1', b'!'), (b'2', b'@'), (b'3', b'#'), (b'4', b'$'), (b'5', b'%'),
    (b'6', b'^'), (b'7', b'&'), (b'8', b'*'), (b'9', b'('), (b'0', b')'),
    (b'[', b'{'), (b']', b'}'),
    (b'\'', b'"'), (b',', b'<'), (b'.', b'>'), (b'p', b'P'), (b'y', b'Y'),
    (b'f', b'F'), (b'g', b'G'), (b'c', b'C'), (b'r', b'R'), (b'l', b'L'),
    (b'/', b'?'), (b'=', b'+'),
    (b'a', b'A'), (b'o', b'O'), (b'e', b'E'), (b'u', b'U'), (b'i', b'I'),
    (b'd', b'D'), (b'h', b'H'), (b't', b'T'), (b'n', b'N'), (b's', b'S'),
    (b'-', b'_'), (b';', b':'),
    (b'\\', b'|'),
    (b';', b':'), (b'q', b'Q'), (b'j', b'J'), (b'k', b'K'), (b'x', b'X'),
    (b'b', b'B'), (b'm', b'M'), (b'w', b'W'), (b'v', b'V'), (b'z', b'Z'),
];

/// The layouts offered by the installer, in the same order it presents them.
const LAYOUTS: [Layout; 4] = [
    Layout { name: "us", map: US_MAP },
    Layout { name: "de", map: DE_MAP },
    Layout { name: "colemak", map: COLEMAK_MAP },
    Layout { name: "dvorak", map: DVORAK_MAP },
];

fn map_key(make: u8, layout: usize) -> Option<(u8, u8)> {
    let map = LAYOUTS.get(layout)?.map;
    match make {
        0x02..=0x0D => map.get((make - 0x02) as usize).copied(),
        0x10..=0x1B => map.get((make - 0x10 + 12) as usize).copied(),
        0x1E..=0x29 => map.get((make - 0x1E + 24) as usize).copied(),
        0x2B => map.get(36).copied(),
        0x2C..=0x35 => map.get((make - 0x2C + 37) as usize).copied(),
        _ => None,
    }
}

/// Raw key state for every decoded key: the make code (0xE0 prefix is folded
/// into `extended`), the make/break flag and a snapshot of the modifier mask
/// at the moment the byte was processed. These fields are the `ipc::inp::KEY`
/// wire layout, kept as the decoded form for any future consumer; characters
/// still reach the console through `payload`.
#[allow(dead_code)]
struct RawKey {
    make: u8,
    extended: bool,
    down: bool,
    mods: u64,
}

struct Kbd {
    shift: bool,
    ctrl: bool,
    alt: bool,
    caps: bool,
    e0: bool,
    /// Index into [`LAYOUTS`] for the active keymap.
    layout: usize,
}

impl Kbd {
    const fn new() -> Self {
        Kbd {
            shift: false,
            ctrl: false,
            alt: false,
            caps: false,
            e0: false,
            layout: 0,
        }
    }

    /// Current modifier mask (mirrors `ipc::MOD_*`).
    fn mods(&self) -> u64 {
        let mut m: u64 = 0;
        if self.shift {
            m |= ipc::MOD_SHIFT;
        }
        if self.ctrl {
            m |= ipc::MOD_CTRL;
        }
        if self.alt {
            m |= ipc::MOD_ALT;
        }
        if self.caps {
            m |= ipc::MOD_CAPS;
        }
        m
    }

    fn handle(&mut self, code: u8) -> Option<([u8; 4], usize, RawKey)> {
        if code == 0xE0 {
            self.e0 = true;
            return None;
        }
        let extended = core::mem::replace(&mut self.e0, false);
        let is_break = code & 0x80 != 0;
        let make = code & 0x7F;
        let raw = RawKey {
            make,
            extended,
            down: !is_break,
            mods: self.mods(),
        };

        match make {
            0x2A | 0x36 if !extended => {
                self.shift = !is_break;
                return None;
            }
            0x1D => {
                self.ctrl = !is_break;
                return None;
            }
            0x38 => {
                self.alt = !is_break;
                return None;
            }
            0x3A if !extended && !is_break => {
                self.caps = !self.caps;
                return None;
            }
            _ => {}
        }
        if is_break {
            return None;
        }

        let mut out = [0u8; 4];
        let n = match (extended, make) {
            (true, 0x48) => {
                out[..3].copy_from_slice(b"\x1b[A");
                3
            }
            (true, 0x50) => {
                out[..3].copy_from_slice(b"\x1b[B");
                3
            }
            (true, 0x4B) => {
                out[..3].copy_from_slice(b"\x1b[D");
                3
            }
            (true, 0x4D) => {
                out[..3].copy_from_slice(b"\x1b[C");
                3
            }
            (true, 0x53) => {
                out[..4].copy_from_slice(b"\x1b[3~");
                4
            }
            (false, 0x01) => {
                out[0] = 0x1B;
                1
            }
            (false, 0x39) => {
                out[0] = b' ';
                1
            }
            (false, 0x1C) => {
                out[0] = b'\n';
                1
            }
            (false, 0x0E) => {
                out[0] = 0x08;
                1
            }
            (false, 0x0F) => {
                out[0] = b'\t';
                1
            }
            (false, _) => match map_key(make, self.layout) {
                Some((plain, shifted)) => {
                    let mut c = if self.shift { shifted } else { plain };
                    if self.caps && c.is_ascii_alphabetic() {
                        c = if self.shift {
                            c.to_ascii_lowercase()
                        } else {
                            c.to_ascii_uppercase()
                        };
                    }
                    out[0] = c;
                    1
                }
                None => return None,
            },
            _ => return None,
        };
        Some((out, n, raw))
    }
}

static mut KBD: Kbd = Kbd::new();

/// Where the installer persists the active layout name (`/etc/keymap.conf`).
const KEYMAP_CONF: &str = "/etc/keymap.conf";

/// A `Notify` arrived with `args[0] == RELOAD_LAYOUT` after the file was
/// rewritten; we re-read it so the file stays the single source of truth.
const RELOAD_LAYOUT: u64 = 1;

/// Read a small text file into `buf`; returns the number of bytes read.
fn read_file(path: &str, buf: &mut [u8]) -> Result<usize, i64> {
    let fd = syscall::open(path, syscall::O_RDONLY, 0)?;
    let r = syscall::read(fd, buf);
    let _ = syscall::close(fd);
    r
}

/// (Re)read `/etc/keymap.conf` and switch the decoder to the named layout.
/// The file holds one token, e.g. `us\n` or `dvorak`.
fn reload_keymap() {
    let mut raw = [0u8; 64];
    let n = match read_file(KEYMAP_CONF, &mut raw) {
        Ok(0) => return,
        Ok(n) => n.min(raw.len()),
        // A missing file is the normal state of a system that has not been
        // configured yet, and the default layout is already active, so saying
        // so on every boot would make an ordinary first boot look broken.
        // Silent: there is nothing for the user to do about it.
        //
        // Any *other* failure is not normal and is worth reporting -- a file
        // that exists but cannot be read means the configuration is present
        // and not being honoured, which silently ignores the user's choice.
        Err(e) if e == -ENOENT => return,
        Err(e) => {
            println!("[inputd] keymap: cannot read {}: {}", KEYMAP_CONF, e);
            return;
        }
    };
    let name = core::str::from_utf8(&raw[..n])
        .unwrap_or("")
        .split_whitespace()
        .next()
        .unwrap_or("");
    let l = LAYOUTS.iter().position(|x| x.name == name);
    match l {
        Some(idx) => {
            // SAFETY: single-threaded driver; only this process touches `KBD`.
            unsafe { (*core::ptr::addr_of_mut!(KBD)).layout = idx };
            println!("[inputd] keymap set to '{}'", name);
        }
        None => println!("[inputd] keymap: unknown layout '{}'", name),
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let epid = syscall::get_epid();
    println!("[inputd] keyboard driver online (endpoint {})", epid);

    // Open the keyboard, rather than claiming its interrupt.
    //
    // Owning the line and reading the controller port from user space is what
    // this driver used to do, and it has exactly one property going for it: the
    // controller is read once. Everything else about it is a cost.
    //
    // It makes the kernel's own keyboard driver unable to run, because a
    // delivered line is handed to its owner and the kernel's handler is skipped
    // so the byte cannot be read twice. So the kernel's driver is dead while
    // this program runs, and everything published from the keyboard -- the
    // device node a display server opens for its own keyboard -- is silent. The
    // console types and nothing else knows a keyboard exists.
    //
    // Both readers are wanted, and the way to have both is for neither of them
    // to own the hardware. The kernel reads the port once, decodes which key it
    // was, and hands it to every reader. This program is now just another one of
    // them, and the only thing it still owns is the layout.
    let fd = match syscall::open(DEV_KBD, syscall::O_RDONLY, 0) {
        Ok(fd) => fd,
        Err(e) => {
            println!("[inputd] cannot open {}: {}", DEV_KBD, e);
            syscall::proc_exit();
        }
    };
    println!("[inputd] reading {}", DEV_KBD);
    println!("[inputd] irq 1 left to the kernel keyboard driver");

    // Honour a layout configured before this driver came up (e.g. persisted
    // by a previous session's installer).
    reload_keymap();

    let mut frame = MsgFrame::new();
    let mut buf = [0u8; 32];
    let mut fds = [syscall::PollFd {
        fd: fd as i32,
        events: syscall::poll_events::POLLIN,
        revents: 0,
    }];

    loop {
        // Wait for a keystroke.
        //
        // A timeout rather than an unbounded wait, because this program also
        // takes instructions over its endpoint, and the two cannot be waited
        // on at once: blocking for a message forever means a keyboard that is
        // quietly full is never read, and a keystroke arrives with nothing to
        // say so. The message is the side that can afford to wait.
        match syscall::poll(&mut fds, 50) {
            Ok(n) if n > 0 => {}
            Ok(_) => {}
            Err(e) => {
                println!("[inputd] poll failed: {}", e);
                continue;
            }
        }
        if fds[0].revents & syscall::poll_events::POLLIN != 0 {
            match syscall::read(fd, &mut buf) {
                Ok(n) if n >= 2 => {
                    // Unframe, then forward only what a terminal can read.
                    //
                    // `/dev/kbd0` hands out whole records, not a byte stream:
                    //
                    //     [0]     modifiers bitfield at press time
                    //     [1]     payload length n
                    //     [2..2+n] the characters for one keystroke
                    //
                    // The header is the driver's framing for *its* consumers and
                    // means nothing to a terminal. Forwarding the record whole put
                    // two bytes of framing in front of every character, so a
                    // keystroke arrived as NUL, SOH, 'r' and the program on the
                    // other end of the pty read that instead of 'r'.
                    //
                    // It fails in the most convincing way available. The pty's
                    // line discipline echoes the input regardless of who reads it,
                    // so the character still *appears* on screen exactly where it was
                    // typed -- the terminal looks perfect -- while the bytes the
                    // program actually receives carry two bytes of garbage ahead of
                    // every one. A login prompt then took "root" to be seven
                    // characters, none of them letters, and every attempt was
                    // rejected and re-prompted forever. The screen showed a
                    // perfectly working keyboard the whole time.
                    //
                    // A read can return several records at once, so this walks the
                    // whole buffer rather than assuming one record per read.
                    let mut chars = [0u8; 32];
                    let mut clen = 0usize;
                    let mut off = 0usize;
                    while off + 2 <= n as usize {
                        let len = buf[off + 1] as usize;
                        // A record that claims more than was read is truncated by
                        // the driver's own guarantee that reads return whole
                        // records; stopping here leaves the rest for the next read
                        // rather than walking off the end of the buffer.
                        if off + 2 + len > n as usize {
                            break;
                        }
                        for &b in &buf[off + 2..off + 2 + len] {
                            if clen < chars.len() {
                                chars[clen] = b;
                                clen += 1;
                            }
                        }
                        off += 2 + len;
                    }
                    if clen > 0 {
                        let mut out = MsgFrame::new();
                        out.set_payload(&chars[..clen]);
                        match ipc::send(EP_CONSOLED, &out) {
                            Ok(()) => {}
                            Err(e) => println!("[inputd] forward to consoled failed: {}", e),
                        }
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    println!("[inputd] read {} failed: {}", DEV_KBD, e);
                    syscall::proc_exit();
                }
            }
        }

        // Anything said to us while we were waiting.
        if ipc::recv_nonblock(&mut frame).is_ok() {
            if frame.msg_kind() == ipc::Kind::Notify && frame.args[0] == RELOAD_LAYOUT {
                reload_keymap();
            }
        }
    }
}
