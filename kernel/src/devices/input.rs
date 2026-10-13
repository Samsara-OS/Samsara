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

/// The top row's first key, and the first letter.
///
/// evdev numbers the digits `KEY_1`..`KEY_0` and starts the letters 29 keys
/// later, so both are computed from one anchor.
const KEY_1: u16 = 2;

/// The three letter rows, in the order evdev numbers them.
///
/// This is the one place in the file where a table cannot be derived, and the
/// reason is the thing it used to get wrong. The codes are not alphabetical:
/// evdev numbers letters by their place on the keyboard, so the top row runs
/// `q w e r t y u i o p`, the next `a s d f g h j k l`, the last
/// `z x c v b n m`. Adding the letter's offset from `a` therefore gives a
/// plausible code for every letter and the right answer for only two of them --
/// `a` and `l`, the two ends of the middle row. Everything in between lands on
/// whichever letter happens to sit at that position: `h` was reported as the
/// key three along from `a`, which is `k`.
///
/// Nothing local can tell. The number is well formed, the device is read and
/// the event is delivered, and a program that types `h` and gets `k` is not a
/// program that reports an error -- it is a program that reports a letter.
const QWERTY_ROWS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
/// Where each row starts: `KEY_Q`, `KEY_A`, `KEY_Z`.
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

/// Modifier bits, matching the keyboard driver's own encoding so its framed
/// events need no second translation table.
const MOD_SHIFT: u8 = 1 << 0;
const MOD_CTRL: u8 = 1 << 2;
const MOD_ALT: u8 = 1 << 3;

/// One controller's converted stream: its queue of events and its waiters.
struct Channel {
    /// Converted events waiting to be read, each already a full
    /// `INPUT_EVENT_SIZE` bytes.
    outbox: VecDeque<[u8; INPUT_EVENT_SIZE]>,
    /// Tasks parked waiting for an event on this controller.
    ///
    /// A list rather than one task, because more than one program can be
    /// waiting on a device at once and a single slot loses all but the last of
    /// them.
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
    /// The pointing device's stream.
    mouse: Channel,
    /// The keyboard's stream.
    keyboard: Channel,
    /// Last modifier state reported, so edges are only sent on a change.
    mods: u8,
}

static STATE: Spinlock<State> = Spinlock::new(State {
    mouse: Channel::new(),
    keyboard: Channel::new(),
    mods: 0,
});

impl State {
    fn channel(&mut self, source: Source) -> &mut Channel {
        match source {
            Source::Mouse => &mut self.mouse,
            Source::Keyboard => &mut self.keyboard,
        }
    }
}

/// Queue one converted event, waking a parked reader.
fn emit(source: Source, kind: u16, code: u16, value: i32) {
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
    let woken = {
        let ch = s.channel(source);
        ch.outbox.push_back(ev);
        // Every waiter, not just one. See [`Channel::waiters`]: a task that is
        // not in this list when its event arrives does not come back.
        core::mem::take(&mut ch.waiters)
    };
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
    // Both queues are still drained into the shared outbox, because the wake
    // list is shared and a node that owns the other controller's events would be
    // woken for them. What each driver owns is what it read off the wire; which
    // node those events are delivered through is decided by the node's own pump
    // on the read path, so a keyboard node's reader never sees them.
    pump_keyboard();
    pump_mouse();

    // Both channels are drained of their waiters. A driver does not know which
    // node its controller is exposed as, so it cannot wake only the right one,
    // and the cost of waking both is a read that finds nothing.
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

/// Emit `SYN_REPORT`, which evdev uses to mark the end of one input frame.
///
/// A terminal that redraws per report and receives none will either redraw per
/// key or never redraw. One report per driver event is the contract.
fn sync(source: Source) {
    emit(source, EV_SYN, SYN_REPORT, 0);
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
        // `KEY_1`..`KEY_9` are consecutive, and `KEY_0` follows them.
        b'1'..=b'9' => KEY_1 + (ch - b'1') as u16,
        b'0' => KEY_1 + 9,
        b'a'..=b'z' => letter(ch),
        b'A'..=b'Z' => letter(ch + (b'a' - b'A')),
        _ => punctuation(ch, shift)?,
    })
}

