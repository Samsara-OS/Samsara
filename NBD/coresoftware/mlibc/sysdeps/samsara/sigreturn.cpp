// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//
// The signal-handler return trampoline.
//
// ## Why this exists
//
// Samsara delivers a signal by putting a saved context on the target's stack and
// rewriting the frame so the stub `sysretq`s straight into the handler with the
// signal number in `rdi`. The handler is an ordinary C function, so it ends the
// way they all do: with a `ret` that pops a return address.
//
// That address is `sa_restorer` (kernel/src/sig.rs, `deliver`), and the kernel
// takes it from the `struct sigaction` the program installed:
//
//     *(x as *mut u64) = action.sa_restorer as u64;
//
// The ABI is the Linux one, where the restorer is the *program's* half of the
// contract -- libgcc's `__restore_rt` on Linux -- and this file is that half.
//
// ## What happened without it
//
// Nothing in this port supplied one, so the address on the stack was whatever
// the installing function happened to leave in that field. `signal(3)` in mlibc
// never assigns `sa.sa_restorer` at all:
//
//     struct sigaction sa;
//     sa.sa_handler = handler;
//     sa.sa_flags = 0;
//     sigemptyset(&sa.sa_mask);
//
// so it passes uninitialised stack to the kernel, and `sigaction(2)` passes
// through whatever its caller left -- which for a caller that used the field
// deliberately is right, and for one that did not is the same uninitialised
// stack. Either way the handler returns to an address that is not code.
//
// The symptom is an instruction-fetch fault at a small address, which is
// distinctive enough to be recognisable:
//
//     #PF rip=0x1 cr2=0x1 err=0x14
//
// `err=0x14` is present|instruction-fetch: the CPU tried to *execute* at address
// 1. `rsp` is eight above the handler's stack, because a `ret` had just popped.
//
// It is worth being precise about what this cost, because it is invisible until
// it is fatal: a handler that never returns does not care. So the bug sat behind
// every signal whose handler returns -- SIGCHLD in a terminal emulator, SIGINT
// in a shell -- and bash's readline is what turned it into a crash, because
// readline installs a SIGWINCH handler and SIGWINCH is delivered as soon as a
// window changes size. Running bash on a pseudo-terminal reproduced it every
// time:
//
//     #PF in user task: killing pid 17 (rip=0x1 cr2=0x1 err=0x14)
//
// Nothing about bash was wrong. `bash -c` never got there, which is why the shell
// looked fine until it was run the way a person runs it.

#include <bits/samsara-abi.h>

// The Linux spelling, so that a program written against Linux's headers finds
// the name it expects. The kernel's `SigAction` calls it `sa_restorer` and mlibc's
// `struct sigaction` has the same field; this is the symbol, not the field.
extern "C" void __restore_rt(void);

extern "C" __attribute__((noreturn)) void __restore_rt(void) {
	// `mov $55, %rax; syscall`, then `ud2`.
	//
	// The instruction after `syscall` is not reached in the normal case and is
	// there to make the "it returned" case a trap rather than an accident: if
	// this kernel's SIGRETURN ever did return to its caller, continuing into
	// whatever followed would be a far worse failure than stopping here.
	//
	// `rcx` and `r11` are clobbered by `syscall` and are not preserved, which is
	// why the ABI says so; nothing else is touched, so the restored context the
	// kernel copies back into the trap frame is still intact.
	//
	// Not written `naked`. A `ret` has already brought `rsp` to eight above the
	// saved `SigFrame`, and the frame occupies the 200 bytes *below* that, so
	// there is headroom above it -- but it is only 208 bytes in total, and a
	// prologue that does not call anything costs a handful. Being explicit about
	// that is worth more than the handful of bytes `naked` would save.
	asm volatile("mov $%c0, %%rax\n\t"
	             "syscall\n\t"
	             "ud2"
	             :
	             : "i"(SYSCALL_SIGRETURN)
	             : "rcx", "r11", "memory");
	__builtin_unreachable();
}