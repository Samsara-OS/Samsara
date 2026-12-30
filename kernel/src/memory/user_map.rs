// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! user-space memory grants.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

// mprotect(2) protection bits
const PROT_NONE: u32 = 0;
const PROT_READ: u32 = 1;
const PROT_WRITE: u32 = 2;
const PROT_EXEC: u32 = 4;

// x86-64 page-fault error-code bits
const PF_PRESENT: u64 = 1 << 0;
const PF_WRITE: u64 = 1 << 1;
const PF_USER: u64 = 1 << 2;
const PF_INSTR: u64 = 1 << 4;

use super::{pmm, phys_to_virt, vmm};
use crate::sync::Spinlock;

use pmm::FRAME_SIZE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantKind {
    Anon,
    /// hardware device MMIO exposed through a kernel-registered range
    Device,
    Dma,
    Shared,
}

#[derive(Debug, Clone, Copy)]
pub struct Mapping {
    kind: GrantKind,
    /// Physical base for grants whose backing is a contiguous or aliased range
    phys_base: usize,
    frames: usize,
    /// address-space root that established this grant (lets `SHM_DESTROY` find it)
    owner: u64,
    handle: u64,
    /// mmap-style protection bits
    prot: u32,
    /// the range is reserved but its anonymous pages are populated on fault.
    lazy: bool,
    /// backing file of a lazy private mapping: `(FILES index, file offset - va)`, wrapping,
    /// so that splitting a grant needs no adjustment. `None` means zero pages.
    file: Option<(usize, u64)>,
}

/// vnodes behind lazy file mappings, one entry per distinct file, kept for good.
static FILES: Spinlock<Vec<crate::vfs::VnodeRef>> = Spinlock::new(Vec::new());

/// Whether this mapping keeps a shared-memory region alive across descriptor close.
fn holds_region_ref(m: &Mapping) -> bool {
    m.kind == GrantKind::Shared || (m.kind == GrantKind::Anon && m.file.is_some() && m.handle != 0)
}

/// Privately map a file at `va`, reading each page on first touch.
pub fn map_file_lazy(
    frames: usize,
    va: usize,
    prot: u32,
    node: crate::vfs::VnodeRef,
    offset: u64,
) -> Result<usize, i64> {
    let region_handle = node.shared_handle();
    map_anon_at_lazy_prot(frames, va, prot)?;
    let id = {
        let mut files = FILES.lock();
        match files.iter().position(|f| alloc::sync::Arc::ptr_eq(f, &node)) {
            Some(id) => id,
            None => {
                files.push(node);
                files.len() - 1
            }
        }
    };
    let mut retain = None;
    if let Some(m) = MAPPINGS.lock().get_mut(&(cur_id(), va)) {
        m.file = Some((id, offset.wrapping_sub(va as u64)));
        if let Some(handle) = region_handle {
            // a private lazy mapping still reads the backing file after the descriptor closes
            m.handle = handle;
            retain = Some(handle);
        }
    }
    if let Some(handle) = retain {
        shm_retain(handle);
    }
    Ok(va)
}

/// Reserve zero-filled lazy pages in an address space that is still being built.
pub fn reserve_lazy_in(owner: u64, va: usize, frames: usize) {
    record_full(va, 0, frames, GrantKind::Anon, owner, 0, PROT_READ | PROT_WRITE, true, None);
}

fn cur_id() -> u64 {
    // Grants belong to the address space, not to one thread of it.
    crate::task::sched::current_as_root()
        .map(|root| root as u64)
        .unwrap_or(0)
}

static NEXT_ANON_VA: AtomicUsize = AtomicUsize::new(0x0000_4000_0000);

/// Grants are keyed by `(address-space root, virtual address)`.
static MAPPINGS: Spinlock<BTreeMap<(u64, usize), Mapping>> = Spinlock::new(BTreeMap::new());

const FILE_NAME_MAX: usize = 96;

/// A file- or image-backed range, used to attribute faulting instructions to a
/// file and offset in crash diagnostics. Kept separate from anonymous grants so
/// the grant accounting stays unchanged.
#[derive(Clone, Copy)]
struct FileRegion {
    owner: u64,
    start: usize,
    end: usize,
    /// file offset of `start`
    file_offset: u64,
    name_len: u8,
    name: [u8; FILE_NAME_MAX],
}

static FILE_REGIONS: Spinlock<BTreeMap<(u64, usize), FileRegion>> =
    Spinlock::new(BTreeMap::new());

/// Record a mapped file/image segment for crash attribution.
pub fn record_file_region(
    owner: usize,
    start: usize,
    end: usize,
    file_offset: u64,
    name: &str,
) {
    if start >= end {
        return;
    }
    let mut region = FileRegion {
        owner: owner as u64,
        start,
        end,
        file_offset,
        name_len: 0,
        name: [0; FILE_NAME_MAX],
    };
    let bytes = name.as_bytes();
    let n = bytes.len().min(FILE_NAME_MAX);
    region.name[..n].copy_from_slice(&bytes[..n]);
    region.name_len = n as u8;
    FILE_REGIONS.lock().insert((region.owner, region.start), region);
}

fn trim_file_regions(owner: u64, va: usize, end: usize) {
    let mut g = FILE_REGIONS.lock();
    let mut keys = Vec::new();
    if let Some((&(o, s), r)) = g.range(..(owner, va)).next_back() {
        if o == owner && r.end > va {
            keys.push((o, s));
        }
    }
    for (&key, _) in g.range((owner, va)..(owner, end)) {
        keys.push(key);
    }
    for key in keys {
        let Some(r) = g.remove(&key) else {
            continue;
        };
        if r.start < va {
            let mut left = r;
            left.end = va;
            g.insert((owner, left.start), left);
        }
        if r.end > end {
            let mut right = r;
            right.start = end;
            right.file_offset = r.file_offset + (end - r.start) as u64;
            g.insert((owner, right.start), right);
        }
    }
}

fn clone_file_regions(parent: u64, child: u64) {
    let mut g = FILE_REGIONS.lock();
    let copied: Vec<FileRegion> = g
        .range((parent, 0)..=(parent, usize::MAX))
        .map(|(_, r)| *r)
        .collect();
    for mut r in copied {
        r.owner = child;
        g.insert((child, r.start), r);
    }
}

fn clear_file_regions(owner: u64) {
    let mut g = FILE_REGIONS.lock();
    let keys: Vec<(u64, usize)> = g
        .range((owner, 0)..=(owner, usize::MAX))
        .map(|(&key, _)| key)
        .collect();
    for key in keys {
        g.remove(&key);
    }
}

/// Human-readable attribution of a user virtual address for fault logging.
pub fn maps_text(root: usize) -> alloc::string::String {
    use core::fmt::Write;
    let owner = root as u64;
    // start -> (end, permissions, file offset, name), in address order as readers expect
    let mut all: BTreeMap<usize, (usize, &str, u64, alloc::string::String)> = BTreeMap::new();
    {
        let g = MAPPINGS.lock();
        for (&(o, start), m) in g.iter() {
            if o == owner {
                let end = start + m.frames * FRAME_SIZE;
                all.insert(start, (end, "rw-p", 0, alloc::string::String::new()));
            }
        }
    }
    {
        let g = FILE_REGIONS.lock();
        for (_, r) in g.range((owner, 0)..=(owner, usize::MAX)) {
            let name = core::str::from_utf8(&r.name[..r.name_len as usize]).unwrap_or("?");
            all.insert(r.start, (r.end, "r-xp", r.file_offset, name.into()));
        }
    }
    let stack = crate::user::USER_STACK_END - crate::user::USER_STACK_SIZE;
    all.insert(stack, (crate::user::USER_STACK_END, "rw-p", 0, "[stack]".into()));
    let mut out = alloc::string::String::new();
    let mut floor = 0;
    for (start, (end, perms, offset, name)) in all {
        // a file mapped inside a larger reservation splits it, so entries never overlap
        let start = start.max(floor);
        if start < end {
            let _ = writeln!(out, "{start:x}-{end:x} {perms} {offset:08x} 00:00 0 {name}");
            floor = end;
        }
    }
    out
}

pub fn describe_va(va: usize) -> alloc::string::String {
    let Some(root) = crate::task::sched::current_as_root() else {
        return alloc::format!("va={:#x} (no address space)", va);
    };
    let owner = root as u64;
    {
        let g = FILE_REGIONS.lock();
        if let Some((_, r)) = g.range(..=(owner, va)).next_back() {
            if r.owner == owner && r.start <= va && va < r.end {
                let name = core::str::from_utf8(&r.name[..r.name_len as usize]).unwrap_or("?");
                let offset = r.file_offset + (va - r.start) as u64;
                return alloc::format!(
                    "file={}+{:#x} ({:#x}-{:#x})",
                    name,
                    offset,
                    r.start,
                    r.end
                );
            }
        }
    }
    {
        let g = MAPPINGS.lock();
        if let Some((start, m)) = lookup_containing_locked(&g, owner, va) {
            let kind = match m.kind {
                GrantKind::Anon => "anon",
                GrantKind::Device => "device",
                GrantKind::Dma => "dma",
                GrantKind::Shared => "shared",
            };
            return alloc::format!(
                "{} {:#x}-{:#x}",
                kind,
                start,
                start + m.frames * FRAME_SIZE
            );
        }
    }
    if va >= crate::user::USER_STACK_END - crate::user::USER_STACK_SIZE
        && va < crate::user::USER_STACK_END
    {
        return alloc::format!(
            "stack {:#x}-{:#x}",
            crate::user::USER_STACK_END - crate::user::USER_STACK_SIZE,
            crate::user::USER_STACK_END
        );
    }
    alloc::format!("unmapped@{:#x}", va)
}

/// Extra references to a physical frame beyond the first mapping.
static COW_SHARES: Spinlock<BTreeMap<usize, u32>> = Spinlock::new(BTreeMap::new());

fn cow_share(phys: usize) {
    *COW_SHARES.lock().entry(phys).or_insert(0) += 1;
}

