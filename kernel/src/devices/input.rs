// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! `/dev/input/event0`: one evdev-style stream for keyboard and mouse.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::sync::Arc;
use alloc::vec::Vec;
use driver_common::CharDevice;
use crate::sync::Spinlock;
use crate::vfs::FsError;

const INPUT_EVENT_SIZE: usize = 24;

// linux/input-event-codes.h

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;

const SYN_REPORT: u16 = 0;

const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_WHEEL: u16 = 0x08;
const REL_WHEEL_HI_RES: u16 = 0x0b;

mod key {
    pub const ESC: u16 = 1;
    pub const BACKSPACE: u16 = 14;
    pub const TAB: u16 = 15;
    pub const ENTER: u16 = 28;
    pub const LEFTCTRL: u16 = 29;
    pub const LEFTSHIFT: u16 = 42;
    pub const LEFTALT: u16 = 56;
    pub const CAPSLOCK: u16 = 58;
    pub const SPACE: u16 = 57;
    pub const F1: u16 = 59;
    pub const RIGHTSHIFT: u16 = 54;
    pub const RIGHTCTRL: u16 = 97;
    pub const RIGHTALT: u16 = 100;
    pub const HOME: u16 = 102;
    pub const UP: u16 = 103;
    pub const PAGEUP: u16 = 104;
    pub const LEFT: u16 = 105;
    pub const RIGHT: u16 = 106;
    pub const DOWN: u16 = 108;
    pub const END: u16 = 107;
    pub const PAGEDOWN: u16 = 109;
    pub const INSERT: u16 = 110;
    pub const DELETE: u16 = 111;
    pub const KPENTER: u16 = 96;
    pub const BTN_LEFT: u16 = 0x110;
    pub const BTN_RIGHT: u16 = 0x111;
    pub const BTN_MIDDLE: u16 = 0x112;
    pub const BTN_SIDE: u16 = 0x113;
    pub const BTN_EXTRA: u16 = 0x114;
}

const KEY_1: u16 = 2;

const QWERTY_ROWS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
const QWERTY_ROWS_AT: [u16; 3] = [16, 30, 44];
const KEY_MINUS: u16 = 12;
const KEY_EQUAL: u16 = 13;
const KEY_SEMICOLON: u16 = 39;
const KEY_APOSTROPHE: u16 = 40;
const KEY_GRAVE: u16 = 41;
const KEY_COMMA: u16 = 51;
const KEY_DOT: u16 = 52;
const KEY_SLASH: u16 = 53;
const KEY_LEFTBRACE: u16 = 26;
const KEY_RIGHTBRACE: u16 = 27;
const KEY_BACKSLASH: u16 = 43;

// keep in step with devices::keyboard::mods
const MOD_SHIFT: u8 = 1 << 0;
const MOD_CAPS: u8 = 1 << 1;
const MOD_CTRL: u8 = 1 << 2;
const MOD_ALT: u8 = 1 << 3;

/// An unread event stream must not be able to exhaust the kernel heap.
const MAX_OUTBOX: usize = 1024;

struct Channel {
    outbox: VecDeque<[u8; INPUT_EVENT_SIZE]>,
    waiters: Vec<crate::task::TaskId>,
}

impl Channel {
    const fn new() -> Self {
        Channel {
            outbox: VecDeque::new(),
            waiters: Vec::new(),
        }
    }
}

struct State {
    mouse: Channel,
    keyboard: Channel,
    mods: u8,
    /// current caps-lock latch, mirrored from the keyboard driver.
    caps: bool,
}

static STATE: Spinlock<State> = Spinlock::new(State {
    mouse: Channel::new(),
    keyboard: Channel::new(),
    mods: 0,
    caps: false,
});

impl State {
    fn channel(&mut self, source: Source) -> &mut Channel {
        match source {
            Source::Mouse => &mut self.mouse,
            Source::Keyboard => &mut self.keyboard,
        }
    }
}

