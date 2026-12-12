// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! kernel heap: first-fit linked-list allocator over GlobalAlloc.
//!
//! the heap's virtual region is mapped on demand: an alloc that finds no free
//! chunk maps another block through the VMM, whose frames come from the PMM.
//! unmapped address space is reserved only at the page-table level and costs
//! nothing until used, so the heap ceiling is the physical memory the PMM
//! manages, not a constant typed here.

use super::vmm;
use crate::sync::{OnceCell, Spinlock};
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::null_mut;

const HDR: usize = 32;
const OFF_SLOT: usize = 8;
const MIN_SPLIT: usize = 64;
// fresh heap memory is mapped in blocks of this size; a bigger request maps
// exactly what it needs instead
const MAP_BLOCK: usize = 2 * 1024 * 1024;

struct HeapAllocator {
    free_head: usize,
    // above mapped_end is reserved but not present — any access faults, so
    // every byte the allocator hands out is first brought under map_block
    mapped_end: usize,
    total_bytes: usize,
    used_bytes: usize,
}

// SAFETY: all state is confined behind the owning spinlock; raw pointers
// never escape critical sections
unsafe impl Send for HeapAllocator {}

#[inline]
unsafe fn chunk_total(addr: usize) -> usize {
    (addr as *const usize).read_volatile()
}

#[inline]
unsafe fn set_total(addr: usize, total: usize) {
    (addr as *mut usize).write_volatile(total);
}

#[inline]
unsafe fn next_of(addr: usize) -> usize {
    ((addr + 8) as *const usize).read_volatile()
}

#[inline]
unsafe fn set_next(addr: usize, next: usize) {
    ((addr + 8) as *mut usize).write_volatile(next);
}

impl HeapAllocator {
    const fn empty(virt: usize) -> Self {
        Self {
            free_head: 0,
            mapped_end: virt,
            total_bytes: 0,
            used_bytes: 0,
        }
    }

    unsafe fn grow(&mut self, base: usize, size: usize) {
        debug_assert_eq!(base % HDR, 0);
        debug_assert!(size >= HDR * 4);
        set_total(base, size);
        // The rest of the allocator assumes one ascending list.  New blocks
        // are mapped above the previous ones, so append after the tail
        // instead of prepending; prepending quietly broke coalescing.
        if self.free_head == 0 {
            set_next(base, 0);
            self.free_head = base;
        } else {
            let mut cur = self.free_head;
            while next_of(cur) != 0 && next_of(cur) < base {
                cur = next_of(cur);
            }
            set_next(base, next_of(cur));
            set_next(cur, base);
        }
        self.total_bytes += size;
    }

    unsafe fn alloc_layout(&mut self, layout: Layout) -> *mut u8 {
        let size = layout.size().max(1);
        let align = layout.align().max(HDR);

        loop {
            let mut prev: usize = 0;
            let mut cur = self.free_head;

            while cur != 0 {
                let body_start = cur + HDR;
                // place the user pointer aligned to `align`, leaving room for
                // the 8-byte back-offset slot directly in front of it
                let user = (body_start + OFF_SLOT + align - 1) & !(align - 1);
                let padding = user - body_start;
                let body = chunk_total(cur) - HDR;
                let required = padding + size;

                if body >= required {
                    let remainder = body - required;
                    if remainder >= HDR + MIN_SPLIT {
                        // split: the tail becomes its own free chunk
                        let tail = user + size;
                        set_total(tail, remainder);
                        set_next(tail, next_of(cur));
                        set_next(cur, tail);
                        set_total(cur, HDR + padding + size);
                    }
                    // unlink
                    if prev == 0 {
                        self.free_head = next_of(cur);
                    } else {
                        set_next(prev, next_of(cur));
                    }
                    ((user - OFF_SLOT) as *mut usize).write_volatile(user - cur);
                    self.used_bytes += chunk_total(cur);
                    return user as *mut u8;
                }

                prev = cur;
                cur = next_of(cur);
            }

            // no chunk fits: map another block; if the region itself is
            // exhausted, fail the way every GlobalAlloc reports OOM
            if !self.map_block(size, align) {
                return null_mut();
            }
            // rescan from the head; first-fit over the address-ordered list
            // is the rule everywhere
        }
    }

