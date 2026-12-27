// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! `/dev/input/event0` (mouse) and `event1` (keyboard): evdev streams.
//!
//! As on Linux, every open file has its own event queue, so one reader never
//! takes events away from another.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicUsize, Ordering};
use alloc::vec::Vec;
use driver_common::{CharDevice, NodeKind, VnodeRef, Vnode};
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

const SYN_DROPPED: u16 = 3;

const KEY_CAPSLOCK: u16 = 58;
const BTN_LEFT: u16 = 0x110;
const BTN_EXTRA: u16 = 0x114;
/// bytes in a bitmap of every key code up to KEY_MAX (0x2ff).
const KEY_BYTES: usize = 96;

/// An unread event stream must not be able to exhaust the kernel heap.
const MAX_QUEUE: usize = 1024;

type Event = [u8; INPUT_EVENT_SIZE];

/// The state of one open file of an event node.
struct Client {
    id: usize,
    source: Source,
    queue: VecDeque<Event>,
    waiters: Vec<usize>,
}

struct State {
    clients: Vec<Client>,
    /// the client holding EVIOCGRAB per source, 0 for none.
    grabs: [usize; 2],
    /// keys and buttons currently down, per source.
    keys: [[u8; KEY_BYTES]; 2],
}

static STATE: Spinlock<State> = Spinlock::new(State {
    clients: Vec::new(),
    grabs: [0; 2],
    keys: [[0; KEY_BYTES]; 2],
});

static NEXT_CLIENT: AtomicUsize = AtomicUsize::new(1);

impl State {
    fn client(&mut self, id: usize) -> Option<&mut Client> {
        self.clients.iter_mut().find(|c| c.id == id)
    }

    fn is_down(&self, source: Source, code: u16) -> bool {
        self.keys[source as usize][usize::from(code / 8)] & (1 << (code % 8)) != 0
    }

    fn set_down(&mut self, source: Source, code: u16, down: bool) {
        let byte = &mut self.keys[source as usize][usize::from(code / 8)];
        if down {
            *byte |= 1 << (code % 8);
        } else {
            *byte &= !(1 << (code % 8));
        }
    }
}

fn event(kind: u16, code: u16, value: i32) -> Event {
    let mut ev = [0u8; INPUT_EVENT_SIZE];
    // evdev stamps events from CLOCK_MONOTONIC
    let now = crate::time::millis();
    ev[0..8].copy_from_slice(&((now / 1000) as i64).to_ne_bytes());
    ev[8..16].copy_from_slice(&(((now % 1000) * 1000) as i64).to_ne_bytes());
    ev[16..18].copy_from_slice(&kind.to_ne_bytes());
    ev[18..20].copy_from_slice(&code.to_ne_bytes());
    ev[20..24].copy_from_slice(&value.to_ne_bytes());
    ev
}

/// Queue one frame (the events plus SYN_REPORT) for every client of `source`
/// and wake their readers. Releases the lock before waking.
fn publish(
    mut s: crate::sync::SpinlockGuard<'_, State>,
    source: Source,
    mut frame: Vec<Event>,
) {
    if frame.is_empty() {
        return;
    }
    frame.push(event(EV_SYN, SYN_REPORT, 0));
    let grab = s.grabs[source as usize];
    let mut woken = Vec::new();
    for c in s.clients.iter_mut() {
        if c.source != source || (grab != 0 && c.id != grab) {
            continue;
        }
        if c.queue.len() + frame.len() > MAX_QUEUE {
            // tell the reader it lost events so it can resynchronise
            c.queue.clear();
            c.queue.push_back(event(EV_SYN, SYN_DROPPED, 0));
            c.queue.push_back(event(EV_SYN, SYN_REPORT, 0));
        }
        c.queue.extend(frame.iter().copied());
        woken.append(&mut c.waiters);
    }
    drop(s);
    for task in woken {
        crate::task::sched::wake(crate::task::TaskId(task));
    }
}

/// A key went down or up. A repeated make code is autorepeat (value 2).
pub(super) fn keyboard_key(code: u16, down: bool) {
    let source = Source::Keyboard;
    let mut s = STATE.lock();
    let value = match (down, s.is_down(source, code)) {
        (true, false) => 1,
        (true, true) if code != KEY_CAPSLOCK => 2,
        (false, true) => 0,
        _ => return,
    };
    s.set_down(source, code, down);
    let frame = vec![event(EV_KEY, code, value)];
    publish(s, source, frame);
}

