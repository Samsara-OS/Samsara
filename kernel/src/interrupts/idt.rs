// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! interrupt descriptor table with full exception coverage.

use crate::sync::OnceCell;
use core::arch::asm;

const ENTRY_COUNT: usize = 256;

#[repr(C, align(8))]
struct Entry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

impl Entry {
    const MISSING: Entry = Entry {
        offset_low: 0,
        selector: 0,
        ist: 0,
        type_attr: 0,
        offset_mid: 0,
        offset_high: 0,
        reserved: 0,
    };
}

#[repr(C)]
struct Idt([Entry; ENTRY_COUNT]);

#[repr(C, packed(2))]
struct Pointer {
    limit: u16,
    base: usize,
}

static mut IDT: Idt = Idt([Entry::MISSING; ENTRY_COUNT]);
static LOADED: OnceCell<()> = OnceCell::new();

extern "x86-interrupt" fn unexpected_vector(frame: InterruptFrame) {
    // the vector isn't in the frame; ask the APIC what was pending/in service
    crate::log::kerror!(
        "#GP rip={:#x} rsp={:#x} cs={:#x} -- unexpected vector, IDT gate missing?",
        frame.rip,
        frame.rsp,
        frame.cs
    );
    super::apic::diag_dump_vectors();
    super::ioapic::diag_dump_redirs();
    die("unexpected interrupt vector", 0);
}

fn install_default_gates() {
    // loop bound is ENTRY_COUNT, not ENTRY_COUNT as u8
    for v in 0..ENTRY_COUNT {
        set_entry_ist(v as u8, unexpected_vector as usize, 0);
    }
}

fn set_entry(vector: u8, handler: usize) {
    set_entry_ist(vector, handler, 1);
}

/// set_entry with a DPL-3 gate (0xEE), callable from ring 3; like linux's
/// int3/int4 so user breakpoints and `into` signal instead of #GP
fn set_entry_user(vector: u8, handler: usize) {
    unsafe {
        let e = &mut IDT.0[vector as usize];
        *e = Entry {
            offset_low: (handler & 0xFFFF) as u16,
            selector: super::gdt::KERNEL_CODE,
            ist: 1,
            type_attr: 0xEE,
            offset_mid: ((handler >> 16) & 0xFFFF) as u16,
            offset_high: (handler >> 32) as u32,
            reserved: 0,
        };
    }
}

fn set_entry_ist(vector: u8, handler: usize, ist: u8) {
    unsafe {
        let e = &mut IDT.0[vector as usize];
        *e = Entry {
            offset_low: (handler & 0xFFFF) as u16,
            selector: super::gdt::KERNEL_CODE,
            ist,
            type_attr: 0x8E,
            offset_mid: ((handler >> 16) & 0xFFFF) as u16,
            offset_high: (handler >> 32) as u32,
            reserved: 0,
        };
    }
}

/// # Safety
unsafe fn load() {
    let p = Pointer {
        limit: (core::mem::size_of::<Idt>() - 1) as u16,
        base: (&raw const IDT).addr(),
    };
    asm!("lidt [{}]", in(reg) &p, options(nostack));
}

pub fn ap_load() {
    // SAFETY: the GDT is installed by the time an AP runs its own code.
    unsafe { load() };
}

