// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! SMP: CPU enumeration, AP bring-up, inter-processor interrupts.

pub mod ipi;
pub mod startup;

use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

/// largest cpu count the static tables cover.
pub const MAX_CPUS: usize = 8;

/// sentinel apic id for an empty table slot.
pub const APIC_ID_UNSET: u8 = 0xFF;

/// apic id per cpu index, APIC_ID_UNSET when free. slot 0 is always the
/// boot processor; every kernel structure assumes it.
static APIC_IDS: [AtomicU8; MAX_CPUS] = {
    #[allow(clippy::declare_interior_mutable_const)]
    const UNSET: AtomicU8 = AtomicU8::new(APIC_ID_UNSET);
    [UNSET; MAX_CPUS]
};

/// total cpus known, bsp included.
static CPU_COUNT: AtomicUsize = AtomicUsize::new(0);

/// index by apic id; none for an unknown id.
pub fn index_of(apic_id: u8) -> Option<usize> {
    (0..MAX_CPUS).find(|&i| APIC_IDS[i].load(Ordering::Acquire) == apic_id)
}

/// apic id of cpu index.
pub fn apic_id(index: usize) -> u8 {
    APIC_IDS[index].load(Ordering::Acquire)
}

/// number of cpus, bsp included.
pub fn cpu_count() -> usize {
    CPU_COUNT.load(Ordering::Acquire)
}

/// whether cpu index came up through ap_entry.
pub fn online(index: usize) -> bool {
    index < MAX_CPUS && startup::online(index)
}

/// scheduler slot of the cpu physically running this code.
///
/// The AP trampoline programs IA32_GS_BASE to point at that cpu's area, whose
/// first field is its index.  The BSP leaves the base at zero, which maps to
/// slot 0.  Looking the index up by LAPIC id on every call was both slow and
/// wrong during AP bring-up, when the id table is not populated yet.
pub fn this_cpu() -> usize {
    // SAFETY: reading a fixed architectural MSR has no side effects.  A
    // nonzero base points at a static CpuArea that outlives every caller.
    unsafe {
        let lo: u32;
        let hi: u32;
        core::arch::asm!(
            "rdmsr",
            in("ecx") 0xC000_0101u32, // IA32_GS_BASE
            out("eax") lo,
            out("edx") hi,
            options(nomem, nostack),
        );
        let base = ((hi as u64) << 32) | lo as u64;
        if base == 0 {
            0
        } else {
            *(base as *const u64) as usize
        }
    }
}

/// kick cpu index with a bare resched ipi (no posted job).
pub fn kick(index: usize) {
    crate::interrupts::apic::send_ipi(apic_id(index), crate::smp::ipi::RESCHED_VECTOR as u32);
}

/// bring up smp, once from kmain. the idt, lapic and gdt must be live and
/// the vmm must own cr3 first: that's the world every ap lands in.
pub fn init(info: &crate::multiboot2::BootInfo) {
    let mut entries = [APIC_ID_UNSET; MAX_CPUS];
    let found = acpi::processor_list(info.rsdp, &mut entries);
    if found == 0 {
        crate::log::kwarn!("smp: no processors from the MADT; running single-core");
        return;
    }

    let bsp_id = crate::interrupts::apic::local_id();

    // slot 0 is the boot processor; the rest keep madt order.
    let mut count = 0usize;
    APIC_IDS[0].store(bsp_id, Ordering::Release);
    count += 1;
    for &id in entries.iter().take(found) {
        if id == bsp_id {
            continue;
        }
        if count >= MAX_CPUS {
            crate::log::kwarn!("smp: MADT listed more CPUs than MAX_CPUS; truncating");
            break;
        }
        APIC_IDS[count].store(id, Ordering::Release);
        count += 1;
    }
    CPU_COUNT.store(count, Ordering::Release);
    let ap_count = count - 1;
    crate::log::kdebug!("smp: MADT gave {} cpus, bsp apic id {}", found, bsp_id);

    if ap_count == 0 {
        crate::log::kinfo!("smp: single processor (apic id {})", bsp_id);
        return;
    }

    let prepped = startup::prepare(ap_count);
    if prepped != ap_count {
        crate::log::kwarn!(
            "smp: trampoline setup incomplete ({} of {}); stopping boot of the rest",
            prepped,
            ap_count
        );
        return;
    }

    let mut woke = 0usize;
    for idx in 1..count {
        if startup::wake(idx) {
            woke += 1;
        }
    }
    crate::log::kinfo!(
        // report what actually came up: a madt can list silent aps.
        "smp: {} cpus online ({} ap{}, bsp apic id {})",
        1 + woke,
        woke,
        if (count - 1) == 1 { "" } else { "s" },
        bsp_id
    );

    ipi::self_test();
}

// ACPI table walking

mod acpi {
    use super::MAX_CPUS;

    /// everything acpi names sits below 4 gib.
    const PHYS_CEIL: usize = 0x1_0000_0000; // 4 GiB

