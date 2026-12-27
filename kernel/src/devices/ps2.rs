// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! i8042 ps/2 controller driver.

use crate::io::{inb, io_wait, outb};
use crate::sync::Spinlock;

const STATUS: u16 = 0x64;
const COMMAND: u16 = 0x64;
pub const DATA_PORT: u16 = 0x60;

const STATUS_OUTPUT_FULL: u8 = 1 << 0;
const STATUS_INPUT_FULL: u8 = 1 << 1;
const STATUS_AUX_DATA: u8 = 1 << 5;

// controller commands
const CMD_READ_CONFIG: u8 = 0x20;
const CMD_WRITE_CONFIG: u8 = 0x60;
const CMD_DISABLE_FIRST: u8 = 0xAD;
const CMD_ENABLE_FIRST: u8 = 0xAE;
const CMD_TEST_CONTROLLER: u8 = 0xAA;
const CMD_TEST_FIRST_PORT: u8 = 0xAB;

// device commands (to DATA, with the target port enabled)
const DEV_RESET: u8 = 0xFF;
const DEV_IDENTIFY: u8 = 0xF2;
const DEV_SCANCODE_SET: u8 = 0xF0;
const DEV_SET_DEFAULTS: u8 = 0xF6;
const DEV_ENABLE_SCANNING: u8 = 0xF4;
const DEV_DISABLE_SCANNING: u8 = 0xF5;

pub const RESP_ACK: u8 = 0xFA;
pub const RESP_RESEND: u8 = 0xFE;
pub const RESP_FAILED: u8 = 0xFC;
const RESP_SELF_TEST_OK: u8 = 0x55;
const RESP_PORT_OK: u8 = 0x00;
pub const RESP_BAT_OK: u8 = 0xAA;

#[derive(Debug, Clone, Copy)]
pub struct Detected {
    pub keyboard: bool,
    pub mouse: bool,
}

static mut CONFIG_CACHE: u8 = 0;

fn wait_write() {
    let mut guard = READ_TICKS;
    while inb(STATUS) & STATUS_INPUT_FULL != 0 {
        if guard == 0 {
            return;
        }
        guard -= 1;
        io_wait();
    }
}

const READ_TICKS: u32 = 200_000;

fn wait_read_timeout() -> Option<u8> {
    let mut guard = READ_TICKS;
    while inb(STATUS) & STATUS_OUTPUT_FULL == 0 {
        if guard == 0 {
            return None;
        }
        guard -= 1;
        // paced with io_wait, not a hard spin
        io_wait();
    }
    Some(inb(DATA_PORT))
}

fn send_command(cmd: u8) {
    wait_write();
    outb(COMMAND, cmd);
}

fn read_config() -> u8 {
    send_command(CMD_READ_CONFIG);
    unsafe { CONFIG_CACHE = wait_read_timeout().unwrap_or(0) };
    unsafe { CONFIG_CACHE }
}

fn write_config(cfg: u8) {
    send_command(CMD_WRITE_CONFIG);
    wait_write();
    outb(DATA_PORT, cfg);
    unsafe { CONFIG_CACHE = cfg };
}

pub fn device_command_first(cmd: u8) -> bool {
    wait_write();
    outb(DATA_PORT, cmd);
    matches!(wait_read_timeout(), Some(RESP_ACK))
}

pub fn device_command_second(cmd: u8) -> bool {
    send_command(0xD4); // route next data byte to aux port
    wait_write();
    outb(DATA_PORT, cmd);
    matches!(wait_read_timeout(), Some(RESP_ACK))
}

/// Write a data byte to the first port without waiting for the reply.
pub fn write_data(byte: u8) {
    wait_write();
    outb(DATA_PORT, byte);
}

pub fn send_to_second_port(byte: u8) {
    send_command(0xD4);
    wait_write();
    outb(DATA_PORT, byte);
}

pub fn read_data_timeout() -> Option<u8> {
    wait_read_timeout()
}

pub fn read_data() -> Option<u8> {
    wait_read_timeout()
}

pub fn status_is_aux() -> bool {
    inb(STATUS) & STATUS_AUX_DATA != 0
}

/// One thread of control per controller byte.
static PORT_LOCK: Spinlock<()> = Spinlock::new(());