#[repr(C)]
struct InterruptFrame {
    rip: usize,
    cs: usize,
    rflags: usize,
    rsp: usize,
    ss: usize,
}extern "x86-interrupt" fn divide_error(f: InterruptFrame) {
    if user_ring(&f) {
        user_fault(&f, "divide error (#DE)", crate::sig::SIGFPE);
    }
    die("divide error (#DE)", 0);
}
extern "x86-interrupt" fn debug_trap(_: InterruptFrame) {
    log_fault("debug trap");
}
extern "x86-interrupt" fn breakpoint(f: InterruptFrame) {
    if user_ring(&f) {
        // glib's G_BREAKPOINT() runs int3 in userland; through the DPL-3 gate
        // this is #BP, not #GP. standard SIGTRAP disposition applies
        // (caught SIGTRAP is hard-terminated, not resumed)
        crate::log::kerror!("#BP in ring 3 rip={:#x} rsp={:#x}; SIGTRAP", f.rip, f.rsp);
        user_fault(&f, "", crate::sig::SIGTRAP);
    }
    log_fault("breakpoint (#BP)");
}
extern "x86-interrupt" fn overflow(f: InterruptFrame) {
    if user_ring(&f) {
        user_fault(&f, "overflow (#OF)", crate::sig::SIGFPE);
    }
    die("overflow (#OF)", 0);
}
extern "x86-interrupt" fn bound_range(f: InterruptFrame) {
    if user_ring(&f) {
        user_fault(&f, "bound range exceeded (#BR)", crate::sig::SIGSEGV);
    }
    die("bound range exceeded (#BR)", 0);
}
extern "x86-interrupt" fn invalid_opcode(f: InterruptFrame) {
    // rip + task name: a bare rip is ambiguous across user address spaces
    let who = crate::task::sched::current_name();
    crate::log::kerror!("#UD in \"{}\" rip={:#x} rsp={:#x}", who, f.rip, f.rsp);
    if user_ring(&f) {
        user_fault(&f, "", crate::sig::SIGILL);
    }
    die("invalid opcode (#UD)", 0);
}
extern "x86-interrupt" fn device_not_available(_: InterruptFrame) {
    die("device not available (#NM)", 0);
}
extern "x86-interrupt" fn double_fault(frame: InterruptFrame, error: u64) -> ! {
    raw_diag(b"DF", error as usize, frame.rip, 0);
    panic!("double fault (#DF), error={:#x}", error);
}
extern "x86-interrupt" fn invalid_tss(_: InterruptFrame, error: u64) {
    die("invalid TSS (#TS)", error);
}
extern "x86-interrupt" fn segment_not_present(f: InterruptFrame, error: u64) {
    if user_ring(&f) {
        user_fault(&f, "segment not present (#NP)", crate::sig::SIGBUS);
    }
    die("segment not present (#NP)", error);
}
extern "x86-interrupt" fn stack_fault(f: InterruptFrame, error: u64) {
    if user_ring(&f) {
        user_fault(&f, "stack fault (#SS)", crate::sig::SIGSEGV);
    }
    raw_diag(b"[#SS]", error as usize, 0, 0);
    die("stack fault (#SS)", error);
}
extern "x86-interrupt" fn general_protection(f: InterruptFrame, error: u64) {
    if user_ring(&f) {
        // a userland int3 hitting a ring-0 gate (err = IDT bit set) lands
        // here without DPL-3 gates; SIGSEGV like linux instead of panic
        crate::log::kerror!(
            "#GP in ring 3 rip={:#x} err={:#x} rsp={:#x}; SIGSEGV",
            f.rip,
            error,
            f.rsp
        );
        user_fault(&f, "", crate::sig::SIGSEGV);
    }
    raw_diag(b"GP", f.rip, error as usize, f.rsp);
    crate::log::kerror!(
        "#GP rip={:#x} err={:#x} rsp={:#x} (rsp%16={})",
        f.rip,
        error,
        f.rsp,
        f.rsp % 16,
    );
    // which stack are we on?
    crate::log::kerror!(
        "    rsp={:#x} cs={:#x} on_ist0={} ist0={:#x}",
        f.rsp,
        f.cs,
        f.rsp >= super::gdt::current_ist0(),
        super::gdt::current_ist0(),
    );
    // panic-state diagnostics: dump APIC/IOAPIC state before dying
    super::apic::diag_dump_vectors();
    super::ioapic::diag_dump_redirs();
    die("general protection fault (#GP)", error);
}
extern "x86-interrupt" fn alignment_check(f: InterruptFrame, error: u64) {
    if user_ring(&f) {
        user_fault(&f, "alignment check (#AC)", crate::sig::SIGFPE);
    }
    die("alignment check (#AC)", error);
}
extern "x86-interrupt" fn simd_floating_point(f: InterruptFrame) {
    if user_ring(&f) {
        user_fault(&f, "SIMD floating point exception (#XM)", crate::sig::SIGFPE);
    }
    die("SIMD floating point exception (#XM)", 0);
}
extern "x86-interrupt" fn control_protection(_: InterruptFrame, error: u64) {
    die("control protection (#CP)", error);
}
extern "x86-interrupt" fn virtualization(_: InterruptFrame) {
    die("virtualization exception (#VE)", 0);
}
extern "x86-interrupt" fn security(_: InterruptFrame, error: u64) {
    die("security exception (#SX)", error);
}