fn emit(source: Source, kind: u16, code: u16, value: i32) {
    let mut s = STATE.lock();
    let mut ev = [0u8; INPUT_EVENT_SIZE];
    // evdev stamps events from CLOCK_MONOTONIC; libinput compares these
    // against its own clock to filter motion and schedule debounce timers,
    // so a zero timestamp reads as an event ~40s in the past.
    let now = crate::time::millis();
    ev[0..8].copy_from_slice(&((now / 1000) as i64).to_ne_bytes());
    ev[8..16].copy_from_slice(&(((now % 1000) * 1000) as i64).to_ne_bytes());
    ev[16..18].copy_from_slice(&kind.to_ne_bytes());
    ev[18..20].copy_from_slice(&code.to_ne_bytes());
    ev[20..24].copy_from_slice(&value.to_ne_bytes());
    let woken = {
        let ch = s.channel(source);
        if ch.outbox.len() >= MAX_OUTBOX {
            // Drop the oldest event: a stuck client should lose history,
            // not grow the kernel heap without bound.
            ch.outbox.pop_front();
        }
        ch.outbox.push_back(ev);
        // wake every waiter: a task not registered here when its event
        // arrives never gets woken
        core::mem::take(&mut ch.waiters)
    };
    if !woken.is_empty() {
        drop(s);
        for t in woken {
            crate::task::sched::wake(t);
        }
    }
}

pub fn notify_driver_input() {
    // convert before waking, not just wake
    pump_keyboard();
    pump_mouse();

    // waiters drained from both channels
    let woken = {
        let mut s = STATE.lock();
        let mut v = core::mem::take(&mut s.mouse.waiters);
        v.append(&mut s.keyboard.waiters);
        v
    };
    if !woken.is_empty() {
        for t in woken {
            crate::task::sched::wake(t);
        }
    }
}

fn sync(source: Source) {
    emit(source, EV_SYN, SYN_REPORT, 0);
}

fn keycode_for(ch: u8, mods: u8) -> Option<u16> {
    let shift = mods & MOD_SHIFT != 0;
    Some(match ch {
        0x1b => key::ESC,
        0x08 => key::BACKSPACE,
        0x09 => key::TAB,
        b'\r' | b'\n' => key::ENTER,
        b' ' => key::SPACE,
        // KEY_1..KEY_9 consecutive, KEY_0 right after
        b'1'..=b'9' => KEY_1 + (ch - b'1') as u16,
        b'0' => KEY_1 + 9,
        b'a'..=b'z' => letter(ch),
        b'A'..=b'Z' => letter(ch + (b'a' - b'A')),
        _ => punctuation(ch, shift)?,
    })
}

fn letter(ch: u8) -> u16 {
    for (row, at) in QWERTY_ROWS_AT.iter().enumerate() {
        if let Some(i) = QWERTY_ROWS[row].find(ch as char) {
            return at + i as u16;
        }
    }
    0
}

fn punctuation(ch: u8, shift: bool) -> Option<u16> {
    Some(match (ch, shift) {
        // `-` and `_` are the same physical key, so shift is ignored here
        (b'-', _) | (b'_', _) => KEY_MINUS,
        (b'=', _) | (b'+', _) => KEY_EQUAL,
        (b'[', _) | (b'{', _) => KEY_LEFTBRACE,
        (b']', _) | (b'}', _) => KEY_RIGHTBRACE,
        (b'\\', _) | (b'|', _) => KEY_BACKSLASH,
        (b';', false) | (b':', true) => KEY_SEMICOLON,
        (b'\'', false) | (b'"', true) => KEY_APOSTROPHE,
        (b'`', false) | (b'~', true) => KEY_GRAVE,
        (b',', false) | (b'<', true) => KEY_COMMA,
        (b'.', false) | (b'>', true) => KEY_DOT,
        (b'/', false) | (b'?', true) => KEY_SLASH,
        // shifted punctuation maps to the digit key: `!` is Shift+1
        (b'!', _) => KEY_1,
        (b'@', _) => KEY_1 + 1,
        (b'#', _) => KEY_1 + 2,
        (b'$', _) => KEY_1 + 3,
        (b'%', _) => KEY_1 + 4,
        (b'^', _) => KEY_1 + 5,
        (b'&', _) => KEY_1 + 6,
        (b'*', _) => KEY_1 + 7,
        (b'(', _) => KEY_1 + 8,
        (b')', _) => KEY_1 + 9,
        _ => return None,
    })
}

/// Forward a caps-lock latch transition as a real key event, so clients and
/// libinput can update their modifier state instead of only seeing the
/// shifted letter that follows.
fn set_caps(on: bool) {
    let changed = {
        let mut s = STATE.lock();
        let changed = s.caps != on;
        if changed {
            s.caps = on;
        }
        changed
    };
    if changed {
        emit(Source::Keyboard, EV_KEY, key::CAPSLOCK, 1);
        emit(Source::Keyboard, EV_KEY, key::CAPSLOCK, 0);
    }
}

