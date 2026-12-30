// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! physical memory management: bitmap frame allocator seeded from the multiboot2 memory map

use super::{MemRegion, RegionKind, MAX_MANAGED_PHYS};
use crate::sync::{OnceCell, Spinlock};

pub const FRAME_SIZE: usize = 4096;

struct FrameAllocator {
    bitmap: &'static mut [u8],
    total_frames: usize,
    used_frames: usize,
    hint: usize,
    /// frames below `total_frames` that are not ram, such as the pci hole under 4 GiB
    holes: usize,
}

impl FrameAllocator {
    fn test(&self, index: usize) -> bool {
        self.bitmap[index / 8] & (1 << (index % 8)) != 0
    }

    fn set(&mut self, index: usize) {
        self.bitmap[index / 8] |= 1 << (index % 8);
    }

    fn clear(&mut self, index: usize) {
        self.bitmap[index / 8] &= !(1 << (index % 8));
    }

    fn mark_range(&mut self, start: usize, size: usize) {
        let first = start / FRAME_SIZE;
        let last = (start + size + FRAME_SIZE - 1) / FRAME_SIZE;
        for i in first..last.min(self.total_frames) {
            if !self.test(i) {
                self.set(i);
                self.used_frames += 1;
            }
        }
    }

    /// Mark a range free again. Used to turn the bitmap from "everything reserved" into "everything
    fn free_range(&mut self, start: usize, size: usize) {
        let first = start / FRAME_SIZE;
        let last = (start + size + FRAME_SIZE - 1) / FRAME_SIZE;
        for i in first..last.min(self.total_frames) {
            if self.test(i) {
                self.clear(i);
                self.used_frames -= 1;
                if i < self.hint {
                    self.hint = i;
                }
            }
        }
    }

    fn alloc(&mut self) -> Option<usize> {
        for _ in 0..self.total_frames {
            let i = self.hint % self.total_frames;
            if !self.test(i) {
                self.set(i);
                self.used_frames += 1;
                self.hint = (i + 1) % self.total_frames;
                return Some(i * FRAME_SIZE);
            }
            self.hint += 1;
        }
        None
    }

    fn alloc_contiguous(&mut self, count: usize) -> Option<usize> {
        if count == 0 {
            return None;
        }
        let total = self.total_frames;
        if count > total {
            return None;
        }
        // one rotation-invariant pass over the bitmap, from the hint
        'search: for skip in 0..total {
            let base = (self.hint + skip) % total;
            if base + count > total {
                continue;
            }
            for k in 0..count {
                if self.test(base + k) {
                    continue 'search;
                }
            }
            for k in 0..count {
                self.set(base + k);
            }
            self.used_frames += count;
            self.hint = (base + count) % total.max(1);
            return Some(base * FRAME_SIZE);
        }
        None
    }

    /// Grow an existing contiguous block in place when the frames directly after it are still free.
    fn extend_contiguous(&mut self, base: usize, old_pages: usize, new_pages: usize) -> bool {
        if new_pages <= old_pages {
            return true;
        }
        if base % FRAME_SIZE != 0 {
            return false;
        }
        let start = base / FRAME_SIZE;
        if start + new_pages > self.total_frames {
            return false;
        }
        for k in old_pages..new_pages {
            if self.test(start + k) {
                return false;
            }
        }
        for k in old_pages..new_pages {
            self.set(start + k);
        }
        self.used_frames += new_pages - old_pages;
        self.hint = (start + new_pages) % self.total_frames.max(1);
        true
    }

    fn free(&mut self, phys: usize) {
        debug_assert_eq!(phys % FRAME_SIZE, 0, "unaligned frame free");
        if phys % FRAME_SIZE != 0 {
            crate::log::kerror!("pmm: dropping unaligned free of {:#x}", phys);
            return;
        }
        let index = phys / FRAME_SIZE;
        if index >= self.total_frames {
            crate::log::kerror!("pmm: dropping out-of-range free of {:#x}", phys);
            return;
        }
        // A double free would wrap `used_frames` and hand the same frame to two owners
        if !self.test(index) {
            crate::log::kerror!("pmm: refusing double free of frame {:#x}", phys);
            return;
        }
        self.clear(index);
        self.used_frames -= 1;
        // a freed frame is the most attractive place for the next search
        if index < self.hint {
            self.hint = index;
        }
    }
}

static PMM: OnceCell<Spinlock<FrameAllocator>> = OnceCell::new();