extern "x86-interrupt" fn page_fault(frame: InterruptFrame, error: u64) {
    let cr2: usize;
    unsafe { asm!("mov {}, cr2", out(reg) cr2, options(nomem, nostack)) };
    // A ring-3 not-present fault on a lazily reserved anonymous page is
    // ordinary operation, not a crash: populate it and resume.  Keep this
    // before the diagnostics so demand faults don't flood the serial log.
    if error & (1 << 2) != 0 && crate::memory::user_map::handle_page_fault(cr2, error) {
        return;
    }
    raw_diag(b"PF", cr2, error as usize, frame.rip);
    // Full register dump, one slot per cpu: a concurrent fault on another
    // cpu used to tear the shared dump used to diagnose this one.
    let cpu = crate::smp::this_cpu().min(crate::smp::MAX_CPUS - 1);
    let dst = unsafe { (&raw mut REG_DUMP[cpu]) as *mut [usize; 15] as usize };
    unsafe {
        asm!(
            "mov [{out} + 0x00], rax",
            "mov [{out} + 0x08], rbx",
            "mov [{out} + 0x10], rcx",
            "mov [{out} + 0x18], rdx",
            "mov [{out} + 0x20], rsi",
            "mov [{out} + 0x28], rdi",
            "mov [{out} + 0x30], rbp",
            "mov [{out} + 0x38], r8",
            "mov [{out} + 0x40], r9",
            "mov [{out} + 0x48], r10",
            "mov [{out} + 0x50], r11",
            "mov [{out} + 0x58], r12",
            "mov [{out} + 0x60], r13",
            "mov [{out} + 0x68], r14",
            "mov [{out} + 0x70], r15",
            out = in(reg) dst,
            options(nomem)
        );
    }
    crate::log::kerror!(
        "#PF rip={:#x} cr2={:#x} err={:#x} rsp={:#x} rax={:#x} rbx={:#x} rcx={:#x} rdx={:#x}",
        frame.rip, cr2, error, frame.rsp,
        unsafe{REG_DUMP[cpu][0]}, unsafe{REG_DUMP[cpu][1]}, unsafe{REG_DUMP[cpu][2]}, unsafe{REG_DUMP[cpu][3]},
    );
    // context dump
    crate::log::kerror!(
        "    name={} cr3={:#x} want={:#x} rbp={:#x} r15={:#x} r14={:#x}",
        crate::task::sched::current_name(),
        read_cr3(),
        match crate::task::sched::current_as_root() {
            Some(a) => a,
            None => 0,
        },
        unsafe{REG_DUMP[cpu][6]}, unsafe{REG_DUMP[cpu][13]}, unsafe{REG_DUMP[cpu][12]},
    );
    // trap-frame forensics
    let ktop = crate::task::sched::current_kstack_top();
    let kframe = ktop - crate::task::context::SYSCALL_FRAME_SIZE;
    unsafe {
        let nr = core::ptr::read_volatile((kframe + 112) as *const usize);
        let frip = core::ptr::read_volatile((kframe + 120) as *const usize);
        let frsp = core::ptr::read_volatile((kframe + 144) as *const usize);
        let frflags = core::ptr::read_volatile((kframe + 136) as *const usize);
        let fcs = core::ptr::read_volatile((kframe + 128) as *const usize);
        crate::log::kerror!(
            "#PF trap-frame: nr={} rip={:#x} rsp={:#x} cs={:#x} rflags={:#x} kframe={:#x} curr={:#x}",
            nr, frip, frsp, fcs, frflags, ktop, crate::task::sched::current_kstack_top()
        );
        // named slots of the frame the syscall stub will pop
        let slots = [
            ("rax", 0u64), ("rbx", 96), ("nr", 112), ("rip", 120),
            ("cs", 128), ("rflags", 136), ("rsp", 144), ("ss", 152),
        ];
        for (name, off) in slots {
            let v = core::ptr::read_volatile((kframe + off as usize) as *const usize);
            crate::log::kerror!("#PF frame[{}] = {:#x}", name, v);
        }
    }
    // stack walk-down: 24 quadwords below the faulting rsp
    unsafe {
        let mut base = frame.rsp & !7;
        for i in 0..24 {
            let v = core::ptr::read_volatile((base + i * 8) as *const usize);
            crate::log::kerror!("#PF stack[-{}] = {:#x}", i, v);
        }
    }
    handle_user_fault(frame, cr2, error);
    die("unhandled page fault", error);
}