fn set_modifier(code: u16, on: bool) {
    let bit = match code {
        key::LEFTSHIFT | key::RIGHTSHIFT => MOD_SHIFT,
        key::LEFTCTRL | key::RIGHTCTRL => MOD_CTRL,
        key::LEFTALT | key::RIGHTALT => MOD_ALT,
        _ => return,
    };
    let mut s = STATE.lock();
    if (s.mods & bit != 0) == on {
        return;
    }
    if on {
        s.mods |= bit;
    } else {
        s.mods &= !bit;
    }
    drop(s);
    emit(Source::Keyboard, EV_KEY, code, if on { 1 } else { 0 });
}

fn pump_keyboard() {
    // room for a few keystrokes; the queue never splits one, so this only
    // bounds how many are taken per pass
    let mut chunk = [0u8; 32];
    loop {
        let n = crate::devices::keyboard::take_events(&mut chunk);
        if n == 0 {
            break;
        }
        translate_keyboard(&chunk[..n]);
    }
}

/// Arrow and navigation keys reach the driver as their terminal escape
/// sequence, not as printable text.  Without this table an arrow key became
/// the three key events ESC, `[` and a letter, which a terminal emulator
/// cannot distinguish from typing a CSI command (and dialog treated the
/// resulting bytes as a screen reset).  Payloads are matched whole and per
/// keystroke, so a user literally typing ESC `[` A still types three keys.
fn sequence_key(payload: &[u8]) -> Option<u16> {
    Some(match payload {
        b"\x1b[A" => key::UP,
        b"\x1b[B" => key::DOWN,
        b"\x1b[C" => key::RIGHT,
        b"\x1b[D" => key::LEFT,
        b"\x1b[3~" => key::DELETE,
        b"\x1b[H" => key::HOME,
        b"\x1b[F" => key::END,
        b"\x1b[5~" => key::PAGEUP,
        b"\x1b[6~" => key::PAGEDOWN,
        _ => return None,
    })
}

fn translate_keyboard(bytes: &[u8]) {
    // The queue hands out whole keystrokes: [modifiers, length, payload...].
    // Each one is translated on its own so an escape sequence stays one key.
    let mut off = 0;
    while off + 2 <= bytes.len() {
        let mods = bytes[off];
        let len = bytes[off + 1] as usize;
        let end = off + 2 + len;
        if end > bytes.len() {
            break;
        }
        let payload = &bytes[off + 2..end];
        off = end;

        // evdev wants modifiers as key events of their own, not inferred
        set_caps(mods & MOD_CAPS != 0);
        set_modifier(key::LEFTSHIFT, mods & MOD_SHIFT != 0);
        set_modifier(key::LEFTCTRL, mods & MOD_CTRL != 0);
        set_modifier(key::LEFTALT, mods & MOD_ALT != 0);

        if let Some(code) = sequence_key(payload) {
            emit(Source::Keyboard, EV_KEY, code, 1);
            emit(Source::Keyboard, EV_KEY, code, 0);
            continue;
        }
        for &ch in payload {
            if let Some(code) = keycode_for(ch, mods) {
                // press and release together
                emit(Source::Keyboard, EV_KEY, code, 1);
                emit(Source::Keyboard, EV_KEY, code, 0);
            }
        }
    }
    sync(Source::Keyboard);
}

fn pump_mouse() {
    // whole records; the queue enforces that anyway
    let mut chunk = [0u8; 30];
    loop {
        let n = crate::devices::mouse::take_events(&mut chunk);
        if n == 0 {
            break;
        }
        translate_mouse(&chunk[..n]);
    }
}

fn translate_mouse(bytes: &[u8]) {
    let mut off = 0;
    while off + crate::devices::mouse::RECORD_LEN <= bytes.len() {
        let rec = &bytes[off..off + crate::devices::mouse::RECORD_LEN];
        off += crate::devices::mouse::RECORD_LEN;

        let buttons = rec[0];
        let wheel = rec[1] as i8;
        let dx = i16::from_le_bytes([rec[2], rec[3]]);
        let dy = i16::from_le_bytes([rec[4], rec[5]]);

        // evdev order: motion axes first, then button state
        if dx != 0 {
            emit(Source::Mouse, EV_REL, REL_X, dx as i32);
        }
        if dy != 0 {
            emit(Source::Mouse, EV_REL, REL_Y, dy as i32);
        }
        if wheel != 0 {
            // Linux wheel devices advertise both the discrete and the
            // high-resolution axis; libinput prefers the latter for smooth
            // scrolling and ignores the low-res one once it is present.
            emit(Source::Mouse, EV_REL, REL_WHEEL, i32::from(wheel));
            emit(
                Source::Mouse,
                EV_REL,
                REL_WHEEL_HI_RES,
                i32::from(wheel) * 120,
            );
        }
        // full button state every time, not just the buttons that changed
        emit(Source::Mouse, EV_KEY, key::BTN_LEFT, i32::from(buttons & 1 != 0));
        emit(Source::Mouse, EV_KEY, key::BTN_RIGHT, i32::from(buttons & 2 != 0));
        emit(Source::Mouse, EV_KEY, key::BTN_MIDDLE, i32::from(buttons & 4 != 0));
        emit(Source::Mouse, EV_KEY, key::BTN_SIDE, i32::from(buttons & 8 != 0));
        emit(Source::Mouse, EV_KEY, key::BTN_EXTRA, i32::from(buttons & 16 != 0));
        sync(Source::Mouse);
    }
}


