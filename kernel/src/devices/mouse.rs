// SPDX-License-Identifier: GPL-2.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! ps2 mouse driver (controller port 2, the "auxiliary" channel).

use alloc::vec::Vec;

use super::ps2::{self, DATA_PORT};
use super::queue::ByteQueue;
use crate::io::{inb, outb};
use crate::sync::Spinlock;

mod cmd {
    pub const RESET: u8 = 0xFF;
    pub const IDENTIFY: u8 = 0xF2;
    pub const ENABLE_REPORTING: u8 = 0xF4;
    pub const DISABLE_REPORTING: u8 = 0xF5;
    pub const SET_DEFAULTS: u8 = 0xF6;
    pub const SET_SAMPLE_RATE: u8 = 0xF3;
    pub const SET_SCALING_1_1: u8 = 0xE6;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Absent,
    /// base protocol: 3 bytes per packet, 3 buttons
    Ps2,
    Wheel,
}

const fn packet_len(kind: Kind) -> usize {
    match kind {
        Kind::Absent | Kind::Ps2 => 3,
        Kind::Wheel => 4,
    }
}

pub const RECORD_LEN: usize = 6;

struct MouseState {
    queue: ByteQueue,
    inbox: ByteQueue,
    pkt: [u8; 4],
    pkt_len: usize,
    pkt_size: usize,
    buttons: u8,
    wheel: u8,
    kind: Kind,
    packets: u64,
    irqs: u64,
}

static STATE: Spinlock<MouseState> = Spinlock::new(MouseState {
    queue: ByteQueue::new(),
    inbox: ByteQueue::new(),
    pkt: [0; 4],
    pkt_len: 0,
    pkt_size: 3,
    buttons: 0,
    wheel: 0,
    kind: Kind::Absent,
    packets: 0,
    irqs: 0,
});

static KIND: Spinlock<Kind> = Spinlock::new(Kind::Absent);

fn wait_write() {
    let mut guard = 50_000u32;
    while crate::io::inb(0x64) & 0x02 != 0 && guard > 0 {
        guard -= 1;
        core::hint::spin_loop();
    }
}

fn write_device(b: u8) {
    wait_write();
    outb(DATA_PORT, b);
}

const RESEND_LIMIT: u32 = 4;

fn send_expecting(byte: u8, want: u8) -> bool {
    for _ in 0..RESEND_LIMIT {
        write_device(byte);
        match ps2::read_data_timeout() {
            Some(b) if b == want => return true,
            Some(ps2::RESP_RESEND) => continue,
            _ => return false,
        }
    }
    false
}

fn command(c: u8) -> bool {
    ps2::send_to_second_port(c);
    let ok = send_expecting(c, ps2::RESP_ACK);
    drain();
    ok
}

fn set_sample_rate(rate: u8) -> bool {
    if !command(cmd::SET_SAMPLE_RATE) {
        return false;
    }
    let ok = send_expecting(rate, ps2::RESP_ACK);
    if !ok {
        // 100 is in the range every device must accept
        write_device(100);
        let _ = ps2::read_data_timeout();
    }
    drain();
    ok
}

fn drain() {
    let mut guard = 64;
    while guard > 0 && ps2::status_has_output() {
        let _ = ps2::read_data_timeout();
        guard -= 1;
    }
}

fn magic_knock() -> bool {
    set_sample_rate(200) && set_sample_rate(100) && set_sample_rate(80)
}

fn identify() -> Vec<u8> {
    let mut ids = Vec::new();
    // sent and acked by hand rather than through `command`
    ps2::send_to_second_port(cmd::IDENTIFY);
    if !matches!(ps2::read_data_timeout(), Some(ps2::RESP_ACK)) {
        drain();
        return ids;
    }
    let mut guard = 16;
    while guard > 0 {
        // short quiet period between reads rather than none
        let mut ticks = 2_000u32;
        while ticks > 0 && !ps2::status_has_output() {
            ticks -= 1;
            crate::io::io_wait();
        }
        match ps2::read_data_timeout() {
            Some(b) => ids.push(b),
            None => break,
        }
        guard -= 1;
    }
    drain();
    ids
}

pub fn init() -> Kind {
    let kind = probe();
    *KIND.lock() = kind;
    if kind != Kind::Absent {
        crate::interrupts::idt::route_irq(12, irq_handler);
        crate::log::kdebug!(
            "mouse: {} online, IRQ12 routed",
            match kind {
                Kind::Ps2 => "PS/2, 3-byte packets, 3 buttons",
                _ => "wheel, 4-byte packets, 5 buttons",
            }
        );
    }
    kind
}

fn reset_device() -> bool {
    ps2::send_to_second_port(cmd::RESET);
    if !matches!(ps2::read_data_timeout(), Some(ps2::RESP_ACK)) {
        drain();
        return false;
    }
    // 0xAA = self-test passed; the id bytes after it are dropped,
    // `identify` asks again properly below
    let bat = ps2::read_data_timeout();
    drain();
    matches!(bat, Some(RESP_BAT_OK))
}

fn probe() -> Kind {
    for attempt in 0..2 {
        if let Some(kind) = probe_once() {
            return kind;
        }
        crate::log::kdebug!("mouse: setup attempt {} did not take", attempt + 1);
    }
    crate::log::kwarn!("mouse: the device did not answer on the second port");
    Kind::Absent
}

