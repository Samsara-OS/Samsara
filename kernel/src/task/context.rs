// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Raw machine context switch for preemptive threads.

use core::arch::global_asm;

/// words a saved context occupies on the stack: 6 callee-saved registers
/// plus the return address into the trampoline.
const CTX_WORDS: usize = 7;

/// trampolines a brand-new thread resumes into via ret.
extern "C" {
    fn kernel_thread_trampoline();
    fn user_entry_trampoline();
    fn fork_return_trampoline();
}

/// ia32_fs_base, the msr behind %fs:0.
pub const MSR_FS_BASE: u32 = 0xc000_0100;

/// read the thread pointer the cpu is currently using.
#[inline]
pub fn read_fs_base() -> usize {
    let lo: u32;
    let hi: u32;
    // safety: rdmsr is unconditional at cpl 0; 0xc000_0100 is ia32_fs_base
    // on any x86-64 part.
    unsafe {
        core::arch::asm!("rdmsr", in("ecx") MSR_FS_BASE, out("eax") lo, out("edx") hi, options(nomem, nostack, preserves_flags));
    }
    ((hi as usize) << 32) | lo as usize
}

/// install base as the cpu's thread pointer.
#[inline]
pub unsafe fn write_fs_base(base: usize) {
    // safety: caller guarantees cpl 0.
    unsafe {
        core::arch::asm!("wrmsr", in("ecx") MSR_FS_BASE, in("eax") base as u32, in("edx") (base >> 32) as u32, options(nomem, nostack, preserves_flags));
    }
}

/// saved outgoing rsp for a thread, resumed the next time it's switched to.
pub type SavedRsp = usize;

global_asm!(
    ".section .text",
    ".align 16",
    ".globl switch_raw",
    ".type switch_raw, @function",
    // void switch_raw(usize *prev_rsp_out, usize next_rsp);
    "switch_raw:",
    "push rbp",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "mov [rdi], rsp",
    "mov rsp, rsi",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "ret",
    ".size switch_raw, . - switch_raw",
);

/// Save the current CPU's XMM/x87 state into a 16-byte-aligned 512-byte
/// FXSAVE image. `dst` must be 16-byte aligned and at least 512 bytes.
#[inline]
pub unsafe fn save_fpu(dst: *mut u8) {
    unsafe {
        core::arch::asm!("fxsave [{}]", in(reg) dst, options(nostack, preserves_flags));
    }
}

/// Restore XMM/x87 state from a 16-byte-aligned 512-byte FXSAVE image.
#[inline]
pub unsafe fn restore_fpu(src: *const u8) {
    unsafe {
        core::arch::asm!("fxrstor [{}]", in(reg) src, options(nostack, preserves_flags));
    }
}

/// # Safety
/// scheduler only, with interrupts disabled.
#[inline]
pub unsafe fn switch_raw(prev_rsp_out: *mut SavedRsp, next_rsp: SavedRsp) {
    // safety: mirrors the switch_raw assembly contract above.
    unsafe {
        core::arch::asm!(
            "call switch_raw",
            in("rdi") prev_rsp_out,
            in("rsi") next_rsp,
            clobber_abi("C"),
        );
    }
}

global_asm!(
    ".section .text",
    ".align 16",
    ".globl switch_to_thread",
    ".type switch_to_thread, @function",
    // # Safety
    "switch_to_thread:",
    "mov rsp, rsi",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "ret",
    ".size switch_to_thread, . - switch_to_thread",
);

/// jump to next_rsp without saving the current context (dying threads).
#[inline]
pub unsafe fn switch_to_thread(next_rsp: SavedRsp) {
    // safety: caller guarantees the outgoing thread never resumes.
    unsafe {
        core::arch::asm!(
            "call switch_to_thread",
            in("rsi") next_rsp,
            clobber_abi("C"),
        );
    }
}

global_asm!(
    ".section .text",
    ".align 16",
    ".globl kernel_thread_trampoline",
    ".type kernel_thread_trampoline, @function",
    // entered by switch_to_thread's ret: rdi = arg, rax = entry fn.
    "kernel_thread_trampoline:",
    "pop rdi",
    "pop rax",
    "call rax",
    // if the thread fn ever returns, park this cpu forever.
    "1:",
    "cli",
    "hlt",
    "jmp 1b",
    ".size kernel_thread_trampoline, . - kernel_thread_trampoline",
);

/// initial saved-rsp for a new kernel thread whose stack ends at stack_end.
pub fn initial_saved_rsp(stack_end: usize, entry: fn(usize), arg: usize) -> usize {
    let words = CTX_WORDS + 2;
    let sp = stack_end - words * 8;
    unsafe {
        let base = sp as *mut usize;
        base.add(CTX_WORDS - 1).write(kernel_thread_trampoline as *const () as usize);
        base.add(CTX_WORDS).write(arg);
        base.add(CTX_WORDS + 1).write(entry as *const () as usize);
    }
    sp
}

// User threads