fn device_has_data(source: Source) -> bool {
    // source queues checked before this device's lock
    if source.driver_pending() {
        return true;
    }
    // also the outbox, so nonblocking polls see already-converted events
    !STATE.lock().channel(source).outbox.is_empty()
}

fn device_park(source: Source, task: usize, interest: u16) -> bool {
    // same ordering as has_data: source queues before the lock
    if source.driver_pending() {
        return true;
    }
    {
        let mut s = STATE.lock();
        let ch = s.channel(source);
        if !ch.outbox.is_empty() {
            return true;
        }
        let id = crate::task::TaskId(task);
        if !ch.waiters.contains(&id) {
            ch.waiters.push(id);
        }
    }
    // recheck after registering to close the lost-wakeup window
    !source.driver_pending() && STATE.lock().channel(source).outbox.is_empty()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Keyboard,
    Mouse,
}

impl Source {
    fn driver_pending(self) -> bool {
        match self {
            Source::Keyboard => crate::devices::keyboard::has_inbox(),
            Source::Mouse => crate::devices::mouse::has_inbox(),
        }
    }

    fn pump(self) {
        match self {
            Source::Keyboard => pump_keyboard(),
            Source::Mouse => pump_mouse(),
        }
    }
}

pub struct InputDevice {
    source: Source,
}

impl CharDevice for InputDevice {
    fn read(&self, buf: &mut [u8]) -> usize {
        // pump first so a read doesn't come back empty while the driver has input
        self.source.pump();

        let mut s = STATE.lock();
        let mut n = 0;
        // whole events only; a truncated input_event parses as a garbage keycode
        while n + INPUT_EVENT_SIZE <= buf.len() {
            match s.channel(self.source).outbox.pop_front() {
                Some(ev) => {
                    buf[n..n + INPUT_EVENT_SIZE].copy_from_slice(&ev);
                    n += INPUT_EVENT_SIZE;
                }
                None => break,
            }
        }
        n
    }

    fn write(&self, _buf: &[u8]) -> usize {
        0
    }

    fn has_data(&self) -> bool {
        // drain the controller before answering
        if !crate::interrupts::idt::irq_routed(12) {
            crate::devices::mouse::poll();
        }
        if !crate::interrupts::idt::irq_routed(1) {
            crate::devices::keyboard::poll();
        }
        device_has_data(self.source)
    }

    fn park(&self, task: usize, interest: u16) -> bool {
        if !crate::interrupts::idt::irq_routed(12) {
            crate::devices::mouse::poll();
        }
        if !crate::interrupts::idt::irq_routed(1) {
            crate::devices::keyboard::poll();
        }
        device_park(self.source, task, interest)
    }

    fn unpark(&self, task: usize) {
        // only this task's cancellation; others may still be parked here
        STATE.lock().channel(self.source).waiters.retain(|t| t.0 != task);
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), crate::vfs::FsError> {
        evdev_ioctl(cmd, data, self.source)
    }

    fn name(&self) -> &'static str {
        "samsara-input-event"
    }
}

// evdev ioctls

fn ioc_parts(cmd: u32) -> Option<(u32, u32, u32, u32)> {
    let dir = cmd >> 30;
    let size = (cmd >> 16) & 0x3fff;
    let typ = (cmd >> 8) & 0xff;
    let nr = cmd & 0xff;
    Some((dir, size, typ, nr))
}

const EVIOCGRAB: u32 = 0x4004_4590;
const EVIOCREVOKE: u32 = 0x4004_4591;

