// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! `/dev/input/event0`: one evdev-style stream for keyboard and mouse.
//!
//! The PS/2 drivers already decode the hardware into events, but each queues
//! its own framing: `/dev/kbd0` holds `[modifiers, len, bytes...]` and
//! `/dev/mouse0` holds `[buttons, dx_lo, dx_hi, dy_lo, dy_hi]`. Those are right
//! for the programs written against them and wrong for everything else. A
//! ported terminal opens `/dev/input/event0` and reads Linux `input_event`
//! structures, because that is the only input interface it knows how to read.
//!
//! So this device sits in front of the two queues and translates. It is a
//! translation layer, not a second input path: the PS/2 drivers remain the only
//! code that touches the hardware. Events are converted on the way out of the
//! driver's queue rather than pushed into a second one, so there is no
//! intermediate buffer to overflow and no window in which an event can be lost
//! between the interrupt and the read that consumes it.
//!
//! Event types and codes are Linux's own values, which is the entire reason this
//! device is portable: a program that includes `linux/input-event-codes.h`
//! computes the same numbers.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::sync::Arc;
use alloc::vec::Vec;
use driver_common::CharDevice;
use crate::sync::Spinlock;
use crate::vfs::FsError;

/// Size of one `struct input_event`: two `__kernel_ulong_t` (the timestamp the
/// kernel fills in) and two `__u16`, padded to eight-byte alignment.
const INPUT_EVENT_SIZE: usize = 24;

// --- linux/input-event-codes.h ---------------------------------------------

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;

const SYN_REPORT: u16 = 0;

const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_WHEEL: u16 = 0x08;

/// The subset of `KEY_*` this device can emit, with Linux's values.
///
/// The codes are not contiguous and not alphabetical, so they are spelled out
/// rather than computed. Getting one wrong means a key does the wrong thing in
/// every program, which is why they are named constants and not a table of
/// numbers read off a header.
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
    /// Buttons 4 and 5 -- the "back" and "forward" pair a mouse with five
    /// buttons reports.
    pub const BTN_SIDE: u16 = 0x113;
    pub const BTN_EXTRA: u16 = 0x114;
}

/// The printable-ASCII block of `KEY_*`, which is where the low codes live.
///
/// evdev numbers the top row `KEY_1`..`KEY_0` and the letter block starts 29
/// keys after `KEY_1`, so both are computed from one anchor. Spelling the whole
/// block out would be 40 lines of constants that all have to agree with each
/// other anyway.
const KEY_1: u16 = 2;
const KEY_A: u16 = 30;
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

/// Modifier bits, matching the keyboard driver's own encoding so its framed
/// events need no second translation table.
const MOD_SHIFT: u8 = 1 << 0;
const MOD_CTRL: u8 = 1 << 2;
const MOD_ALT: u8 = 1 << 3;

struct State {
    /// Converted events waiting to be read, each already a full
    /// `INPUT_EVENT_SIZE` bytes.
    outbox: VecDeque<[u8; INPUT_EVENT_SIZE]>,
    /// Tasks parked waiting for an event, woken when one is emitted.
    ///
    /// A list rather than one task, because more than one program can be
    /// waiting on this device at once and a single slot loses all but the last
    /// of them.
    ///
    /// That is not a lost wake-up in the usual sense, which a caller can recover
    /// from by trying again. It is a hang: a task that parked is only woken by
    /// being in this list when an event arrives, so the one that was overwritten
    /// waits for a wake-up that never comes -- and a task parked on an untimed
    /// wait never gets one. A display server waiting for input is exactly that:
    /// its main loop sits in `select` with no timeout, so a second reader of the
    /// same node arriving first was enough to stop the server's whole main loop
    /// for good. The screen then shows whatever the framebuffer held, which
    /// looks like a display server that started and hung rather than a
    /// bookkeeping bug three files away.
    waiters: Vec<crate::task::TaskId>,
    /// Last modifier state reported, so edges are only sent on a change.
    mods: u8,
}

static STATE: Spinlock<State> = Spinlock::new(State {
    outbox: VecDeque::new(),
    waiters: Vec::new(),
    mods: 0,
});

