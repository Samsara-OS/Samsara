// SPDX-License-Identifier: MIT
// Copyright (C) 2026 Harsh Nikarsa
//
// Threads.
//
// Taken in shape from the Ironclad and Ethereal sysdeps, which are the two
// other Linux-shaped ones in the tree, and different from both in one respect
// that is worth stating here rather than leaving to be discovered.
//
// A thread is a task that shares its parent's address space and its parent's
// descriptor table, which `Clone` below asks for by name and the kernel
// honours. Everything else here is the usual: the child block is prepared on a
// stack of its own, the thread pointer is installed by `clone`, and the child
// takes its first step by calling the trampoline at the top of this file.
//
// What is still this kernel's own business is stated rather than hidden. A futex
// wait yields instead of sleeping, so a contention point costs a slice of the
// time slice rather than a park; `CLONE_FS`, `CLONE_SIGHAND` and `CLONE_SYSVSEM`
// are not asked for, because nothing here keeps per-thread working directories,
// signal dispositions or a shared `sem_t` that would need them.

#include <bits/ensure.h>
#include <errno.h>
#include <mlibc/all-sysdeps.hpp>
#include <mlibc/arch-defs.hpp>
#include <mlibc/debug.hpp>
#include <mlibc/tcb.hpp>
#include <mlibc/thread.hpp>
#include <sys/mman.h>
#include <sys/syscall.h>

#include <bits/samsara-abi.h>


/// Start the thread whose stack is `stack`.
///
/// A separate entry point rather than a branch in the middle of the call that
/// created the thread, for one reason: the child of `clone` resumes at the
/// instruction *after* its `syscall`, which is inside a function whose prologue
/// has already run -- on the parent's stack. The child runs it again, on the
/// thread's own stack, except that it does not: the prologue is above the resume
/// point and has already been passed.
///
/// So the frame the function thinks it is in was never built. Its stack pointer
/// is eight bytes short of everything it goes on to assume, and the error does
/// not show up as a crash on the next instruction -- it shows up tens of
/// kilobytes of stack later, in whatever function first stores sixteen bytes at
/// a time with an instruction that insists on alignment. That function is a
/// long way from here and has nothing to do with threads, which is why this
/// presents as a program that cannot format a string.
///
/// Entering here instead means the thread's first instruction is one that
/// establishes its own stack from scratch, which is the only thing that can be
/// relied on to be true no matter how the function that created it was compiled.
extern "C" __attribute__((noreturn)) void __mlibc_samsara_enter_thread(void *stack);

__asm__(
    ".text\n"
    ".globl __mlibc_samsara_enter_thread\n"
    ".type __mlibc_samsara_enter_thread, @function\n"
    "__mlibc_samsara_enter_thread:\n"
    "movq %rdi, %rsp\n"
    // A multiple of sixteen before the call, so the trampoline is entered the
    // way a call enters anything: eight below one.
    "andq $-16, %rsp\n"
    "movq %rdi, %rcx\n"
    "movq 0(%rcx), %rdi\n"    // the entry point
    "movq 8(%rcx), %rsi\n"    // the thread block
    "movq 16(%rcx), %rdx\n"   // its argument
    "call __mlibc_thread_trampoline\n"
    "hlt\n"
    ".size __mlibc_samsara_enter_thread, . - __mlibc_samsara_enter_thread\n"
);

extern "C" void __mlibc_thread_trampoline(void *(*fn)(void *), Tcb *tcb, void *arg) {
	// The tid is published by the kernel as part of `clone`, but only once the
	// child is actually created, and there is a window between this thread
	// starting and that happening. Waiting on the word is what closes it: the
	// kernel's futex wait is a yield, so this re-checks as often as the
	// scheduler finds it useful and costs nothing while it waits.
	while (__atomic_load_n(&tcb->tid, __ATOMIC_RELAXED) == 0) {
		mlibc::sysdep<FutexWait>(&tcb->tid, 0, nullptr);
	}

	__atomic_fetch_or(&tcb->cancelBits, tcbCancelEnableBit, __ATOMIC_RELAXED);

	tcb->invokeThreadFunc(reinterpret_cast<void *>(fn), arg);

	mlibc::thread_exit(tcb->returnValue);
}

// A thread with no requested stack gets one of this size.
//
// 128 KB, which is four times what the C library's own default is and enough for
// the nesting a thread in a program linked against this libc actually does. The
// alternative -- honouring a small request and faulting later -- turns a
// thread's stack size into a reason for a crash in a library rather than in the
// program that asked for too little.
#define DEFAULT_STACK 0x20000