fn cow_refs(phys: usize) -> u32 {
    COW_SHARES.lock().get(&phys).copied().unwrap_or(0)
}

/// Drop one reference. Returns true when the caller owns the last reference and may return the frame
fn cow_drop(phys: usize) -> bool {
    let mut g = COW_SHARES.lock();
    match g.get_mut(&phys) {
        Some(n) if *n > 0 => {
            *n -= 1;
            if *n == 0 {
                g.remove(&phys);
            }
            false
        }
        Some(_) => {
            g.remove(&phys);
            true
        }
        None => true,
    }
}

/// physical ranges the kernel authorizes for MMIO mapping: `(start, size)`
static DEVICE_REGIONS: Spinlock<Vec<(u64, u64)>> = Spinlock::new(Vec::new());

pub fn register_device_region(start: u64, size: u64) {
    if size == 0 {
        return;
    }
    DEVICE_REGIONS.lock().push((start, size));
}

fn device_range_authorized(phys: u64, frames: usize) -> bool {
    let end = phys + (frames as u64) * FRAME_SIZE as u64;
    DEVICE_REGIONS.lock().iter().any(|&(s, sz)| {
        phys >= s && end <= s + sz && phys.checked_add(end - phys).is_some()
    })
}

fn alloc_va(frames: usize) -> Option<usize> {
    let root = crate::task::sched::current_as_root()?;
    let aspace = vmm::AddressSpace::from_root(root);
    alloc_va_in(&aspace, frames)
}

/// whether every page of `va .. va + frames * PAGE` is unmapped in `aspace`.
fn va_range_free(aspace: &vmm::AddressSpace, va: usize, frames: usize) -> bool {
    let Some(len) = frames.checked_mul(FRAME_SIZE) else {
        return false;
    };
    let Some(end) = va.checked_add(len) else {
        return false;
    };
    // Walk only present leaves in the requested range instead of the whole AS
    let mut occupied = false;
    aspace.for_each_user_leaf_in(va, end, &mut |a: usize, _phys: usize, _flags: u64| {
        occupied = true;
    });
    !occupied && !range_reserved(aspace.root() as u64, va, frames)
}

/// whether any grant of `owner` overlaps `va .. va + frames * PAGE`.
fn range_reserved(owner: u64, va: usize, frames: usize) -> bool {
    let end = match frames
        .checked_mul(FRAME_SIZE)
        .and_then(|len| va.checked_add(len))
    {
        Some(end) => end,
        None => return true,
    };
    let map = MAPPINGS.lock();
    if let Some((&(o, s), m)) = map.range(..(owner, va)).next_back() {
        if o == owner && s + m.frames * FRAME_SIZE > va {
            return true;
        }
    }
    map.range((owner, va)..(owner, end)).next().is_some()
}

/// A range is free for a new mapping when neither page tables nor grant metadata already describe it.
pub fn range_is_free(va: usize, frames: usize) -> bool {
    let Some(root) = crate::task::sched::current_as_root() else {
        return false;
    };
    let aspace = vmm::AddressSpace::from_root(root);
    va_range_free(&aspace, va, frames)
}

/// Whether `va .. va + frames * PAGE` belongs to the current address space
pub fn range_has_mapping(va: usize, frames: usize) -> bool {
    let Some(root) = crate::task::sched::current_as_root() else {
        return false;
    };
    let aspace = vmm::AddressSpace::from_root(root);
    (0..frames).all(|i| {
        let page = va + i * FRAME_SIZE;
        aspace.translate(page).is_some() || {
            let owner = root as u64;
            MAPPINGS.lock().iter().any(|(&(o, gva), m)| {
                o == owner && gva <= page && page < gva + m.frames * FRAME_SIZE
            })
        }
    })
}

/// Reserve `frames` pages of anonymous virtual address space that are not already occupied in `aspace`.
fn alloc_va_in(aspace: &vmm::AddressSpace, frames: usize) -> Option<usize> {
    let len = frames.checked_mul(FRAME_SIZE)?;
    if len == 0 {
        return None;
    }
    // stay below the stacks parked near the top of the user window
    const LIMIT: usize = 0x0000_7000_0000_0000;
    const RESTART: usize = 0x0000_1000_0000_0000;
    for _ in 0..(1 << 20) {
        let va = NEXT_ANON_VA.fetch_add(len, Ordering::Relaxed);
        if va.checked_add(len).map_or(true, |end| end > LIMIT) {
            NEXT_ANON_VA.store(RESTART, Ordering::Relaxed);
            continue;
        }
        if va_range_free(aspace, va, frames) {
            return Some(va);
        }
    }
    None
}