const PF_USER: u64 = 1 << 2;

fn handle_user_fault(frame: InterruptFrame, cr2: usize, error: u64) {
    if error & PF_USER == 0 {
        return;
    }
    // the scheduler context has no user address space, nor does a task
    // without one — bail out either way
    let task = match crate::task::sched::current_task_id() {
        Some(t) => t,
        None => return,
    };
    if crate::task::sched::current_as_root().is_none() {
        return;
    }
    if task.0 == crate::task::sched::SCHEDULER_ID {
        return;
    }

    crate::log::kerror!(
        "#PF in user task: killing pid {} (rip={:#x} cr2={:#x} fs={:#x} err={:#x})",
        task.0,
        frame.rip,
        cr2,
        crate::task::context::read_fs_base(),
        error
    );

    // default disposition terminates inside kill; a caught or blocked SIGSEGV
    // returns, and this finishes the job below
    let _ = crate::sig::kill(task.0 as u64, crate::sig::SIGSEGV);

    crate::log::kerror!(
        "#PF: SIGSEGV was not fatal for pid {}; terminating rather than re-executing {:#x}",
        task.0,
        frame.rip
    );
    crate::task::sched::exit_current(crate::sig::SIGSEGV as i32);
}

fn read_cr3() -> usize {
    let v: usize;
    unsafe { asm!("mov {}, cr3", out(reg) v, options(nomem, nostack)) };
    v
}

static mut REG_DUMP: [[usize; 15]; crate::smp::MAX_CPUS] =
    [[0; 15]; crate::smp::MAX_CPUS];

extern "x86-interrupt" fn timer(_frame: InterruptFrame) {
    // EOI first: the scheduler may switch away mid-handler
    unsafe {
        core::arch::asm!("cli", options(nostack));
    }
    super::eoi(0);
    super::on_timer_irq();
}

extern "x86-interrupt" fn spurious(_: InterruptFrame) {
    crate::log::kdebug!("apic: spurious interrupt");
}

extern "x86-interrupt" fn lapic_error(_: InterruptFrame) {
    crate::log::kdebug!("apic: error interrupt");
    super::apic::clear_error();
}

// generic driver IRQ routing

pub type IrqFn = fn();

static IRQ_ROUTES: [core::sync::atomic::AtomicUsize; 16] =
    [const { core::sync::atomic::AtomicUsize::new(0) }; 16];

pub fn route_irq(irq: u8, f: IrqFn) {
    use core::sync::atomic::Ordering;
    if (irq as usize) < IRQ_ROUTES.len() {
        IRQ_ROUTES[irq as usize].store(f as usize, Ordering::Release);
        super::ioapic::unmask(irq);
    }
}

fn dispatch_irq(irq: usize) {
    use core::sync::atomic::Ordering;
    // EOI before the bottom half: handlers may block/switch
    super::eoi(irq as u8);
    // IRQ-as-IPC: a bound line belongs to its endpoint
    if IRQ_BINDINGS[irq].load(Ordering::Acquire) != 0 {
        deliver_bound_irq(irq);
        return;
    }
    let f = IRQ_ROUTES[irq].load(Ordering::Acquire);
    if f != 0 {
    // SAFETY: only set via route_irq with a valid `fn()` pointer
        let g: IrqFn = unsafe { core::mem::transmute(f) };
        g();
    }
}

// IRQ-as-IPC

