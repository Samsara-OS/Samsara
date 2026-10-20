// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! SMP: CPU enumeration, AP bring-up, inter-processor interrupts.
//!
//! This is the skeleton, not the scheduler: the BSP runs all tasks, APs come
//! up, take IPIs, and halt. What this module establishes is the parts
//! everything later grows on — knowing which CPUs exist (ACPI MADT), a way to
//! start them (INIT-SIPI into the `boot/ap_boot.s` trampoline), a per-CPU
//! stack/GDT/TSS identity, cross-core interrupt delivery, and a TLB-shootdown
//! IPI whose acknowledgment proves it arrived.

pub mod ipi;
pub mod startup;

use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

/// Largest CPU count the kernel's static tables cover. A `-smp` beyond this
/// truncates rather than corrupts: extra MADT entries are ignored and a
/// warning says so.
pub const MAX_CPUS: usize = 8;

/// Sentinel APIC id for a table slot no CPU occupies.
pub const APIC_ID_UNSET: u8 = 0xFF;

/// APIC id per CPU index, `APIC_ID_UNSET` when free. Slot 0 is always the
/// boot processor: every existing kernel structure assumes it.
static APIC_IDS: [AtomicU8; MAX_CPUS] = {
    #[allow(clippy::declare_interior_mutable_const)]
    const UNSET: AtomicU8 = AtomicU8::new(APIC_ID_UNSET);
    [UNSET; MAX_CPUS]
};

/// Total CPUs known to the kernel, BSP included.
static CPU_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Index by APIC id, `None` for an id the table does not know.
pub fn index_of(apic_id: u8) -> Option<usize> {
    (0..MAX_CPUS).find(|&i| APIC_IDS[i].load(Ordering::Acquire) == apic_id)
}

/// APIC id of CPU `index`.
pub fn apic_id(index: usize) -> u8 {
    APIC_IDS[index].load(Ordering::Acquire)
}

/// Number of CPUs, BSP included.
pub fn cpu_count() -> usize {
    CPU_COUNT.load(Ordering::Acquire)
}

/// Whether CPU `index` has run its `ap_entry` to completion.
pub fn online(index: usize) -> bool {
    index < MAX_CPUS && startup::online(index)
}

/// Index of the scheduler slot physically executing this code.
///
/// Every CPU answers by reading its own LAPIC ID (fixed MMIO, no shared
/// state) and looking it up in the MADT-discovered id table. That read is
/// authoritative from task context and from interrupt handlers alike — both
/// are exactly "executing now" — and costs one local MMIO access per switch
/// or tick rather than any per-CPU shadow that would need an invariant to
/// maintain. Before the LAPIC is enabled the read returns the reset id (0),
/// which maps to the BSP's slot 0; also correct.
pub fn this_cpu() -> usize {
    let id = crate::interrupts::apic::local_id();
    index_of(id).unwrap_or(0)
}

/// Kick CPU `index` with a resched IPI (no posted job — just "look again").
pub fn kick(index: usize) {
    crate::interrupts::apic::send_ipi(apic_id(index), crate::smp::ipi::RESCHED_VECTOR as u32);
}

/// Bring up SMP. Called once from `kmain`, after the IDT, LAPIC and GDT are
/// live and the VMM owns CR3: the world every AP lands in.
pub fn init(info: &crate::multiboot2::BootInfo) {
    let mut entries = [APIC_ID_UNSET; MAX_CPUS];
    let found = acpi::processor_list(info.rsdp, &mut entries);
    if found == 0 {
        crate::log::kwarn!("smp: no processors from the MADT; running single-core");
        return;
    }

    let bsp_id = crate::interrupts::apic::local_id();

    // Slot 0 is the boot processor; the rest keep MADT order.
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
        // Say how many cores actually came up: a MADT with silent APs does
        // not make `1 + woke` wrong, and `count` would claim cores the
        // machine does not have.
        "smp: {} cpus online ({} ap{}, bsp apic id {})",
        1 + woke,
        woke,
        if (count - 1) == 1 { "" } else { "s" },
        bsp_id
    );

    ipi::self_test();
}