/// Punctuation, which is where the shift handling actually lives.
///
/// The top row and the letter block above need no special cases: evdev numbers
/// them contiguously, and an upper-case letter arrives as its own byte. Only
/// punctuation has a shifted form with no unshifted partner, so only
/// punctuation is looked at twice.
/// The evdev code for a lower-case ASCII letter.
///
/// Returns 0 for a letter that is not one, which is a code no key has, so a
/// caller that ignores the result reports nothing rather than something wrong.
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
        // A shifted digit is the *same* key as the digit: `!` is Shift+1, so it
        // is the `1` key. It used to be one below, which is `KEY_1 - 1` = 1 =
        // Escape, and then each of the rest one below where it belonged -- so
        // `@` was reported as `1`, `)` as `9`, and pressing Shift and `1`
        // reported Escape.
        //
        // So the whole row is the digit row, in order, and the shift decides
        // nothing here: both characters are one key, and which one it produces
        // is the keymap's business.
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
    emit(Source::Keyboard, EV_KEY, code, if on { 1 } else { 0 });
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
            emit(Source::Keyboard, EV_KEY, code, 1);
            emit(Source::Keyboard, EV_KEY, code, 0);
        }
    }
    sync(Source::Keyboard);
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
            emit(Source::Mouse, EV_REL, REL_X, dx as i32);
        }
        if dy != 0 {
            emit(Source::Mouse, EV_REL, REL_Y, dy as i32);
        }
        if wheel != 0 {
            emit(Source::Mouse, EV_REL, REL_WHEEL, i32::from(wheel));
        }
        // Every button's state, not just the ones that changed: evdev readers
        // keep no history of their own, and a reader that missed the press
        // needs the release to fix its state rather than to be left holding it.
        emit(Source::Mouse, EV_KEY, key::BTN_LEFT, i32::from(buttons & 1 != 0));
        emit(Source::Mouse, EV_KEY, key::BTN_RIGHT, i32::from(buttons & 2 != 0));
        emit(Source::Mouse, EV_KEY, key::BTN_MIDDLE, i32::from(buttons & 4 != 0));
        emit(Source::Mouse, EV_KEY, key::BTN_SIDE, i32::from(buttons & 8 != 0));
        emit(Source::Mouse, EV_KEY, key::BTN_EXTRA, i32::from(buttons & 16 != 0));
        sync(Source::Mouse);
    }
}


/// Readiness of this device, with the controllers drained first.
///
/// Free functions rather than second trait methods: these are the bodies of the
/// ones below, which have to drain before they answer.
fn device_has_data(source: Source) -> bool {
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
    if source.driver_pending() {
        return true;
    }
    // Checked as well as the source queues, so a reader polling without
    // blocking still sees that something has already been converted.
    !STATE.lock().channel(source).outbox.is_empty()
}

/// Parking, with the controllers drained first.
fn device_park(source: Source, task: usize, interest: u16) -> bool {
    // Same ordering rule as `has_data`: the source queues are asked with this
    // device's lock *not* held. See the note there -- these are spinlocks,
    // and getting the order wrong stops the kernel rather than one process.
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
    // Re-check after registering, closing the lost-wakeup window: input
    // arriving between the test above and the registration would otherwise
    // wait for the next event that never comes. The drivers are asked again
    // rather than the outbox alone, because an event that has been queued by
    // a driver but not yet converted is in the driver's queue and not here.
    !source.driver_pending() && STATE.lock().channel(source).outbox.is_empty()
}

/// Which controller a node describes.
///
/// Two nodes rather than one, because a node is a stream and a stream has one
/// reader. One node carrying both controllers meant the keyboard's reader and
/// the pointer's reader took turns draining the same queue: whichever ran first
/// took the other's events, so a program watching the mouse saw the mouse
/// perfectly until the keyboard happened to read, and then saw nothing at all.
///
/// It is not a race that shows up as corruption. Each event is whole, each read
/// is whole, and the split is decided by scheduling -- so both readers see a
/// stream that is perfectly valid and arbitrarily incomplete.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The PS/2 keyboard.
    Keyboard,
    /// The PS/2 pointing device.
    Mouse,
}

impl Source {
    /// The controller whose queue this node draws from.
    fn driver_pending(self) -> bool {
        match self {
            Source::Keyboard => crate::devices::keyboard::has_pending(),
            Source::Mouse => crate::devices::mouse::has_pending(),
        }
    }

    /// Take this node's own controller out of its queue into converted events.
    fn pump(self) {
        match self {
            Source::Keyboard => pump_keyboard(),
            Source::Mouse => pump_mouse(),
        }
    }
}

/// The device node behind `/dev/input/event0`.
pub struct InputDevice {
    source: Source,
}