static IRQ_BINDINGS: [core::sync::atomic::AtomicU64; 16] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 16];

pub fn bind_irq(irq: u8, ep: crate::ipc::EndpointId) -> Result<(), ()> {
    use core::sync::atomic::Ordering;
    if irq == 0 || irq as usize >= IRQ_BINDINGS.len() || !crate::ipc::endpoint_alive(ep) {
        return Err(());
    }
    // Check-and-claim in one atomic step.  swap-then-restore briefly
    // published the new endpoint even when the line was already taken, so a
    // concurrent interrupt could be delivered to the wrong endpoint.
    if IRQ_BINDINGS[irq as usize]
        .compare_exchange(0, ep, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(());
    }
    // the ps2 probe can leave a stray byte in the i8042 output buffer; flush it
    if irq == 1 {
        crate::devices::ps2::flush_input();
    }
    crate::log::kinfo!("irq: line {} bound to endpoint {}", irq, ep);
    super::ioapic::unmask(irq);
    Ok(())
}

/// Whether a legacy driver route is installed for this line.  Distinct from
/// `irq_is_bound`, which answers the IRQ-as-IPC endpoint case.
pub fn irq_routed(irq: u8) -> bool {
    use core::sync::atomic::Ordering;
    (irq as usize) < IRQ_ROUTES.len()
        && IRQ_ROUTES[irq as usize].load(Ordering::Acquire) != 0
}

pub fn irq_is_bound(irq: u8) -> bool {
    use core::sync::atomic::Ordering;
    (irq as usize) < IRQ_BINDINGS.len()
        && IRQ_BINDINGS[irq as usize].load(Ordering::Acquire) != 0
}

pub fn unbind_irq(irq: u8) {
    use core::sync::atomic::Ordering;
    if (irq as usize) < IRQ_BINDINGS.len() {
        IRQ_BINDINGS[irq as usize].store(0, Ordering::Release);
        super::ioapic::mask(irq);
    }
}

fn deliver_bound_irq(irq: usize) {
    use core::sync::atomic::Ordering;
    let ep = IRQ_BINDINGS[irq].load(Ordering::Acquire);
    if ep == 0 {
        return;
    }
    crate::ipc::deliver_irq(ep, irq as u8);
}

macro_rules! irq_router {
    ($name:ident, $n:expr) => {
        extern "x86-interrupt" fn $name(_: InterruptFrame) {
            dispatch_irq($n);
        }
    };
}
irq_router!(irq1_router, 1);
irq_router!(irq3_router, 3);
irq_router!(irq4_router, 4);
irq_router!(irq5_router, 5);
irq_router!(irq6_router, 6);
irq_router!(irq7_router, 7);
irq_router!(irq8_router, 8);
irq_router!(irq9_router, 9);
irq_router!(irq10_router, 10);
irq_router!(irq11_router, 11);
irq_router!(irq12_router, 12);
irq_router!(irq13_router, 13);
irq_router!(irq14_router, 14);
irq_router!(irq15_router, 15);

fn log_fault(name: &str) {
    crate::log::kdebug!("trap: {}", name);
}

fn raw_diag(tag: &[u8], a: usize, b: usize, c: usize) {
    fn hex(v: usize) {
        let mut d = [0u8; 18];
        d[0] = b'0';
        d[1] = b'x';
        for i in 0..16 {
            let sh = (15 - i) * 4;
            let n = ((v >> sh) & 0xF) as u8;
            d[2 + i] = if n < 10 { b'0' + n } else { b'a' + (n - 10) };
        }
        for &b in &d {
            crate::io::uart::send(b);
        }
    }
    crate::io::uart::send(b'[');
    for &b in tag {
        crate::io::uart::send(b);
    }
    crate::io::uart::send(b']');
    hex(a);
    crate::io::uart::send(b' ');
    hex(b);
    crate::io::uart::send(b' ');
    hex(c);
    crate::io::uart::send(b'\n');
}

fn die(name: &str, error: u64) -> ! {
    panic!("{} (error={:#x})", name, error)
}

/// was this fault taken from ring 3?
fn user_ring(f: &InterruptFrame) -> bool {
    f.cs & 3 == 3
}

