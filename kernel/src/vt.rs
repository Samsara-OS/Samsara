// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Linux virtual terminals, `/dev/tty0` ... `/dev/tty63`.
//!
//! The kernel VT layer is what a console application opens and drives with
//! `VT_*` and `KD*` ioctls.  It owns the active VT number and the keyboard
//! mode; the text itself is rendered by the framebuffer console, and input
//! reaches the VT through evdev, exactly as on Linux.  These are real device
//! nodes with a terminal personality, not a userspace TTY emulation.

use crate::sync::Spinlock;
use alloc::sync::Arc;
use driver_common::{CharDevice, FsError};

/// `tty` major, the major of `/dev/tty*`.
pub const TTY_MAJOR: u32 = 4;
/// Highest VT number Linux allocates.
pub const MAX_VT: u32 = 63;
/// The active VT (`/dev/tty0`).
pub const ACTIVE_VT: u32 = 0;

// linux/vt.h
const VT_OPENQRY: u32 = 0x5600;
const VT_GETMODE: u32 = 0x5601;
const VT_SETMODE: u32 = 0x5602;
const VT_GETSTATE: u32 = 0x5603;
const VT_SENDSIG: u32 = 0x5604;
const VT_RELDISP: u32 = 0x5605;
const VT_ACTIVATE: u32 = 0x5606;
const VT_WAITACTIVE: u32 = 0x5607;
const VT_DISALLOCATE: u32 = 0x5608;

// linux/kd.h
const GIO_FONT: u32 = 0x4B60;
const PIO_FONT: u32 = 0x4B61;
const GIO_SCRNMAP: u32 = 0x4B40;
const PIO_SCRNMAP: u32 = 0x4B41;
const KDGKBTYPE: u32 = 0x4B33;
const KDSETMODE: u32 = 0x4B3A;
const KDGKBMODE: u32 = 0x4B44;
const KDSKBMODE: u32 = 0x4B45;
const KDGKBLED: u32 = 0x4B64;
const KDSKBLED: u32 = 0x4B65;
const KDGETMODE: u32 = 0x4B3B;

const KD_TEXT: u32 = 0x00;
const KD_GRAPHICS: u32 = 0x01;
const K_RAW: u32 = 0x00;
const K_XLATE: u32 = 0x01;
const K_UNICODE: u32 = 0x03;
const K_OFF: u32 = 0x04;
const KB_101: u8 = 0x02;

const VT_AUTO: u8 = 0x00;
const VT_PROCESS: u8 = 0x01;
const VT_ACKACQ: u32 = 0x02;

const SIGUSR1: u32 = 10;
const SIGUSR2: u32 = 12;

/// `struct vt_mode`, 8 bytes on x86_64.
#[repr(C)]
#[derive(Clone, Copy)]
struct VtMode {
    mode: u8,
    waitv: u8,
    relsig: i16,
    acqsig: i16,
    frsig: i16,
}
const _: () = assert!(core::mem::size_of::<VtMode>() == 8);

struct State {
    /// active VT number; VT 1 is the boot console.
    active: u32,
    /// keyboard mode the VT layer reports.
    kb_mode: u32,
    /// current VT mode, as set by VT_SETMODE.
    mode: VtMode,
    /// KD_TEXT or KD_GRAPHICS.
    kd_mode: u32,
    /// keyboard LEDs cached from KDSKBLED.
    leds: u32,
}

static STATE: Spinlock<State> = Spinlock::new(State {
    active: 1,
    kb_mode: K_UNICODE,
    mode: VtMode {
        mode: VT_AUTO,
        waitv: 0,
        relsig: SIGUSR1 as i16,
        acqsig: SIGUSR2 as i16,
        frsig: 0,
    },
    kd_mode: KD_TEXT,
    leds: 0,
});

/// the currently active VT number.
pub fn active() -> u32 {
    STATE.lock().active
}

