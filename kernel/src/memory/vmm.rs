// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! virtual memory manager: x86-64 four-level page tables.

use super::pmm;
use crate::sync::{OnceCell, Spinlock};

pub const PRESENT: u64 = 1 << 0;
pub const WRITABLE: u64 = 1 << 1;
pub const USER_ACCESSIBLE: u64 = 1 << 2;
pub const HUGE_PAGE: u64 = 1 << 7;
pub const NO_EXECUTE: u64 = 1 << 63;
pub const CACHE_DISABLE: u64 = 1 << 4;
pub const WRITE_THROUGH: u64 = 1 << 3;
/// Software bit in a leaf PTE: the page is shared read-only after fork and a write must copy it.
pub const COW: u64 = 1 << 9;

#[repr(C, align(4096))]
#[derive(Clone, Copy)]
struct Table([u64; 512]);

impl Table {
    fn zeroed() -> Self {
        Table([0; 512])
    }
}

pub struct AddressSpace {
    root_phys: usize,
}

impl AddressSpace {
    pub fn new() -> Self {
        let root_phys = pmm::alloc_frame().expect("pmm exhausted for PML4");
        let root = unsafe { &mut *(super::phys_to_virt(root_phys) as *mut Table) };
        *root = Table::zeroed();
        Self { root_phys }
    }

    pub fn from_root(root_phys: usize) -> Self {
        Self { root_phys }
    }

    pub fn current_user_aspace_phys(virt: usize) -> Option<usize> {
        let root = crate::task::sched::current_as_root()?;
        AddressSpace::from_root(root).translate(virt).map(|(p, _)| p)
    }

    pub fn clone_kernel_half(&mut self, src_root_phys: usize) {
        let src = unsafe { &*(super::phys_to_virt(src_root_phys) as *const Table) };
        let dst = unsafe { &mut *(super::phys_to_virt(self.root_phys) as *mut Table) };
        for i in 256..512 {
            dst.0[i] = src.0[i];
        }
    }

    pub fn switch_to(&self) {
        unsafe {
            core::arch::asm!(
                "mov cr3, {}",
                in(reg) self.root_phys,
                options(nomem, nostack)
            );
        }
    }

    pub fn root(&self) -> usize {
        self.root_phys
    }