pub fn init(regions: &[MemRegion], kernel_start: usize, kernel_end: usize) {
    // clamp every usable region to what the physical map addresses
    let mut usable: [(u64, u64); 16] = [(0, 0); 16];
    let mut usable_count = 0usize;
    // The bitmap is indexed by absolute frame number
    let mut max_end = 0u64;

    for r in regions {
        if r.kind != RegionKind::Usable {
            continue;
        }
        let start = r.start.min(MAX_MANAGED_PHYS);
        let end = r.end().min(MAX_MANAGED_PHYS);
        if end <= start {
            continue;
        }
        if usable_count == usable.len() {
            break;
        }
        max_end = max_end.max(end);
        usable[usable_count] = (start, end);
        usable_count += 1;
    }

    let total_frames = (max_end.div_ceil(FRAME_SIZE as u64)) as usize;
    assert!(
        total_frames > 0,
        "no usable physical memory below the physmap window"
    );
    let bitmap_size = total_frames.div_ceil(8);

    // place the bitmap past the kernel image inside a usable region
    let mut bitmap_phys = None;
    let candidate = ((kernel_end + FRAME_SIZE - 1) / FRAME_SIZE * FRAME_SIZE) as u64;
    for &(start, end) in &usable[..usable_count] {
        if candidate >= start && candidate + bitmap_size as u64 <= end {
            bitmap_phys = Some(candidate as usize);
            break;
        }
    }
    if bitmap_phys.is_none() {
        panic!("pmm: no room for {} byte frame bitmap", bitmap_size);
    }
    let bitmap_phys = bitmap_phys.unwrap();

    // zero the bitmap and hand ownership to the global allocator
    let bitmap_slice = unsafe {
        let ptr = super::phys_to_virt(bitmap_phys) as *mut u8;
        core::ptr::write_bytes(ptr, 0, bitmap_size);
        core::slice::from_raw_parts_mut(ptr, bitmap_size)
    };

    let fa = FrameAllocator {
        bitmap: bitmap_slice,
        total_frames,
        // Start with every frame reserved, then free only the ranges firmware called Usable.
        used_frames: total_frames,
        hint: 0,
        holes: total_frames.saturating_sub(
            usable[..usable_count]
                .iter()
                .map(|&(start, end)| (end - start) as usize / FRAME_SIZE)
                .sum(),
        ),
    };

    if PMM.set(Spinlock::new(fa)).is_err() {
        panic!("pmm initialized twice");
    }

    {
        let mut guard = lock();
        guard.bitmap.fill(0xFF);
        for &(start, end) in &usable[..usable_count] {
            guard.free_range(start as usize, (end - start) as usize);
        }
    }

    // reserve the kernel image and the bitmap itself
    {
        let mut guard = lock();
        // first MiB: IVT/BDA/EBDA and loader remnants - never hand out
        guard.mark_range(0, 0x100000);
        guard.mark_range(kernel_start, kernel_end - kernel_start);
        guard.mark_range(bitmap_phys, bitmap_size);
        // the bootloader's multiboot2 modules: the root filesystem archive
        for module in super::boot_modules().iter().flatten() {
            guard.mark_range(module.start as usize, module.length as usize);
            crate::log::kdebug!(
                "pmm: reserved boot module [{:#x}..{:#x})",
                module.start,
                module.start + module.length
            );
        }
        crate::log::kdebug!(
            "pmm: {} frames ({} KiB), bitmap at phys {:#x}, kernel [{:#x}..{:#x})",
            guard.total_frames,
            guard.total_frames * FRAME_SIZE / 1024,
            bitmap_phys,
            kernel_start,
            kernel_end,
        );
    }
}

fn lock() -> crate::sync::SpinlockGuard<'static, FrameAllocator> {
    match PMM.get() {
        Some(l) => l.lock(),
        None => panic!("pmm used before initialization"),
    }
}

pub fn alloc_frame() -> Option<usize> {
    let mut a = lock();
    match a.alloc() {
        Some(f) => Some(f),
        None => {
            let (total, used) = (a.total_frames, a.used_frames);
            drop(a);
            crate::log::kwarn!("pmm: out of frames ({} of {} in use)", used, total);
            None
        }
    }
}

pub fn alloc_contiguous(count: usize) -> Option<usize> {
    lock().alloc_contiguous(count)
}

/// Extend an already-contiguous `old_pages` block at `base` to `new_pages`.
pub fn extend_contiguous(base: usize, old_pages: usize, new_pages: usize) -> bool {
    lock().extend_contiguous(base, old_pages, new_pages)
}

pub fn free_frame(phys: usize) {
    lock().free(phys);
}

/// Return a boot module's physical pages to the allocator once its contents
/// have been consumed. Only whole pages strictly inside the module are freed,
/// leaving any shared edge page reserved.
pub fn release_range(start: usize, size: usize) {
    if size == 0 {
        return;
    }
    let Some(end) = start.checked_add(size) else {
        return;
    };
    let first = start.div_ceil(FRAME_SIZE);
    let last = end / FRAME_SIZE;
    if last <= first {
        return;
    }
    lock().free_range(first * FRAME_SIZE, (last - first) * FRAME_SIZE);
}

pub fn stats() -> (usize, usize) {
    let g = lock();
    // holes sit permanently "used" in the bitmap; they are neither total nor used ram
    (g.total_frames - g.holes, g.used_frames.saturating_sub(g.holes))
}

pub fn alloc_dma_pages(pages: usize) -> Option<u64> {
    alloc_contiguous(pages).map(|p| p as u64)
}

pub fn free_dma_pages(phys: u64, pages: usize) {
    let start = phys as usize;
    for i in 0..pages {
        free_frame(start + i * FRAME_SIZE);
    }
}