/// Read whatever byte the controller holds, with the port it came from.
fn take_byte() -> Option<(bool, u8)> {
    let _guard = PORT_LOCK.lock();
    let status = inb(STATUS);
    if status & STATUS_OUTPUT_FULL == 0 {
        return None;
    }
    Some((status & STATUS_AUX_DATA != 0, inb(DATA_PORT)))
}

/// Drain the controller and hand each byte to its driver. Both IRQ lines and the
/// polling fallback use this: the output buffer is shared, so a byte left there
/// for "the other" handler blocks every byte queued behind it.
pub fn service() {
    while let Some((aux, byte)) = take_byte() {
        if aux {
            super::mouse::feed(byte);
        } else {
            super::keyboard::handle_scancode(byte);
        }
    }
}

pub fn status_has_output() -> bool {
    inb(STATUS) & STATUS_OUTPUT_FULL != 0
}

fn flush_output() {
    while status_has_output() {
        let _ = inb(DATA_PORT);
    }
}

pub fn flush_input() {
    flush_output();
}

pub fn init() -> Detected {
    flush_output();

    // disable both ports so config changes are race-free
    send_command(CMD_DISABLE_FIRST);
    // (0xA7 would disable the second port; a harmless no-op when absent)

    // irqs off + clocks disabled during setup
    let mut cfg = read_config();
    cfg &= !(0b0000_0011); // no IRQs yet
    cfg |= 0b0100_0000; // bit6: translate to set 1
    cfg |= 0b0011_0000; // bits4-5: clock lines disabled while probing
    write_config(cfg);

    // controller self-test
    send_command(CMD_TEST_CONTROLLER);
    let ctrl_ok = wait_read_timeout() == Some(RESP_SELF_TEST_OK);
    crate::log::kdebug!("ps2: controller self-test {}", if ctrl_ok { "ok" } else { "FAILED" });

    // first port interface test
    send_command(CMD_TEST_FIRST_PORT);
    let port_ok = wait_read_timeout() == Some(RESP_PORT_OK);
    crate::log::kdebug!(
        "ps2: first port interface {}",
        if port_ok { "ok" } else { "FAILED" }
    );

    // clocks back on; irqs stay off until drivers are ready
    let mut cfg = read_config();
    cfg &= !0b0011_0000;
    write_config(cfg);
    send_command(CMD_ENABLE_FIRST);

    // probe devices
    let keyboard = probe_keyboard();

    // some controllers dribble output after the enable; flush it
    for _ in 0..3 {
        io_wait();
        flush_output();
    }
    io_wait();
    Detected {
        keyboard,
        mouse: false, // set by mouse::init probing the aux channel
    }
}

fn probe_keyboard() -> bool {
    // reset then identify; QEMU's i8042 answers BAT + typical ids
    flush_output();
    if !device_command_first(DEV_RESET) && !status_has_output() {
        crate::log::kwarn!("ps2: keyboard reset got no ACK");
        return false;
    }
    // expect BAT pass (0xAA), maybe id bytes after
    let bat = read_data();
    if bat != Some(RESP_BAT_OK) {
        crate::log::kwarn!("ps2: keyboard BAT failed ({:?})", bat);
        return false;
    }

    // ask for scancode set 1 explicitly (translation covers it anyway)
    if device_command_first(DEV_SCANCODE_SET)
        && {
            wait_write();
            outb(DATA_PORT, 1);
            true
        }
    {
        // eat the ack for the parameter byte if present
        let _ = wait_read_timeout();
    }

    // identification is best-effort; many devices nack it after a reset
    if device_command_first(DEV_IDENTIFY) {
        let id0 = read_data();
        crate::log::kdebug!("ps2: keyboard id {:?}", id0);
    }

    device_command_first(DEV_SET_DEFAULTS);
    let ok = device_command_first(DEV_ENABLE_SCANNING);
    crate::log::kdebug!("ps2: keyboard scanning {}", if ok { "enabled" } else { "not acked" });
    ok || bat == Some(RESP_BAT_OK)
}

pub fn enable_second_port() {
    send_command(0xA8); // enable second port
}

pub fn enable_interrupts() {
    let mut cfg = read_config();
    cfg |= 0b0000_0011; // IRQ1 + IRQ12 enabled
    cfg &= !0b0011_0000; // clocks enabled
    write_config(cfg);
    crate::log::kdebug!("ps2: controller IRQ lines enabled ({:#04x})", cfg);
}