fn probe_once() -> Option<Kind> {
    ps2::enable_second_port();
    drain();

    // reporting off first
    let _ = command(cmd::DISABLE_REPORTING);
    drain();

    // reset before anything else
    if !reset_device() {
        return None;
    }

    // defaults before the knock: set-defaults resets the sample rate the
    // knock is about to change
    if !command(cmd::SET_DEFAULTS) {
        return None;
    }
    // A PS/2 mouse can power up with 2:1 scaling; without this the cursor
    // travels twice as far as the physical motion.
    if !command(cmd::SET_SCALING_1_1) {
        return None;
    }

    let before = identify();
    crate::log::kdebug!("mouse: identifies as {:?}", before);

    let knock = magic_knock();

    // identity after the knock decides the packet length
    let after = identify();
    // knock acceptance only means the device took it
    crate::log::kdebug!(
        "mouse: knock taken={knock}, now identifies as {:?}",
        after
    );

    let kind = if after.first() == Some(&3) || before.first() == Some(&3) {
        Kind::Wheel
    } else {
        Kind::Ps2
    };
    {
        let mut s = STATE.lock();
        s.kind = kind;
        s.pkt_size = packet_len(kind);
        s.pkt_len = 0;
    }

    // 100 reports a second; a device that rejects it keeps its own rate,
    // which is not a driver failure
    let _ = set_sample_rate(100);

    if !command(cmd::ENABLE_REPORTING) {
        return None;
    }

    // toggle reporting off/on once more; a device that won't answer is unusable
    if !command(cmd::DISABLE_REPORTING) || !command(cmd::ENABLE_REPORTING) {
        return None;
    }

    Some(kind)
}

pub fn kind() -> Kind {
    *KIND.lock()
}

fn push_event(buttons: u8, wheel: u8, dx: i16, dy: i16) {
    let mut ev = [0u8; RECORD_LEN];
    ev[0] = buttons;
    ev[1] = wheel;
    ev[2..4].copy_from_slice(&dx.to_le_bytes());
    ev[4..6].copy_from_slice(&dy.to_le_bytes());
    let mut s = STATE.lock();
    s.queue.push(&ev);
    s.inbox.push(&ev);
    s.packets += 1;
}

pub fn poll() {
    while ps2::status_has_output() && ps2::status_is_aux() {
        feed(inb(DATA_PORT));
        crate::devices::input::notify_driver_input();
    }
}

pub fn report() {
    let s = STATE.lock();
    crate::log::kdebug!(
        "mouse: ticks={} packets={} irqs={} inbox={} queue={} pktlen={} kind={:?}",
        crate::time::ticks(),
        s.packets,
        s.irqs,
        s.inbox.has_data(),
        s.queue.has_data(),
        s.pkt_len,
        *KIND.lock()
    );
}

pub(crate) fn irq_handler() {
    while ps2::status_has_output() && ps2::status_is_aux() {
        feed(inb(DATA_PORT));
        STATE.lock().irqs += 1;
        // wakes readers parked on the input device
        crate::devices::input::notify_driver_input();
    }
}

fn feed(b: u8) {
    let (pkt, size, overflow, buttons, wheel) = {
        let mut s = STATE.lock();

        // first byte always has bit 3 set; use it to resync the stream
        if s.pkt_len == 0 && b & 0x08 == 0 {
            return;
        }
        let idx = s.pkt_len.min(s.pkt.len() - 1);
        s.pkt[idx] = b;
        s.pkt_len = idx + 1;
        if s.pkt_len < s.pkt_size {
            return;
        }

        let pkt = s.pkt;
        let size = s.pkt_size;
        s.pkt_len = 0;
        s.buttons = pkt[0] & 0x07;
        // byte 4: bits 3-4 are buttons 4-5, the wheel is the top nibble
        if size == 4 {
            s.buttons |= (pkt[3] & 0x03) << 3;
            s.wheel = pkt[3] & 0xF0;
        } else {
            s.wheel = 0;
        }
        (
            pkt,
            size,
            pkt[0] & 0xC0 != 0,
            s.buttons,
            s.wheel,
        )
    };

    if overflow {
        return;
    }
    // nine-bit two's complement: low 8 bits plus a sign bit in byte 0
    let dx = sign_extend(pkt[1], pkt[0] & 0x10 != 0);
    let dy = -sign_extend(pkt[2], pkt[0] & 0x20 != 0);
    // wheel: 4-bit two's complement in the top nibble
    let wheel = ((wheel >> 4) & 0x0F) as i8;
    let wheel = if wheel >= 8 { wheel - 16 } else { wheel };
    let _ = size;

    push_event(buttons, wheel as u8, dx, dy);
}

fn sign_extend(value: u8, negative: bool) -> i16 {
    if negative {
        (value as u16 | 0xFF00) as i16
    } else {
        value as i16
    }
}

pub fn take_events(buf: &mut [u8]) -> usize {
    STATE.lock().inbox.try_read_records(buf, RECORD_LEN)
}

pub fn has_inbox() -> bool {
    STATE.lock().inbox.has_data()
}

pub fn has_pending() -> bool {
    STATE.lock().inbox.has_data()
}

pub fn packets_seen() -> u64 {
    STATE.lock().packets
}

pub struct MouseDevice;

impl driver_common::CharDevice for MouseDevice {
    fn read(&self, buf: &mut [u8]) -> usize {
        // whole records only, same as the keyboard
        STATE.lock().queue.try_read_records(buf, RECORD_LEN)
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
        STATE.lock().queue.poll_cancel()
    }

    fn name(&self) -> &'static str {
        "ps2-mouse"
    }
}