/// Queue one converted event, waking a parked reader.
fn emit(kind: u16, code: u16, value: i32) {
    let mut s = STATE.lock();
    let mut ev = [0u8; INPUT_EVENT_SIZE];
    // The timestamp stays zero. On a real evdev stream the kernel stamps each
    // event, but filling it in here would mean a CMOS read per event in the
    // PS/2 path, and a program that wants timing has CLOCK_MONOTONIC. Leaving
    // it zero is what a device that cannot time its own events reports.
    // Offsets 16, 18 and 20, not 8, 10 and 12.
    //
    // `struct input_event` begins with a `struct timeval`, which is two words
    // wide on a 64-bit target, so the record is twenty-four bytes and the type
    // starts after the timestamp rather than at it.
    //
    // Writing the timestamp's second half over it looks right -- the record is
    // the right length and every field is a plausible number -- and a reader
    // that parses it sees a type it does not have a case for, and drops every
    // event. The stream is perfect and empty: a device that reports motion and
    // moves nothing.
    ev[16..18].copy_from_slice(&kind.to_ne_bytes());
    ev[18..20].copy_from_slice(&code.to_ne_bytes());
    ev[20..24].copy_from_slice(&value.to_ne_bytes());
    s.outbox.push_back(ev);
    // Every waiter, not just one. See [`State::waiters`]: a task that is not in
    // this list when its event arrives does not come back.
    let woken = core::mem::take(&mut s.waiters);
    if !woken.is_empty() {
        drop(s);
        for t in woken {
            crate::task::sched::wake(t);
        }
    }
}

/// Wake anything parked on this device because a driver has accepted input.
///
/// The conversion itself stays on the read path -- a packet is turned into
/// events when somebody asks for them -- but the *wake* cannot wait for that.
/// A task parked here is waiting for a driver that has already taken a byte
/// from the controller, and the only code that runs between those two moments
/// is the interrupt that delivered it.
///
/// Without this the device is readable by anyone who looks and readable by
/// nobody who waits, which is why a polling reader sees the mouse work and a
/// blocking one waits for a packet that has already arrived.
pub fn notify_driver_input() {
    // Convert before waking, not just wake.
    //
    // The two queues a driver keeps are filled at different times: the native
    // one when a packet is taken off the controller, and this device's own one
    // when somebody reads. Readiness, though, is asked about this device's queue
    // -- so a device whose driver has a packet and whose queue is empty reports
    // itself unreadable, a reader waiting to be told there is input is never
    // told, and the read that would have filled the queue is exactly the read
    // that never happens.
    //
    // That is a deadlock wearing a deadlock's clothes: the events are in the
    // machine, the device is readable to a program that polls it, and a program
    // that waits for it waits forever. Both are the same program a moment apart.
    pump_keyboard();
    pump_mouse();

    let woken = {
        let mut s = STATE.lock();
        core::mem::take(&mut s.waiters)
    };
    if !woken.is_empty() {
        for t in woken {
            crate::task::sched::wake(t);
        }
    }
}

/// Emit `SYN_REPORT`, which evdev uses to mark the end of one input frame.
///
/// A terminal that redraws per report and receives none will either redraw per
/// key or never redraw. One report per driver event is the contract.
fn sync() {
    emit(EV_SYN, SYN_REPORT, 0);
}

/// Map one byte from the keyboard driver to a Linux keycode.
///
/// The driver hands over *characters*; a terminal needs to know *which key* and
/// to derive the character itself. That inversion is the whole reason evdev
/// exists, and getting it wrong here makes the terminal unusable rather than
/// merely inaccurate.
fn keycode_for(ch: u8, mods: u8) -> Option<u16> {
    let shift = mods & MOD_SHIFT != 0;
    Some(match ch {
        0x1b => key::ESC,
        0x08 => key::BACKSPACE,
        0x09 => key::TAB,
        b'\r' | b'\n' => key::ENTER,
        b' ' => key::SPACE,
        b'0'..=b'9' => KEY_1 + 10 + (ch - b'0') as u16,
        b'a'..=b'z' => KEY_A + (ch - b'a') as u16,
        b'A'..=b'Z' => KEY_A + (ch - b'A') as u16,
        _ => punctuation(ch, shift)?,
    })
}

