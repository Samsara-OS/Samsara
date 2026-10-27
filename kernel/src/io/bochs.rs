// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Bochs VBE (DISPI) linear framebuffer driver.

use crate::framebuffer;
use crate::io::pci;
use crate::io::{inw, outw};

const VBE_DISPI_INDEX: u16 = 0x1CE;
const VBE_DISPI_DATA: u16 = 0x1CF;

const REG_ID: u16 = 0x00;
const REG_XRES: u16 = 0x01;
const REG_YRES: u16 = 0x02;
const REG_BPP: u16 = 0x03;
const REG_ENABLE: u16 = 0x04;
const REG_VIRT_WIDTH: u16 = 0x06;
const REG_VIRT_HEIGHT: u16 = 0x07;
const REG_X_OFFSET: u16 = 0x08;
const REG_Y_OFFSET: u16 = 0x09;

const DISABLED: u16 = 0x0000;
const ENABLED: u16 = 0x0001;
const LFB_ENABLED: u16 = 0x0040;

const BOCHS_VENDOR_ID: u16 = 0x1234;
const BOCHS_DEVICE_ID: u16 = 0x1111;

const WIDTH: u16 = 1024;
const HEIGHT: u16 = 768;

fn reg_write(index: u16, value: u16) {
    outw(VBE_DISPI_INDEX, index);
    outw(VBE_DISPI_DATA, value);
}

fn reg_read(index: u16) -> u16 {
    outw(VBE_DISPI_INDEX, index);
    inw(VBE_DISPI_DATA)
}

fn set_mode(width: u16, height: u16, bpp: u16) {
    // A disable first resets the resolution/bpp latches.
    reg_write(REG_ENABLE, DISABLED);
    reg_write(REG_XRES, width);
    reg_write(REG_YRES, height);
    reg_write(REG_BPP, bpp);
    // The visible resolution does not define the scanline stride.
    reg_write(REG_VIRT_WIDTH, width);
    reg_write(REG_VIRT_HEIGHT, height);
    reg_write(REG_X_OFFSET, 0);
    reg_write(REG_Y_OFFSET, 0);
    reg_write(REG_ENABLE, ENABLED | LFB_ENABLED);
}

pub fn init() {
    if framebuffer::active() {
        return;
    }

    let Some(dev) = pci::find_device(BOCHS_VENDOR_ID, BOCHS_DEVICE_ID) else {
        crate::log::kdebug!("bochsfb: no stdvga device present");
        return;
    };
    let lfb = dev.bar[0] & !0xF;
    if lfb == 0 {
        crate::log::kdebug!("bochsfb: stdvga has no linear framebuffer window");
        return;
    }

    // Confirm a DISPI adapter actually answers at the legacy ports.
    reg_write(REG_ID, 0);
    let id = reg_read(REG_ID);
    if !(0xB0C0..=0xB0C5).contains(&id) {
        crate::log::kdebug!("bochsfb: no DISPI interface (id {:#x})", id);
        return;
    }

    set_mode(WIDTH, HEIGHT, 32);
    if (reg_read(REG_ENABLE) & LFB_ENABLED) == 0 {
        crate::log::kwarn!("bochsfb: stdvga rejected the linear mode request");
        return;
    }

    let width = reg_read(REG_XRES) as usize;
    let height = reg_read(REG_YRES) as usize;
    let bpp = reg_read(REG_BPP) as u8;
    let virtual_width = reg_read(REG_VIRT_WIDTH) as usize;
    let bytes_per_pixel = bpp as usize / 8;
    let Some(pitch) = virtual_width.checked_mul(bytes_per_pixel) else {
        crate::log::kwarn!("bochsfb: virtual scanline width overflow");
        return;
    };
    if width == 0 || height == 0 || virtual_width < width || pitch == 0 {
        crate::log::kwarn!(
            "bochsfb: invalid programmed mode {}x{} virtual width {} @{}bpp",
            width, height, virtual_width, bpp
        );
        return;
    }

    // Use the adapter's read-back virtual width rather than assuming the
    // visible row is tightly packed.
    if framebuffer::init_mode_with_pitch(lfb as usize, width, height, pitch, bpp) {
        crate::log::kinfo!(
            "bochsfb: stdvga switched to {}x{} @{}bpp (pitch {}, lfb {:#x})",
            width,
            height,
            bpp,
            pitch,
            lfb
        );
        BOOT.set((virtual_width, height)).ok();
    }
}

/// The fbdev scanout geometry as it came up: virtual width in pixels and the
/// visible height, captured at init. DRM's scanout programming replaces the
/// virtual window for its objects and this is what it restores.
static BOOT: crate::sync::OnceCell<(usize, usize)> = crate::sync::OnceCell::new();

/// Point the scanout at an arbitrary window: the virtual width defines the
/// scanline stride the controller reads (so it must be the framebuffer's
/// pitch in pixels), the virtual height covers the object's start row plus
/// its height, and y_off is the scan start row. The visible geometry (xres/
/// yres/bpp) is left as-is.
pub fn scanout_program(virt_width_px: u16, virt_height: u16, y_off_rows: u16) {
    reg_write(REG_VIRT_WIDTH, virt_width_px);
    reg_write(REG_VIRT_HEIGHT, virt_height);
    reg_write(REG_X_OFFSET, 0);
    reg_write(REG_Y_OFFSET, y_off_rows);
}

/// Back to the fbdev arrangement: the boot virtual geometry, offsets zero,
/// i.e. the console framebuffer is the scanout again.
pub fn scanout_restore() {
    if let Some((w, h)) = BOOT.get().copied() {
        scanout_program(w as u16, h as u16, 0);
    }
}