/// ring-3 end of a CPU fault: explain, deliver `sig` to the user task, and
/// never resume (default disposition terminates inside `kill`; a caught or
/// blocked signal is hard-terminated below)
fn user_fault(f: &InterruptFrame, name: &str, sig: u32) -> ! {
    let task = match crate::task::sched::current_task_id() {
        Some(t) if t.0 != crate::task::sched::SCHEDULER_ID => t,
        _ => die("user fault without a task", 0),
    };
    if crate::task::sched::current_as_root().is_none() {
        die("user fault without an address space", 0);
    }
    if !name.is_empty() {
        crate::log::kerror!(
            "#fault {} in user task: killing pid {} (rip={:#x} cs={:#x})",
            name,
            task.0,
            f.rip,
            f.cs
        );
    }
    let _ = crate::sig::kill(task.0 as u64, sig);
    crate::log::kerror!(
        "sig {} was not fatal for pid {}; terminating rather than resuming {:#x}",
        sig,
        task.0,
        f.rip
    );
    crate::task::sched::exit_current(sig as i32);
    die("user fault exit", 0)
}

pub fn init() {
    assert!(LOADED.get().is_none(), "IDT initialized twice");

    // fill every vector first so no interrupt finds the table undefined;
    // specific gates below overwrite the ones that matter
    install_default_gates();

    set_entry(0, divide_error as usize);
    set_entry(1, debug_trap as usize);
    // int3/int4 are user-callable on linux (G_BREAKPOINT, into) — DPL 3 gates
    set_entry_user(3, breakpoint as usize);
    set_entry_user(4, overflow as usize);
    set_entry(5, bound_range as usize);
    set_entry(6, invalid_opcode as usize);
    set_entry(7, device_not_available as usize);
    set_entry(8, double_fault as usize);
    set_entry(10, invalid_tss as usize);
    set_entry(11, segment_not_present as usize);
    set_entry(12, stack_fault as usize);
    set_entry(13, general_protection as usize);
    set_entry(14, page_fault as usize);
    set_entry(17, alignment_check as usize);
    set_entry(19, simd_floating_point as usize);
    set_entry(20, virtualization as usize);
    set_entry(21, control_protection as usize);
    set_entry(30, security as usize);

    // lapic support vectors 0xFE/0xFF; harmless while masked
    set_entry_ist(0xFE, lapic_error as usize, 0);
    set_entry_ist(0xFF, spurious as usize, 0);

    // inter-processor vectors (0xF0..0xFF lapic reserved range)
    set_entry_ist(crate::smp::ipi::RESCHED_VECTOR, crate::smp::ipi::resched_ipi as usize, 0);
    set_entry_ist(
        crate::smp::ipi::SHOOTDOWN_VECTOR,
        crate::smp::ipi::shootdown_ipi as usize,
        0,
    );

    // hardware IRQ vectors at 0x20+, after the PIC remap
    set_entry_ist(32 + 0, timer as usize, 0);

    // routable stubs for every driver IRQ line; endpoints bind at runtime
    // via `bind_irq`
    set_entry_ist(32 + 1, irq1_router as usize, 0);
    set_entry_ist(32 + 3, irq3_router as usize, 0);
    set_entry_ist(32 + 4, irq4_router as usize, 0);
    set_entry_ist(32 + 5, irq5_router as usize, 0);
    set_entry_ist(32 + 6, irq6_router as usize, 0);
    set_entry_ist(32 + 7, irq7_router as usize, 0);
    set_entry_ist(32 + 8, irq8_router as usize, 0);
    set_entry_ist(32 + 9, irq9_router as usize, 0);
    set_entry_ist(32 + 10, irq10_router as usize, 0);
    set_entry_ist(32 + 11, irq11_router as usize, 0);
    set_entry_ist(32 + 12, irq12_router as usize, 0);
    set_entry_ist(32 + 13, irq13_router as usize, 0);
    set_entry_ist(32 + 14, irq14_router as usize, 0);
    set_entry_ist(32 + 15, irq15_router as usize, 0);

    unsafe { load() };
    LOADED.set(()).ok().unwrap_or_default();
}