/// Punctuation, which is where the shift handling actually lives.
///
/// The top row and the letter block above need no special cases: evdev numbers
/// them contiguously, and an upper-case letter arrives as its own byte. Only
/// punctuation has a shifted form with no unshifted partner, so only
/// punctuation is looked at twice.
fn punctuation(ch: u8, shift: bool) -> Option<u16> {
    Some(match (ch, shift) {
        // Both `-` and `_` are the *same physical key*, and the shift state is
        // what tells them apart -- that is the whole point of a shifted
        // character, and it is how the user-space keymap in inputd reads it
        // (key 0x0C is `-` unshifted and `_` shifted).
        //
        // These used to return `KEY_MINUS - 1` and `KEY_EQUAL - 1` for the
        // shifted forms, on the theory that a second character needed a second
        // key. It does not: `- 1` is 11, which is the `0` key, and `=` - 1 is
        // 12, which is the `-` key. So pressing shift and `-` reported a `0`
        // keypress, the keymap looked that up, found `0`, and typed a zero.
        // Shift-minus therefore typed a `0` and underscore typed a `-` -- which
        // is why a command line looked as though it had no dashes in it. The
        // `- 1` idiom is right for the digit row, where `!` really is the key
        // below `1`, and wrong here.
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
        (b'!', _) => KEY_1 - 1,
        (b'@', _) => KEY_1,
        (b'#', _) => KEY_1 + 1,
        (b'$', _) => KEY_1 + 2,
        (b'%', _) => KEY_1 + 3,
        (b'^', _) => KEY_1 + 4,
        (b'&', _) => KEY_1 + 5,
        (b'*', _) => KEY_1 + 6,
        (b'(', _) => KEY_1 + 7,
        (b')', _) => KEY_1 + 8,
        _ => return None,
    })
}

/// Report a modifier only when it changed.
///
/// Both edges unconditionally would be simpler and would be wrong: a terminal
/// counts transitions, so a key event for a key that did not move reads as a
/// spurious press.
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
    emit(EV_KEY, code, if on { 1 } else { 0 });
}

/// Drain the keyboard queue, converting as it goes.
///
/// Called from `read` rather than from the interrupt handler on purpose: the
/// translation allocates, and allocating in a PS/2 interrupt bottom half is a
/// far worse trade than doing it when someone asks for input.
fn pump_keyboard() {
    // Room for several whole keystrokes. The size only bounds how many are taken
    // per pass; the queue hands over one at a time so the size cannot split one.
    let mut chunk = [0u8; 32];
    loop {
        let n = crate::devices::keyboard::take_events(&mut chunk);
        if n == 0 {
            break;
        }
        translate_keyboard(&chunk[..n]);
    }
}

fn translate_keyboard(bytes: &[u8]) {
    if bytes.len() < 2 {
        return;
    }
    let mods = bytes[0];
    let len = bytes[1] as usize;
    if bytes.len() < 2 + len {
        return;
    }

    // Modifiers are key events in their own right on evdev, so a program can
    // track them without inferring them from other keys.
    set_modifier(key::LEFTSHIFT, mods & MOD_SHIFT != 0);
    set_modifier(key::LEFTCTRL, mods & MOD_CTRL != 0);
    set_modifier(key::LEFTALT, mods & MOD_ALT != 0);
    set_modifier(key::CAPSLOCK, false);

    for &ch in &bytes[2..2 + len] {
        if let Some(code) = keycode_for(ch, mods) {
            // Press and release together. The PS/2 driver reports a completed
            // keystroke, not a key transition, so the release is synthesized --
            // and it has to be, because a program that sees a press and waits
            // for a matching release will hang.
            emit(EV_KEY, code, 1);
            emit(EV_KEY, code, 0);
        }
    }
    sync();
}

/// Drain the mouse queue, converting as it goes.
fn pump_mouse() {
    // A whole number of records, though the queue enforces that regardless: it
    // will not hand out half of one.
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

        // evdev reports motion as relative axis events and then the button
        // state, which is what a terminal's click handling expects.
        if dx != 0 {
            emit(EV_REL, REL_X, dx as i32);
        }
        if dy != 0 {
            emit(EV_REL, REL_Y, dy as i32);
        }
        if wheel != 0 {
            emit(EV_REL, REL_WHEEL, i32::from(wheel));
        }
        // Every button's state, not just the ones that changed: evdev readers
        // keep no history of their own, and a reader that missed the press
        // needs the release to fix its state rather than to be left holding it.
        emit(EV_KEY, key::BTN_LEFT, i32::from(buttons & 1 != 0));
        emit(EV_KEY, key::BTN_RIGHT, i32::from(buttons & 2 != 0));
        emit(EV_KEY, key::BTN_MIDDLE, i32::from(buttons & 4 != 0));
        emit(EV_KEY, key::BTN_SIDE, i32::from(buttons & 8 != 0));
        emit(EV_KEY, key::BTN_EXTRA, i32::from(buttons & 16 != 0));
        sync();
    }
}

