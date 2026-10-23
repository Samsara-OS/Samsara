// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! In-kernel device drivers.

pub mod input;
pub mod keyboard;
pub mod mouse;
pub mod ps2;
pub mod queue;

use alloc::sync::Arc;

pub fn init_input() {
    let detected = ps2::init();

    // NB: legacy driver hooks are intentionally NOT attached for the keyboard.
    let mouse_kind = mouse::init();

    // Expose the devices through devfs.
    let _ = crate::vfs::devfs::register("kbd0", Arc::new(keyboard::KbdDevice));
    if mouse_kind != mouse::Kind::Absent {
        let _ = crate::vfs::devfs::register("mouse0", Arc::new(mouse::MouseDevice));
    }

    // `/dev/input/event0`, the evdev-style stream a ported terminal reads.
    let input = input::register();
    let _ = crate::vfs::devfs::register_subdir("input", input);

    // Everything is routed; allow the controller to raise IRQs.
    ps2::enable_interrupts();

    crate::log::kinfo!(
        "input: keyboard {}{}",
        if detected.keyboard { "online" } else { "absent" },
        match mouse_kind {
            mouse::Kind::Absent => ", no pointing device",
            mouse::Kind::Ps2 => ", mouse online",
            mouse::Kind::Wheel => ", wheel mouse online",
        }
    );
}