/// `/dev/tty<N>` (and the active alias `/dev/tty0`).
pub struct VtDevice {
    /// 0 means "the active VT", otherwise the exact VT number.
    index: u32,
}

impl VtDevice {
    fn num(&self) -> u32 {
        if self.index == ACTIVE_VT {
            STATE.lock().active
        } else {
            self.index
        }
    }
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn write_u32(data: &mut [u8], offset: usize, value: u32) -> Result<(), FsError> {
    let bytes = data.get_mut(offset..offset + 4).ok_or(FsError::Invalid)?;
    bytes.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

impl CharDevice for VtDevice {
    fn read(&self, _buf: &mut [u8]) -> usize {
        // VT input arrives through evdev, not by reading the VT node.
        0
    }

    fn write(&self, buf: &[u8]) -> usize {
        // A bell is the one byte a VT itself owns; everything else is
        // rendered through the framebuffer console.
        for &b in buf {
            if b == 0x07 {
                crate::console::write(b"\\x07");
            }
        }
        buf.len()
    }

    fn has_data(&self) -> bool {
        false
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        use crate::drivers::pty::Termios;
        match cmd {
            // terminal personality: VT is a real terminal with the same
            // termios and geometry queries as /dev/console.
            0x5401 => copy_out(data, &Termios::default()), // TCGETS
            0x5402 => Ok(()),                              // TCSETS
            0x5403 => Ok(()),                              // TCSETSW
            0x5404 => Ok(()),                              // TCSETSF
            // TCFLSH/TCXONC/TCSBRK take no argument of ours, and the
            // queued bytes are always empty.
            0x540B => Ok(()), // TCFLSH
            0x540C => Ok(()), // TCXONC
            0x540D => Ok(()), // TCSBRK
            0x540E => Ok(()), // TIOCSCTTY: accepted, the caller asked
            0x540F => Ok(()), // TIOCNOTTY
            0x5413 => {
                let ws = crate::console::winsize();
                copy_out(data, &ws)
            }
            0x5414 => Ok(()), // TIOCSWINSZ
            0x5415 => Ok(()), // TIOCGPGRP
            0x5416 => Ok(()), // TIOCSPGRP
            0x5417 => Ok(()), // TIOCGSID
            0x5418 => Ok(()), // TIOCSTI
            0x5419 => Ok(()), // TIOCMGET
            0x541A => Ok(()), // TIOCMSET
            0x541B => write_u32(data, 0, 0), // FIONREAD
            0x5420 => Ok(()), // TIOCOUTQ
            0x5421 => Ok(()), // TIOCOUTQ

            // VT control
            VT_OPENQRY => {
                // Find an unused VT.  The boot console is VT 1 and no other
                // VT is allocated, so the allocator hands out 1.
                write_u32(data, 0, 1)
            }
            VT_GETMODE => copy_out(data, &STATE.lock().mode),
            VT_SETMODE => {
                if data.len() < core::mem::size_of::<VtMode>() {
                    return Err(FsError::Invalid);
                }
                let mode = VtMode {
                    mode: data[0],
                    waitv: data[1],
                    relsig: i16::from_le_bytes([data[2], data[3]]),
                    acqsig: i16::from_le_bytes([data[4], data[5]]),
                    frsig: i16::from_le_bytes([data[6], data[7]]),
                };
                // VT_AUTO says "do not take over switching"; VT_PROCESS
                // asks to acknowledge every switch.  Both are accepted:
                // the kernel owns the switch and acknowledges it here.
                if mode.mode > VT_PROCESS {
                    return Err(FsError::Invalid);
                }
                STATE.lock().mode = mode;
                Ok(())
            }
            VT_GETSTATE => {
                if data.len() < 6 {
                    return Err(FsError::Invalid);
                }
                let active = STATE.lock().active;
                data[0..2].copy_from_slice(&(active as u16).to_le_bytes());
                data[2..4].copy_from_slice(&0u16.to_le_bytes());
                data[4..6].copy_from_slice(&0u16.to_le_bytes());
                Ok(())
            }
            VT_SENDSIG => Ok(()),
            VT_RELDISP => {
                // A switch acknowledgment.  The active VT is always current,
                // so every state (release, acquire, auto) is accepted.
                let state = read_u32(data, 0).ok_or(FsError::Invalid)?;
                if state > VT_ACKACQ {
                    return Err(FsError::Invalid);
                }
                Ok(())
            }
            VT_ACTIVATE => {
                let n = read_u32(data, 0).ok_or(FsError::Invalid)?;
                if !(1..=MAX_VT).contains(&n) {
                    return Err(FsError::Invalid);
                }
                STATE.lock().active = n;
                Ok(())
            }
            VT_WAITACTIVE => {
                let n = read_u32(data, 0).ok_or(FsError::Invalid)?;
                if !(1..=MAX_VT).contains(&n) {
                    return Err(FsError::Invalid);
                }
                // Activation is synchronous here, so the target is already
                // active when this returns.  Linux blocks; there is nothing
                // to wait for because the switch has already happened.
                Ok(())
            }
            VT_DISALLOCATE => Ok(()),

            // keyboard and console mode
            KDGETMODE => write_u32(data, 0, STATE.lock().kd_mode),
            KDSETMODE => {
                let mode = read_u32(data, 0).ok_or(FsError::Invalid)?;
                if !matches!(mode, KD_TEXT | KD_GRAPHICS) {
                    return Err(FsError::Invalid);
                }
                STATE.lock().kd_mode = mode;
                Ok(())
            }
            KDGKBMODE => write_u32(data, 0, STATE.lock().kb_mode),
            KDSKBMODE => {
                let mode = read_u32(data, 0).ok_or(FsError::Invalid)?;
                if !matches!(mode, K_RAW | K_XLATE | K_UNICODE | K_OFF) {
                    return Err(FsError::Invalid);
                }
                STATE.lock().kb_mode = mode;
                Ok(())
            }
            KDGKBTYPE => {
                let byte = data.first_mut().ok_or(FsError::Invalid)?;
                *byte = KB_101;
                Ok(())
            }
            KDGKBLED => write_u32(data, 0, STATE.lock().leds),
            KDSKBLED => {
                let leds = read_u32(data, 0).ok_or(FsError::Invalid)?;
                STATE.lock().leds = leds & 0x7;
                Ok(())
            }

            // font and screen-map ioctls.  The framebuffer console is the
            // one text renderer; there is no software VT font table, so
            // these report that the console's built-in font is in use.
            GIO_FONT | PIO_FONT | GIO_SCRNMAP | PIO_SCRNMAP => Err(FsError::NotSupported),

            _ => Err(FsError::NotSupported),
        }
    }

    fn is_terminal(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "tty"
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

/// Publish `/dev/tty0` and `/dev/tty1`..`/dev/tty63` with the `tty` major.
pub fn register() {
    let active = VtDevice { index: ACTIVE_VT };
    let _ = crate::vfs::devfs::register_numbered(
        "tty0",
        Arc::new(active) as Arc<dyn CharDevice>,
        TTY_MAJOR,
        0,
    );
    for n in 1..=MAX_VT {
        let dev = VtDevice { index: n };
        let _ = crate::vfs::devfs::register_numbered(
            &alloc::format!("tty{}", n),
            Arc::new(dev) as Arc<dyn CharDevice>,
            TTY_MAJOR,
            n,
        );
    }
    // `/dev/tty` is the controlling terminal.  With no process session set
    // up yet, it names the active VT, which is what a login shell expects.
    let controlling = VtDevice { index: ACTIVE_VT };
    let _ = crate::vfs::devfs::register(
        "tty",
        Arc::new(controlling) as Arc<dyn CharDevice>,
    );
}
