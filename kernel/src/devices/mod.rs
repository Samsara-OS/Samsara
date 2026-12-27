// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! in-kernel device drivers.

pub mod input;
pub mod keyboard;
pub mod mouse;
pub mod ps2;
pub mod queue;

use alloc::sync::Arc;

pub fn init_input() {
    let detected = ps2::init();

    keyboard::init(detected.keyboard);
    let mouse_kind = mouse::init();

    // expose via devfs
    let _ = crate::vfs::devfs::register("kbd0", Arc::new(keyboard::KbdDevice));
    if mouse_kind != mouse::Kind::Absent {
        let _ = crate::vfs::devfs::register("mouse0", Arc::new(mouse::MouseDevice));
    }

    // /dev/input/event*: evdev streams for the ported terminal
    let input = input::register();
    let _ = crate::vfs::devfs::register_subdir("input", input);

    // everything routed; let the controller raise irqs
    ps2::enable_interrupts();
    // anything already buffered raised its edge while masked and would never be read
    ps2::service();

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
