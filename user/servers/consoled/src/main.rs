// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
// Console server (endpoint 2), a boot-time server in `user/servers/`.

#![no_std]
#![no_main]

use nutcracker_rt::ipc::{self, MsgFrame};
use nutcracker_rt::{println, syscall};

/// The master end of pair 0, the pty whose slave is `/dev/pts/0`.
const MASTER: &str = "/dev/ptmx0";

/// `FBIOGET_FBTAKER`: the kernel's answer to "who holds the display".
const FBIOGET_FBTAKER: u32 = 0x4620;

/// The fb device, opened only to ask that question about it.
const FBDEV: &str = "/dev/fb0";

/// Whether the display is currently held by a record that is not the console
fn session_holds_display() -> bool {
    let Ok(fd) = syscall::open(FBDEV, syscall::O_RDONLY, 0) else {
        // No device to ask leaves no basis for dropping input.
        return false;
    };
    let mut answer: [u32; 2] = [0; 2];
    let Ok(()) = syscall::ioctl(fd, FBIOGET_FBTAKER, &mut answer) else {
        let _ = syscall::close(fd);
        return false;
    };
    let _ = syscall::close(fd);

    let (taker, is_terminal) = (answer[0], answer[1]);
    // Nobody holds the display, or the console terminal does: feed as usual.
    taker != 0 && is_terminal == 0
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    println!("[consoled] console server online");

    // The keyboard driver forwards decoded keys here; we feed them into the
    let master = match syscall::open(MASTER, syscall::O_RDWR, 0) {
        Ok(fd) => Some(fd),
        Err(e) => {
            // Loud, because from here on every keystroke is going nowhere.
            println!("[consoled] open {} failed: {}; no key will reach the shell", MASTER, e);
            None
        }
    };

    let mut frame = MsgFrame::new();
    loop {
        if let Err(e) = ipc::recv(&mut frame) {
            println!("[consoled] recv error: {}", e);
            continue;
        }
        match frame.msg_kind() {
            ipc::Kind::Call => {
                let text = core::str::from_utf8(frame.payload()).unwrap_or("<binary>");
                println!("[consoled] call #{} from {}: {}", frame.call_id, frame.from, text);
                let mut rep = MsgFrame::new();
                rep.set_payload(b"ok");
                if let Err(e) = ipc::reply(frame.from as u64, frame.call_id, &rep) {
                    println!("[consoled] reply failed: {}", e);
                }
            }
            ipc::Kind::Notify => {
                // Keystrokes from the keyboard driver (endpoint 3) are routed to
                if frame.from as u64 == syscall::EP_INPUTD {
                    if let Some(fd) = master {
                        // A display session holding the device takes the
                        if session_holds_display() {
                            continue;
                        }
                        // One line per keystroke buries the log.
                        let _ = syscall::write(fd, frame.payload());
                        continue;
                    }
                }
                let text = core::str::from_utf8(frame.payload()).unwrap_or("<binary>");
                println!("[consoled] from {}: {}", frame.from, text);
            }
            ipc::Kind::Irq => {
                println!("[consoled] hardware interrupt irq={}", frame.tag);
            }
            ipc::Kind::Reply => {
                println!("[consoled] stray reply #{}", frame.call_id);
            }
        }
    }
}