/// `struct input_id`; the kernel fills it from the device's identity.
#[repr(C)]
#[derive(Clone, Copy)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}
const _: () = assert!(core::mem::size_of::<InputId>() == 8);

fn source_name(source: Source) -> &'static [u8] {
    match source {
        // Names the kernel's i8042 drivers would give these devices.  The
        // name is what an input stack displays and what libudev exposes.
        Source::Keyboard => b"AT Translated Set 2 keyboard\0",
        Source::Mouse => b"PS/2 Generic Mouse\0",
    }
}

fn source_id(source: Source) -> InputId {
    InputId {
        bustype: 0x11, // BUS_I8042
        vendor: 0x0001,
        product: match source {
            Source::Keyboard => 0x0001,
            Source::Mouse => 0x0002,
        },
        version: 0xab41,
    }
}

fn copy_out<T: Copy>(data: &mut [u8], value: &T) -> Result<(), FsError> {
    let n = core::mem::size_of::<T>();
    if data.len() < n {
        return Err(FsError::Invalid);
    }
    let bytes = unsafe { core::slice::from_raw_parts(value as *const T as *const u8, n) };
    data[..n].copy_from_slice(bytes);
    Ok(())
}

fn copy_name(data: &mut [u8], name: &[u8]) -> Result<(), FsError> {
    if data.is_empty() {
        return Err(FsError::Invalid);
    }
    data.fill(0);
    let n = name.len().min(data.len());
    data[..n].copy_from_slice(&name[..n]);
    data[n - 1] = 0;
    Ok(())
}

fn evdev_ioctl(cmd: u32, data: &mut [u8], source: Source) -> Result<(), crate::vfs::FsError> {
    if cmd == EVIOCGRAB || cmd == EVIOCREVOKE {
        // Exclusive access is a property of this node; there is exactly one
        // consumer per event stream, so grabbing and revoking are both no-ops
        // that keep their success/failure contract.
        return Ok(());
    }
    let Some((dir, _size, typ, nr)) = ioc_parts(cmd) else {
        return Err(FsError::Invalid);
    };
    if typ != b'E' as u32 {
        return Err(FsError::NotSupported);
    }
    // Every query below copies state out; the set operations are writes.
    match nr {
        // EVIOCGVERSION: the evdev protocol version.
        0x01 if dir >= 2 => {
            if data.len() < 4 {
                return Err(FsError::Invalid);
            }
            data[..4].copy_from_slice(&0x0001_0001u32.to_le_bytes());
            Ok(())
        }
        // EVIOCGID: bustype/vendor/product/version.
        0x02 if dir >= 2 => copy_out(data, &source_id(source)),
        // EVIOCGNAME: the device name a UI and libudev report.
        0x06 => copy_name(data, source_name(source)),
        // EVIOCGPHYS/EVIOCGUNIQ: this device has no physical path and no
        // unique id; an empty NUL-terminated string is the kernel's answer.
        0x07 | 0x08 => copy_name(data, b"\0"),
        // EVIOCGPROP: no INPUT_PROP_* flags (not direct, not a pointer).
        0x09 => {
            data.fill(0);
            Ok(())
        }
        // EVIOCGKEY/EVIOCGLED/EVIOCGSND/EVIOCGSW: whole bitsets.  The
        // pressed set is in the event queue, not in a cached snapshot;
        // zero is the truthful "no latched keys" answer.
        0x18..=0x1b => {
            data.fill(0);
            Ok(())
        }
        // EVIOCGBIT(ev, len): which event codes the device can emit.
        0x20..=0x3f => {
            let ev = nr - 0x20;
            let bits = ev_bits(ev as u16, source);
            let n = data.len().min(bits.len());
            data[..n].copy_from_slice(&bits[..n]);
            Ok(())
        }
        // EVIOCSCLOCKID: libevdev sets the timestamp clock when a device is
        // opened.  Events are already stamped from CLOCK_MONOTONIC, so any
        // requested clock is accepted and reflected in ``time`` as-is.
        0xa0 if dir == 1 => Ok(()),
        // EVIOCGABS(abs): only meaningful for ABS devices; this keyboard
        // and mouse report relative motion and keys, so there is no axis.
        0x40..=0x7f => Err(FsError::NotSupported),
        // EVIOCSABS/EVIOCSREP/EVIOCSKEY etc: no device-side settings
        // this hardware can change.
        _ => Err(FsError::NotSupported),
    }
}