/// One mouse packet; only axes that moved and buttons that changed are reported.
pub(super) fn mouse_report(buttons: u8, wheel: i8, dx: i16, dy: i16) {
    let source = Source::Mouse;
    let mut s = STATE.lock();
    let mut frame = Vec::new();
    if dx != 0 {
        frame.push(event(EV_REL, REL_X, dx.into()));
    }
    if dy != 0 {
        frame.push(event(EV_REL, REL_Y, dy.into()));
    }
    if wheel != 0 {
        // Linux wheel devices advertise both the discrete and the high-resolution axis
        frame.push(event(EV_REL, REL_WHEEL, wheel.into()));
        frame.push(event(EV_REL, REL_WHEEL_HI_RES, i32::from(wheel) * 120));
    }
    for (bit, code) in MOUSE_BUTTON_CODES.iter().enumerate() {
        let down = buttons & (1 << bit) != 0;
        if down != s.is_down(source, *code) {
            s.set_down(source, *code, down);
            frame.push(event(EV_KEY, *code, down.into()));
        }
    }
    publish(s, source, frame);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Keyboard,
    Mouse,
}

/// The device node itself, before anyone opens it: it can be queried but
/// holds no events. [`open_file`] turns each open into an [`InputFile`].
pub struct InputDevice {
    source: Source,
}

impl CharDevice for InputDevice {
    fn read(&self, _buf: &mut [u8]) -> usize {
        0
    }

    fn write(&self, _buf: &[u8]) -> usize {
        0
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), crate::vfs::FsError> {
        evdev_ioctl(cmd, data, self.source)
    }

    fn name(&self) -> &'static str {
        "samsara-input-event"
    }
}

/// One open instance of an event node.
struct InputFile {
    node: VnodeRef,
    client: usize,
    source: Source,
}

impl Drop for InputFile {
    fn drop(&mut self) {
        let mut s = STATE.lock();
        s.clients.retain(|c| c.id != self.client);
        if s.grabs[self.source as usize] == self.client {
            s.grabs[self.source as usize] = 0;
        }
    }
}

/// Give each `open` of an event node its own queue; other nodes pass through.
pub fn open_file(node: VnodeRef) -> VnodeRef {
    const EVENT0: u32 = (13 << 8) | 64;
    const EVENT1: u32 = (13 << 8) | 65;
    let source = match (node.kind(), node.rdev()) {
        (NodeKind::CharDevice, EVENT0) => Source::Mouse,
        (NodeKind::CharDevice, EVENT1) => Source::Keyboard,
        _ => return node,
    };
    let client = NEXT_CLIENT.fetch_add(1, Ordering::Relaxed);
    STATE.lock().clients.push(Client {
        id: client,
        source,
        queue: VecDeque::new(),
        waiters: Vec::new(),
    });
    Arc::new(InputFile {
        node,
        client,
        source,
    })
}

/// controllers without a routed IRQ are drained whenever someone asks for input.
fn poll_unrouted() {
    if !crate::interrupts::idt::irq_routed(1) || !crate::interrupts::idt::irq_routed(12) {
        crate::devices::ps2::service();
    }
}

impl Vnode for InputFile {
    fn kind(&self) -> NodeKind {
        NodeKind::CharDevice
    }
    fn rdev(&self) -> u32 {
        self.node.rdev()
    }
    fn inode(&self) -> u64 {
        self.node.inode()
    }
    fn device(&self) -> u32 {
        self.node.device()
    }
    fn fs_dev(&self) -> u32 {
        self.node.fs_dev()
    }
    fn fs_type(&self) -> u64 {
        self.node.fs_type()
    }
    fn mode(&self) -> u32 {
        self.node.mode()
    }
    fn uid(&self) -> u32 {
        self.node.uid()
    }
    fn gid(&self) -> u32 {
        self.node.gid()
    }
    fn set_mode(&self, mode: u32) -> Result<(), FsError> {
        self.node.set_mode(mode)
    }
    fn set_owner(&self, uid: u32, gid: u32) -> Result<(), FsError> {
        self.node.set_owner(uid, gid)
    }
    fn pollable(&self) -> bool {
        true
    }

