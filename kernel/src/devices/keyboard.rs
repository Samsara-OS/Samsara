// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! ps2 keyboard driver: scancode set 1 decoding.

use super::ps2;
use super::queue::ByteQueue;
use alloc::vec::Vec;
use crate::sync::Spinlock;

pub mod mods {
    pub const SHIFT: u8 = 1 << 0;
    pub const CAPS: u8 = 1 << 1;
    pub const CTRL: u8 = 1 << 2;
    pub const ALT: u8 = 1 << 3;
}

struct KbdState {
    queue: ByteQueue,
    modifiers: u8,
    extended_pending: bool,
    /// bytes left to swallow from a Pause sequence (`E1 1D 45`).
    skip: u8,
    /// LED bits waiting for the keyboard to acknowledge the LED command.
    led_pending: Option<u8>,
    caps_led_on: bool,
    /// true between the make and break of the caps-lock key
    caps_pressed: bool,
}

static STATE: Spinlock<KbdState> = Spinlock::new(KbdState {
    queue: ByteQueue::new(),
    modifiers: 0,
    extended_pending: false,
    skip: 0,
    led_pending: None,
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

/// Linux key code for a set 1 make code.
fn evdev_code(make: u8, extended: bool) -> Option<u16> {
    if !extended {
        // Linux numbered these after set 1, so they map one to one.
        return (0x01..=0x58).contains(&make).then_some(u16::from(make));
    }
    Some(match make {
        0x1C => 96,  // keypad enter
        0x1D => 97,  // right ctrl
        0x35 => 98,  // keypad slash
        0x37 => 99,  // print screen
        0x38 => 100, // right alt
        0x47 => 102, // home
        0x48 => 103, // up
        0x49 => 104, // page up
        0x4B => 105, // left
        0x4D => 106, // right
        0x4F => 107, // end
        0x50 => 108, // down
        0x51 => 109, // page down
        0x52 => 110, // insert
        0x53 => 111, // delete
        0x5B => 125, // left meta
        0x5C => 126, // right meta
        0x5D => 127, // menu
        // includes the fake shifts (E0 2A / E0 36) sent around navigation keys
        _ => return None,
    })
}

/// Queue a modifier-only change. Without this a released Ctrl/Shift/Alt stayed logically down until
fn push_modifiers(s: &mut KbdState) {
    let event = [s.modifiers, 0];
    s.queue.push(&event);
}

pub(super) fn handle_scancode(code: u8) {
    let mut s = STATE.lock();

    // Acknowledgments arrive in the data stream; never wait for them here, as that
    // would swallow mouse bytes.
    if code == ps2::RESP_ACK {
        if let Some(bits) = s.led_pending.take() {
            ps2::write_data(bits);
        }
        return;
    }
    if code == ps2::RESP_RESEND {
        s.led_pending = None;
        return;
    }
    if s.skip > 0 {
        s.skip -= 1;
        return;
    }
    if code == 0xE1 {
        s.skip = 2;
        return;
    }

    if code == 0xE0 {
        s.extended_pending = true;
        return;
    }
    let extended = core::mem::replace(&mut s.extended_pending, false);

    let is_break = code & 0x80 != 0;
    let make = code & 0x7F;

    // Real press and release go to evdev; everything below only cooks text for /dev/kbd0.
    if let Some(key) = evdev_code(make, extended) {
        crate::devices::input::keyboard_key(key, !is_break);
    }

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
        // set the LED; caps lock is bit 2
        s.led_pending = Some(if led_on { 0x04 } else { 0x00 });
        ps2::write_data(0xED);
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
}

pub(crate) fn irq_handler() {
    ps2::service();
}

pub fn poll() {
    ps2::service();
}

pub fn init(available: bool) {
    if !available {
        crate::log::kwarn!("kbd: no keyboard detected; driver idle");
        return;
    }
    crate::interrupts::idt::route_irq(1, irq_handler);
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

    fn park(&self, _task: usize, _interest: u16) -> bool {
        STATE.lock().queue.poll_park()
    }

    fn unpark(&self, _task: usize) {
        STATE.lock().queue.poll_cancel();
    }

    fn name(&self) -> &'static str {
        "ps2-set1-keyboard"
    }
}