    fn table_at(entry: u64) -> &'static mut Table {
        let phys = (entry & 0x000F_FFFF_FFFF_F000) as usize;
        unsafe { &mut *(super::phys_to_virt(phys) as *mut Table) }
    }

    pub unsafe fn remap_page(&mut self, virt: usize, phys: usize, flags: u64) {
        debug_assert_eq!(virt & 0xFFF, 0);
        debug_assert_eq!(phys & 0xFFF, 0);

        let pt = match self.leaf_mut(virt) {
            // SAFETY: CPL 0, and the address space is the caller's own
            Some(pt) => pt,
            // not mapped
            None => return,
        };
        let index = (virt >> 12) & 0x1FF;
        let entry = (phys as u64 & 0x000F_FFFF_FFFF_F000)
            | PRESENT
            | (if flags & WRITABLE != 0 { WRITABLE } else { 0 })
            | (if flags & USER_ACCESSIBLE != 0 { USER_ACCESSIBLE } else { 0 })
            | (if flags & NO_EXECUTE != 0 { NO_EXECUTE } else { 0 })
            | (flags & COW);
        pt.0[index] = entry;
    }

    unsafe fn leaf_mut(&mut self, virt: usize) -> Option<&mut Table> {
        let pml4_index = (virt >> 39) & 0x1FF;
        let pdpt_index = (virt >> 30) & 0x1FF;
        let pd_index = (virt >> 21) & 0x1FF;

        let pml4 = &mut *(super::phys_to_virt(self.root_phys) as *mut Table);
        if pml4.0[pml4_index] & PRESENT == 0 {
            return None;
        }
        let pdpt = &mut *(super::phys_to_virt((pml4.0[pml4_index] & 0x000F_FFFF_FFFF_F000) as usize) as *mut Table);
        if pdpt.0[pdpt_index] & PRESENT == 0 {
            return None;
        }
        let pd = &mut *(super::phys_to_virt((pdpt.0[pdpt_index] & 0x000F_FFFF_FFFF_F000) as usize) as *mut Table);
        if pd.0[pd_index] & PRESENT == 0 {
            return None;
        }
        let pt_phys = (pd.0[pd_index] & 0x000F_FFFF_FFFF_F000) as usize;
        if pt_phys == 0 {
            return None;
        }
        Some(&mut *(super::phys_to_virt(pt_phys) as *mut Table))
    }

    /// map one page, reporting failure instead of panicking.
    pub unsafe fn try_map_page(&mut self, virt: usize, phys: usize, flags: u64) -> bool {
        debug_assert_eq!(virt & 0xFFF, 0);
        debug_assert_eq!(phys & 0xFFF, 0);

        let pml4_index = (virt >> 39) & 0x1FF;
        let pdpt_index = (virt >> 30) & 0x1FF;
        let pd_index = (virt >> 21) & 0x1FF;
        let pt_index = (virt >> 12) & 0x1FF;

        let pml4 = &mut *(super::phys_to_virt(self.root_phys) as *mut Table);
        // intermediate descriptors must carry the user bit too
        let mid = PRESENT | WRITABLE | if flags & USER_ACCESSIBLE != 0 { USER_ACCESSIBLE } else { 0 };
        if pml4.0[pml4_index] & PRESENT == 0 {
            let Some(f) = pmm::alloc_frame() else {
                return false;
            };
            *Self::table_at_mut(f) = Table::zeroed();
            pml4.0[pml4_index] = (f as u64) | mid;
        }
        let pdpt = Self::table_at(pml4.0[pml4_index]);
        if pdpt.0[pdpt_index] & PRESENT == 0 {
            let Some(f) = pmm::alloc_frame() else {
                return false;
            };
            *Self::table_at_mut(f) = Table::zeroed();
            pdpt.0[pdpt_index] = (f as u64) | mid;
        }
        let pd = Self::table_at(pdpt.0[pdpt_index]);
        if pd.0[pd_index] & PRESENT == 0 {
            let Some(f) = pmm::alloc_frame() else {
                return false;
            };
            *Self::table_at_mut(f) = Table::zeroed();
            pd.0[pd_index] = (f as u64) | mid;
        }
        let pt = Self::table_at(pd.0[pd_index]);
        if pt.0[pt_index] & PRESENT != 0 {
            return false;
        }
        // the leaf entry reflects the caller's flags: NX honoured only when
        pt.0[pt_index] = (phys as u64) | flags | PRESENT;
        true
    }

    pub unsafe fn map_page(&mut self, virt: usize, phys: usize, flags: u64) {
        if !self.try_map_page(virt, phys, flags) {
            panic!("vmm: cannot map {:#x} (already mapped or out of frames)", virt);
        }
    }

    fn table_at_mut(phys: usize) -> &'static mut Table {
        unsafe { &mut *(super::phys_to_virt(phys) as *mut Table) }
    }

    pub unsafe fn unmap_page(&mut self, virt: usize) -> Option<usize> {
        let pml4_index = (virt >> 39) & 0x1FF;
        let pdpt_index = (virt >> 30) & 0x1FF;
        let pd_index = (virt >> 21) & 0x1FF;
        let pt_index = (virt >> 12) & 0x1FF;

        let pml4 = unsafe { &mut *(super::phys_to_virt(self.root_phys) as *mut Table) };
        let pdpt = if pml4.0[pml4_index] & PRESENT != 0 {
            Some(Self::table_at(pml4.0[pml4_index]))
        } else {
            None
        };
        let pd = match pdpt {
            Some(p) if p.0[pdpt_index] & PRESENT != 0 => Some(Self::table_at(p.0[pdpt_index])),
            _ => None,
        };
        let pt = match pd {
            Some(p) if p.0[pd_index] & PRESENT != 0 => Some(Self::table_at(p.0[pd_index])),
            _ => None,
        };
        match pt {
            Some(p) if p.0[pt_index] & PRESENT != 0 => {
                let phys = (p.0[pt_index] & 0xF_FFFF_FFFF_F000) as usize;
                p.0[pt_index] = 0;
                Some(phys)
            }
            _ => None,
        }
    }

    pub unsafe fn map_contiguous(
        &mut self,
        virt: usize,
        phys: usize,
        frames: usize,
        flags: u64,
    ) {
        for i in 0..frames {
            self.map_page(virt + i * pmm::FRAME_SIZE, phys + i * pmm::FRAME_SIZE, flags);
        }
    }

    pub fn translate(&self, virt: usize) -> Option<(usize, u64)> {
        let pml4 = unsafe { &*(super::phys_to_virt(self.root_phys) as *const Table) };
        let e = pml4.0[(virt >> 39) & 0x1FF];
        if e & PRESENT == 0 {
            return None;
        }
        let pdpt = Self::table_at(e);
        let e = pdpt.0[(virt >> 30) & 0x1FF];
        if e & PRESENT == 0 {
            return None;
        }
        if e & HUGE_PAGE != 0 {
            // physical address bits only
            return Some(((e as usize & 0x000F_FFFF_C000_0000) | (virt & 0x3FFF_FFFF), e));
        }
        let pd = Self::table_at(e);
        let e = pd.0[(virt >> 21) & 0x1FF];
        if e & PRESENT == 0 {
            return None;
        }
        if e & HUGE_PAGE != 0 {
            return Some(((e as usize & 0x000F_FFFF_FFE0_0000) | (virt & 0x1F_FFFF), e));
        }
        let pt = Self::table_at(e);
        let e = pt.0[(virt >> 12) & 0x1FF];
        if e & PRESENT == 0 {
            return None;
        }
        Some(((e as usize & 0xF_FFFF_FFFF_F000) | (virt & 0xFFF), e))
    }

    pub fn translate_pt(&self, virt: usize) -> Option<u64> {
        let pml4 = unsafe { &*(super::phys_to_virt(self.root_phys) as *const Table) };
        let e = pml4.0[(virt >> 39) & 0x1FF];
        if e & PRESENT == 0 {
            return None;
        }
        let pdpt = Self::table_at(e);
        let e = pdpt.0[(virt >> 30) & 0x1FF];
        if e & PRESENT == 0 {
            return None;
        }
        let pd = Self::table_at(e);
        let e = pd.0[(virt >> 21) & 0x1FF];
        if e & PRESENT == 0 {
            return None;
        }
        Some(e)
    }

    pub fn translate_pd(&self, virt: usize) -> Option<u64> {
        let pml4 = unsafe { &*(super::phys_to_virt(self.root_phys) as *const Table) };
        let e = pml4.0[(virt >> 39) & 0x1FF];
        if e & PRESENT == 0 {
            return None;
        }
        let pdpt = Self::table_at(e);
        let e = pdpt.0[(virt >> 30) & 0x1FF];
        if e & PRESENT == 0 {
            return None;
        }
        Some(e)
    }

    pub fn translate_pdpt(&self, virt: usize) -> Option<u64> {
        let pml4 = unsafe { &*(super::phys_to_virt(self.root_phys) as *const Table) };
        let e = pml4.0[(virt >> 39) & 0x1FF];
        if e & PRESENT == 0 {
            return None;
        }
        Some(e)
    }

    pub fn for_each_user_leaf(&self, f: &mut dyn FnMut(usize, usize, u64)) {
        let pml4 = unsafe { &*(super::phys_to_virt(self.root_phys) as *const Table) };
        for (i, &pml4e) in pml4.0[..256].iter().enumerate() {
            if pml4e & PRESENT == 0 {
                continue;
            }
            let pdpt = Self::table_at(pml4e);
            for (j, &e2) in pdpt.0.iter().enumerate() {
                if e2 & PRESENT == 0 {
                    continue;
                }
                let gb_base = (i << 39) | (j << 30);
                if e2 & HUGE_PAGE != 0 {
                    // 1 GiB page: split into 4 KiB frames
                    let phys_base = (e2 as usize) & 0x000F_FFFF_C000_0000;
                    let flags = e2 & (0xFFF | (1 << 63));
                    for k in 0..(1 << 18) {
                        f(gb_base + k * pmm::FRAME_SIZE, phys_base + k * pmm::FRAME_SIZE, flags);
                    }
                    continue;
                }
                let pd = Self::table_at(e2);
                for (k, &e3) in pd.0.iter().enumerate() {
                    if e3 & PRESENT == 0 {
                        continue;
                    }
                    let mb_base = gb_base | (k << 21);
                    if e3 & HUGE_PAGE != 0 {
                        // 2 MiB page: split into 4 KiB frames
                        let phys_base = (e3 as usize) & 0x000F_FFFF_FFE0_0000;
                        let flags = e3 & (0xFFF | (1 << 63));
                        for m in 0..512 {
                            f(
                                mb_base + m * pmm::FRAME_SIZE,
                                phys_base + m * pmm::FRAME_SIZE,
                                flags,
                            );
                        }
                        continue;
                    }
                    let pt = Self::table_at(e3);
                    for (m, &e4) in pt.0.iter().enumerate() {
                        if e4 & PRESENT == 0 {
                            continue;
                        }
                        f(
                            mb_base + m * pmm::FRAME_SIZE,
                            (e4 as usize) & 0x000F_FFFF_FFFF_F000,
                            e4 & (0xFFF | (1 << 63)),
                        );
                    }
                }
            }
        }
    }

    /// Visit only the present user leaves in `[start, end)`, skipping the rest
    /// of the address space. This keeps per-range unmap/query paths O(range).
    pub fn for_each_user_leaf_in(
        &self,
        start: usize,
        end: usize,
        f: &mut dyn FnMut(usize, usize, u64),
    ) {
        const USER_END: usize = 1 << 47;
        let end = end.min(USER_END);
        if start >= end {
            return;
        }
        let pml4 = unsafe { &*(super::phys_to_virt(self.root_phys) as *const Table) };
        for (i, &pml4e) in pml4.0[..256].iter().enumerate() {
            if pml4e & PRESENT == 0 {
                continue;
            }
            let gb_pml4_base = i << 39;
            if gb_pml4_base + (1 << 39) <= start || gb_pml4_base >= end {
                continue;
            }
            let pdpt = Self::table_at(pml4e);
            for (j, &e2) in pdpt.0.iter().enumerate() {
                if e2 & PRESENT == 0 {
                    continue;
                }
                let gb_base = gb_pml4_base | (j << 30);
                if gb_base + (1 << 30) <= start || gb_base >= end {
                    continue;
                }
                if e2 & HUGE_PAGE != 0 {
                    let phys_base = (e2 as usize) & 0x000F_FFFF_C000_0000;
                    let flags = e2 & (0xFFF | (1 << 63));
                    let lo = start.max(gb_base);
                    let hi = end.min(gb_base + (1 << 30));
                    if lo >= hi {
                        continue;
                    }
                    let first = (lo - gb_base) / pmm::FRAME_SIZE;
                    let last = ((hi - gb_base) + pmm::FRAME_SIZE - 1) / pmm::FRAME_SIZE;
                    for k in first..last.min(1 << 18) {
                        f(
                            gb_base + k * pmm::FRAME_SIZE,
                            phys_base + k * pmm::FRAME_SIZE,
                            flags,
                        );
                    }
                    continue;
                }
                let pd = Self::table_at(e2);
                for (k, &e3) in pd.0.iter().enumerate() {
                    if e3 & PRESENT == 0 {
                        continue;
                    }
                    let mb_base = gb_base | (k << 21);
                    if mb_base + (1 << 21) <= start || mb_base >= end {
                        continue;
                    }
                    if e3 & HUGE_PAGE != 0 {
                        let phys_base = (e3 as usize) & 0x000F_FFFF_FFE0_0000;
                        let flags = e3 & (0xFFF | (1 << 63));
                        let lo = start.max(mb_base);
                        let hi = end.min(mb_base + (1 << 21));
                        if lo >= hi {
                            continue;
                        }
                        let first = (lo - mb_base) / pmm::FRAME_SIZE;
                        let last = ((hi - mb_base) + pmm::FRAME_SIZE - 1) / pmm::FRAME_SIZE;
                        for m in first..last.min(512) {
                            f(
                                mb_base + m * pmm::FRAME_SIZE,
                                phys_base + m * pmm::FRAME_SIZE,
                                flags,
                            );
                        }
                        continue;
                    }
                    let pt = Self::table_at(e3);
                    let lo = start.max(mb_base);
                    let hi = end.min(mb_base + (1 << 21));
                    if lo >= hi {
                        continue;
                    }
                    let first = (lo - mb_base) / pmm::FRAME_SIZE;
                    let last = ((hi - mb_base) + pmm::FRAME_SIZE - 1) / pmm::FRAME_SIZE;
                    for m in first..last.min(512) {
                        let e4 = pt.0[m];
                        if e4 & PRESENT == 0 {
                            continue;
                        }
                        f(
                            mb_base + m * pmm::FRAME_SIZE,
                            (e4 as usize) & 0x000F_FFFF_FFFF_F000,
                            e4 & (0xFFF | (1 << 63)),
                        );
                    }
                }
            }
        }
    }

    pub fn for_each_user_table(&self, f: &mut dyn FnMut(usize)) {
        let pml4 = unsafe { &*(super::phys_to_virt(self.root_phys) as *const Table) };
        for (i, &pml4e) in pml4.0[..256].iter().enumerate() {
            if pml4e & PRESENT == 0 {
                continue;
            }
            let pdpt_phys = (pml4e as usize) & 0x000F_FFFF_FFFF_F000;
            let pdpt = Self::table_at(pml4e);
            for &e2 in pdpt.0.iter() {
                if e2 & PRESENT == 0 {
                    continue;
                }
                if e2 & HUGE_PAGE != 0 {
                    continue; // 1 GiB leaf, no shadow table
                }
                let pd_phys = (e2 as usize) & 0x000F_FFFF_FFFF_F000;
                let pd = Self::table_at(e2);
                for &e3 in pd.0.iter() {
                    if e3 & PRESENT == 0 {
                        continue;
                    }
                    if e3 & HUGE_PAGE != 0 {
                        continue; // 2 MiB leaf, no shadow table
                    }
                    f((e3 as usize) & 0x000F_FFFF_FFFF_F000);
                }
                f(pd_phys);
            }
            f(pdpt_phys);
        }
        f(self.root_phys);
    }

    pub fn for_each_user_table_keep_root(&self, f: &mut dyn FnMut(usize)) {
        let pml4 = unsafe { &*(super::phys_to_virt(self.root_phys) as *const Table) };
        for &pml4e in pml4.0[..256].iter() {
            if pml4e & PRESENT == 0 {
                continue;
            }
            let pdpt_phys = (pml4e as usize) & 0x000F_FFFF_FFFF_F000;
            let pdpt = Self::table_at(pml4e);
            for &e2 in pdpt.0.iter() {
                if e2 & PRESENT == 0 {
                    continue;
                }
                if e2 & HUGE_PAGE != 0 {
                    continue;
                }
                let pd_phys = (e2 as usize) & 0x000F_FFFF_FFFF_F000;
                let pd = Self::table_at(e2);
                for &e3 in pd.0.iter() {
                    if e3 & PRESENT == 0 {
                        continue;
                    }
                    if e3 & HUGE_PAGE != 0 {
                        continue;
                    }
                    f((e3 as usize) & 0x000F_FFFF_FFFF_F000);
                }
                f(pd_phys);
            }
            f(pdpt_phys);
        }
    }
}