// ---------------------------------------------------------------------------
// ACPI table walking
// ---------------------------------------------------------------------------
//
// One physical address to parse (the RSDP, grub's Multiboot2 tag) yields the
// APIC (MADT) table:
//
//     RSDP --(rev 1: RSDT / rev 2+: XSDT)--> root system description table
//           --(child table scan, signature "APIC")--> MADT
//           --(type-0 / type-9 entries)--> enabled processor APIC ids
//
// All reads go through the physical map, which covers the first GiB; every
// structure ACPI firmware places sits in the low megabytes, so this is a firm
// assumption on QEMU and one that holds on PC firmware generally.

mod acpi {
    use super::MAX_CPUS;

    /// Read a physical byte / u32 through the higher-half physical map.
    ///
    /// ACPI pointers are trusted only under this ceiling, which the physmap
    /// covers; anything above would dereference unmapped (often
    /// non-canonical) virtual memory. This is deliberately independent of
    /// the allocator's managed-RAM cap: SeaBIOS keeps its tables near the
    /// top of the installed RAM, which the allocator never hands out.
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

    /// 4-byte little-endian signature of a table header.
    fn sig_at(p: usize) -> [u8; 4] {
        [byte(p), byte(p + 1), byte(p + 2), byte(p + 3)]
    }

    /// Standard ACPI table checksum: the bytes sum to zero mod 256.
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

    /// Table length field (offset 4 of every ACPI SDT).
    fn table_len(table: usize) -> usize {
        u32_at(table + 4) as usize
    }

    /// CPUs (enabled APIC ids) named by the MADT found via `rsdp`.
    ///
    /// Returns how many were written into `out`.
    pub fn processor_list(rsdp: u64, out: &mut [u8; MAX_CPUS]) -> usize {
        // Every structure ACPI firmware names sits in the low megabytes and
        // our physical map covers the first GiB only. An address above that
        // is never valid — refusing it turns what would be a non-canonical
        // (=> #GP) dereference into a quiet "no SMP" log line.
        if rsdp == 0 || rsdp as usize >= PHYS_CEIL {
            return 0;
        }
        // The RSDP signature is 8 bytes ("RSD PTR " incl. the space).
        let mut sig = [0u8; 8];
        for (i, b) in sig.iter_mut().enumerate() {
            *b = byte(rsdp as usize + i);
        }
        if &sig != b"RSD PTR " {
            crate::log::kdebug!("smp: rsdp {:#x} sig {:x?} wrong", rsdp as usize, sig);
            return 0;
        }
        let revision = byte(rsdp as usize + 15);
        // rev 1: 20 bytes, checksum at 10. rev 2: 36 bytes with a second
        // checksum at 32. One sum over the whole structure fails on a
        // truncated or mistyped pointer in either shape.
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

        // Child pointer scan. RSDT children are 32-bit pointers, XSDT 64-bit.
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

        // MADT body: entries start at 44 (36-byte header + local APIC
        // address u32 + placement flags u32).
        let madt_len = table_len(madt);
        let mut found = 0usize;
        let mut off = 44usize;
        while off + 2 <= madt_len && found < out.len() {
            let etype = byte(madt + off);
            let elen = byte(madt + off + 1) as usize;
            if elen < 2 {
                break; // malformed; stop rather than resynchronize by hope
            }
            // Type 0, Processor Local APIC: [<2 hdr>][uid@2][id@3][flags@4]
            if etype == 0 && elen >= 8 {
                let apic_id = byte(madt + off + 3);
                let flags = u32_at(madt + off + 4);
                if flags & 1 != 0 {
                    out[found] = apic_id;
                    found += 1;
                }
            }
            // Type 9, x2APIC: [<2 hdr>][uid@2..6][id@6..10][flags@10..14]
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
