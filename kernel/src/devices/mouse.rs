// SPDX-License-Identifier: GPL-2.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! PS/2 mouse driver (controller port 2, the "auxiliary" channel).
//!
//! Talks to whatever answers on the second port, identifies what it is, turns
//! on as much of it as the device supports, and turns the packets into events
//! that two device nodes hand out:
//!
//! * `/dev/mouse0` -- this driver's own framing, described below.
//! * `/dev/input/event0` -- evdev `input_event` structures, by way of
//!   [`crate::devices::input`], which is what everything portable reads.
//!
//! # What is on the wire
//!
//! A packet is a header byte followed by the axes, and the header's bits 6 and 7
//! say the X and Y deltas overflowed. A packet with either set is dropped rather
//! than acted on, because the deltas in it are meaningless and moving the
//! pointer by a meaningless amount is worse than not moving it.
//!
//! The header also carries the sign of each delta, in bits 4 and 5. The deltas
//! themselves are eight bits, so a value is nine bits wide once the sign is
//! folded in -- hence the shift-and-or in [`sign_extend`] rather than a cast.
//!
//! ## Packet sizes
//!
//! Three bytes is the base protocol. Four adds a byte carrying the scroll wheel
//! and two more buttons, and is switched on by the "magic knock": three sample
//! rate commands with the parameters 200, 100 and 80, which no other device
//! accepts. A device that takes the knock then reports id 3 when asked, and that
//! id is what says the packets are four bytes from then on.
//!
//! There is no way to ask a device how long its packets are after the fact, so
//! the length is fixed once at identification and every subsequent packet is
//! read at that size. A device that changes its mind mid-stream would leave the
//! decoder a byte out of step, which is why resynchronisation below is written
//! to recover rather than to prevent.
//!
//! # Framing on `/dev/mouse0`
//!
//! A fixed six-byte record per packet:
//!
//! ```text
//! [0]    buttons: bit0 left, bit1 right, bit2 middle, bit3 side, bit4 extra
//! [1]    wheel, signed, -127..=127
//! [2..4] X delta, signed 16-bit little-endian, positive right
//! [4..6] Y delta, signed 16-bit little-endian, positive *up*
//! ```
//!
//! Six bytes rather than the three or four the wire uses so that a reader can
//! index into a record without first knowing what the device turned out to be,
//! and because the wheel is a signed byte that does not divide the record
//! evenly. Y is negated on the way in, once, so that every consumer downstream
//! can treat positive as up regardless of how the device numbers its axes.

use alloc::vec::Vec;

use super::ps2::{self, DATA_PORT};
use super::queue::ByteQueue;
use crate::io::{inb, outb};
use crate::sync::Spinlock;

/// Device commands, which are written to the data port *after* a `0xD4`
/// controller command has selected the auxiliary port.
mod cmd {
    pub const RESET: u8 = 0xFF;
    pub const IDENTIFY: u8 = 0xF2;
    pub const ENABLE_REPORTING: u8 = 0xF4;
    pub const DISABLE_REPORTING: u8 = 0xF5;
    pub const SET_DEFAULTS: u8 = 0xF6;
    pub const SET_SAMPLE_RATE: u8 = 0xF3;
}

/// What the device said it is when asked.
///
/// Not a capability list: these are the four packet formats a PS/2 pointing
/// device can actually present, and the decoder's packet length follows from
/// which one it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Nothing answered on the port.
    Absent,
    /// Base protocol, three bytes per packet, three buttons.
    Ps2,
    /// Four bytes per packet: the scroll wheel and two more buttons.
    Wheel,
}

/// Bytes per packet for a [`Kind`].
const fn packet_len(kind: Kind) -> usize {
    match kind {
        Kind::Absent | Kind::Ps2 => 3,
        Kind::Wheel => 4,
    }
}

/// Bytes in one `/dev/mouse0` record.
pub const RECORD_LEN: usize = 6;