    #[inline]
    fn byte(p: usize) -> u8 {
        unsafe { core::ptr::read_volatile(crate::memory::phys_to_virt(p) as *const u8) }
    }

    #[inline]
    fn u32_at(p: usize) -> u32 {
        unsafe { core::ptr::read_volatile(crate::memory::phys_to_virt(p) as *const u32) }
    }

    #[inline]
    fn u64_at(p: usize) -> u64 {
        unsafe { core::ptr::read_volatile(crate::memory::phys_to_virt(p) as *const u64) }
    }

    /// 4-byte signature of a table header.
    fn sig_at(p: usize) -> [u8; 4] {
        [byte(p), byte(p + 1), byte(p + 2), byte(p + 3)]
    }

    /// acpi checksum: the bytes sum to zero mod 256.
    fn checksum_ok(table: usize, len: usize) -> bool {
        if len == 0 || len > 0x10_0000 {
            return false;
        }
        let mut sum: u8 = 0;
        for i in 0..len {
            sum = sum.wrapping_add(byte(table + i));
        }
        sum == 0
    }

    /// table length field, offset 4 of every acpi sdt.
    fn table_len(table: usize) -> usize {
        u32_at(table + 4) as usize
    }

    /// enabled apic ids named by the madt found via rsdp.
    pub fn processor_list(rsdp: u64, out: &mut [u8; MAX_CPUS]) -> usize {
        // every structure acpi firmware names sits below 4 gib.
        if rsdp == 0 || rsdp as usize >= PHYS_CEIL {
            return 0;
        }
        // the rsdp signature is 8 bytes, "RSD PTR " incl. the space.
        let mut sig = [0u8; 8];
        for (i, b) in sig.iter_mut().enumerate() {
            *b = byte(rsdp as usize + i);
        }
        if &sig != b"RSD PTR " {
            crate::log::kdebug!("smp: rsdp {:#x} sig {:x?} wrong", rsdp as usize, sig);
            return 0;
        }
        let revision = byte(rsdp as usize + 15);
        // rev 1: 20 bytes; rev 2: 36.
        let span = if revision >= 2 { 36usize } else { 20usize };
        if !checksum_ok(rsdp as usize, span) {
            crate::log::kdebug!("smp: rsdp rev {} checksum failed", revision);
            return 0;
        }

        let (root, wide) = if revision >= 2 {
            (u32_at(rsdp as usize + 24) as usize, true)
        } else {
            (u32_at(rsdp as usize + 16) as usize, false)
        };
        if root == 0 || root >= PHYS_CEIL {
            return 0;
        }
        if !checksum_ok(root, table_len(root)) {
            crate::log::kdebug!("smp: root at {:#x} checksum failed", root);
            return 0;
        }
        let root_sig = if wide { *b"XSDT" } else { *b"RSDT" };
        if sig_at(root) != root_sig {
            crate::log::kdebug!(
                "smp: root at {:#x} sig wrong (rev {}, got {:x?})",
                root,
                revision,
                sig_at(root)
            );
            return 0;
        }

        // child scan: rsdt children are 32-bit pointers, xsdt 64-bit.
        let total = table_len(root);
        let w = if wide { 8usize } else { 4usize };
        let mut madt = 0usize;
        let mut off = 36usize;
        while off + w <= total {
            let child = if wide {
                u64_at(root + off) as usize
            } else {
                u32_at(root + off) as usize
            };
            off += w;
            if child == 0 || child >= PHYS_CEIL {
                continue;
            }
            if sig_at(child) != *b"APIC" {
                continue;
            }
            if !checksum_ok(child, table_len(child)) {
                continue;
            }
            madt = child;
            break;
        }
        if madt == 0 {
            crate::log::kdebug!("smp: no MADT among root children");
            return 0;
        }

        // madt entries start at 44: 36-byte header + apic addr u32 + flags u32.
        let madt_len = table_len(madt);
        let mut found = 0usize;
        let mut off = 44usize;
        while off + 2 <= madt_len && found < out.len() {
            let etype = byte(madt + off);
            let elen = byte(madt + off + 1) as usize;
            if elen < 2 {
                break; // malformed; stop rather than resync by hope
            }
            // type 0, processor local apic: [<2 hdr>][uid@2][id@3][flags@4]
            if etype == 0 && elen >= 8 {
                let apic_id = byte(madt + off + 3);
                let flags = u32_at(madt + off + 4);
                if flags & 1 != 0 {
                    out[found] = apic_id;
                    found += 1;
                }
            }
            // type 9, x2apic: [<2 hdr>][uid@2..6][id@6..10][flags@10..14]
            if etype == 9 && elen >= 16 {
                let apic_id = byte(madt + off + 6);
                let flags = u32_at(madt + off + 10);
                if flags & 1 != 0 {
                    out[found] = apic_id;
                    found += 1;
                }
            }
            off += elen;
        }
        found
    }
}
