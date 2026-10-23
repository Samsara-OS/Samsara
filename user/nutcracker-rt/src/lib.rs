// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
// Nutcracker ring-3 runtime library.

#![no_std]

pub mod alloc;
pub mod console;
pub mod ipc;
pub mod fb;
pub mod syscall;

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    use core::fmt::Write;
    let mut s = console::Serial;
    let _ = write!(s, "\n[rt] PANIC: {}", info);
    syscall::proc_exit()
}

#[global_allocator]
pub static HEAP: alloc::Heap = alloc::Heap;