fn ev_bits(ev: u16, source: Source) -> Vec<u8> {
    const EV_MAX_CODE: u16 = 0x0f;
    const KEY_MAX_CODE: u16 = 0x2ff;
    const REL_MAX_CODE: u16 = 0x0f;
    const ABS_MAX_CODE: u16 = 0x3f;

    let (count, max) = match ev {
        0x00 => (EV_MAX_CODE, EV_MAX_CODE),      // EV_SYN
        0x01 => (KEY_MAX_CODE, KEY_MAX_CODE),    // EV_KEY
        0x02 => (REL_MAX_CODE, REL_MAX_CODE),    // EV_REL
        0x03 => (ABS_MAX_CODE, ABS_MAX_CODE),    // EV_ABS
        _ => return Vec::new(),
    };
    let bytes = ((count as usize / 8) + 1) * 8;
    let mut out = vec![0u8; bytes];

    // bits for the codes the device actually emits
    let set = |out: &mut Vec<u8>, code: u16| {
        let byte = (code / 8) as usize;
        if byte < out.len() {
            out[byte] |= 1 << (code % 8);
        }
    };
    match ev {
        // event types present
        0x00 => {
            let types: &[u16] = match source {
                Source::Mouse => &[0x00, 0x01, 0x02, 0x04],
                Source::Keyboard => &[0x00, 0x01, 0x04],
            };
            for &code in types {
                set(&mut out, code);
            }
        }
        0x01 => {
            match source {
                Source::Mouse => {
                    for &code in MOUSE_BUTTON_CODES {
                        set(&mut out, code);
                    }
                }
                Source::Keyboard => {
                    // advertise every key translate_keyboard can emit, not just
                    // the special keys: libinput probes the QWERTY row to tag a
                    // device as a keyboard, and clients query the bitmap.
                    // digits 1..0, then the two keys that sit beside them:
                    // KEY_MINUS (12) and KEY_EQUAL (13).  libinput only
                    // forwards a key whose code the device advertises here,
                    // so leaving 12 and 13 out made `-`, `=` and `+` dead in
                    // every Wayland client while the rest of the row worked.
                    for code in 2..=13 {
                        set(&mut out, code);
                    }
                    // qwertyuiop[]
                    for code in 16..=27 {
                        set(&mut out, code);
                    }
                    // asdfghjkl;'`
                    for code in 30..=41 {
                        set(&mut out, code);
                    }
                    // backslash zxcvbnm,./
                    for code in 43..=53 {
                        set(&mut out, code);
                    }
                    for &code in KEY_CODES {
                        set(&mut out, code);
                    }
                }
            }
        }
        0x02 => {
            if source == Source::Mouse {
                for code in [REL_X, REL_Y, REL_WHEEL, REL_WHEEL_HI_RES] {
                    set(&mut out, code);
                }
            }
        }
        _ => {}
    }
    let _ = max;
    out
}

const MOUSE_BUTTON_CODES: &[u16] = &[
    key::BTN_LEFT, key::BTN_RIGHT, key::BTN_MIDDLE, key::BTN_SIDE, key::BTN_EXTRA,
];

const KEY_CODES: &[u16] = &[
    key::ESC, key::BACKSPACE, key::TAB, key::ENTER, key::LEFTCTRL, key::LEFTSHIFT,
    key::LEFTALT, key::SPACE, key::CAPSLOCK, key::RIGHTCTRL, key::RIGHTSHIFT,
    key::RIGHTALT, key::UP, key::DOWN, key::LEFT, key::RIGHT, key::HOME, key::END,
    key::PAGEUP, key::PAGEDOWN, key::INSERT, key::DELETE, key::KPENTER,
    key::BTN_LEFT, key::BTN_RIGHT, key::BTN_MIDDLE, key::BTN_SIDE, key::BTN_EXTRA,
];

pub fn register() -> Arc<crate::vfs::devfs::DevSubdir> {
    let dir = Arc::new(crate::vfs::devfs::DevSubdir::new("input"));
    // event0 is the mouse, event1 the keyboard
    // evdev majors/minors: /dev/input/event0 is 13:64, event1 is 13:65.
    let event0 = crate::vfs::devfs::char_node_numbered(
        Arc::new(InputDevice {
            source: Source::Mouse,
        }) as Arc<dyn CharDevice>,
        13,
        64,
    );
    let event1 = crate::vfs::devfs::char_node_numbered(
        Arc::new(InputDevice {
            source: Source::Keyboard,
        }) as Arc<dyn CharDevice>,
        13,
        65,
    );
    dir.insert("event0", event0);
    dir.insert("event1", event1);
    dir
}
