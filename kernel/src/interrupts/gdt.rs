// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Global Descriptor Table and Task State Segment.

use crate::sync::OnceCell;

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
pub const USER_DATA: u16 = 0x18;
pub const USER_CODE: u16 = 0x20;
pub const TSS_SELECTOR: u16 = 0x28;

const GDT_ENTRIES: usize = 8;

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct Entry(u64);

impl Entry {
    const NULL: Entry = Entry(0);
    const KERNEL_CODE: Entry = Entry(0x00AF_9A00_0000_FFFF);
    const KERNEL_DATA: Entry = Entry(0x00CF_9200_0000_FFFF);
    const USER_CODE: Entry = Entry(0x00AF_FA00_0000_FFFF);
    const USER_DATA: Entry = Entry(0x00CF_F200_0000_FFFF);

    const fn system(base: usize, limit: usize) -> Entry {
        let b = base as u64;
        Entry(
            (limit as u64 & 0xFFFF)
                | ((b & 0xFF_FFFF) << 16)
                | (0x89u64 << 40) // present | TSS available (64-bit)
                | (((b >> 24) & 0xFF) << 56),
        )
    }
}

#[repr(C, packed(2))]
struct Pointer {
    limit: u16,
    base: usize,
}

#[repr(C, packed(4))]
pub struct TaskStateSegment {
    reserved0: u32,
    pub rsp: [usize; 3],
    reserved1: u64,
    pub ist: [usize; 7],
    reserved2: [u8; 10],
    io_map_base: u16,
    pub io_bitmap: [u8; 129],
}

impl TaskStateSegment {
    const fn new() -> Self {
        Self {
            reserved0: 0,
            rsp: [0; 3],
            reserved1: 0,
            ist: [0; 7],
            reserved2: [0; 10],
            io_map_base: 104,
            io_bitmap: [0xFF; 129],
        }
    }

    pub(crate) const fn fresh() -> Self {
        Self::new()
    }
}

impl TaskStateSegment {
    pub fn set_io_bitmap(&mut self, allowed: &[u8; 128]) {
        self.io_bitmap[..128].copy_from_slice(allowed);
        self.io_bitmap[128] = 0xFF;
    }
}

// IST stack 0: double fault / NMI safety net.
static mut IST_STACKS: [[u8; 16384]; 2] = [[0; 16384]; 2];

static mut TSS: TaskStateSegment = TaskStateSegment::new();
static mut GDT_AREA: [Entry; GDT_ENTRIES] = [
    Entry::NULL,
    Entry::KERNEL_CODE, // 0x08
    Entry::KERNEL_DATA, // 0x10
    Entry::USER_DATA,   // 0x18 (data below code for sysret)
    Entry::USER_CODE,   // 0x20
    Entry(0),           // 0x28: TSS lower quadword, filled at init
    Entry(0),           // TSS upper quadword, filled at init
    Entry::NULL,
];

static LOADED: OnceCell<()> = OnceCell::new();

pub fn init() {
    // IST[0]: double-fault safety net; IST[1]: every other exception/IRQ
    unsafe {
        TSS.ist[0] = (&raw const IST_STACKS[0]).addr() + 16384;
        TSS.ist[1] = (&raw const IST_STACKS[1]).addr() + 16384;

        let tss_addr = (&raw const TSS).addr();
        GDT_AREA[5] = Entry::system(tss_addr, size_of::<TaskStateSegment>() - 1);
        // Upper half of the 16-byte TSS descriptor: base[63:32], rest zero.
        GDT_AREA[6] = Entry(((tss_addr as u64) >> 32) & 0xFFFF_FFFF);
        GDT_AREA[7] = Entry::NULL;

        let gp = Pointer {
            limit: (size_of::<[Entry; GDT_ENTRIES]>() - 1) as u16,
            base: (&raw const GDT_AREA).addr(),
        };

        let data_sel: u16 = KERNEL_DATA;
        let tss_sel: u16 = TSS_SELECTOR;

        core::arch::asm!(
            "cli",
            "lgdt [{gdt_ptr}]",
            "push {kcode}",
            "lea {tmp}, [rip + 3f]",
            "push {tmp}",
            "retfq",
            "3:",
            "mov ds, [{dptr}]",
            "mov es, [{dptr}]",
            "mov ss, [{dptr}]",
            "mov fs, [{dptr}]",
            "mov gs, [{dptr}]",
            gdt_ptr = in(reg) &gp,
            kcode = in(reg) KERNEL_CODE as usize,
            tmp = out(reg) _,
            dptr = in(reg) &data_sel,
        );
        unsafe {
            core::arch::asm!("ltr [{tptr}]", tptr = in(reg) &tss_sel);
        }

        // CR0/CR4 feature bits that user space depends on.
        let cr0: u64;
        core::arch::asm!("mov {}, cr0", out(reg) cr0);
        // Clear EM (bit 2), set MP (bit 1).
        let cr0 = (cr0 & !(1u64 << 2)) | (1u64 << 1);
        core::arch::asm!("mov cr0, {}", in(reg) cr0);

        let cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4);
        // OSFXSR | OSXMMEXCPT.
        let cr4 = cr4 | (1 << 9) | (1 << 10);
        core::arch::asm!("mov cr4, {}", in(reg) cr4);
    }
    LOADED.set(()).ok().unwrap_or_default();
}

pub fn tss_addr() -> &'static TaskStateSegment {
    // SAFETY: single-threaded bring-up; TSS is never mutated after init.
    unsafe { &*(&raw const TSS) }
}

pub fn current_ist0() -> usize {
    tss_addr().ist[0]
}

pub fn set_rsp0(rsp0: usize) {
    // SAFETY: per-cpu selection as above; the write is a plain ring-0 field
    // update the scheduler performs once per switch, interrupts off.
    unsafe {
        let cpu = crate::smp::this_cpu();
        let tss: *mut TaskStateSegment = if cpu == 0 {
            &raw mut TSS
        } else {
            crate::smp::startup::cpu_tss(cpu)
        };
        (*tss).rsp[0] = rsp0;
    }
}

pub fn set_io_bitmap(allowed: &[u8; 128]) {
    // SAFETY: the scheduler calls this between switching away and resuming a
    unsafe {
        let cpu = crate::smp::this_cpu();
        let tss: *mut TaskStateSegment = if cpu == 0 {
            &raw mut TSS
        } else {
            crate::smp::startup::cpu_tss(cpu)
        };
        (*tss).set_io_bitmap(allowed);
    }
}

/// Fill a per-CPU GDT with the same selector layout `init` loads, naming the
pub(crate) fn build_cpu_gdt(gdt_area: &mut [u64; 8], tss_addr: usize) {
    gdt_area[0] = Entry::NULL.0;
    gdt_area[1] = Entry::KERNEL_CODE.0;
    gdt_area[2] = Entry::KERNEL_DATA.0;
    gdt_area[3] = Entry::USER_DATA.0;
    gdt_area[4] = Entry::USER_CODE.0;
    let sys = Entry::system(tss_addr, size_of::<TaskStateSegment>() - 1);
    gdt_area[5] = sys.0;
    // Upper half of the 16-byte TSS descriptor: base[63:32], rest zero.
    gdt_area[6] = ((tss_addr as u64) >> 32) & 0xFFFF_FFFF;
    gdt_area[7] = Entry::NULL.0;
}
