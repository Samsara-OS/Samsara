// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Memory management subsystem.

pub mod heap;
pub mod pmm;
pub mod user_map;
pub mod vmm;

pub use pmm::{alloc_dma_pages, free_dma_pages};

use crate::multiboot2::BootInfo;
use core::sync::atomic::{AtomicUsize, Ordering};

pub const PHYSMAP_BASE: usize = 0xFFFFFFC000000000;

pub const HEAP_VIRT_BASE: usize = 0xFFFF_FF00_0000_0000;

// The heap region is mapped on demand (memory/heap.rs); this is its address
// space reservation, and the device MMIO window begins behind it. Four GiB
// matches the physmap window boot.s builds, so the heap can never want
// address space the PMM cannot fill for it.
pub const HEAP_SIZE: usize = 4 * 1024 * 1024 * 1024;

/// Base virtual address of the device MMIO window allocator.
pub const DEVICE_MMIO_VIRT_BASE: usize = HEAP_VIRT_BASE + HEAP_SIZE;

static DEVICE_MMIO_NEXT: AtomicUsize = AtomicUsize::new(DEVICE_MMIO_VIRT_BASE);

/// Map a device MMIO region at `phys` (page-aligned) into the kernel address
pub fn map_device_mmio(phys: usize, size: usize) -> usize {
    let base_page = phys & !(pmm::FRAME_SIZE - 1);
    let offset = phys - base_page;
    let pages = (offset + size).div_ceil(pmm::FRAME_SIZE);
    let virt = DEVICE_MMIO_NEXT.fetch_add(pages * pmm::FRAME_SIZE, Ordering::SeqCst);
    vmm::map_physical(
        virt,
        base_page,
        pages,
        vmm::PRESENT | vmm::WRITABLE | vmm::NO_EXECUTE | vmm::CACHE_DISABLE | vmm::WRITE_THROUGH,
    );
    virt + offset
}

pub const MAX_MANAGED_PHYS: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB: the physmap window

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionKind {
    Usable,
    /// In use by firmware / hardware / loader; never allocate.
    Reserved,
}

#[derive(Debug, Clone, Copy)]
pub struct MemRegion {
    pub start: u64,
    pub size: u64,
    pub kind: RegionKind,
}

impl MemRegion {
    pub fn end(&self) -> u64 {
        self.start + self.size
    }
}

impl Default for MemRegion {
    fn default() -> Self {
        Self {
            start: 0,
            size: 0,
            kind: RegionKind::Reserved,
        }
    }
}

#[inline(always)]
pub fn phys_to_virt(phys: usize) -> usize {
    phys.wrapping_add(PHYSMAP_BASE)
}

#[inline(always)]
pub fn virt_to_phys(virt: usize) -> usize {
    virt.wrapping_sub(PHYSMAP_BASE)
}

extern "C" {
    static __kernel_lma_start: u8;
    static __kernel_lma_end: u8;
}

pub fn kernel_phys_start() -> usize {
    unsafe { &__kernel_lma_start as *const u8 as usize }
}

pub fn kernel_phys_end() -> usize {
    unsafe { &__kernel_lma_end as *const u8 as usize }
}


static mut BOOT_MODULES: [Option<crate::multiboot2::BootModule>; 8] = [None; 8];

pub fn boot_modules() -> &'static [Option<crate::multiboot2::BootModule>; 8] {
    // SAFETY: written once in `init` (single-threaded boot, before any
    // allocation), read-only from there on.
    unsafe { &*core::ptr::addr_of!(BOOT_MODULES) }
}

pub fn init(boot_info: &BootInfo) {
    // SAFETY: boot initialization; no scheduler, no other writer.
    unsafe {
        BOOT_MODULES = boot_info.modules;
    }

    // 1. Physical memory: bitmap frame allocator over usable regions.
    pmm::init(
        &boot_info.regions[..boot_info.region_count],
        kernel_phys_start(),
        kernel_phys_end(),
    );

    // 2. Virtual memory: fresh page tables, identity map removed.
    vmm::init();

    // 3. Kernel heap on top of the VMM + PMM.
    heap::init(HEAP_VIRT_BASE, HEAP_SIZE);

    crate::log::kinfo!(
        "memory: pmm + vmm + heap region at {:#x} ({} GiB address space) initialized",
        HEAP_VIRT_BASE,
        HEAP_SIZE >> 30
    );
}