fn reserve_above(end: usize) {
    let mut cur = NEXT_ANON_VA.load(Ordering::Relaxed);
    while cur < end {
        match NEXT_ANON_VA.compare_exchange_weak(cur, end, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
}

/// Free frames that were just unmapped, once no cpu can still reach them.
fn free_after_flush(frames: Vec<usize>) {
    if frames.is_empty() {
        return;
    }
    crate::smp::ipi::flush_all_cpus();
    for frame in frames {
        pmm::free_frame(frame);
    }
}

fn discard_range(va: usize, frames: usize) -> Result<(), i64> {
    let end = va + frames * FRAME_SIZE;
    let as_root = crate::task::sched::current_as_root().ok_or(crate::abi::errno::EPERM)?;

    // overlapping grants of this address space, collected up front by key range
    let me = cur_id();
    trim_file_regions(me, va, end);
    let overlapping: Vec<(usize, Mapping)> = {
        let map = MAPPINGS.lock();
        let mut out = Vec::new();
        if let Some((&(o, s), m)) = map.range(..(me, va)).next_back() {
            if o == me && s + m.frames * FRAME_SIZE > va {
                out.push((s, *m));
            }
        }
        for (&(_, s), m) in map.range((me, va)..(me, end)) {
            out.push((s, *m));
        }
        out
    };

    let mut aspace = vmm::AddressSpace::from_root(as_root);

    let mut release: Vec<u64> = Vec::new();
    let mut retired: Vec<usize> = Vec::new();
    let mut retain: Vec<u64> = Vec::new();
    for (gva, m) in overlapping {
        let gend = gva + m.frames * FRAME_SIZE;
        let cut_lo = if va > gva { va } else { gva };
        let cut_hi = if end < gend { end } else { gend };

        // Overlapping frames: unmap and, for anonymous RAM, free the frame the page table names.
        let first = (cut_lo - gva) / FRAME_SIZE;
        let last = (cut_hi - gva) / FRAME_SIZE;
        if m.kind == GrantKind::Anon && m.lazy {
            // Multi-GB reservations can be unmapped with only a handful of faulted pages
            let mut present = Vec::new();
            aspace.for_each_user_leaf_in(
                cut_lo,
                cut_hi,
                &mut |a: usize, _phys: usize, _flags: u64| {
                    present.push(a);
                },
            );
            for a in present {
                unsafe {
                    let phys = aspace.unmap_page(a);
                    vmm::invlpg(a);
                    if let Some(p) = phys {
                        if cow_drop(p) {
                            retired.push(p);
                        }
                    }
                }
            }
        } else {
            for i in first..last {
                let a = gva + i * FRAME_SIZE;
                // SAFETY: these frames are this process's, named by its grant
                unsafe {
                    let phys = aspace.unmap_page(a);
                    vmm::invlpg(a);
                    if m.kind == GrantKind::Anon {
                        if let Some(p) = phys {
                            if cow_drop(p) {
                                retired.push(p);
                            }
                        }
                    }
                }
            }
        }

        take_owned(me, gva);

        // survivors become their own grants
        let left = cut_lo > gva;
        let right = cut_hi < gend;
        if holds_region_ref(&m) {
            if !left && !right {
                // the alias is gone: drop one mapping reference
                release.push(m.handle);
            } else if left && right {
                // the cut split one alias into two: the region gains a mapping reference to match
                retain.push(m.handle);
            }
        }
        // Anonymous grants are addressed through their page tables
        let base_at = |offset_frames: usize| {
            if m.kind == GrantKind::Anon {
                0
            } else {
                m.phys_base + offset_frames * FRAME_SIZE
            }
        };
        if left {
            let kept = (cut_lo - gva) / FRAME_SIZE;
            record_full(
                gva, base_at(0), kept, m.kind, m.owner, m.handle, m.prot, m.lazy, m.file,
            );
        }
        if right {
            let kept = (gend - cut_hi) / FRAME_SIZE;
            record_full(
                cut_hi,
                base_at((cut_hi - gva) / FRAME_SIZE),
                kept,
                m.kind,
                m.owner,
                m.handle,
                m.prot,
                m.lazy,
                m.file,
            );
        }
    }
    free_after_flush(retired);
    for h in retain {
        shm_retain(h);
    }
    for h in release {
        shm_release_n(h, 1);
    }

    // whatever is still present in the range was never a grant
    let mut present: Vec<usize> = Vec::new();
    let mut stray = false;
    aspace.for_each_user_leaf_in(va, end, &mut |a: usize, _phys: usize, _flags: u64| {
        present.push(a);
    });
    for a in present {
        // SAFETY: the page is mapped in this process's page table at an address the caller got
        unsafe {
            aspace.unmap_page(a);
            vmm::invlpg(a);
        }
        stray = true;
    }
    if stray {
        crate::smp::ipi::flush_all_cpus();
    }
    Ok(())
}

/// Eagerly populated anonymous mapping at a caller-chosen address.
pub fn map_anon_at(frames: usize, va: usize) -> Result<usize, i64> {
    map_anon_at_mode(frames, va, false, PROT_READ | PROT_WRITE)
}

/// Reserve anonymous address space and populate its pages on first touch.
pub fn map_anon_at_lazy(frames: usize, va: usize) -> Result<usize, i64> {
    map_anon_at_lazy_prot(frames, va, PROT_READ | PROT_WRITE)
}

/// Like `map_anon_at_lazy`, recording the caller's protection immediately.
pub fn map_anon_at_lazy_prot(frames: usize, va: usize, prot: u32) -> Result<usize, i64> {
    if prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    map_anon_at_mode(frames, va, true, prot)
}

fn map_anon_at_mode(frames: usize, va: usize, lazy: bool, prot: u32) -> Result<usize, i64> {
    if frames == 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    // a misaligned address is a caller mistake
    if va % FRAME_SIZE != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    let Some(as_root) = crate::task::sched::current_as_root() else {
        return Err(crate::abi::errno::EPERM);
    };
    discard_range(va, frames)?;
    reserve_above(va + frames * FRAME_SIZE);

    let owner = cur_id();
    if lazy {
        record_full(
            va, 0, frames, GrantKind::Anon, owner, 0, prot, true, None,
        );
        crate::log::kdebug!("umem: anon {} frames lazily at {:#x}", frames, va);
        return Ok(va);
    }

    let mut aspace = vmm::AddressSpace::from_root(as_root);
    let flags = pte_flags(prot);
    // Anonymous frames have no requirement to be physically contiguous. Allocating
    // one frame at a time keeps large mappings (notably file-backed library images)
    // working even when physical memory has become fragmented.
    for i in 0..frames {
        let Some(phys) = pmm::alloc_frame() else {
            for j in 0..i {
                let addr = va + j * FRAME_SIZE;
                // SAFETY: these pages were installed by this call
                unsafe {
                    if let Some(frame) = aspace.unmap_page(addr) {
                        pmm::free_frame(frame);
                    }
                    vmm::invlpg(addr);
                }
            }
            return Err(crate::abi::errno::ENOMEM);
        };
        let addr = va + i * FRAME_SIZE;
        // zero the fresh frame before it becomes reachable
        unsafe {
            core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, FRAME_SIZE);
        }
        // SAFETY: the range was discarded above and this VA is not mapped
        let mapped = unsafe { aspace.try_map_page(addr, phys, flags) };
        if !mapped {
            pmm::free_frame(phys);
            for j in 0..i {
                let addr = va + j * FRAME_SIZE;
                // SAFETY: these pages were installed by this call
                unsafe {
                    if let Some(frame) = aspace.unmap_page(addr) {
                        pmm::free_frame(frame);
                    }
                    vmm::invlpg(addr);
                }
            }
            return Err(crate::abi::errno::ENOMEM);
        }
        vmm::invlpg(addr);
    }
    record_full(va, 0, frames, GrantKind::Anon, owner, 0, prot, false, None);
    crate::log::kdebug!("umem: anon {} frames fixed at {:#x}", frames, va);
    Ok(va)
}

pub fn reserve_image_va(frames: usize) -> Option<usize> {
    if frames == 0 {
        return None;
    }
    alloc_va(frames)
}

/// `reserve_image_va` for an address space that is still being built and is not the caller's current
pub fn reserve_image_va_in(aspace: &vmm::AddressSpace, frames: usize) -> Option<usize> {
    if frames == 0 {
        return None;
    }
    alloc_va_in(aspace, frames)
}

fn flush(va: usize, frames: usize) {
    for i in 0..frames {
        vmm::invlpg(va + i * FRAME_SIZE);
    }
}

fn record(va: usize, phys: usize, frames: usize, kind: GrantKind, owner: u64, handle: u64) {
    record_full(
        va,
        phys,
        frames,
        kind,
        owner,
        handle,
        PROT_READ | PROT_WRITE,
        false,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn record_full(
    va: usize,
    phys: usize,
    frames: usize,
    kind: GrantKind,
    owner: u64,
    handle: u64,
    prot: u32,
    lazy: bool,
    file: Option<(usize, u64)>,
) {
    MAPPINGS.lock().insert(
        (owner, va),
        Mapping {
            kind,
            phys_base: phys,
            frames,
            owner,
            handle,
            prot,
            lazy,
            file,
        },
    );
}

/// Page-table flags for a protection mask.
fn pte_flags(prot: u32) -> u64 {
    let mut flags = 0;
    if prot & PROT_WRITE != 0 {
        flags |= vmm::WRITABLE;
    }
    if prot & PROT_EXEC == 0 {
        flags |= vmm::NO_EXECUTE;
    }
    if prot != PROT_NONE {
        flags |= vmm::USER_ACCESSIBLE;
    }
    flags
}

fn lookup(va: usize) -> Option<Mapping> {
    let owner = cur_id();
    MAPPINGS.lock().get(&(owner, va)).copied()
}

fn take(va: usize) -> Option<Mapping> {
    take_owned(cur_id(), va)
}

fn take_owned(owner: u64, va: usize) -> Option<Mapping> {
    MAPPINGS.lock().remove(&(owner, va))
}

/// Find the grant containing `va` in `owner`'s address space.
fn lookup_containing_locked(
    map: &BTreeMap<(u64, usize), Mapping>,
    owner: u64,
    va: usize,
) -> Option<(usize, Mapping)> {
    let (&(_, start), &m) = map.range(..=(owner, va)).next_back()?;
    if m.owner != owner || va < start || va >= start + m.frames * FRAME_SIZE {
        return None;
    }
    Some((start, m))
}

pub fn map_anon(frames: usize) -> Option<usize> {
    if frames == 0 {
        return None;
    }
    let va = alloc_va(frames)?;
    map_anon_at_lazy(frames, va).ok()?;
    // the task name turns a bare bump line into an audit trail
    crate::log::kdebug!(
        "umem: anon {} frames lazily at {:#x} (task \"{}\")",
        frames,
        va,
        crate::task::sched::current_name()
    );
    Some(va)
}

pub fn unmap_anon(va: usize, size: usize) -> Result<usize, i64> {
    if size == 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    let m = match lookup(va) {
        Some(m) => m,
        None => return Err(crate::abi::errno::EINVAL),
    };
    if m.kind != GrantKind::Anon {
        return Err(crate::abi::errno::EINVAL);
    }
    if m.owner != cur_id() {
        return Err(crate::abi::errno::EPERM);
    }
    // only the exact mapping may be removed
    if size != m.frames * FRAME_SIZE {
        return Err(crate::abi::errno::EINVAL);
    }
    let as_root = match crate::task::sched::current_as_root() {
        Some(r) => r,
        None => return Err(crate::abi::errno::EPERM),
    };
    let mut aspace = vmm::AddressSpace::from_root(as_root);
    let mut retired: Vec<usize> = Vec::new();
    for i in 0..m.frames {
        let a = va + i * FRAME_SIZE;
        // SAFETY: these are the frames this process mapped and is now giving back
        unsafe {
            let phys = aspace.unmap_page(a);
            vmm::invlpg(a);
            // recycle only after unreachable
            if let Some(p) = phys {
                if cow_drop(p) {
                    retired.push(p);
                }
            }
        }
    }
    free_after_flush(retired);
    if let Some(m) = take(va) {
        if holds_region_ref(&m) {
            shm_release_n(m.handle, 1);
        }
    }
    Ok(m.frames)
}

pub fn protect_anon(va: usize, size: usize, prot: u32) -> Result<(), i64> {
    let m = match lookup(va) {
        Some(m) => m,
        None => return Err(crate::abi::errno::ENOMEM),
    };
    if m.kind != GrantKind::Anon {
        return Err(crate::abi::errno::ENOMEM);
    }
    if m.owner != cur_id() {
        return Err(crate::abi::errno::EPERM);
    }
    if size != m.frames * FRAME_SIZE {
        return Err(crate::abi::errno::EINVAL);
    }
    // reject flags the kernel can't express rather than silently rounding
    let known = PROT_READ | PROT_WRITE | PROT_EXEC;
    if prot & !known != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    // PROT_NONE can't be done by clearing bits alone - it needs the user bit gone too
    if prot == 0 {
        return Err(crate::abi::errno::ENOSYS);
    }
    // The shared range path already knows how to split lazy metadata
    protect_range(va, size, prot)
}

/// Split lazy grants at a changed protection range.
fn protect_lazy_metadata(owner: u64, va: usize, end: usize, prot: u32) {
    let mut g = MAPPINGS.lock();
    let mut retain = Vec::new();
    let overlapping: Vec<(usize, Mapping)> = g
        .iter()
        .filter(|(&(o, gva), m)| {
            o == owner
                && m.lazy
                && m.kind == GrantKind::Anon
                && gva < end
                && va < gva + m.frames * FRAME_SIZE
        })
        .map(|(&(_, gva), &m)| (gva, m))
        .collect();
    for (gva, m) in overlapping {
        let gend = gva + m.frames * FRAME_SIZE;
        let cut_lo = va.max(gva);
        let cut_hi = end.min(gend);
        if cut_lo == gva && cut_hi == gend {
            if let Some(mm) = g.get_mut(&(owner, gva)) {
                mm.prot = prot;
            }
            continue;
        }
        g.remove(&(owner, gva));
        let piece = |start: usize, stop: usize, bits: u32| Mapping {
            kind: GrantKind::Anon,
            phys_base: 0,
            frames: (stop - start) / FRAME_SIZE,
            owner,
            handle: m.handle,
            prot: bits,
            lazy: true,
            file: m.file,
        };
        let pieces = 1 + usize::from(cut_lo > gva) + usize::from(cut_hi < gend);
        if cut_lo > gva {
            g.insert((owner, gva), piece(gva, cut_lo, m.prot));
        }
        g.insert((owner, cut_lo), piece(cut_lo, cut_hi, prot));
        if cut_hi < gend {
            g.insert((owner, cut_hi), piece(cut_hi, gend, m.prot));
        }
        if holds_region_ref(&m) {
            for _ in 1..pieces {
                retain.push(m.handle);
            }
        }
    }
    drop(g);
    for handle in retain {
        shm_retain(handle);
    }
}

/// Change protections on any mapped user range, including ELF image pages.
pub fn protect_range(va: usize, size: usize, prot: u32) -> Result<(), i64> {
    if size == 0 || va & (FRAME_SIZE - 1) != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    let known = PROT_READ | PROT_WRITE | PROT_EXEC;
    if prot & !known != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    let rounded = size
        .checked_add(FRAME_SIZE - 1)
        .ok_or(crate::abi::errno::ENOMEM)?
        & !(FRAME_SIZE - 1);
    let end = va
        .checked_add(rounded)
        .ok_or(crate::abi::errno::ENOMEM)?;
    let root = crate::task::sched::current_as_root().ok_or(crate::abi::errno::EPERM)?;
    protect_lazy_metadata(root as u64, va, end, prot);

    // Snapshot reservations once
    let owner = root as u64;
    let reserved: Vec<(usize, usize)> = MAPPINGS
        .lock()
        .iter()
        .filter_map(|(&(o, gva), m)| {
            let gend = gva + m.frames * FRAME_SIZE;
            (o == owner && gva < end && va < gend).then_some((gva, gend))
        })
        .collect();

    let mut aspace = vmm::AddressSpace::from_root(root);
    let flags = pte_flags(prot);
    let mut page = va;
    while page < end {
        match aspace.translate(page) {
            Some((phys, _)) => {
                let frame = phys & !(FRAME_SIZE - 1);
                let mut page_flags = flags;
                if prot & PROT_WRITE != 0 {
                    // A frame still shared with a forked address space must stay read-only and CoW-marked
                    if cow_refs(frame) > 0 {
                        page_flags &= !vmm::WRITABLE;
                        page_flags |= vmm::COW;
                    }
                } else {
                    page_flags &= !vmm::COW;
                }
                // SAFETY: the target page is already mapped in the current user's address space
                unsafe {
                    aspace.remap_page(page, frame, page_flags);
                    vmm::invlpg(page);
                }
            }
            None => {
                // A lazy grant may have no PTE yet. Anything else absent is the EFAULT mprotect has always
                let reserved = reserved
                    .iter()
                    .any(|&(gva, gend)| gva <= page && page < gend);
                if !reserved {
                    return Err(crate::abi::errno::EFAULT);
                }
            }
        }
        page += FRAME_SIZE;
    }
    crate::smp::ipi::flush_all_cpus();
    Ok(())
}

/// Populate one lazily reserved page. File contents are read before the grant lock is taken
/// for the page-table write, and the grant is checked again under it.
fn populate_page(owner: u64, page: usize, write: bool, execute: bool) -> bool {
    let allowed = |m: &Mapping| {
        m.kind == GrantKind::Anon
            && m.lazy
            && !(write && m.prot & PROT_WRITE == 0)
            && !(execute && m.prot & PROT_EXEC == 0)
            && (write || execute || m.prot & (PROT_READ | PROT_WRITE | PROT_EXEC) != 0)
    };
    let file = match lookup_containing_locked(&MAPPINGS.lock(), owner, page) {
        Some((_, m)) if allowed(&m) => m.file,
        _ => return false,
    };

    let Some(phys) = pmm::alloc_frame() else {
        return false;
    };
    // zero before the page becomes reachable
    unsafe {
        core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, FRAME_SIZE);
    }
    if let Some((id, delta)) = file {
        let node = FILES.lock()[id].clone();
        let offset = delta.wrapping_add(page as u64);
        // SAFETY: the frame is ours alone until it is mapped below.
        let buf = unsafe {
            core::slice::from_raw_parts_mut(phys_to_virt(phys) as *mut u8, FRAME_SIZE)
        };
        let mut done = 0;
        // past the end of the file stays zero
        while done < FRAME_SIZE {
            match node.read_at(offset + done as u64, &mut buf[done..]) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(_) => {
                    pmm::free_frame(phys);
                    return false;
                }
            }
        }
    }

    let g = MAPPINGS.lock();
    let Some((_, m)) = lookup_containing_locked(&g, owner, page) else {
        pmm::free_frame(phys);
        return false;
    };
    if !allowed(&m) || m.file != file {
        pmm::free_frame(phys);
        return false;
    }
    let mut aspace = vmm::AddressSpace::from_root(owner as usize);
    let mapped = unsafe { aspace.try_map_page(page, phys, pte_flags(m.prot)) };
    if !mapped {
        // Another thread may have won the race for this page.
        let present = aspace.translate(page).is_some();
        pmm::free_frame(phys);
        return present;
    }
    vmm::invlpg(page);
    true
}

/// First address past the user half of the address space.
const USER_END: usize = 0x0000_8000_0000_0000;

/// Like `ensure_user_range`, for buffers the kernel is about to write: every page must
/// also end up writable by user code once copy-on-write has been broken.
pub fn ensure_user_write(ptr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if !ensure_user_range(ptr, len) {
        return false;
    }
    let Some(root) = crate::task::sched::current_as_root() else {
        return false;
    };
    let aspace = vmm::AddressSpace::from_root(root);
    let required = vmm::WRITABLE | vmm::USER_ACCESSIBLE;
    let mut page = ptr & !(FRAME_SIZE - 1);
    let last = (ptr + len - 1) & !(FRAME_SIZE - 1);
    while page <= last {
        match aspace.translate(page) {
            Some((_, entry)) if entry & required == required => {}
            _ => return false,
        }
        page += FRAME_SIZE;
    }
    true
}

/// The kernel itself faulted writing a user page (copy-on-write or not yet populated).
/// Resolve it as if user code had made the access.
pub fn handle_kernel_write_fault(addr: usize, error: u64) -> bool {
    addr < USER_END && error & PF_WRITE != 0 && handle_page_fault(addr, error | PF_USER)
}

/// Log what is known about a user page the kernel could not write, ahead of a panic.
pub fn describe_fault(addr: usize) {
    let Some(root) = crate::task::sched::current_as_root() else {
        crate::log::kerror!("fault: no user address space");
        return;
    };
    let page = addr & !(FRAME_SIZE - 1);
    let entry = vmm::AddressSpace::from_root(root).translate(page).map(|(_, e)| e);
    let grant = lookup_containing_locked(&MAPPINGS.lock(), root as u64, page)
        .map(|(start, m)| (start, m.frames, m.prot, m.lazy));
    crate::log::kerror!(
        "fault: task \"{}\" pid {} pte={:#x?} grant(start, frames, prot, lazy)={:x?}",
        crate::task::sched::current_name(),
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        entry,
        grant
    );
}

/// Make every page of a user range present, populating lazy anonymous grants as needed.
pub fn ensure_user_range(ptr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let Some(end) = ptr.checked_add(len) else {
        return false;
    };
    // a user pointer must never reach into the kernel half.
    if end > USER_END {
        return false;
    }
    let Some(root) = crate::task::sched::current_as_root() else {
        return false;
    };
    let aspace = vmm::AddressSpace::from_root(root);
    let mut page = ptr & !(FRAME_SIZE - 1);
    let last = (end - 1) & !(FRAME_SIZE - 1);
    while page <= last {
        match aspace.translate(page) {
            Some((_, entry)) => {
                // A syscall may write through the mutable slice user_bytes() hands it.
                if entry & vmm::COW != 0 {
                    let _ = cow_fault(page, PF_PRESENT | PF_WRITE | PF_USER);
                }
            }
            None => {
                if !populate_page(root as u64, page, false, false) {
                    return false;
                }
            }
        }
        page += FRAME_SIZE;
    }
    true
}

/// A write to a CoW page: either make it writable again when this is the last mapping
fn cow_fault(addr: usize, error: u64) -> bool {
    if error & (PF_PRESENT | PF_WRITE | PF_USER) != (PF_PRESENT | PF_WRITE | PF_USER) {
        return false;
    }
    let Some(root) = crate::task::sched::current_as_root() else {
        return false;
    };
    let page = addr & !(FRAME_SIZE - 1);
    let mut aspace = vmm::AddressSpace::from_root(root);
    // Serialize with munmap/discard, which also mutate these tables under the grant lock.
    let g = MAPPINGS.lock();
    let Some((phys, entry)) = aspace.translate(page) else {
        return false;
    };
    let frame = phys & !(FRAME_SIZE - 1);
    if entry & vmm::USER_ACCESSIBLE == 0 {
        return false;
    }
    if entry & vmm::COW == 0 {
        // Another cpu may have completed this fault between the CPU raising it and us taking
        return entry & vmm::WRITABLE != 0;
    }
    if let Some((_, m)) = lookup_containing_locked(&g, root as u64, page) {
        if m.prot & PROT_WRITE == 0 {
            return false;
        }
    }
    let refs = cow_refs(frame);
    let new_flags = (entry | vmm::WRITABLE) & !vmm::COW;
    if refs == 0 {
        // No other address space names this frame
        unsafe { aspace.remap_page(page, frame, new_flags) };
        vmm::invlpg(page);
        return true;
    }

    let Some(copy) = pmm::alloc_frame() else {
        return false;
    };
    // SAFETY: both frames are PMM-owned and distinct
    unsafe {
        core::ptr::copy_nonoverlapping(
            phys_to_virt(frame) as *const u8,
            phys_to_virt(copy) as *mut u8,
            FRAME_SIZE,
        );
        aspace.remap_page(page, copy, new_flags);
    }
    vmm::invlpg(page);
    // siblings must stop reading the old frame before anyone writes the copy
    crate::smp::ipi::flush_all_cpus();
    crate::task::sched::futex_rekey(root, frame as u64, copy as u64);
    // This mapping no longer names the old frame.
    if cow_drop(frame) {
        pmm::free_frame(frame);
    }
    true
}

/// `madvise(MADV_DONTNEED)` for lazily reserved anonymous ranges
pub fn madvise_dontneed(va: usize, size: usize) -> Result<(), i64> {
    if size == 0 || va & (FRAME_SIZE - 1) != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    let frames = size
        .checked_add(FRAME_SIZE - 1)
        .ok_or(crate::abi::errno::ENOMEM)?
        / FRAME_SIZE;
    let span = frames
        .checked_mul(FRAME_SIZE)
        .ok_or(crate::abi::errno::ENOMEM)?;
    let end = va.checked_add(span).ok_or(crate::abi::errno::ENOMEM)?;
    let root = crate::task::sched::current_as_root().ok_or(crate::abi::errno::EPERM)?;
    let owner = root as u64;
    let mut aspace = vmm::AddressSpace::from_root(root);
    let g = MAPPINGS.lock();
    let mut page = va;
    let mut retired: Vec<usize> = Vec::new();
    // Grant by grant and only over pages that exist: callers discard multi-GB reservations, and
    // visiting every page with MAPPINGS held stalls the other cpus for seconds.
    while page < end {
        let Some((start, m)) = lookup_containing_locked(&g, owner, page) else {
            if aspace.translate(page).is_none() {
                return Err(crate::abi::errno::ENOMEM);
            }
            page += FRAME_SIZE;
            continue;
        };
        let stop = end.min(start + m.frames * FRAME_SIZE);
        if m.kind == GrantKind::Anon && m.lazy {
            let mut present = Vec::new();
            aspace.for_each_user_leaf_in(page, stop, &mut |a: usize, _phys: usize, _flags: u64| {
                present.push(a);
            });
            for a in present {
                // SAFETY: the page belongs to this address space's grant; the grant record stays
                unsafe {
                    let phys = aspace.unmap_page(a);
                    vmm::invlpg(a);
                    if let Some(p) = phys {
                        if cow_drop(p) {
                            retired.push(p);
                        }
                    }
                }
            }
        }
        page = stop;
    }
    // under MAPPINGS, so no fault can repopulate a page a sibling still sees the old copy of
    free_after_flush(retired);
    Ok(())
}

/// Ring-3 page-fault entry. Returns true when the fault was handled: a CoW write
pub fn handle_page_fault(addr: usize, error: u64) -> bool {
    if error & PF_USER == 0 {
        return false;
    }
    if error & PF_PRESENT != 0 {
        return cow_fault(addr, error);
    }
    let Some(root) = crate::task::sched::current_as_root() else {
        return false;
    };
    populate_page(
        root as u64,
        addr & !(FRAME_SIZE - 1),
        error & PF_WRITE != 0,
        error & PF_INSTR != 0,
    )
}

/// Remove a user mapping range, freeing frames owned by tracked mmap grants.
pub fn mremap_range(
    old_va: usize,
    old_size: usize,
    new_size: usize,
    flags: u32,
) -> Result<usize, i64> {
    const MREMAP_FIXED: u32 = 0x2;
    const MREMAP_DONTUNMAP: u32 = 0x4;
    if old_va & (FRAME_SIZE - 1) != 0 || old_size == 0 || new_size == 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    // MREMAP_FIXED and MREMAP_DONTUNMAP are not used by the Wayland shm pool.
    if flags & (MREMAP_FIXED | MREMAP_DONTUNMAP) != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    let old_pages = (old_size + FRAME_SIZE - 1) / FRAME_SIZE;
    let new_pages = (new_size + FRAME_SIZE - 1) / FRAME_SIZE;
    if new_pages == old_pages {
        return Ok(old_va);
    }
    let m = lookup(old_va).ok_or(crate::abi::errno::EFAULT)?;
    if m.kind != GrantKind::Shared || m.frames < old_pages {
        return Err(crate::abi::errno::ENOMEM);
    }
    if new_pages < old_pages {
        // Wayland only grows
        return Err(crate::abi::errno::ENOMEM);
    }
    let phys = {
        let g = SHM_REGIONS.lock();
        let r = g
            .iter()
            .flatten()
            .find(|r| r.handle == m.handle)
            .ok_or(crate::abi::errno::EINVAL)?;
        if r.phys.len() < new_pages {
            return Err(crate::abi::errno::EINVAL);
        }
        r.phys.clone()
    };
    let new_va = map_shared_pages(m.handle, &phys[..new_pages], m.prot)
        .ok_or(crate::abi::errno::ENOMEM)?;
    shm_retain(m.handle);
    if unmap_range(old_va, old_pages * FRAME_SIZE).is_err() {
        let _ = unmap_range(new_va, new_pages * FRAME_SIZE);
        return Err(crate::abi::errno::ENOMEM);
    }
    Ok(new_va)
}

pub fn unmap_range(va: usize, size: usize) -> Result<(), i64> {
    if size == 0 || va & (FRAME_SIZE - 1) != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    let frames = size
        .checked_add(FRAME_SIZE - 1)
        .ok_or(crate::abi::errno::ENOMEM)?
        / FRAME_SIZE;
    va.checked_add(frames.checked_mul(FRAME_SIZE).ok_or(crate::abi::errno::ENOMEM)?)
        .ok_or(crate::abi::errno::ENOMEM)?;
    discard_range(va, frames)
}

/// map an authorized device-MMIO range into the current process
pub fn map_phys(phys: u64, frames: usize, flags: u64) -> Option<usize> {
    if frames == 0 || !device_range_authorized(phys, frames) {
        return None;
    }
    let as_root = crate::task::sched::current_as_root()?;
    let mut aspace = vmm::AddressSpace::from_root(as_root);
    let va = alloc_va(frames)?;
    // SAFETY: registered device memory, never kernel RAM
    unsafe {
        aspace.map_contiguous(va, phys as usize, frames, flags | vmm::USER_ACCESSIBLE);
        for i in 0..frames {
            vmm::invlpg(va + i * FRAME_SIZE);
        }
    }
    record(va, phys as usize, frames, GrantKind::Device, cur_id(), 0);
    Some(va)
}

pub fn dma_alloc(frames: usize) -> Option<usize> {
    if frames == 0 {
        return None;
    }
    let phys = pmm::alloc_dma_pages(frames)? as usize;
    let as_root = crate::task::sched::current_as_root()?;
    let va = alloc_va(frames)?;
    let flags = vmm::USER_ACCESSIBLE | vmm::WRITABLE | vmm::NO_EXECUTE;
    let mut aspace = vmm::AddressSpace::from_root(as_root);
    // SAFETY: DMA frames are dedicated to this process; the VA is freshly chosen
    unsafe {
        aspace.map_contiguous(va, phys, frames, flags);
        for i in 0..frames {
            vmm::invlpg(va + i * FRAME_SIZE);
        }
    }
    record(va, phys, frames, GrantKind::Dma, cur_id(), 0);
    crate::log::kdebug!("umem: dma {} frames at {:#x}", frames, va);
    Some(va)
}

pub fn dma_to_phys(va: usize) -> Option<u64> {
    lookup(va).filter(|m| m.kind == GrantKind::Dma).map(|m| m.phys_base as u64)
}

pub fn dma_free(va: usize, frames: usize) -> Result<(), ()> {
    let m = take(va).ok_or(())?;
    if m.kind != GrantKind::Dma || m.frames < frames {
        return Err(());
    }
    let mut aspace = vmm::AddressSpace::from_root(
        crate::task::sched::current_as_root().ok_or(())?,
    );
    for i in 0..frames {
        // SAFETY: mapping owned by this grant; TLB flushed below
        let phys = unsafe { aspace.unmap_page(va + i * FRAME_SIZE) };
        if let Some(p) = phys {
            pmm::free_frame(p);
        }
        vmm::invlpg(va + i * FRAME_SIZE);
    }
    Ok(())
}

// shared memory (SHM_CREATE / SHM_MAP / SHM_DESTROY)

const MAX_SHM_FRAMES: usize = 1 << 16;
const MAX_SHM_REGIONS: usize = 256;

struct SharedRegion {
    handle: u64,
    /// logical length in bytes (memfd's file size; the mapped size for SysV)
    size: u64,
    /// backing frames. memfd regions are contiguous and grow in place when possible
    phys: Vec<usize>,
    /// mapping references, one per address-space alias (see `shm_retain`)
    refs: u32,
    /// open descriptor references (memfd fds; zero for SysV segments)
    fd_refs: u32,
    /// whether `MFD_ALLOW_SEALING` was set at creation
    sealing_allowed: bool,
    /// currently applied `F_SEAL_*` bits
    seals: u32,
}

static SHM_REGIONS: Spinlock<Vec<Option<SharedRegion>>> = Spinlock::new(Vec::new());

static NEXT_SHM_HANDLE: AtomicUsize = AtomicUsize::new(0x5A5A_0000);

fn shm_alloc_frames(frames: usize) -> Option<Vec<usize>> {
    let mut out = Vec::with_capacity(frames);
    for _ in 0..frames {
        match pmm::alloc_frame() {
            Some(p) => out.push(p),
            None => {
                for p in out {
                    pmm::free_frame(p);
                }
                return None;
            }
        }
    }
    Some(out)
}

fn shm_slot(handle: u64) -> Option<usize> {
    let g = SHM_REGIONS.lock();
    g.iter().position(|s| matches!(s, Some(r) if r.handle == handle))
}

fn shm_map_pages(handle: u64, phys: &[usize]) -> Option<usize> {
    let as_root = crate::task::sched::current_as_root()?;
    let mut aspace = vmm::AddressSpace::from_root(as_root);
    let va = alloc_va(phys.len())?;
    let flags = vmm::USER_ACCESSIBLE | vmm::WRITABLE | vmm::NO_EXECUTE;
    // SAFETY: the frames belong to the region and the VAs are freshly reserved
    unsafe {
        for (i, &p) in phys.iter().enumerate() {
            aspace.map_page(va + i * FRAME_SIZE, p, flags);
            vmm::invlpg(va + i * FRAME_SIZE);
        }
    }
    record_full(
        va,
        phys[0],
        phys.len(),
        GrantKind::Shared,
        cur_id(),
        handle,
        PROT_READ | PROT_WRITE,
        false,
        None,
    );
    Some(va)
}

fn shm_unmap_own(handle: u64) -> Result<usize, i64> {
    let owner = cur_id();
    if owner == 0 {
        return Err(crate::abi::errno::EPERM);
    }
    // a process may map a region several times; unmap them all
    let vms: Vec<(usize, usize)> = {
        let g = MAPPINGS.lock();
        g.iter()
            .filter(|(&(o, _), m)| {
                o == owner && m.kind == GrantKind::Shared && m.handle == handle
            })
            .map(|(&(_, va), m)| (va, m.frames))
            .collect()
    };
    if vms.is_empty() {
        return Err(crate::abi::errno::ENOENT);
    }
    let as_root = crate::task::sched::current_as_root().ok_or(crate::abi::errno::EPERM)?;
    let mut aspace = vmm::AddressSpace::from_root(as_root);
    for (va, frames) in &vms {
        // SAFETY: mappings recorded as ours; TLB flushed after each page
        unsafe {
            for i in 0..*frames {
                aspace.unmap_page(va + i * FRAME_SIZE);
                vmm::invlpg(va + i * FRAME_SIZE);
            }
        }
        take(*va);
    }
    crate::smp::ipi::flush_all_cpus();
    Ok(vms.len())
}

fn shm_retain(handle: u64) {
    if let Some(slot) = shm_slot(handle) {
        let mut g = SHM_REGIONS.lock();
        if let Some(r) = g.get_mut(slot).and_then(|s| s.as_mut()) {
            r.refs += 1;
        }
    }
}

fn shm_release_n(handle: u64, n: u32) {
    if let Some(slot) = shm_slot(handle) {
        let mut g = SHM_REGIONS.lock();
        let dead = {
            let r = match g.get_mut(slot) {
                Some(Some(r)) => r,
                _ => return,
            };
            r.refs = r.refs.saturating_sub(n);
            // a memfd stays alive while either a descriptor or a mapping still names it
            r.refs == 0 && r.fd_refs == 0
        };
        if dead {
            if let Some(r) = g[slot].take() {
                for p in r.phys {
                    pmm::free_frame(p);
                }
            }
            SYSV_SEGS.lock().retain(|s| s.handle != handle);
        }
    }
}

pub fn shm_create(frames: usize) -> Result<u64, i64> {
    if cur_id() == 0 {
        return Err(crate::abi::errno::EPERM);
    }
    if frames == 0 || frames > MAX_SHM_FRAMES {
        return Err(crate::abi::errno::EINVAL);
    }
    if SHM_REGIONS.lock().iter().filter(|s| s.is_some()).count() >= MAX_SHM_REGIONS {
        return Err(crate::abi::errno::ENOMEM);
    }
    let phys = match shm_alloc_frames(frames) {
        Some(p) => p,
        None => return Err(crate::abi::errno::ENOMEM),
    };
    let handle = NEXT_SHM_HANDLE.fetch_add(1, Ordering::Relaxed) as u64;
    let va = match shm_map_pages(handle, &phys) {
        Some(v) => v,
        None => {
            for p in &phys {
                pmm::free_frame(*p);
            }
            return Err(crate::abi::errno::ENOMEM);
        }
    };
    SHM_REGIONS.lock().push(Some(SharedRegion {
        handle,
        size: (frames * FRAME_SIZE) as u64,
        phys,
        refs: 1,
        fd_refs: 0,
        sealing_allowed: false,
        seals: 0,
    }));
    crate::log::kdebug!("umem: shm {} frames at {:#x} (handle {:#x})", frames, va, handle);
    Ok(handle)
}

pub fn shm_map(handle: u64) -> Result<usize, i64> {
    if cur_id() == 0 {
        return Err(crate::abi::errno::EPERM);
    }
    let slot = shm_slot(handle).ok_or(crate::abi::errno::ENOENT)?;
    let phys = {
        let g = SHM_REGIONS.lock();
        g.get(slot).and_then(|s| s.as_ref()).ok_or(crate::abi::errno::ENOENT)?.phys.clone()
    };
    let va = shm_map_pages(handle, &phys).ok_or(crate::abi::errno::ENOMEM)?;
    {
        // no race with shm_destroy: destruction takes this same lock
        let mut g = SHM_REGIONS.lock();
        if let Some(r) = g.get_mut(slot).and_then(|s| s.as_mut()) {
            r.refs += 1;
        }
    }
    Ok(va)
}

pub fn shm_destroy(handle: u64) -> Result<(), i64> {
    if cur_id() == 0 {
        return Err(crate::abi::errno::EPERM);
    }
    if shm_slot(handle).is_none() {
        return Err(crate::abi::errno::ENOENT);
    }
    let n = shm_unmap_own(handle)?;
    shm_release_n(handle, n as u32);
    Ok(())
}

// memfd (anonymous files backing wl_shm pools)

/// Linux `F_SEAL_*` bits, shared with `abi::linux`.
const F_SEAL_SEAL: u32 = 0x1;
const F_SEAL_SHRINK: u32 = 0x2;
const F_SEAL_GROW: u32 = 0x4;
const F_SEAL_WRITE: u32 = 0x8;
const F_SEAL_FUTURE_WRITE: u32 = 0x10;
const F_SEAL_EXEC: u32 = 0x20;
const F_SEAL_ALL: u32 = F_SEAL_SEAL
    | F_SEAL_SHRINK
    | F_SEAL_GROW
    | F_SEAL_WRITE
    | F_SEAL_FUTURE_WRITE
    | F_SEAL_EXEC;

const MAX_MEMFD_BYTES: u64 = 1 << 30;

fn zero_frame(phys: usize) {
    // SAFETY: `phys` is a frame this allocator handed out
    unsafe {
        core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, FRAME_SIZE);
    }
}