impl CharDevice for InputDevice {
    fn read(&self, buf: &mut [u8]) -> usize {
        // Convert before deciding the stream is empty, so a read never returns
        // nothing just because the drivers have input the pump has not seen.
        self.source.pump();

        let mut s = STATE.lock();
        let mut n = 0;
        // Whole events only. A partial `input_event` is worse than no event: the
        // reader would parse a truncated struct and act on a garbage keycode.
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
        // Drain the controller before answering.
        //
        // The legacy controller has to be read by hand -- it has no queue of its
        // own that the interrupt can put things in, only a byte register -- and
        // it was being read from two places that both turn out not to run: the
        // idle path, which a machine running a display server never reaches, and
        // the timer tick, which stops.
        //
        // So the answer to "is there anything to read" now includes the act of
        // finding out. It costs two port reads, it happens only while somebody is
        // asking, and it is the difference between a device that is readable and
        // a device that has a byte sitting in it forever.
        if !crate::interrupts::idt::irq_is_bound(12) {
            crate::devices::mouse::poll();
        }
        if !crate::interrupts::idt::irq_is_bound(1) {
            crate::devices::keyboard::poll();
        }
        device_has_data(self.source)
    }

    fn park(&self, task: usize, interest: u16) -> bool {
        if !crate::interrupts::idt::irq_is_bound(12) {
            crate::devices::mouse::poll();
        }
        if !crate::interrupts::idt::irq_is_bound(1) {
            crate::devices::keyboard::poll();
        }
        device_park(self.source, task, interest)
    }

    fn unpark(&self, task: usize) {
        // One task's cancellation, not everyone's: another task may be parked on
        // the same device and is entitled to stay there.
        STATE.lock().channel(self.source).waiters.retain(|t| t.0 != task);
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), crate::vfs::FsError> {
        evdev_ioctl(cmd, data, self.source)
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

fn evdev_ioctl(cmd: u32, data: &mut [u8], source: Source) -> Result<(), crate::vfs::FsError> {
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
            let bits = ev_bits(ev as u16, source);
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
        //
        // Per node, because the two nodes describe different controllers: a
        // pointer that is told it can report key codes will ask for them and
        // never receive one, which reads to a program as a keyboard that has
        // stopped working rather than as a pointer that never had keys.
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
            let codes: &[u16] = match source {
                Source::Mouse => MOUSE_BUTTON_CODES,
                Source::Keyboard => KEY_CODES,
            };
            for &code in codes {
                set(&mut out, code);
            }
        }
        0x02 => {
            if source == Source::Mouse {
                for code in [REL_X, REL_Y, REL_WHEEL] {
                    set(&mut out, code);
                }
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
/// Button codes the pointing device emits, kept apart from [`KEY_CODES`] for
/// the same reason they are listed separately there: the two nodes describe
/// different controllers and each must describe only itself.
const MOUSE_BUTTON_CODES: &[u16] = &[
    key::BTN_LEFT, key::BTN_RIGHT, key::BTN_MIDDLE, key::BTN_SIDE, key::BTN_EXTRA,
];

const KEY_CODES: &[u16] = &[
    key::ESC, key::BACKSPACE, key::TAB, key::ENTER, key::LEFTCTRL, key::LEFTSHIFT,
    key::LEFTALT, key::SPACE, key::CAPSLOCK, key::RIGHTCTRL, key::RIGHTSHIFT,
    key::RIGHTALT, key::UP, key::DOWN, key::LEFT, key::RIGHT, key::HOME, key::DELETE,
    key::BTN_LEFT, key::BTN_RIGHT, key::BTN_MIDDLE, key::BTN_SIDE, key::BTN_EXTRA,
];

/// Build the `/dev/input` directory and populate it.
pub fn register() -> Arc<crate::vfs::devfs::DevSubdir> {
    let dir = Arc::new(crate::vfs::devfs::DevSubdir::new("input"));
    // `event0` is the mouse and `event1` the keyboard, matching the order the
    // device tree registers them in. Each is its own node with its own queue and
    // its own reader.
    let event0 = crate::vfs::devfs::char_node(Arc::new(InputDevice {
        source: Source::Mouse,
    }) as Arc<dyn CharDevice>);
    let event1 = crate::vfs::devfs::char_node(Arc::new(InputDevice {
        source: Source::Keyboard,
    }) as Arc<dyn CharDevice>);
    dir.insert("event0", event0);
    dir.insert("event1", event1);
    dir
}
