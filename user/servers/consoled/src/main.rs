// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// Console server (endpoint 2), a boot-time server in `user/servers/`. It is
// the single consumer of the serial/console line in user space: other servers
// please it by IPC instead of poking DEBUG_WRITE directly. It answers `Call`s
// with "ok", logs `Notify`s, reports `Irq` events, and — when the notify
// comes from the keyboard server — feeds the bytes into the console
// PTY master so the shell on `/dev/pts/0` receives them.

#![no_std]
#![no_main]

use nutcracker_rt::ipc::{self, MsgFrame};
use nutcracker_rt::{println, syscall};

/// The master end of pair 0, the pty whose slave is `/dev/pts/0`.
///
/// Deliberately not `/dev/ptmx`: that name is a multiplexer which allocates a
/// fresh, unrelated pair on every open. See the comment at the open below.
const MASTER: &str = "/dev/ptmx0";

/// `FBIOGET_FBTAKER`: the kernel's answer to "who holds the display". Two
/// u32s: the holder's pid (zero for nobody), and whether that holder is the
/// console terminal -- the terminal the kernel itself spawned for the
/// console pty, so the pair names the holder's *job*, not just its pid.
const FBIOGET_FBTAKER: u32 = 0x4620;

/// The fb device, opened only to ask that question about it.
const FBDEV: &str = "/dev/fb0";

/// Whether the display is currently held by a record that is not the console
/// terminal -- i.e. a display session -- and console keystrokes should
/// therefore go nowhere.
///
/// Keystrokes always also reaching the shell has a failure mode that reads
/// like a jam: a person typing into the session is typing into the console
/// shell at the same time, blind. An `exit` or a control character typed for
/// an application inside the session can end the login shell that is waiting
/// underneath -- the shell that has the console pty's slave open -- and then
/// every later keystroke is written into a pipe with no reader on the far
/// end. The pipe fills, the writer that feeds it blocks, and the console is
/// dead while the session keeps working: exactly "everything else works but
/// I cannot type".
///
/// So the feed stops while a non-terminal holder is on the display, and
/// resumes by itself when that record is gone.
///
/// The answer names the console terminal from the kernel side -- the kernel
/// spawned it, so its record is definitive rather than inferred. An earlier
/// version of this strconv tried to learn which holder was the terminal by
/// remembering the first holder it saw, and there was nothing in the system
/// that made that correct: boot self-tests took the display briefly on the
/// way past, and a holder of `0` meant "learned nothing" on the same value a
/// released display reports -- so at a first keystroke either a test's pid or
/// nothing could be recorded as "the terminal", and thereafter a display
/// session either interrupted it or read through as "same". That
/// shape-detection is what the kernel's own spawn record replaces here.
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
    // Any other holder is a display session taking its own input from its own
    // evdev readers, and the console's copy of those keystrokes is written to
    // a shell that cannot see it -- nothing here is a loss.
    taker != 0 && is_terminal == 0
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    println!("[consoled] console server online");

    // The keyboard driver forwards decoded keys here; we feed them into the
    // console PTY master, so a terminal reading `/dev/pts/0` receives them.
    //
    // `/dev/ptmx0`, NOT `/dev/ptmx`. This is the distinction that decides whether
    // the installer works at all:
    //
    //   - `/dev/pts/0` is pair 0, the boot console, published under a fixed name
    //     because the installer and terminal open that path by name.
    //   - `/dev/ptmx0` is that pair's master -- the other end of *that* pty.
    //   - `/dev/ptmx` is a multiplexer. Opening it does not give you pair 0;
    //     it allocates a brand-new pair and registers it as `/dev/pts1`, etc.
    //
    // So opening the multiplexer here handed every keystroke to an orphan
    // terminal that nothing ever reads, while the installer sat waiting on
    // `pts0` forever. The failure looked like a frozen installer, and because
    // this used `.ok()` it still logged a line per keypress, which made the
    // input path look alive.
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
                // the console pty: `/dev/ptmx0` is the master of pair 0, whose
                // slave is `/dev/pts/0` -- the terminal end. `/dev/ptmx` is the
                // *multiplexer*, and opening it would allocate an unrelated
                // pair, so keystrokes would go to a terminal nobody reads.
                // `/dev/pts/0`. Anything else is logged as before.
                if frame.from as u64 == syscall::EP_INPUTD {
                    if let Some(fd) = master {
                        // A display session holding the device takes the
                        // keystrokes it wants -- which are its own, delivered
                        // by the evdev readers the session opened itself --
                        // and the console's copy stops here: nothing is fed
                        // into the pty, nothing piles up behind a shell that
                        // no longer runs, and typing in the session cannot
                        // reach a process that is not the one the person is
                        // talking to.
                        if session_holds_display() {
                            continue;
                        }
                        // One line per keystroke buries the log. A person typing a
                        // password produces a screenful of it, and everything
                        // either of us wants to say is pushed off the end -- which
                        // is part of why a fault in this path can go unnoticed.
                        // The characters go to the pty and are visible on the
                        // display, which is where they were going to be anyway.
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