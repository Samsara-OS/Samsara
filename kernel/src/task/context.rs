// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Raw machine context switch for preemptive threads.

use core::arch::global_asm;

/// Number of 8-byte words a saved context occupies on the stack:
/// 6 callee-saved registers plus the return address into the trampoline.
const CTX_WORDS: usize = 7;

/// The entry point a brand-new thread resumes at (via `ret`) after its first
extern "C" {
    fn kernel_thread_trampoline();
    fn user_entry_trampoline();
    fn fork_return_trampoline();
}

/// `IA32_FS_BASE`, the MSR holding the x86-64 thread pointer (`%fs:0`).
pub const MSR_FS_BASE: u32 = 0xc000_0100;

/// Read the thread pointer the CPU is currently using.
#[inline]
pub fn read_fs_base() -> usize {
    let lo: u32;
    let hi: u32;
    // SAFETY: `rdmsr` is unconditional at CPL 0; `0xc000_0100` is architecturally
    // `IA32_FS_BASE` on any x86-64 part.
    unsafe {
        core::arch::asm!("rdmsr", in("ecx") MSR_FS_BASE, out("eax") lo, out("edx") hi, options(nomem, nostack, preserves_flags));
    }
    ((hi as usize) << 32) | lo as usize
}

/// Install `base` as the CPU's thread pointer.
#[inline]
pub unsafe fn write_fs_base(base: usize) {
    // SAFETY: caller guarantees CPL 0.
    unsafe {
        core::arch::asm!("wrmsr", in("ecx") MSR_FS_BASE, in("eax") base as u32, in("edx") (base >> 32) as u32, options(nomem, nostack, preserves_flags));
    }
}

/// Saved outgoing stack pointer for a thread, to be resumed next time it is
/// switched back to.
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

/// # Safety
/// Called only from the scheduler with interrupts disabled.
#[inline]
pub unsafe fn switch_raw(prev_rsp_out: *mut SavedRsp, next_rsp: SavedRsp) {
    // SAFETY: mirrors the `switch_raw` assembly contract above.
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

/// Jump to `next_rsp` without saving the current context (used when the
#[inline]
pub unsafe fn switch_to_thread(next_rsp: SavedRsp) {
    // SAFETY: caller guarantees the outgoing thread never resumes.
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
    // Entered by `switch_to_thread`'s `ret` with rdi = arg, rax = entry fn,
    "kernel_thread_trampoline:",
    "pop rdi",
    "pop rax",
    "call rax",
    // If the thread function ever returns, park this CPU forever.
    "1:",
    "cli",
    "hlt",
    "jmp 1b",
    ".size kernel_thread_trampoline, . - kernel_thread_trampoline",
);

/// Build an initial saved-rsp for a brand-new thread whose kernel stack ends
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
    // Resumed by switch_raw for a thread that has never run: hand control to
    // ring 3 via an iretq frame built on this thread's kernel stack.
    "user_entry_trampoline:",
    // On arrival here rsp points at this thread's staged first-run frame:
    "mov rax, [rsp]",                // user rip
    "mov rbx, [rsp + 8]",            // user rsp
    "mov rdx, [rsp + 16]",           // cs
    "mov rcx, [rsp + 24]",           // ss
    "mov r11, [rsp + 32]",           // IA32_FS_BASE for this image
    // Establish ring-3 data segments before dropping to CPL 3.
    "mov ds, rcx",
    "mov es, rcx",
    "mov fs, rcx",
    "mov gs, rcx",
    // Build the whole iretq frame first.
    "push rcx",                      // ss
    "push rbx",                      // user rsp
    "push qword ptr 0x202",          // rflags: IF | reserved bit 1
    "push rdx",                      // cs
    "push rax",                      // rip
    // Load IA32_FS_BASE while still at CPL 0.
    "mov ecx, 0xc0000100",           // IA32_FS_BASE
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
    // Same staged frame as `user_entry_trampoline`; only the initial rflags
    // value (below) differs.
    "mov rax, [rsp]",
    "mov rbx, [rsp + 8]",
    "mov rdx, [rsp + 16]",
    "mov rcx, [rsp + 24]",
    "mov r11, [rsp + 32]",
    "mov ds, rcx",
    "mov es, rcx",
    "mov fs, rcx",
    "mov gs, rcx",
    // Frame first, then the FS base: see the comment in user_entry_trampoline.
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

/// Ring-3 code selector (with RPL bits).
static USER_CS_VALUE: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(crate::interrupts::gdt::USER_CODE as usize | 3);
/// Ring-3 data selector (with RPL bits).
static USER_SS_VALUE: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(crate::interrupts::gdt::USER_DATA as usize | 3);

/// Build an initial saved-rsp for a brand-new *user* thread. The fabricated
/// context resumes into [`user_entry_trampoline`], which transfers to ring 3.
pub fn initial_user_saved_rsp(
    stack_end: usize,
    entry: usize,
    stack_top: usize,
    fs_base: usize,
) -> usize {
    // Frame above the context, low to high: rip, user rsp, cs, ss, fs base.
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

/// Size in bytes of the ring-0 syscall trap frame built by `syscall_entry`
pub const SYSCALL_FRAME_SIZE: usize = 20 * 8;

/// Where the ring-3 stack pointer sits inside a syscall frame, in words from the
pub const USER_RSP_SLOT: usize = 18;

/// The child resumes by replaying `syscall_entry`'s frame-restore tail.
global_asm!(
    ".section .text",
    ".align 16",
    ".globl fork_return_trampoline",
    ".type fork_return_trampoline, @function",
    "fork_return_trampoline:",
    // rsp already points at this child's own copy of the parent's syscall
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
    // Used to subtract 2 here, to resume *at* the `syscall` instruction itself.
    "add rsp, 8",    // discard user cs placeholder
    "pop r11",       // user rflags
    "pop rsp",       // back to the user stack (word 18; see USER_RSP_SLOT)
    "sysretq",
    ".size fork_return_trampoline, . - fork_return_trampoline",
);

/// Build an initial saved-rsp for a freshly forked child thread.
pub fn initial_fork_saved_rsp(stack_end: usize) -> usize {
    // One word less than `initial_saved_rsp` reserves, because the space above
    const SAVED_REGS: usize = 6;
    // (sp - frame) layout, low to high:
    const STACKED: usize = SAVED_REGS * 8 + 8;
    // The trampoline needs `CTX_WORDS * 8` of space above `sp` for the six
    let sp = stack_end - SYSCALL_FRAME_SIZE - STACKED;
    unsafe {
        // The return address sits at the top of the popped-register area.
        (sp as *mut usize)
            .add(SAVED_REGS)
            .write(fork_return_trampoline as *const () as usize);
    }
    sp
}