fn copy_frame(dst: usize, src: usize) {
    // SAFETY: both are distinct frames owned by the caller
    unsafe {
        core::ptr::copy_nonoverlapping(
            phys_to_virt(src) as *const u8,
            phys_to_virt(dst) as *mut u8,
            FRAME_SIZE,
        );
    }
}

fn memfd_frames(size: u64) -> usize {
    ((size + FRAME_SIZE as u64 - 1) / FRAME_SIZE as u64) as usize
}

fn shm_count() -> usize {
    SHM_REGIONS.lock().iter().filter(|s| s.is_some()).count()
}

fn memfd_lookup(handle: u64) -> Option<(u64, u32)> {
    let g = SHM_REGIONS.lock();
    g.iter()
        .flatten()
        .find(|r| r.handle == handle)
        .map(|r| (r.size, r.seals))
}

/// create an anonymous, sealable file. The region starts empty
pub fn memfd_create(flags: u32) -> Result<u64, i64> {
    const MFD_CLOEXEC: u32 = 0x1;
    const MFD_ALLOW_SEALING: u32 = 0x2;
    const MFD_HUGETLB: u32 = 0x4;
    const MFD_NOEXEC_SEAL: u32 = 0x8;
    const MFD_EXEC: u32 = 0x10;
    if flags & MFD_HUGETLB != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    if flags & (MFD_NOEXEC_SEAL | MFD_EXEC) == (MFD_NOEXEC_SEAL | MFD_EXEC) {
        return Err(crate::abi::errno::EINVAL);
    }
    if flags & !(MFD_CLOEXEC | MFD_ALLOW_SEALING | MFD_NOEXEC_SEAL | MFD_EXEC) != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    if cur_id() == 0 {
        return Err(crate::abi::errno::EPERM);
    }
    if shm_count() >= MAX_SHM_REGIONS {
        return Err(crate::abi::errno::ENOMEM);
    }
    let handle = NEXT_SHM_HANDLE.fetch_add(1, Ordering::Relaxed) as u64;
    SHM_REGIONS.lock().push(Some(SharedRegion {
        handle,
        size: 0,
        phys: Vec::new(),
        refs: 0,
        fd_refs: 0,
        sealing_allowed: flags & (MFD_ALLOW_SEALING | MFD_NOEXEC_SEAL) != 0,
        seals: if flags & MFD_NOEXEC_SEAL != 0 { F_SEAL_EXEC } else { 0 },
    }));
    Ok(handle)
}