namespace mlibc {

int Sysdeps<PrepareStack>::operator()(
    void **stack,
    void *entry,
    void *arg,
    void *tcb,
    size_t *stack_size,
    size_t *guard_size,
    void **stack_base
) {
	*guard_size = mlibc::page_size;

	*stack_size = *stack_size ? *stack_size : DEFAULT_STACK;

	if (!*stack) {
		*stack_base = mmap(
		    nullptr,
		    *stack_size + mlibc::page_size,
		    PROT_READ | PROT_WRITE,
		    MAP_ANONYMOUS | MAP_PRIVATE,
		    -1,
		    0
		);
		if (*stack_base == MAP_FAILED) {
			return errno;
		}
		// The guard page below the stack: an overflow runs off the end into
		// memory that is mapped but not permitted, which faults at the
		// instruction that crossed rather than at some later one that happened
		// to touch the damage.
		munmap(reinterpret_cast<char *>(*stack_base) + *stack_size, mlibc::page_size);
	} else {
		*stack_base = *stack;
	}

	// The thread starts at the *top* of its stack and grows down, so the three
	// values a C runtime entry point expects are laid out in that order at the
	// top: the function pointer, the TCB it is running on, and the argument.
	*stack = reinterpret_cast<void *>(reinterpret_cast<char *>(*stack_base) + *stack_size);

	void **stack_it = static_cast<void **>(*stack);

	*--stack_it = arg;
	*--stack_it = tcb;
	*--stack_it = entry;

	*stack = stack_it;

	return 0;
}

int Sysdeps<Clone>::operator()(void *tcb, pid_t *pid_out, void *stack) {
	// The four flags that make a thread a thread.
	//
	// `CLONE_VM` is the one that decides whether this works at all. Without it
	// the kernel gives the new task its own copy of the address space, and a
	// copy is a `fork`, not a thread: the child runs the thread's entry point
	// against a snapshot of memory taken at the instant it was created, so every
	// value it reads is the value it had then and every value it writes is
	// lost. The program's globals never change, its stack unwinds into the
	// past, and it never signals the thread that created it -- so the join
	// waiting for it waits for something that cannot arrive.
	//
	// Nothing reports any of that. The clone succeeds, the thread is scheduled,
	// and it runs. It just runs on a memory nothing else can see. A caller that
	// dropped the flag would get a working-looking thread that does nothing,
	// which is why it is named here rather than left to the kernel's default.
	//
	// `CLONE_FILES` is nearly as load-bearing and fails more quietly: the thread
	// gets an empty descriptor table, so a descriptor the program opened and
	// handed to the thread is simply not there -- a valid-looking number that
	// reports `EBADF` when used.
	//
	// `CLONE_SETTLS` is what makes the child's `%fs` point at its own thread
	// block rather than the parent's, so its thread-local variables are its own
	// on the first access. `CLONE_THREAD` is a statement about the process
	// group -- the child is in the same process -- which this kernel honours,
	// and which a caller that checks `getpid` would notice the absence of.
	constexpr unsigned long kCloneVm = 0x00000100;
	constexpr unsigned long kCloneFiles = 0x00000400;
	constexpr unsigned long kCloneThread = 0x00010000;
	constexpr unsigned long kCloneSetTls = 0x00080000;

	// The thread pointer mlibc built into the top of the child's stack, which is
	// where `clone` is told the child's `%fs` should point.
	auto *entry_tcb = *reinterpret_cast<Tcb **>(reinterpret_cast<char *>(stack) + 8);

	// Spelled out in assembly rather than going through the `syscall` helper
	// above, and the reason is the one thing about `clone` that no other call on
	// this system has to think about: the child of `clone` does not come back.
	//
	// The helper is a function, so the child has to `ret` out of it on its way
	// back -- and its stack is the stack `PrepareStack` just built, whose topmost
	// words are the entry point, the thread block and the argument. There is no
	// return address down there, because the child was never called. So the `ret`
	// picks up the entry point as though it were one, or the thread block, and
	// jumps into the middle of the program.
	//
	// That is also why it presents as a fault at the thread block rather than as
	// a failure: the block is a mapped page, it is simply not code, and the jump
	// into it is the last thing the thread ever does. Everything before it worked.
	//
	// With the syscall written here, the child's next instruction is the branch
	// below, in this function, with this function's own frame -- which is the only
	// frame a thread entry point can have.
	long ret;
	register long a4 __asm__("r10") = 0L;
	register long a5 __asm__("r8") = reinterpret_cast<long>(entry_tcb);
	register long a6 __asm__("r9") = 0L;
	asm volatile(
	    "syscall"
	    : "=a"(ret)
	    : "a"(static_cast<long>(SYSCALL_CLONE)),
	      "D"(static_cast<long>(kCloneVm | kCloneFiles | kCloneThread | kCloneSetTls)),
	      "S"(reinterpret_cast<long>(stack)),
	      "d"(0L),
	      "r"(a4),
	      "r"(a5),
	      "r"(a6)
	    : "rcx", "r11", "memory");

	if (ret < 0) {
		return static_cast<int>(-ret);
	}

	// The child has the thread's entry point, its thread block and its argument,
	// and all three are already on the stack `PrepareStack` laid out above the
	// return address. All it has to do is start.
	//
	// Falling through instead -- which is what this used to do -- means the child
	// runs the parent's half: it stores its own tid into the block the parent is
	// about to fill in, hands that block back to `pthread_create`, and returns to
	// the program *inside the thread's call frame*, on the thread's stack, while
	// the parent carries on in the middle of its own. Two tasks then execute one
	// call stack.
	//
	// Nothing reports it. Both halves return 0, and whichever finishes first
	// leaves the other running on a stack nobody will unwind again -- so the
	// program hangs in a join and reports nothing.
	// Which half of the call this is, decided by the thread block rather than
	// by the result.
	//
	// The result is the obvious way to tell and it is not reliable: `clone` is
	// documented to return zero in the child, and the child here comes back into
	// this function by a route that does not go through the code that writes a
	// result -- the kernel stages a copy of the register frame and replays it.
	// Whatever the replay produces, it is not something this function can depend
	// on to name itself, and a thread that guessed wrong runs the creator's half
	// of a `pthread_create` on the creator's data.
	//
	// The thread pointer is not a guess. `CLONE_SETTLS` gives the child a block
	// of its own and nobody else's `%fs` points at it, so "the block I am running
	// on is the block this call just created" is a fact rather than an inference.
	if (mlibc::get_current_tcb() == tcb) {
		__mlibc_samsara_enter_thread(stack);
	}

	// Linux writes the child's tid here; mlibc stores it in the TCB itself and
	// the kernel does not know about that, so it is stored by hand.
	__atomic_store_n(&entry_tcb->tid, static_cast<int>(ret), __ATOMIC_RELAXED);
	__atomic_store_n(&entry_tcb->selfPointer, entry_tcb, __ATOMIC_RELAXED);

	*pid_out = static_cast<pid_t>(ret);
	// The store above is the word the trampoline's start loop waits on, and a
	// bare store does not tell the kernel's futex table: a child that reached
	// `FutexWait` first stays parked on the old value forever, whoever joins
	// it next joins a thread that can never run. The store precedes the wake,
	// so a child that has not reached the loop yet sees the set tid and never
	// waits at all.
	(void)mlibc::sysdep<FutexWake>(&entry_tcb->tid, true);
	return 0;
}

[[noreturn]] void Sysdeps<ThreadExit>::operator()() {
	// The same request as `exit`: a thread's exit ends that task, and this
	// kernel has no process-wide teardown for a thread to be part of beyond the
	// task record the scheduler already removes.
	syscall(SYSCALL_EXIT, 0L);
	__builtin_unreachable();
}

int Sysdeps<InetConfigured>::operator()(bool *ipv4, bool *ipv6) {
	// Neither. This machine has no network interfaces: sockets are AF_UNIX only,
	// and every test in this tree that would need a routable address skips
	// itself for exactly that reason.
	//
	// Both false rather than one true, and that is what makes it correct rather
	// than merely plausible. `AI_ADDRCONFIG` is a filter: with neither family
	// configured, a lookup for an internet address is supposed to fail rather
	// than return an address that cannot be reached. Reporting IPv4 as
	// configured would make every such lookup succeed and then fail later, at
	// the point where the connection is attempted -- which is harder to read and
	// no more true.
	*ipv4 = false;
	*ipv6 = false;
	return 0;
}

int Sysdeps<GetHostname>::operator()(char *buffer, size_t bufsize) {
	// Linux truncates rather than failing, and returns the number of bytes
	// copied -- which excludes the NUL. The kernel's handler copies the NUL
	// too when there is room, so the count here is the count it reports.
	long ret = syscall(SYSCALL_GETHOSTNAME, reinterpret_cast<long>(buffer),
	                   static_cast<long>(bufsize), 0L, 0L, 0L, 0L);
	if (ret < 0) {
		return static_cast<int>(-ret);
	}
	return 0;
}

int Sysdeps<FutexWait>::operator()(int *pointer, int expected, const struct timespec *time) {
	// `FUTEX_WAIT`, private-flagged. The flag is the "no other process is
	// involved" hint, which is true here: every task is in this kernel and a
	// futex word is only ever shared within one boot's worth of memory.
	constexpr unsigned long kFutexWaitPrivate = 0 | 128;
	long ret = syscall(
	    SYSCALL_FUTEX,
	    reinterpret_cast<long>(pointer),
	    static_cast<long>(kFutexWaitPrivate),
	    static_cast<long>(expected),
	    reinterpret_cast<long>(time),
	    0L,
	    0L
	);
	if (ret < 0) {
		return static_cast<int>(-ret);
	}
	return 0;
}

int Sysdeps<FutexWake>::operator()(int *pointer, bool all) {
	constexpr unsigned long kFutexWake = 1;
	constexpr unsigned long kFutexWakePrivate = kFutexWake | 128;
	// Count goes out as the kernel's return value, not ours: a wake reports
	// success or errno, never the number of waiters seen. thread_cond_signal
	// and thread_cond_broadcast assert that the return is zero.
	long ret = syscall(
	    SYSCALL_FUTEX,
	    reinterpret_cast<long>(pointer),
	    static_cast<long>(kFutexWakePrivate),
	    all ? 0x7fffffffL : 1L,
	    0L,
	    0L,
	    0L
	);
	if (ret < 0) {
		return static_cast<int>(-ret);
	}
	return 0;
}

} // namespace mlibc