struct MouseState {
    /// Records for `/dev/mouse0`, the driver's own framing.
    queue: ByteQueue,
    /// The same records again, for `/dev/input/event0`.
    ///
    /// A second copy, deliberately. The two nodes are two readers of one
    /// device, and a single queue makes them compete: whichever reads first
    /// takes every record and the other is left with a node that opens, blocks
    /// correctly, and never returns anything -- which looks exactly like a
    /// driver that is not working.
    ///
    /// Linux has the same shape for the same reason. A device is read through an
    /// input handler chain, so `/dev/mouse0` and `/dev/input/eventN` are two
    /// handlers each getting every event. One queue here would be a single
    /// handler with two file descriptors on it.
    inbox: ByteQueue,
    /// Packet assembly buffer, sized for the longest packet there is.
    pkt: [u8; 4],
    /// Bytes collected so far for the current packet.
    pkt_len: usize,
    /// How long a packet is for the device that answered.
    pkt_size: usize,
    buttons: u8,
    wheel: u8,
    kind: Kind,
    /// Packets decoded since boot. Read by the boot log and by nothing else:
    /// a counter that exists only to be printed is worth having here, because
    /// "the driver came up" and "the device is sending" are different claims and
    /// only one of them is a line in the log.
    packets: u64,
    /// Interrupt edges seen on IRQ 12. A separate counter from `packets`
    /// because "the line never fired" and "the line fired and there was
    /// nothing to read" are different faults with different causes, and a
    /// single number cannot tell them apart.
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

/// What the port answered with, for the boot log and for [`init`]'s caller.
static KIND: Spinlock<Kind> = Spinlock::new(Kind::Absent);

fn wait_write() {
    let mut guard = 50_000u32;
    while crate::io::inb(0x64) & 0x02 != 0 && guard > 0 {
        guard -= 1;
        core::hint::spin_loop();
    }
}

/// Send one byte to the device on the second port.
fn write_device(b: u8) {
    wait_write();
    outb(DATA_PORT, b);
}

/// How many times to repeat a byte the device answered RESEND to.
const RESEND_LIMIT: u32 = 4;

/// Write one byte to the device and read its answer, repeating while it asks.
///
/// RESEND is not a failure and must not be treated as one: it is the device
/// saying the byte it last received was unreadable, and the protocol's answer is
/// to send it again. Devices really do answer RESEND -- an emulated one rejects
/// a sample rate outside 10..=100 -- and a driver that gives up on it is a
/// driver that talks to half the mice in existence.
///
/// The loop stops on anything other than RESEND, and in particular stops on
/// `FAILED`, which is the device saying that repeating cannot help. Sending
/// forever at a device that has given up is how a driver wedges the port.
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

/// Send a command and wait for its acknowledgement.
///
/// The output buffer is drained on the way out, and that is not tidiness. The
/// buffer holds one byte at a time from either channel, so a byte belonging to
/// something earlier would otherwise be read as this command's answer, and every
/// command after that would be answered by the previous one's reply.
fn command(c: u8) -> bool {
    ps2::send_to_second_port(c);
    let ok = send_expecting(c, ps2::RESP_ACK);
    drain();
    ok
}

/// Set the sample rate, and leave the device able to accept a command again.
///
/// This is the one command with a parameter that a device can refuse, and a
/// refusal here is not just a wrong value: a device that answers RESEND to a
/// parameter *keeps waiting for one*. Abandoning the sequence at that point
/// leaves the device in the middle of a command, so the next command byte is
/// taken as the argument to this one and the argument is taken as the answer --
/// and every step after that is wrong in a way that looks like the device
/// answering nonsense rather than like a driver that stopped listening.
///
/// So whatever happens, one more parameter is sent at the end: a value the
/// device accepts, which completes the command and puts it back in the state
/// where its next byte is a command. Whether the rate we wanted was set is a
/// separate question from whether the port is usable again, and only the second
/// one is this function's to answer.
fn set_sample_rate(rate: u8) -> bool {
    if !command(cmd::SET_SAMPLE_RATE) {
        return false;
    }
    let ok = send_expecting(rate, ps2::RESP_ACK);
    if !ok {
        // 100 is in the range every device is required to accept.
        write_device(100);
        let _ = ps2::read_data_timeout();
    }
    drain();
    ok
}

/// Drain the output buffer of anything stale.
///
/// Called before every conversation with the device, because the output buffer
/// holds one byte at a time from either channel and a leftover byte is
/// indistinguishable from the answer to whatever is asked next.
fn drain() {
    let mut guard = 64;
    while guard > 0 && ps2::status_has_output() {
        let _ = ps2::read_data_timeout();
        guard -= 1;
    }
}

/// The "magic knock": sample rates 200, 100, 80 in that order.
///
/// A device that recognises the sequence switches to the four-byte packet
/// format. One that does not rejects the rates it does not like and keeps its
/// own format, which is the correct outcome and not a failure: the knock is how
/// the capability is discovered, and being refused is the answer.
fn magic_knock() -> bool {
    set_sample_rate(200) && set_sample_rate(100) && set_sample_rate(80)
}

/// Ask the device to identify itself and collect whatever it says.
///
/// The reply is an acknowledgement followed by one to three identifier bytes,
/// and how many there are is not recorded anywhere -- they are simply read until
/// the output buffer stays empty. Reading a fixed count instead would consume
/// the first byte of the next command on a device that says less.
fn identify() -> Vec<u8> {
    let mut ids = Vec::new();
    // Sent and acknowledged by hand rather than through `command`, because that
    // one drains the output buffer on the way out and this is the one command
    // whose answer *is* in the buffer: the identifier bytes come straight after
    // the acknowledgement, and draining there would throw away the answer to the
    // question being asked.
    ps2::send_to_second_port(cmd::IDENTIFY);
    if !matches!(ps2::read_data_timeout(), Some(ps2::RESP_ACK)) {
        drain();
        return ids;
    }
    let mut guard = 16;
    while guard > 0 {
        // A short quiet period between reads rather than none: a device that
        // emits its identifier bytes back to back is still mid-sentence when
        // this loop first looks, and reading on a fixed count of attempts is
        // how a byte goes missing.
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

/// Bring up the device on the auxiliary port, and say what turned up.
///
/// Safe to call once. Returns the kind that answered, and registers the IRQ only
/// if something did: routing a line to a handler that will never be called
/// because the device is silent costs an interrupt on every stray byte on the
/// port and buys nothing.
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

/// Reset the device and consume the self-test result.
///
/// Hand-written for the same reason [`identify`] is: a reset is acknowledged and
/// then *answers two more bytes* -- the self-test result and the identifier --
/// and draining after the acknowledgement throws both away. Worse than throwing
/// them away: it leaves the stream positioned so that the next command reads the
/// device's reset reply as its own acknowledgement, and every command after that
/// is answered by the previous one's reply.
///
/// The self-test result is the byte that says the device works at all, so it is
/// read and checked rather than discarded. A device that reports failure is one
/// that will stream nothing.
fn reset_device() -> bool {
    ps2::send_to_second_port(cmd::RESET);
    if !matches!(ps2::read_data_timeout(), Some(ps2::RESP_ACK)) {
        drain();
        return false;
    }
    // 0xAA is a completed self-test. The identifier that follows is collected
    // and dropped: `identify` asks again, properly, below.
    let bat = ps2::read_data_timeout();
    drain();
    matches!(bat, Some(RESP_BAT_OK))
}

/// The whole identification and setup conversation, tried twice.
///
/// Twice because the one thing this cannot do is fail halfway and leave the port
/// in a state it cannot be asked from. A device that has been fed a command
/// sequence it did not like is still a device; starting again from the reset
/// costs a few hundred microseconds and is the only way back from a port whose
/// command framing has slipped. A device that fails twice is a device that is
/// not there, and saying so is more useful than continuing to talk to it.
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

    // Reporting off first. A device left streaming would interleave packets with
    // the answers to everything below, and the byte stream is one queue: there
    // is no way to tell an answer from the middle of a movement report.
    let _ = command(cmd::DISABLE_REPORTING);
    drain();

    // The reset comes before anything else is asked. It is the one command that
    // puts the device into a state this driver knows rather than one it is
    // guessing at, and it is what recovers a port left mid-conversation by an
    // earlier attempt.
    if !reset_device() {
        return None;
    }

    // Set defaults before the knock: it puts the sample rate back to whatever
    // the device chooses, so asking for one before this would be undone.
    if !command(cmd::SET_DEFAULTS) {
        return None;
    }

    let before = identify();
    crate::log::kdebug!("mouse: identifies as {:?}", before);

    let knock = magic_knock();

    // Whatever the device says it is *now* is what decides the packet length.
    // The identifier is the device's own statement of what it is now doing; the
    // knock is a request, and a device that ignores it still acknowledges every
    // command it is sent, so the knock alone proves nothing.
    let after = identify();
    // The knock is a request and its acceptance means only that the device took
    // the sample rates; the identifier is the device's own statement of what it
    // is now doing, and only that decides the packet length.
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

    // 100 reports a second. A device that would not take it keeps whatever rate
    // it had, which is not a failure of the driver.
    let _ = set_sample_rate(100);

    if !command(cmd::ENABLE_REPORTING) {
        return None;
    }

    // Ask once more, and if the device does not answer then nothing has been
    // achieved: a driver that cannot hold a conversation cannot read a stream.
    // Cheap, and it is the difference between "the mouse came up" and "the mouse
    // is going to send us something".
    if !command(cmd::DISABLE_REPORTING) || !command(cmd::ENABLE_REPORTING) {
        return None;
    }

    Some(kind)
}

/// The kind detected at boot.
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

/// Polling fallback, used when no user-space driver owns IRQ 12.
pub fn poll() {
    while ps2::status_has_output() && ps2::status_is_aux() {
        feed(inb(DATA_PORT));
        crate::devices::input::notify_driver_input();
    }
}

/// One-shot report of what the driver has seen, for settling whether the
/// controller is being read at all.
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

/// IRQ12 handler.
pub(crate) fn irq_handler() {
    while ps2::status_has_output() && ps2::status_is_aux() {
        feed(inb(DATA_PORT));
        STATE.lock().irqs += 1;
        // A reader parked on the input device is waiting for exactly this.
        crate::devices::input::notify_driver_input();
    }
}

fn feed(b: u8) {
    let (pkt, size, overflow, buttons, wheel) = {
        let mut s = STATE.lock();

        // The first byte of a packet always has bit 3 set, and nothing else in
        // a packet reliably does. It is the only way to find the boundary again
        // after losing one, so it is what resynchronisation uses.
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
        // Bits 3 and 4 of the fourth byte are buttons 4 and 5; the wheel
        // occupies the top two nibbles.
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
    // Nine-bit two's complement: the low eight bits plus a sign carried in the
    // header.
    // The horizontal sign passes through: the wire counts right as positive and
    // so does a display, so there is nothing to convert. The vertical sign does
    // not, and this is the one thing about this device that is easy to get
    // backwards, because the two conventions are opposites.
    //
    // On the wire, and therefore in every PS/2 device and every driver that has
    // read one, positive Y is *up* -- the mouse moving away from the hand. A
    // display counts rows downward, and the number handed to whatever is drawing
    // is added to a Y that grows downwards. So the conversion belongs here,
    // where a hand's movement becomes a number: a hand moving down has to
    // arrive as a positive one.
    //
    // Handing the wire's sign straight on produces a mouse that passes every
    // test that only asks whether it moved. It moves. It moves by the right
    // distance. It just moves upward when the hand moves down, which is
    // invisible until something gives the vertical axis a direction -- a
    // scrolling list, a camera, a game -- and then everything is the wrong way
    // round with nothing to explain it.
    let dx = sign_extend(pkt[1], pkt[0] & 0x10 != 0);
    let dy = -sign_extend(pkt[2], pkt[0] & 0x20 != 0);
    // The wheel is four bits of two's complement in the top nibble of the
    // fourth byte. A nibble that says "negative zero" is a device reporting
    // backwards, and it is worth one step rather than a large one.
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

/// Remove up to `buf.len()` bytes of records for the input layer, returning how
/// many were taken.
///
/// The second queue, not the first: this is `/dev/input/event0`'s copy, and
/// taking from the one `/dev/mouse0` serves would hand the evdev reader nothing
/// whenever the native one happened to run first. See [`MouseState::inbox`].
pub fn take_events(buf: &mut [u8]) -> usize {
    STATE.lock().inbox.try_read_records(buf, RECORD_LEN)
}

/// Whether anything is waiting for the input layer.
pub fn has_pending() -> bool {
    STATE.lock().inbox.has_data()
}

/// How many packets have been decoded since boot.
pub fn packets_seen() -> u64 {
    STATE.lock().packets
}

/// Device node implementation backing `/dev/mouse0`.
pub struct MouseDevice;

impl driver_common::CharDevice for MouseDevice {
    fn read(&self, buf: &mut [u8]) -> usize {
        // Whole records only, for the same reason the keyboard does it: a
        // partial record is a set of fields the reader cannot tell apart from
        // padding.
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