/// One open file description now names the region.
pub fn memfd_retain_fd(handle: u64) {
    let mut g = SHM_REGIONS.lock();
    if let Some(r) = g.iter_mut().flatten().find(|r| r.handle == handle) {
        r.fd_refs += 1;
    }
}

/// Drop one descriptor reference; free the region only when no mapping or descriptor still names it.
pub fn memfd_release_fd(handle: u64) {
    let dead = {
        let mut g = SHM_REGIONS.lock();
        match g.iter_mut().flatten().find(|r| r.handle == handle) {
            Some(r) => {
                r.fd_refs = r.fd_refs.saturating_sub(1);
                r.refs == 0 && r.fd_refs == 0
            }
            None => false,
        }
    };
    if dead {
        shm_release_n(handle, 0);
    }
}

pub fn memfd_size(handle: u64) -> Result<u64, i64> {
    memfd_lookup(handle)
        .map(|(size, _)| size)
        .ok_or(crate::abi::errno::ENOENT)
}

pub fn memfd_seals(handle: u64) -> Result<u32, i64> {
    memfd_lookup(handle)
        .map(|(_, seals)| seals)
        .ok_or(crate::abi::errno::ENOENT)
}

pub fn memfd_add_seals(handle: u64, seals: u32) -> Result<(), i64> {
    if seals & !F_SEAL_ALL != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    let mut g = SHM_REGIONS.lock();
    let r = g
        .iter_mut()
        .flatten()
        .find(|r| r.handle == handle)
        .ok_or(crate::abi::errno::ENOENT)?;
    // Linux only accepts seals on a memfd created with MFD_ALLOW_SEALING
    if !r.sealing_allowed || r.seals & F_SEAL_SEAL != 0 {
        return Err(crate::abi::errno::EPERM);
    }
    if seals & F_SEAL_WRITE != 0 {
        // Linux refuses F_SEAL_WRITE while a writable shared mapping exists
        let has_writable = MAPPINGS.lock().values().any(|m| {
            m.kind == GrantKind::Shared && m.handle == handle && m.prot & PROT_WRITE != 0
        });
        if has_writable {
            return Err(crate::abi::errno::EBUSY);
        }
    }
    r.seals |= seals;
    Ok(())
}