    /// reads go through the generic wait, so an empty queue is EAGAIN or blocks.
    fn waits_in_io(&self) -> bool {
        false
    }

    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        // whole events only; a truncated input_event parses as a garbage keycode
        if buf.len() < INPUT_EVENT_SIZE {
            return Err(FsError::Invalid);
        }
        let mut s = STATE.lock();
        let Some(c) = s.client(self.client) else {
            return Err(FsError::NoDevice);
        };
        let mut n = 0;
        while n + INPUT_EVENT_SIZE <= buf.len() {
            let Some(ev) = c.queue.pop_front() else { break };
            buf[n..n + INPUT_EVENT_SIZE].copy_from_slice(&ev);
            n += INPUT_EVENT_SIZE;
        }
        if n == 0 {
            return Err(FsError::WouldBlock);
        }
        Ok(n)
    }

    fn readable_now(&self) -> bool {
        poll_unrouted();
        STATE
            .lock()
            .client(self.client)
            .is_none_or(|c| !c.queue.is_empty())
    }

    fn poll_events(&self, interest: u16) -> u16 {
        poll_unrouted();
        let mut s = STATE.lock();
        match s.client(self.client) {
            Some(c) => {
                let mut ready = interest & driver_common::POLLOUT;
                if !c.queue.is_empty() {
                    ready |= interest & driver_common::POLLIN;
                }
                ready
            }
            _ => driver_common::POLLHUP | driver_common::POLLERR,
        }
    }

    fn poll_park(&self, task: usize, _interest: u16) -> bool {
        let mut s = STATE.lock();
        match s.client(self.client) {
            Some(c) if c.queue.is_empty() => {
                if !c.waiters.contains(&task) {
                    c.waiters.push(task);
                }
                false
            }
            _ => true,
        }
    }

    fn poll_cancel(&self, task: usize) {
        if let Some(c) = STATE.lock().client(self.client) {
            c.waiters.retain(|t| *t != task);
        }
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        let mut s = STATE.lock();
        let source = self.source as usize;
        if s.client(self.client).is_none() {
            return Err(FsError::NoDevice);
        }
        match cmd {
            EVIOCGRAB => {
                let grab = s.grabs[source];
                if data.first().is_some_and(|&v| v != 0) {
                    if grab != 0 {
                        return Err(FsError::Busy);
                    }
                    s.grabs[source] = self.client;
                } else {
                    if grab != self.client {
                        return Err(FsError::Invalid);
                    }
                    s.grabs[source] = 0;
                }
                Ok(())
            }
            // Accepted but not enforced. elogind revokes the devices of any session it
            // believes is inactive, and it does not yet track the active VT correctly here.
            EVIOCREVOKE => Ok(()),
            // EVIOCGKEY: which keys are down right now
            _ if (cmd >> 8) & 0xff == u32::from(b'E') && cmd & 0xff == 0x18 => {
                let n = data.len().min(KEY_BYTES);
                data.fill(0);
                data[..n].copy_from_slice(&s.keys[source][..n]);
                Ok(())
            }
            _ => {
                drop(s);
                evdev_ioctl(cmd, data, self.source)
            }
        }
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
        // Names the kernel's i8042 drivers would give these devices.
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
        // EVIOCGPHYS/EVIOCGUNIQ: this device has no physical path and no unique id
        0x07 | 0x08 => copy_name(data, b"\0"),
        // EVIOCGPROP: no INPUT_PROP_* flags (not direct, not a pointer).
        0x09 => {
            data.fill(0);
            Ok(())
        }
        // EVIOCGKEY/EVIOCGLED/EVIOCGSND/EVIOCGSW: whole bitsets.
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
        // EVIOCSCLOCKID: libevdev sets the timestamp clock when a device is opened.
        0xa0 if dir == 1 => Ok(()),
        // EVIOCGABS(abs): only meaningful for ABS devices
        0x40..=0x7f => Err(FsError::NotSupported),
        // EVIOCSABS/EVIOCSREP/EVIOCSKEY etc: no device-side settings this hardware can change.
        _ => Err(FsError::NotSupported),
    }
}

pub(crate) fn ev_bits(ev: u16, source: Source) -> Vec<u8> {
    const EV_MAX_CODE: u16 = 0x0f;
    const KEY_MAX_CODE: u16 = 0x2ff;
    const REL_MAX_CODE: u16 = 0x0f;
    const ABS_MAX_CODE: u16 = 0x3f;

    let count = match ev {
        0x00 => EV_MAX_CODE,   // EV_SYN
        0x01 => KEY_MAX_CODE,  // EV_KEY
        0x02 => REL_MAX_CODE,  // EV_REL
        0x03 => ABS_MAX_CODE,  // EV_ABS
        _ => return Vec::new(),
    };
    let bytes = ((count as usize / 8) + 1) * 8;
    let mut out = vec![0u8; bytes];

    // bits for the codes the device emits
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
                    for code in (1..=0x58).chain(EXTENDED_CODES) {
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
    out
}

/// in packet bit order.
const MOUSE_BUTTON_CODES: &[u16] = &[BTN_LEFT, 0x111, 0x112, 0x113, BTN_EXTRA];

/// the codes the PS/2 keyboard can produce through E0 prefixes.
const EXTENDED_CODES: [u16; 18] = [
    96, 97, 98, 99, 100, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 125, 126, 127,
];

pub fn register() -> Arc<crate::vfs::devfs::DevSubdir> {
    let dir = Arc::new(crate::vfs::devfs::DevSubdir::new("input"));
    // event0 is the mouse, event1 the keyboard evdev majors/minors: /dev/input/event0 is 13:64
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