    // map another block of the heap region into [.. mapped_end). `size` and
    // `align` are the pending request; the block always carries a header,
    // the worst-case padding, and a splittable tail for it
    unsafe fn map_block(&mut self, size: usize, align: usize) -> bool {
        let gran = align.max(MAP_BLOCK);
        let region_end = super::HEAP_VIRT_BASE + super::HEAP_SIZE;
        let base = (self.mapped_end + gran - 1) & !(gran - 1);
        if base < self.mapped_end || base >= region_end {
            return false;
        }
        let span = (size + align + 2 * HDR + MIN_SPLIT + gran - 1) & !(gran - 1);
        if span > region_end - base {
            return false;
        }
        if !vmm::map_range(base, span, vmm::WRITABLE | vmm::NO_EXECUTE) {
            return false;
        }
        self.grow(base, span);
        self.mapped_end = base + span;
        true
    }

    unsafe fn dealloc_layout(&mut self, ptr: *mut u8) {
        let p = ptr as usize;
        if p == 0 {
            return;
        }
        let base = super::HEAP_VIRT_BASE;
        if !(base..base + super::HEAP_SIZE).contains(&p) {
            crate::log::kemerg!(
                "heap: bad free {:#x} (heap {:#x}..{:#x})",
                p,
                base,
                base + super::HEAP_SIZE
            );
            loop {
                core::arch::asm!("cli; hlt");
            }
        }
        let user_off = ((p - OFF_SLOT) as *const usize).read_volatile();
        let chunk = p - user_off;
        let total = chunk_total(chunk);
        self.used_bytes = self.used_bytes.saturating_sub(total);

        // address-ordered insertion
        if self.free_head == 0 || self.free_head > chunk {
            set_next(chunk, self.free_head);
            self.free_head = chunk;
        } else {
            let mut cur = self.free_head;
            while next_of(cur) != 0 && next_of(cur) < chunk {
                cur = next_of(cur);
            }
            set_next(chunk, next_of(cur));
            set_next(cur, chunk);
        }

        // coalesce with successor, then predecessor
        let succ = next_of(chunk);
        if succ != 0 && chunk + total == succ {
            set_total(chunk, total + chunk_total(succ));
            set_next(chunk, next_of(succ));
        }
        let head = self.free_head;
        if head != chunk && head + chunk_total(head) == chunk {
            set_total(head, chunk_total(head) + chunk_total(chunk));
            set_next(head, next_of(chunk));
        }
    }
}

pub struct KernelHeap {
    inner: OnceCell<Spinlock<HeapAllocator>>,
}

impl KernelHeap {
    pub(crate) const fn new() -> Self {
        Self {
            inner: OnceCell::new(),
        }
    }

    fn lock(&self) -> crate::sync::SpinlockGuard<'_, HeapAllocator> {
        match self.inner.get() {
            Some(l) => l.lock(),
            None => panic!("heap used before heap::init"),
        }
    }
}

unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.lock().alloc_layout(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        self.lock().dealloc_layout(ptr)
    }
}

#[global_allocator]
static KERNEL_HEAP: KernelHeap = KernelHeap::new();

pub fn init(virt: usize, size: usize) {
    if KERNEL_HEAP
        .inner
        .set(Spinlock::new(HeapAllocator::empty(virt)))
        .is_err()
    {
        panic!("heap initialized twice");
    }
    crate::log::kdebug!(
        "heap: region {:#x}..{:#x} ({} MiB address space), mapped on demand",
        virt,
        virt + size,
        size >> 20
    );
}