/// Resize the file, appending or releasing whole frames as needed.
pub fn memfd_resize(handle: u64, size: u64) -> Result<(), i64> {
    if size > MAX_MEMFD_BYTES {
        return Err(crate::abi::errno::ENOMEM);
    }
    let new_frames = memfd_frames(size);
    let mut g = SHM_REGIONS.lock();
    let r = g
        .iter_mut()
        .flatten()
        .find(|r| r.handle == handle)
        .ok_or(crate::abi::errno::ENOENT)?;
    let old_size = r.size;
    let old_frames = r.phys.len();
    // Seals constrain the logical size, not the frame count
    if size < old_size && r.seals & F_SEAL_SHRINK != 0 {
        return Err(crate::abi::errno::EPERM);
    }
    if size > old_size && r.seals & F_SEAL_GROW != 0 {
        return Err(crate::abi::errno::EPERM);
    }
    if new_frames == old_frames {
        r.size = size;
        return Ok(());
    }
    if new_frames < old_frames && r.refs != 0 {
        // Shrinking under a live mapping would leave its tail pointing at freed frames
        return Err(crate::abi::errno::EBUSY);
    }

    if new_frames > old_frames {
        // Append frames rather than moving the region.
        let mut appended = Vec::with_capacity(new_frames - old_frames);
        for _ in old_frames..new_frames {
            match pmm::alloc_frame() {
                Some(p) => {
                    zero_frame(p);
                    appended.push(p);
                }
                None => {
                    for p in appended {
                        pmm::free_frame(p);
                    }
                    return Err(crate::abi::errno::ENOMEM);
                }
            }
        }
        r.phys.extend(appended);
        r.size = size;
        return Ok(());
    }

    // shrink: return the trailing frames
    for i in new_frames..old_frames {
        pmm::free_frame(r.phys[i]);
    }
    r.phys.truncate(new_frames);
    r.size = size;
    Ok(())
}

