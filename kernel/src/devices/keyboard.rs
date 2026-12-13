// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! ps2 keyboard driver: scancode set 1 decoding.

use super::ps2::{self, DATA_PORT};
use super::queue::ByteQueue;
use alloc::vec::Vec;
use crate::io::{inb, outb};
use crate::sync::Spinlock;

pub mod mods {
    pub const SHIFT: u8 = 1 << 0;
    pub const CAPS: u8 = 1 << 1;
    pub const CTRL: u8 = 1 << 2;
    pub const ALT: u8 = 1 << 3;
}

struct KbdState {
    queue: ByteQueue,
    inbox: ByteQueue,
    modifiers: u8,
    extended_pending: bool,
    caps_led_on: bool,
    /// true between the make and break of the caps-lock key, so typematic
    /// repeats do not toggle the latch over and over.
    caps_pressed: bool,
}

static STATE: Spinlock<KbdState> = Spinlock::new(KbdState {
    queue: ByteQueue::new(),
    inbox: ByteQueue::new(),
    modifiers: 0,
    extended_pending: false,
    caps_led_on: false,
    caps_pressed: false,
});

const KEYMAP: &[(u8, u8)] = &[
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
    // 0x0E backspace, 0x0F tab handled specially; map skips over them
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
    // 0x1C enter, 0x1D ctrl special
    (b'a', b'A'), // 0x1E
    (b's', b'S'),
    (b'd', b'D'),
    (b'f', b'F'),
    (b'g', b'G'),
    (b'h', b'H'),
    (b'j', b'J'),
    (b'k', b'K'),
    (b'l', b'L'),   // 0x26
    (b';', b':'),   // 0x27
    (b'\'', b'"'),  // 0x28
    (b'`', b'~'),   // 0x29
    // 0x2A left shift special
    (b'\\', b'|'),  // 0x2B
    (b'z', b'Z'),   // 0x2C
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

fn map_key(make: u8) -> Option<(u8, u8)> {
    match make {
        0x02..=0x0D => KEYMAP.get((make - 0x02) as usize).copied(),
        0x10..=0x1B => KEYMAP.get((make - 0x10 + 12) as usize).copied(),
        0x1E..=0x29 => KEYMAP.get((make - 0x1E + 24) as usize).copied(),
        0x2B => KEYMAP.get(36).copied(),
        0x2C..=0x35 => KEYMAP.get((make - 0x2C + 37) as usize).copied(),
        _ => None,
    }
}

fn sync_caps_led(on: bool) {
    // led command: ED <bits>; caps is bit 2
    if ps2::device_command_first(0xED) {
        let mut guard = 50_000u32;
        while crate::io::inb(0x64) & 0x02 != 0 && guard > 0 {
            guard -= 1;
            core::hint::spin_loop();
        }
        outb(DATA_PORT, if on { 0x04 } else { 0x00 });
    }
}

/// Queue a modifier-only change.  Without this a released Ctrl/Shift/Alt
/// stayed logically down until the next printable key, which left clients
/// seeing sticky modifiers and broke copy/paste shortcuts.
fn push_modifiers(s: &mut KbdState) {
    let event = [s.modifiers, 0];
    s.queue.push(&event);
    s.inbox.push(&event);
}

fn handle_scancode(code: u8) {
    let mut s = STATE.lock();

    if code == 0xE0 {
        s.extended_pending = true;
        return;
    }
    let extended = core::mem::replace(&mut s.extended_pending, false);

    let is_break = code & 0x80 != 0;
    let make = code & 0x7F;

    // modifier transitions
    if make == 0x3A && !extended {
        if is_break {
            s.caps_pressed = false;
            return;
        }
        // A held key sends make codes repeatedly; only the first one latches.
        if s.caps_pressed {
            return;
        }
        s.caps_pressed = true;
        s.caps_led_on = !s.caps_led_on;
        let led_on = s.caps_led_on;
        if led_on {
            s.modifiers |= mods::CAPS;
        } else {
            s.modifiers &= !mods::CAPS;
        }
        push_modifiers(&mut s);
        drop(s);
        sync_caps_led(led_on);
        return;
    }
    let bit = match make {
        0x2A | 0x36 if !extended => Some(mods::SHIFT),
        0x1D => Some(mods::CTRL),
        0x38 => Some(mods::ALT),
        _ => None,
    };
    if let Some(bit) = bit {
        let was = s.modifiers & bit != 0;
        let now = !is_break;
        if was != now {
            if now {
                s.modifiers |= bit;
            } else {
                s.modifiers &= !bit;
            }
            push_modifiers(&mut s);
        }
        return;
    }

    if is_break {
        return;
    }

    let mods_now = s.modifiers;
    let shift = mods_now & mods::SHIFT != 0;
    let caps = mods_now & mods::CAPS != 0;

    let payload: alloc::vec::Vec<u8> = match (extended, make) {
        (true, 0x48) => b"\x1b[A".to_vec(),  // Up
        (true, 0x50) => b"\x1b[B".to_vec(),  // Down
        (true, 0x4B) => b"\x1b[D".to_vec(),  // Left
        (true, 0x4D) => b"\x1b[C".to_vec(),  // Right
        (true, 0x53) => b"\x1b[3~".to_vec(), // Delete
        (true, 0x47) => b"\x1b[H".to_vec(),  // Home
        (true, 0x4F) => b"\x1b[F".to_vec(),  // End
        (true, 0x49) => b"\x1b[5~".to_vec(), // PageUp
        (true, 0x51) => b"\x1b[6~".to_vec(), // PageDown
        (true, 0x1C) => b"\n".to_vec(),      // Keypad Enter
        (false, 0x39) => b" ".to_vec(),      // Space
        (false, 0x1C) => b"\n".to_vec(),     // Enter
        (false, 0x0E) => b"\x08".to_vec(),   // Backspace
        (false, 0x0F) => b"\t".to_vec(),     // Tab
        (false, _) => match map_key(make) {
            Some((plain, shifted)) => {
                let mut c = if shift { shifted } else { plain };
                if caps && c.is_ascii_alphabetic() {
                    c = if shift {
                        c.to_ascii_lowercase()
                    } else {
                        c.to_ascii_uppercase()
                    };
                }
                alloc::vec![c]
            }
            None => return,
        },
        _ => return,
    };

    let mut event = Vec::with_capacity(payload.len() + 2);
    event.push(mods_now);
    event.push(payload.len() as u8);
    event.extend_from_slice(&payload);
    s.queue.push(&event);
    s.inbox.push(&event);
}

pub(crate) fn irq_handler() {
    // only bytes from the first port
    if ps2::status_has_output() && !ps2::status_is_aux() {
        let code = inb(DATA_PORT);
        handle_scancode(code);
        // wakes readers parked on the input device
        crate::devices::input::notify_driver_input();
    }
}

pub fn poll() {
    while ps2::status_has_output() && !ps2::status_is_aux() {
        let code = inb(DATA_PORT);
        handle_scancode(code);
        crate::devices::input::notify_driver_input();
    }
}

pub fn init(available: bool) {
    if !available {
        crate::log::kwarn!("kbd: no keyboard detected; driver idle");
        return;
    }
    crate::interrupts::idt::route_irq(1, irq_handler);
}

pub fn take_events(buf: &mut [u8]) -> usize {
    // whole keystrokes only
    STATE.lock().inbox.try_read_variable(buf, 2)
}

pub fn has_pending() -> bool {
    let s = STATE.lock();
    // either copy
    s.queue.has_data() || s.inbox.has_data()
}

/// evdev consumes `inbox`, not the char-device `queue`; reporting the other
/// copy as readable made libinput poll/read in a loop for events it could
/// never see.
pub fn has_inbox() -> bool {
    STATE.lock().inbox.has_data()
}

pub struct KbdDevice;

impl driver_common::CharDevice for KbdDevice {
    /// whole keystrokes only
    fn read(&self, buf: &mut [u8]) -> usize {
        STATE.lock().queue.try_read_variable(buf, 2)
    }

    fn write(&self, _buf: &[u8]) -> usize {
        0
    }

    fn has_data(&self) -> bool {
        STATE.lock().queue.has_data()
    }

    fn park(&self, task: usize, interest: u16) -> bool {
        let _ = task;
        STATE.lock().queue.poll_park()
    }

    fn unpark(&self, task: usize) {
        let _ = task;
        STATE.lock().queue.poll_cancel();
    }

    fn name(&self) -> &'static str {
        "ps2-set1-keyboard"
    }
}