global_asm!(
    ".section .text",
    ".align 16",
    ".globl user_entry_trampoline",
    ".type user_entry_trampoline, @function",
    // resumed by switch_raw for a never-run thread: hand control to
    // ring 3 via an iretq frame built on this thread's kernel stack.
    "user_entry_trampoline:",
    // on arrival rsp points at this thread's staged first-run frame:
    "mov rax, [rsp]",                // user rip
    "mov rbx, [rsp + 8]",            // user rsp
    "mov rdx, [rsp + 16]",           // cs
    "mov rcx, [rsp + 24]",           // ss
    "mov r11, [rsp + 32]",           // fs base for this image
    // ring-3 data segments before dropping to cpl 3.
    "mov ds, rcx",
    "mov es, rcx",
    "mov fs, rcx",
    "mov gs, rcx",
    // build the whole iretq frame first.
    "push rcx",                      // ss
    "push rbx",                      // user rsp
    "push qword ptr 0x202",          // rflags: IF | reserved bit 1
    "push rdx",                      // cs
    "push rax",                      // rip
    // load fs base while still at cpl 0.
    "mov ecx, 0xc0000100",           // ia32_fs_base
    "mov rax, r11",
    "mov rdx, rax",
    "shr rdx, 32",
    "wrmsr",
    "iretq",
    ".size user_entry_trampoline, . - user_entry_trampoline",
);
global_asm!(
    ".section .text",
    ".align 16",
    ".globl user_entry_trampoline_noif",
    ".type user_entry_trampoline_noif, @function",
    "user_entry_trampoline_noif:",
    // same staged frame as user_entry_trampoline; only the rflags value
    // differs.
    "mov rax, [rsp]",
    "mov rbx, [rsp + 8]",
    "mov rdx, [rsp + 16]",
    "mov rcx, [rsp + 24]",
    "mov r11, [rsp + 32]",
    "mov ds, rcx",
    "mov es, rcx",
    "mov fs, rcx",
    "mov gs, rcx",
    // frame first, then fs base: see user_entry_trampoline.
    "push rcx",
    "push rbx",
    "push qword ptr 0x2",
    "push rdx",
    "push rax",
    "mov ecx, 0xc0000100",
    "mov rax, r11",
    "mov rdx, rax",
    "shr rdx, 32",
    "wrmsr",
    "iretq",
    ".size user_entry_trampoline_noif, . - user_entry_trampoline_noif",
);

/// ring-3 code selector, with rpl bits.
static USER_CS_VALUE: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(crate::interrupts::gdt::USER_CODE as usize | 3);
/// ring-3 data selector, with rpl bits.
static USER_SS_VALUE: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(crate::interrupts::gdt::USER_DATA as usize | 3);

/// initial saved-rsp for a new user thread: the fabricated context resumes
/// into user_entry_trampoline, which drops to ring 3.
pub fn initial_user_saved_rsp(
    stack_end: usize,
    entry: usize,
    stack_top: usize,
    fs_base: usize,
) -> usize {
    // frame above the context, low to high: rip, user rsp, cs, ss, fs base.
    let words = CTX_WORDS + 5;
    let sp = stack_end - words * 8;
    unsafe {
        let base = sp as *mut usize;
        base.add(CTX_WORDS - 1).write(user_entry_trampoline as *const () as usize);
        base.add(CTX_WORDS).write(entry);
        base.add(CTX_WORDS + 1).write(stack_top);
        base.add(CTX_WORDS + 2).write(USER_CS_VALUE.load(core::sync::atomic::Ordering::Relaxed));
        base.add(CTX_WORDS + 3).write(USER_SS_VALUE.load(core::sync::atomic::Ordering::Relaxed));
        base.add(CTX_WORDS + 4).write(fs_base);
    }
    sp
}

// Forked processes

/// bytes in the ring-0 syscall trap frame syscall_entry builds.
pub const SYSCALL_FRAME_SIZE: usize = 20 * 8;

/// where the ring-3 rsp sits in a syscall frame, in words from its start.
pub const USER_RSP_SLOT: usize = 18;

/// the child resumes by replaying syscall_entry's frame-restore tail.
global_asm!(
    ".section .text",
    ".align 16",
    ".globl fork_return_trampoline",
    ".type fork_return_trampoline, @function",
    "fork_return_trampoline:",
    // rsp points at this child's own copy of the parent's syscall frame.
    "pop rax",       // result: 0 in the child
    "pop rcx",
    "pop rdx",
    "pop rsi",
    "pop rdi",
    "pop r8",
    "pop r9",
    "pop r10",
    "pop r12",
    "pop r13",
    "pop r14",
    "pop r15",
    "pop rbx",
    "pop rbp",
    "add rsp, 8",    // discard syscall nr
    "pop rcx",       // user rip: the syscall's own return address
    // once subtracted 2 here, to resume *at* the syscall instruction itself.
    "add rsp, 8",    // discard user cs placeholder
    "pop r11",       // user rflags
    "pop rsp",       // back to the user stack (word 18, see USER_RSP_SLOT)
    "sysretq",
    ".size fork_return_trampoline, . - fork_return_trampoline",
);

/// initial saved-rsp for a freshly forked child thread.
pub fn initial_fork_saved_rsp(stack_end: usize) -> usize {
    // registers the trampoline pops (6 saved regs + return address).
    const SAVED_REGS: usize = 6;
    // syscall frame + popped regs, above sp.
    const STACKED: usize = SAVED_REGS * 8 + 8;
    // the trampoline works its way up from here.
    let sp = stack_end - SYSCALL_FRAME_SIZE - STACKED;
    unsafe {
        // the return address sits at the top of the popped-register area.
        (sp as *mut usize)
            .add(SAVED_REGS)
            .write(fork_return_trampoline as *const () as usize);
    }
    sp
}