/// Copy bytes out of a region at a byte offset, clipped to its logical end.
pub fn memfd_read(handle: u64, offset: u64, buf: &mut [u8]) -> Result<usize, i64> {
    let off = usize::try_from(offset).map_err(|_| crate::abi::errno::EINVAL)?;
    let (phys, size) = {
        let g = SHM_REGIONS.lock();
        let r = g
            .iter()
            .flatten()
            .find(|r| r.handle == handle)
            .ok_or(crate::abi::errno::ENOENT)?;
        (r.phys.clone(), r.size as usize)
    };
    if off >= size || buf.is_empty() {
        return Ok(0);
    }
    let n = buf.len().min(size - off);
    let mut done = 0;
    while done < n {
        let pos = off + done;
        let frame = pos / FRAME_SIZE;
        let in_page = pos % FRAME_SIZE;
        let chunk = (FRAME_SIZE - in_page).min(n - done);
        // SAFETY: `frame` is inside the region and `in_page + chunk` fits
        let src = unsafe {
            core::slice::from_raw_parts(phys_to_virt(phys[frame]) as *const u8, FRAME_SIZE)
        };
        buf[done..done + chunk].copy_from_slice(&src[in_page..in_page + chunk]);
        done += chunk;
    }
    Ok(n)
}

/// Copy bytes into a region, growing it unless `F_SEAL_GROW` forbids that.
pub fn memfd_write(handle: u64, offset: u64, buf: &[u8]) -> Result<usize, i64> {
    let off = usize::try_from(offset).map_err(|_| crate::abi::errno::EINVAL)?;
    let end = off
        .checked_add(buf.len())
        .ok_or(crate::abi::errno::ENOMEM)? as u64;
    let (size, seals) = memfd_lookup(handle).ok_or(crate::abi::errno::ENOENT)?;
    if buf.is_empty() {
        return Ok(0);
    }
    if seals & (F_SEAL_WRITE | F_SEAL_FUTURE_WRITE) != 0 {
        return Err(crate::abi::errno::EPERM);
    }
    if end > size {
        if seals & F_SEAL_GROW != 0 {
            return Err(crate::abi::errno::EPERM);
        }
        memfd_resize(handle, end)?;
    }
    let (phys, size) = {
        let g = SHM_REGIONS.lock();
        let r = g
            .iter()
            .flatten()
            .find(|r| r.handle == handle)
            .ok_or(crate::abi::errno::ENOENT)?;
        (r.phys.clone(), r.size as usize)
    };
    if off >= size {
        return Ok(0);
    }
    let n = buf.len().min(size - off);
    let mut done = 0;
    while done < n {
        let pos = off + done;
        let frame = pos / FRAME_SIZE;
        let in_page = pos % FRAME_SIZE;
        let chunk = (FRAME_SIZE - in_page).min(n - done);
        // SAFETY: `frame` is inside the region and `in_page + chunk` fits
        let dst = unsafe {
            core::slice::from_raw_parts_mut(phys_to_virt(phys[frame]) as *mut u8, FRAME_SIZE)
        };
        dst[in_page..in_page + chunk].copy_from_slice(&buf[done..done + chunk]);
        done += chunk;
    }
    Ok(n)
}

fn map_shared_pages(handle: u64, phys: &[usize], prot: u32) -> Option<usize> {
    if phys.is_empty() {
        return None;
    }
    let as_root = crate::task::sched::current_as_root()?;
    let mut aspace = vmm::AddressSpace::from_root(as_root);
    let va = alloc_va(phys.len())?;
    let flags = pte_flags(prot);
    // SAFETY: the frames belong to the region and the VAs are freshly reserved
    unsafe {
        for (i, &p) in phys.iter().enumerate() {
            aspace.map_page(va + i * FRAME_SIZE, p, flags);
            vmm::invlpg(va + i * FRAME_SIZE);
        }
    }
    record_full(
        va,
        phys[0],
        phys.len(),
        GrantKind::Shared,
        cur_id(),
        handle,
        prot,
        false,
        None,
    );
    Some(va)
}

/// Map a window of a memfd as a shared alias of its frames.
pub fn memfd_map(handle: u64, offset: u64, len: u64, prot: u32) -> Result<usize, i64> {
    if cur_id() == 0 {
        return Err(crate::abi::errno::EPERM);
    }
    let off = usize::try_from(offset).map_err(|_| crate::abi::errno::EINVAL)?;
    let len = usize::try_from(len).map_err(|_| crate::abi::errno::ENOMEM)?;
    if len == 0 || off % FRAME_SIZE != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    let rounded = len
        .checked_add(FRAME_SIZE - 1)
        .ok_or(crate::abi::errno::ENOMEM)?
        & !(FRAME_SIZE - 1);
    let frames = rounded / FRAME_SIZE;
    let phys = {
        let g = SHM_REGIONS.lock();
        let r = g
            .iter()
            .flatten()
            .find(|r| r.handle == handle)
            .ok_or(crate::abi::errno::ENOENT)?;
        if prot & PROT_WRITE != 0
            && r.seals & (F_SEAL_WRITE | F_SEAL_FUTURE_WRITE) != 0
        {
            return Err(crate::abi::errno::EPERM);
        }
        if prot & PROT_EXEC != 0 && r.seals & F_SEAL_EXEC != 0 {
            return Err(crate::abi::errno::EPERM);
        }
        let first = off / FRAME_SIZE;
        // The caller may ask for a length that rounds past EOF
        if first >= r.phys.len() || first + frames > r.phys.len() {
            return Err(crate::abi::errno::EINVAL);
        }
        r.phys[first..first + frames].to_vec()
    };
    let va = map_shared_pages(handle, &phys, prot).ok_or(crate::abi::errno::ENOMEM)?;
    // Count the alias before the region can be freed by a closing fd.
    let mut g = SHM_REGIONS.lock();
    if let Some(r) = g.iter_mut().flatten().find(|r| r.handle == handle) {
        r.refs += 1;
    }
    Ok(va)
}

// address-space cloning / teardown (fork, exec, exit)

/// SysV shared memory (`shmget` / `shmat` / `shmdt` / `shmctl(IPC_RMID)`)
const SYSV_MAX_SEGS: usize = 128;

struct SysVSeg {
    key: i64,
    handle: u64,
    size: u64,
    removed: bool,
}

static SYSV_SEGS: Spinlock<Vec<SysVSeg>> = Spinlock::new(Vec::new());

fn sysv_frames(size: u64) -> usize {
    (((size + FRAME_SIZE as u64 - 1) / FRAME_SIZE as u64) as usize).max(1)
}

// frames go back through exactly one path
fn sysv_create(key: i64, size: u64) -> Result<u64, i64> {
    let frames = sysv_frames(size);
    if frames > MAX_SHM_FRAMES {
        return Err(crate::abi::errno::EINVAL);
    }
    if SHM_REGIONS.lock().iter().filter(|s| s.is_some()).count() >= MAX_SHM_REGIONS
        || SYSV_SEGS.lock().len() >= SYSV_MAX_SEGS
    {
        return Err(crate::abi::errno::ENOMEM);
    }
    let phys = match shm_alloc_frames(frames) {
        Some(p) => p,
        None => return Err(crate::abi::errno::ENOMEM),
    };
    let handle = NEXT_SHM_HANDLE.fetch_add(1, Ordering::Relaxed) as u64;
    SHM_REGIONS.lock().push(Some(SharedRegion {
        handle,
        size: (frames * FRAME_SIZE) as u64,
        phys,
        refs: 0,
        fd_refs: 0,
        sealing_allowed: false,
        seals: 0,
    }));
    // IPC_PRIVATE segments register under their own id
    SYSV_SEGS.lock().push(SysVSeg {
        key: if key == 0 { handle as i64 } else { key },
        handle,
        size: (frames * FRAME_SIZE) as u64,
        removed: false,
    });
    Ok(handle)
}

#[allow(clippy::too_many_arguments)]
pub fn sysv_shmget(key: i64, size: u64, flags: u64) -> Result<u64, i64> {
    if cur_id() == 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    const IPC_CREAT: u64 = 0o1000;
    const IPC_EXCL: u64 = 0o2000;
    const IPC_PRIVATE: i64 = 0;
    if key != IPC_PRIVATE {
        let found = SYSV_SEGS.lock().iter().find(|s| s.key == key).map(|s| {
            (s.handle, s.size, s.removed)
        });
        if let Some((handle, seg_size, removed)) = found {
            if removed {
                // removed segments stay allocated only while still attached; unreachable by key
                return Err(crate::abi::errno::ENOENT);
            }
            if size != 0 && size > seg_size {
                return Err(crate::abi::errno::EINVAL);
            }
            if flags & IPC_CREAT != 0 && flags & IPC_EXCL != 0 {
                return Err(crate::abi::errno::EEXIST);
            }
            return Ok(handle);
        }
        if flags & IPC_CREAT == 0 {
            return Err(crate::abi::errno::ENOENT);
        }
    }
    sysv_create(key, size)
}