static ACTIVE_SPACE: OnceCell<Spinlock<AddressSpace>> = OnceCell::new();

fn current_cr3() -> usize {
    let v: usize;
    unsafe {
        core::arch::asm!("mov {}, cr3", out(reg) v, options(nomem, nostack));
    }
    v
}

fn enable_nxe_bit() {
    const MSR_EFER: u32 = 0xC000_0080;
    const EFER_NXE: u64 = 1 << 11;
    unsafe {
        let lo: u32;
        let hi: u32;
        core::arch::asm!(
            "rdmsr",
            in("ecx") MSR_EFER,
            out("eax") lo,
            out("edx") hi,
            options(nostack)
        );
        let value = (((hi as u64) << 32) | lo as u64) | EFER_NXE;
        core::arch::asm!(
            "wrmsr",
            in("ecx") MSR_EFER,
            in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(nostack)
        );
    }
}

pub fn init() {
    enable_nxe_bit();

    let boot_cr3 = current_cr3();

    let mut space = AddressSpace::new();
    space.clone_kernel_half(boot_cr3);

    crate::log::kdebug!(
        "vmm: switching cr3 {:#x} -> {:#x} (identity map removed)",
        boot_cr3,
        space.root()
    );

    if ACTIVE_SPACE.set(Spinlock::new(space)).is_err() {
        panic!("vmm initialized twice");
    }
    ACTIVE_SPACE.get().unwrap().lock().switch_to();
}