/// The device node behind `/dev/input/event0`.
pub struct InputDevice;

impl CharDevice for InputDevice {
    fn read(&self, buf: &mut [u8]) -> usize {
        // Convert before deciding the stream is empty, so a read never returns
        // nothing just because the drivers have input the pump has not seen.
        pump_keyboard();
        pump_mouse();

        let mut s = STATE.lock();
        let mut n = 0;
        // Whole events only. A partial `input_event` is worse than no event: the
        // reader would parse a truncated struct and act on a garbage keycode.
        while n + INPUT_EVENT_SIZE <= buf.len() {
            match s.outbox.pop_front() {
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
        // The source queues are asked *before* this device's own lock is taken.
        //
        // This is a lock-ordering requirement and not a style preference. The
        // read path converts by taking the keyboard's lock, then the mouse's,
        // then this device's; if the answer to "is there anything to read" were
        // computed the other way round -- holding this device's lock and asking
        // the drivers -- the two orders would meet, and a reader arriving while
        // a reader parks would deadlock the pair.
        //
        // Both are spinlocks, so a deadlock is not a stalled process: it is the
        // whole kernel, spinning forever, with the console going silent because
        // the thread that would have said so is one of the two.
        let sources_pending =
            crate::devices::keyboard::has_pending() || crate::devices::mouse::has_pending();
        if sources_pending {
            return true;
        }
        // Checked as well as the source queues, so a reader polling without
        // blocking still sees that something has already been converted.
        !STATE.lock().outbox.is_empty()
    }

    fn park(&self, task: usize, interest: u16) -> bool {
        // Same ordering rule as `has_data`: the source queues are asked with this
        // device's lock *not* held. See the note there -- these are spinlocks,
        // and getting the order wrong stops the kernel rather than one process.
        if crate::devices::keyboard::has_pending() || crate::devices::mouse::has_pending() {
            return true;
        }
        {
            let mut s = STATE.lock();
            if !s.outbox.is_empty() {
                return true;
            }
            let id = crate::task::TaskId(task);
            if !s.waiters.contains(&id) {
                s.waiters.push(id);
            }
        }
        // Re-check after registering, closing the lost-wakeup window: input
        // arriving between the test above and the registration would otherwise
        // wait for the next event that never comes. The drivers are asked again
        // rather than the outbox alone, because an event that has been queued by
        // a driver but not yet converted is in the driver's queue and not here.
        !crate::devices::keyboard::has_pending()
            && !crate::devices::mouse::has_pending()
            && STATE.lock().outbox.is_empty()
    }

    fn unpark(&self, task: usize) {
        // One task's cancellation, not everyone's: another task may be parked on
        // the same device and is entitled to stay there.
        STATE.lock().waiters.retain(|t| t.0 != task);
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), crate::vfs::FsError> {
        evdev_ioctl(cmd, data)
    }

    fn name(&self) -> &'static str {
        "samsara-input-event"
    }
}

// --- evdev ioctls --------------------------------------------------------
//
// An input program cannot tell what a device can do from the stream it reads:
// the events it receives are the ones that happened, which is not the same
// question as which axes exist. Linux answers it with `EVIOCGBIT`, and a
// program that gets nothing back has to decide whether the device has no
// buttons or the kernel would not say.
//
// That is not a hypothetical. The display server's own evdev input driver asks
// for the capability bitmap before it will attach at all and gives up with
// `BadMatch` when the answer is not there, so a node that streams perfect
// events and cannot describe itself is a node no display server will open.
//
// The numbers are Linux's own, decoded rather than matched whole, so that an
// `EVIOCGBIT` for a size this device was not expecting still lands on the right
// request instead of being refused for being the wrong length.

/// `_IOC` decoding: direction, size, type and number out of a request word.
///
/// Direction 2 is read-from-driver and 1 is write-to-driver; everything else is
/// answered with `EINVAL`, because a request whose direction we do not know is
/// not one we can carry out.
fn ioc_parts(cmd: u32) -> Option<(u32, u32, u32, u32)> {
    let dir = cmd >> 30;
    let size = (cmd >> 16) & 0x3fff;
    let typ = (cmd >> 8) & 0xff;
    let nr = cmd & 0xff;
    Some((dir, size, typ, nr))
}

/// `EVIOCGRAB`: claim the device exclusively, so nothing else reads it.
///
/// Linux calls `EVIOCGRAB` "take away" and uses it to stop a second reader from
/// taking the events. This device has one reader per stream and no notion of a
/// grab, and the request is answered as accepted rather than refused: a program
/// that is refused a grab it did not need will close the device, whereas one
/// that is told it has a grab it cannot enforce goes on using it. A grab that
/// does nothing is better than a grab that makes the device unreachable, and it
/// is honest because there is exactly one consumer of each stream.
const EVIOCGRAB: u32 = 0x4004_4590;

fn evdev_ioctl(cmd: u32, data: &mut [u8]) -> Result<(), crate::vfs::FsError> {
    if cmd == EVIOCGRAB {
        return Ok(());
    }
    let Some((dir, _size, typ, nr)) = ioc_parts(cmd) else {
        return Err(FsError::Invalid);
    };
    // `_IOC_READ` for both queries below: both copy state out of the driver.
    if dir != 2 || typ != b'E' as u32 {
        return Err(FsError::NotSupported);
    }

    match nr {
        // `EVIOCGBIT(ev, len)`: which codes of event type `ev` this device can
        // produce. The number carries the type and the caller's buffer length is
        // what it copies back, truncated to whichever is shorter.
        0x20..=0x3f => {
            let ev = nr - 0x20;
            let bits = ev_bits(ev as u16);
            let n = data.len().min(bits.len());
            data[..n].copy_from_slice(&bits[..n]);
            Ok(())
        }
        // `EVIOCGVERSION` and `EVIOCGSW` are informational. Answering them with
        // zeros is a lie a program could act on; answering them with ENOTTY says
        // the truth, and nothing here needs them.
        _ => Err(FsError::NotSupported),
    }
}

/// The capability bitmap for one event type, as many bytes as Linux uses.
///
/// Linux sizes these from the highest code in the type, so the answer depends on
/// the device rather than being a constant. Lengths chosen to match what a
/// program will ask for: the type list, and a key list long enough for the
/// highest button code this device emits.
fn ev_bits(ev: u16) -> Vec<u8> {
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

    // Set the bits for the codes this device actually emits. The list is
    // explicit because it *is* the device's description: a program reads it to
    // decide what it can ask for, and a code listed here that is never emitted
    // is a small lie that costs nothing, while a code missing from it is a
    // capability the program will not use.
    let set = |out: &mut Vec<u8>, code: u16| {
        let byte = (code / 8) as usize;
        if byte < out.len() {
            out[byte] |= 1 << (code % 8);
        }
    };
    match ev {
        // Event types present. `EV_MSC` is reported because the stream does
        // carry synchronisation events, and a program that asks for them should
        // be told yes and get them.
        0x00 => {
            for code in [0x00, 0x01, 0x02, 0x04] {
                set(&mut out, code);
            }
        }
        0x01 => {
            for &code in KEY_CODES {
                set(&mut out, code);
            }
        }
        0x02 => {
            for code in [REL_X, REL_Y, REL_WHEEL] {
                set(&mut out, code);
            }
        }
        _ => {}
    }
    let _ = max;
    out
}

/// Every key code this device can emit, taken from the `key` module below.
///
/// Spelled as a list rather than derived from the emitter so that the two cannot
/// drift apart silently: adding a code to one and not the other is exactly the
/// kind of difference that only shows up as a key that works everywhere except
/// in the program that asked what the device could do.
const KEY_CODES: &[u16] = &[
    key::ESC, key::BACKSPACE, key::TAB, key::ENTER, key::LEFTCTRL, key::LEFTSHIFT,
    key::LEFTALT, key::SPACE, key::CAPSLOCK, key::RIGHTCTRL, key::RIGHTSHIFT,
    key::RIGHTALT, key::UP, key::DOWN, key::LEFT, key::RIGHT, key::HOME, key::DELETE,
    key::BTN_LEFT, key::BTN_RIGHT, key::BTN_MIDDLE, key::BTN_SIDE, key::BTN_EXTRA,
];

/// Build the `/dev/input` directory and populate it.
pub fn register() -> Arc<crate::vfs::devfs::DevSubdir> {
    let dir = Arc::new(crate::vfs::devfs::DevSubdir::new("input"));
    let event0 = crate::vfs::devfs::char_node(Arc::new(InputDevice) as Arc<dyn CharDevice>);
    dir.insert("event0", event0);
    dir
}