/// attach: map the segment's frames and return the virtual base.
pub fn sysv_shmat(handle: u64, addr: u64) -> Result<usize, i64> {
    if cur_id() == 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    if addr != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    shm_map(handle)
}

/// detach: drop the caller's mapping at `va`
pub fn sysv_shmdt(va: usize) -> Result<(), i64> {
    let owner = cur_id();
    if owner == 0 {
        return Err(crate::abi::errno::EPERM);
    }
    let (frames, handle) = {
        let g = MAPPINGS.lock();
        let m = g.get(&(owner, va)).filter(|m| matches!(m.kind, GrantKind::Shared));
        match m {
            Some(m) => (m.frames, m.handle),
            None => return Err(crate::abi::errno::EINVAL),
        }
    };
    let as_root = crate::task::sched::current_as_root().ok_or(crate::abi::errno::EPERM)?;
    let mut aspace = vmm::AddressSpace::from_root(as_root);
    // SAFETY: the mapping is recorded as ours
    unsafe {
        for i in 0..frames {
            aspace.unmap_page(va + i * FRAME_SIZE);
            vmm::invlpg(va + i * FRAME_SIZE);
        }
    }
    take(va);
    shm_release_n(handle, 1);
    Ok(())
}

/// shmctl(IPC_RMID): mark the segment for destruction
pub fn sysv_shmctl_rmid(handle: u64) -> Result<(), i64> {
    if cur_id() == 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    let marked = {
        let mut segs = SYSV_SEGS.lock();
        match segs.iter_mut().find(|s| s.handle == handle) {
            Some(s) => {
                let was = s.removed;
                s.removed = true;
                was
            }
            None => return Err(crate::abi::errno::ENOENT),
        }
    };
    if marked {
        return Ok(());
    }
    let attached = {
        let mut g = SHM_REGIONS.lock();
        let slot = match g.iter().position(|s| matches!(s, Some(r) if r.handle == handle)) {
            Some(i) => i,
            None => return Err(crate::abi::errno::ENOENT),
        };
        let r = g[slot].as_mut().expect("checked present");
        r.refs == 0
    };
    if attached {
        // no one mapped: free now, same as a last-detach
        shm_release_n(handle, 0);
    }
    Ok(())
}


/// Every virtual page of `owner` backed by a shared/device/DMA grant.
fn shared_va_set(owner: u64) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    for (&(o, va), m) in MAPPINGS.lock().iter() {
        if o == owner && matches!(m.kind, GrantKind::Device | GrantKind::Dma | GrantKind::Shared) {
            for f in 0..m.frames {
                out.insert(va + f * FRAME_SIZE);
            }
        }
    }
    out
}

pub fn clone_user_as(parent_root: usize) -> Result<usize, i64> {
    let parent_owner = parent_root as u64;
    let shared = shared_va_set(parent_owner);
    let mut child = vmm::AddressSpace::new();
    child.clone_kernel_half(vmm::kernel_root());
    let mut parent = vmm::AddressSpace::from_root(parent_root);
    // Parent PTEs are demoted to read-only below.
    let shootdown = crate::task::sched::count_users_of_root(parent_root) > 1;

    // Collect first: the parent's PTEs are demoted below
    let mut leaves: Vec<(usize, usize, u64)> = Vec::new();
    parent.for_each_user_leaf(&mut |va, phys, flags| leaves.push((va, phys, flags)));

    // (va, phys, original leaf flags) for private leaves already shared
    let mut undo: Vec<(usize, usize, u64)> = Vec::new();
    let mut ok = true;
    for (va, phys, flags) in leaves {
        let leaf_flags = flags | vmm::PRESENT;
        if shared.contains(&va) {
            // shared/device aliases are already the same page in both spaces
            if unsafe { !child.try_map_page(va, phys, leaf_flags) } {
                ok = false;
                break;
            }
            continue;
        }

        // Private page: the child aliases it and both sides become read-only if either could
        cow_share(phys);
        let mut parent_flags = leaf_flags;
        if flags & vmm::WRITABLE != 0 {
            parent_flags = (parent_flags & !vmm::WRITABLE) | vmm::COW;
            // SAFETY: this leaf is present in the parent's own tables.
            unsafe { parent.remap_page(va, phys, parent_flags) };
            vmm::invlpg(va);
            if shootdown {
                let _ = crate::smp::ipi::tlb_shootdown(va);
            }
        }
        if unsafe { !child.try_map_page(va, phys, parent_flags) } {
            // Undo this leaf before the common rollback below.
            let still_ours = parent
                .translate(va)
                .is_some_and(|(p, _)| p & !(FRAME_SIZE - 1) == phys);
            if still_ours {
                unsafe { parent.remap_page(va, phys, leaf_flags) };
                vmm::invlpg(va);
                if shootdown {
                    let _ = crate::smp::ipi::tlb_shootdown(va);
                }
            }
            let _ = cow_drop(phys);
            ok = false;
            break;
        }
        undo.push((va, phys, leaf_flags));
    }
    if !ok {
        // The child only holds aliases: freeing its tables first is enough
        let space = vmm::AddressSpace::from_root(child.root());
        space.for_each_user_table(&mut |table_phys| pmm::free_frame(table_phys));
        // Put every already-shared parent page back and drop the share we added.
        for (va, phys, old_flags) in undo.into_iter().rev() {
            let still_ours = parent
                .translate(va)
                .is_some_and(|(p, _)| p & !(FRAME_SIZE - 1) == phys);
            if still_ours {
                unsafe { parent.remap_page(va, phys, old_flags) };
                vmm::invlpg(va);
                if shootdown {
                    let _ = crate::smp::ipi::tlb_shootdown(va);
                }
            }
            let _ = cow_drop(phys);
        }
        crate::log::kwarn!("clone_user_as: out of frames cloning a user address space");
        // ENOMEM, not ENOSYS
        return Err(crate::abi::errno::ENOMEM);
    }

    // The grant records belong to an address space, so the child needs its own copies.
    let parent_maps: Vec<(usize, Mapping)> = MAPPINGS
        .lock()
        .iter()
        .filter(|(&(o, _), _)| o == parent_owner)
        .map(|(&(_, va), &m)| (va, m))
        .collect();
    let child_owner = child.root() as u64;
    {
        let mut g = MAPPINGS.lock();
        for (va, m) in &parent_maps {
            let mut copy = *m;
            copy.owner = child_owner;
            if copy.kind == GrantKind::Anon {
                // the child's anon pages were copied above
                copy.phys_base = 0;
            }
            g.insert((child_owner, *va), copy);
        }
    }

    // One region reference per inherited shared alias or file-backed lazy mapping
    for (_, m) in &parent_maps {
        if holds_region_ref(m) {
            shm_retain(m.handle);
        }
    }
    clone_file_regions(parent_owner, child.root() as u64);
    Ok(child.root())
}

pub fn destroy_user_as(root: usize) {
    teardown_user_space(root, true);
}

static DEFERRED_ROOTS: Spinlock<Vec<(usize, u64)>> = Spinlock::new(Vec::new());

pub fn destroy_user_as_deferred_root(root: usize) {
    // Do not touch the page tables here. The task that owned this root may still be executing
    let mut q = DEFERRED_ROOTS.lock();
    if !q.iter().any(|(r, _)| *r == root) {
        q.push((root, crate::time::ticks()));
    }
}

pub fn reap_dead_user_roots(now: u64) {
    if DEFERRED_ROOTS.lock().is_empty() {
        return;
    }
    const GRACE_TICKS: u64 = 40;
    let mut keep: Vec<(usize, u64)> = Vec::new();
    let mut dead: Vec<usize> = Vec::new();
    for (root, at) in DEFERRED_ROOTS.lock().drain(..) {
        let installed = (0..crate::smp::cpu_count().min(crate::smp::MAX_CPUS))
            .any(|c| crate::task::sched::active_root(c) == Some(root));
        if now.saturating_sub(at) < GRACE_TICKS || installed {
            keep.push((root, at));
        } else {
            dead.push(root);
        }
    }
    *DEFERRED_ROOTS.lock() = keep;
    for root in dead {
        teardown_user_space(root, true);
    }
}

fn teardown_user_space(root: usize, drop_root: bool) {
    // the address space is going away, so its break goes with it
    crate::task::sched::forget_brk(root);
    let owner = root as u64;
    let shared = shared_va_set(owner);
    let space = vmm::AddressSpace::from_root(root);
    space.for_each_user_leaf(&mut |va, phys, _flags| {
        if shared.contains(&va) {
            // shared/device leaves release through their region refcount below (or belong to hardware)
            return;
        }
        if cow_drop(phys) {
            pmm::free_frame(phys);
        }
    });
    if drop_root {
        space.for_each_user_table(&mut |table_phys| pmm::free_frame(table_phys));
    } else {
        space.for_each_user_table_keep_root(&mut |table_phys| pmm::free_frame(table_phys));
    }
    // one mapping reference per shared alias this address space held
    let mut sets: BTreeMap<u64, u32> = BTreeMap::new();
    let maps: Vec<Mapping> = MAPPINGS
        .lock()
        .iter()
        .filter(|(&(o, _), _)| o == owner)
        .map(|(_, &m)| m)
        .collect();
    for m in maps {
        if holds_region_ref(&m) {
            *sets.entry(m.handle).or_insert(0) += 1;
        }
    }
    for (h, n) in sets {
        shm_release_n(h, n);
    }
    // The root is finished
    clear_file_regions(owner);
    MAPPINGS.lock().retain(|&(o, _), _| o != owner);
}