/// Map `size` bytes at `virt`
pub fn map_range(virt: usize, size: usize, flags: u64) -> bool {
    let mut guard = match ACTIVE_SPACE.get() {
        Some(l) => l.lock(),
        None => panic!("vmm used before initialization"),
    };
    let pages = size.div_ceil(pmm::FRAME_SIZE);
    let mut mapped = 0usize;
    for i in 0..pages {
        let Some(frame) = pmm::alloc_frame() else {
            break;
        };
        // SAFETY: range reserved exclusively by the caller
        if unsafe { guard.try_map_page(virt + i * pmm::FRAME_SIZE, frame, flags) } {
            mapped += 1;
        } else {
            pmm::free_frame(frame);
            break;
        }
    }
    if mapped != pages {
        for i in 0..mapped {
            // SAFETY: these leaves were installed by this call.
            if let Some(frame) = unsafe { guard.unmap_page(virt + i * pmm::FRAME_SIZE) } {
                pmm::free_frame(frame);
            }
        }
        return false;
    }
    true
}

pub fn map_physical(virt: usize, phys: usize, frames: usize, flags: u64) {
    let mut guard = match ACTIVE_SPACE.get() {
        Some(l) => l.lock(),
        None => panic!("vmm used before initialization"),
    };
    // SAFETY: caller guarantees the range is unmapped and the physical pages are valid
    unsafe {
        guard.map_contiguous(virt, phys, frames, flags);
    }
}

pub fn translate(virt: usize) -> Option<(usize, u64)> {
    ACTIVE_SPACE.get()?.lock().translate(virt)
}

pub fn translate_current(virt: usize) -> Option<(usize, u64)> {
    AddressSpace::from_root(current_cr3()).translate(virt)
}

pub fn kernel_root() -> usize {
    ACTIVE_SPACE.get().expect("vmm not initialized").lock().root()
}

pub fn invlpg(va: usize) {
    unsafe {
        core::arch::asm!("invlpg [{0}]", in(reg) va, options(nomem, nostack));
    }
}
