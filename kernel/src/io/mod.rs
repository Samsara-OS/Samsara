// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! raw x86 I/O port access and small device drivers.

pub mod uart;
pub mod pci;
pub mod bochs;
pub mod hpet;
pub mod tsc;

use core::arch::asm;

#[inline(always)]
pub fn outb(port: u16, value: u8) {
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nostack)) }
}

#[inline(always)]
pub fn inb(port: u16) -> u8 {
    unsafe {
        let value: u8;
        asm!("in al, dx", out("al") value, in("dx") port, options(nostack));
        value
    }
}

#[inline(always)]
pub fn outw(port: u16, value: u16) {
    unsafe { asm!("out dx, ax", in("dx") port, in("ax") value, options(nostack)) }
}

#[inline(always)]
pub fn inw(port: u16) -> u16 {
    unsafe {
        let value: u16;
        asm!("in ax, dx", out("ax") value, in("dx") port, options(nostack));
        value
    }
}

#[inline(always)]
pub fn outl(port: u16, value: u32) {
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack)) }
}

#[inline(always)]
pub fn inl(port: u16) -> u32 {
    unsafe {
        let value: u32;
        asm!("in eax, dx", out("eax") value, in("dx") port, options(nomem, nostack));
        value
    }
}

#[inline(always)]
pub fn io_wait() {
    outb(0x80, 0);
}
