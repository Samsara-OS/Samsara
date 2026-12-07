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
    phys_base: usize,
    frames: usize,
    /// task id that established this grant (lets `SHM_DESTROY` find it)
    owner: u64,
    handle: u64,
}

fn cur_id() -> u64 {
    crate::task::sched::current_task_id()
        .map(|t| t.0 as u64)
        .unwrap_or(0)
}

static NEXT_ANON_VA: AtomicUsize = AtomicUsize::new(0x0000_4000_0000);

static MAPPINGS: Spinlock<BTreeMap<usize, Mapping>> = Spinlock::new(BTreeMap::new());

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
    (0..frames).all(|i| aspace.translate(va + i * FRAME_SIZE).is_none())
}

/// Reserve `frames` pages of anonymous virtual address space that are not
/// already occupied in `aspace`.
///
/// The bump pointer is shared by every process, but virtual addresses are
/// per address space: handing a process a range another process happens to
/// use is fine, while handing it one *it* already uses silently rewrites its
/// own image (ld-musl's text at `0x80000000` is the one this used to hit).
/// So the bump only supplies a candidate, and the address space decides
/// whether it is free.
fn alloc_va_in(aspace: &vmm::AddressSpace, frames: usize) -> Option<usize> {
    let len = frames.checked_mul(FRAME_SIZE)?;
    if len == 0 {
        return None;
    }
    // stay below the stacks parked near the top of the user window; once the
    // sweep reaches the limit, resume from a high, empty base.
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

fn discard_range(va: usize, frames: usize) -> Result<(), i64> {
    let end = va + frames * FRAME_SIZE;
    let as_root = crate::task::sched::current_as_root().ok_or(crate::abi::errno::EPERM)?;

    // overlapping grants of this address space, collected up front
    let me = cur_id();
    let overlapping: Vec<(usize, Mapping)> = MAPPINGS
        .lock()
        .iter()
        .filter(|(&gva, m)| {
            let gend = gva + m.frames * FRAME_SIZE;
            m.owner == me && gva < end && va < gend
        })
        .map(|(&gva, &m)| (gva, m))
        .collect();

    let mut aspace = vmm::AddressSpace::from_root(as_root);

    let mut release: Vec<u64> = Vec::new();
    let mut retain: Vec<u64> = Vec::new();
    for (gva, m) in overlapping {
        let gend = gva + m.frames * FRAME_SIZE;
        let cut_lo = if va > gva { va } else { gva };
        let cut_hi = if end < gend { end } else { gend };

        // overlapping frames: unmap, then free
        let first = (cut_lo - gva) / FRAME_SIZE;
        let last = (cut_hi - gva) / FRAME_SIZE;
        for i in first..last {
            let a = gva + i * FRAME_SIZE;
            // SAFETY: these frames are this process's, named by its grant
            unsafe {
                aspace.unmap_page(a);
                vmm::invlpg(a);
            }
        }
        // a device window is hardware, not RAM; shared frames belong to their
        // region and survive until its last descriptor and alias are gone
        if m.kind == GrantKind::Anon {
            for i in first..last {
                pmm::free_frame(m.phys_base + i * FRAME_SIZE);
            }
        }

        take(gva);

        // survivors become their own grants, so a mapping larger than the cut
        // keeps working on both sides of the hole
        let left = cut_lo > gva;
        let right = cut_hi < gend;
        if m.kind == GrantKind::Shared {
            if !left && !right {
                // the whole alias is gone: drop one mapping reference
                release.push(m.handle);
            } else if left && right {
                // the cut split one alias into two: the region gains a
                // mapping reference to match
                retain.push(m.handle);
            }
        }
        if left {
            let kept = (cut_lo - gva) / FRAME_SIZE;
            record(gva, m.phys_base, kept, m.kind, m.owner, m.handle);
        }
        if right {
            let kept = (gend - cut_hi) / FRAME_SIZE;
            record(
                cut_hi,
                m.phys_base + (cut_hi - gva) / FRAME_SIZE * FRAME_SIZE,
                kept,
                m.kind,
                m.owner,
                m.handle,
            );
        }
    }
    for h in retain {
        shm_retain(h);
    }
    for h in release {
        shm_release_n(h, 1);
    }

    // whatever is still present in the range was never a grant
    let mut present: Vec<usize> = Vec::new();
    aspace.for_each_user_leaf(&mut |a: usize, _phys: usize, _flags: u64| {
        if va <= a && a < end {
            present.push(a);
        }
    });
    for a in present {
        // SAFETY: the page is mapped in this process's page table at an
        // address the caller just got the right to overwrite
        unsafe {
            aspace.unmap_page(a);
            vmm::invlpg(a);
        }
    }
    Ok(())
}

pub fn map_anon_at(frames: usize, va: usize) -> Result<usize, i64> {
    if frames == 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    // a misaligned address is a caller mistake; rounding down could map
    // memory it never asked for
    if va % FRAME_SIZE != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    let Some(as_root) = crate::task::sched::current_as_root() else {
        return Err(crate::abi::errno::EPERM);
    };
    discard_range(va, frames)?;
    reserve_above(va + frames * FRAME_SIZE);

    let mut aspace = vmm::AddressSpace::from_root(as_root);
    let flags = vmm::USER_ACCESSIBLE | vmm::WRITABLE | vmm::NO_EXECUTE;
    let Some(phys_base) = pmm::alloc_contiguous(frames) else {
        return Err(crate::abi::errno::ENOMEM);
    };
    for i in 0..frames {
        let phys = phys_base + i * FRAME_SIZE;
        // zero the fresh frame before it becomes reachable
        unsafe {
            core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, FRAME_SIZE);
            aspace.map_page(va + i * FRAME_SIZE, phys, flags);
            vmm::invlpg(va + i * FRAME_SIZE);
        }
    }
    record(va, phys_base, frames, GrantKind::Anon, cur_id(), 0);
    crate::log::kdebug!("umem: anon {} frames fixed at {:#x}", frames, va);
    Ok(va)
}

pub fn reserve_image_va(frames: usize) -> Option<usize> {
    if frames == 0 {
        return None;
    }
    alloc_va(frames)
}

/// `reserve_image_va` for an address space that is still being built and is
/// not the caller's current one (the ELF loader's thread block).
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
    MAPPINGS.lock().insert(
        va,
        Mapping {
            kind,
            phys_base: phys,
            frames,
            owner,
            handle,
        },
    );
}

fn lookup(va: usize) -> Option<Mapping> {
    MAPPINGS.lock().get(&va).copied()
}

fn take(va: usize) -> Option<Mapping> {
    MAPPINGS.lock().remove(&va)
}

pub fn map_anon(frames: usize) -> Option<usize> {
    if frames == 0 {
        return None;
    }
    let as_root = crate::task::sched::current_as_root()?;
    let mut aspace = vmm::AddressSpace::from_root(as_root);
    let va = alloc_va(frames)?;

    let flags = vmm::USER_ACCESSIBLE | vmm::WRITABLE | vmm::NO_EXECUTE;
    let phys_base = pmm::alloc_contiguous(frames)?;
    for i in 0..frames {
        let phys = phys_base + i * FRAME_SIZE;
        // zero the fresh frame before it becomes reachable
        unsafe {
            core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, FRAME_SIZE);
            aspace.map_page(va + i * FRAME_SIZE, phys, flags);
            vmm::invlpg(va + i * FRAME_SIZE);
        }
    }
    record(va, phys_base, frames, GrantKind::Anon, cur_id(), 0);
    // the task name turns a bare bump line into an audit trail
    crate::log::kdebug!(
        "umem: anon {} frames at {:#x} (task \"{}\")",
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
    for i in 0..m.frames {
        let a = va + i * FRAME_SIZE;
        // SAFETY: these are the frames this process mapped and is now giving
        // back; the VA range was recorded by `map_anon` for this owner
        unsafe {
            aspace.unmap_page(a);
            vmm::invlpg(a);
        }
    }
    // recycle only after unreachable, so a stray access during the window
    // faults instead of reading someone else's page
    for i in 0..m.frames {
        pmm::free_frame(m.phys_base + i * FRAME_SIZE);
    }
    take(va);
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
    // PROT_NONE can't be done by clearing bits alone — it needs the user bit
    // gone too, which isn't expressible here
    if prot == 0 {
        return Err(crate::abi::errno::ENOSYS);
    }
    let as_root = match crate::task::sched::current_as_root() {
        Some(r) => r,
        None => return Err(crate::abi::errno::EPERM),
    };
    let mut aspace = vmm::AddressSpace::from_root(as_root);
    let mut flags = vmm::USER_ACCESSIBLE;
    if prot & PROT_WRITE != 0 {
        flags |= vmm::WRITABLE;
    }
    if prot & PROT_EXEC == 0 {
        flags |= vmm::NO_EXECUTE;
    }
    for i in 0..m.frames {
        let a = va + i * FRAME_SIZE;
        // SAFETY: the range belongs to this process and `m.phys_base` is the
        // base of exactly `m.frames` frames recorded at map_anon time
        unsafe {
            aspace.remap_page(a, m.phys_base + i * FRAME_SIZE, flags);
            vmm::invlpg(a);
        }
    }
    Ok(())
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
    let mut aspace = vmm::AddressSpace::from_root(root);
    let mut flags = 0u64;
    if prot & PROT_WRITE != 0 {
        flags |= vmm::WRITABLE;
    }
    if prot & PROT_EXEC == 0 {
        flags |= vmm::NO_EXECUTE;
    }
    if prot != PROT_NONE {
        flags |= vmm::USER_ACCESSIBLE;
    }
    let mut page = va;
    while page < end {
        let (phys, _) = aspace.translate(page).ok_or(crate::abi::errno::EFAULT)?;
        // SAFETY: the target page is already mapped in the current user's
        // address space; only its leaf permissions are changed.
        unsafe {
            aspace.remap_page(page, phys & !(FRAME_SIZE - 1), flags);
            vmm::invlpg(page);
        }
        page += FRAME_SIZE;
    }
    Ok(())
}

/// Remove a user mapping range, freeing frames owned by tracked mmap grants.
/// Grow or shrink a mapping.  Only shared memfd aliases can move: their
/// backing frames live in the region, so the new alias reuses them and the
/// old pages are simply unmapped.  Anonymous mappings keep the old behaviour
/// callers expect (failure is a valid realloc fallback).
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
        // Wayland only grows, and shrinking would need the mapping's tail
        // handed back one page at a time.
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
    let new_va = shm_map_pages(m.handle, &phys[..new_pages])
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
    // SAFETY: registered device memory, never kernel RAM; the destination VA
    // is freshly reserved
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
    /// backing frames.  memfd regions are contiguous and grow in place when
    /// possible; SysV regions keep the older frame-at-a-time allocation.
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
    // SAFETY: the frames belong to the region and the VAs are freshly
    // reserved; each page is flushed after mapping
    unsafe {
        for (i, &p) in phys.iter().enumerate() {
            aspace.map_page(va + i * FRAME_SIZE, p, flags);
            vmm::invlpg(va + i * FRAME_SIZE);
        }
    }
    record(va, phys[0], phys.len(), GrantKind::Shared, cur_id(), handle);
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
            .filter(|(_, m)| {
                m.kind == GrantKind::Shared && m.handle == handle && m.owner == owner
            })
            .map(|(va, m)| (*va, m.frames))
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
            // a memfd stays alive while either a descriptor or a mapping
            // still names it; SysV regions have no descriptor side.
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
const F_SEAL_ALL: u32 = F_SEAL_SEAL
    | F_SEAL_SHRINK
    | F_SEAL_GROW
    | F_SEAL_WRITE
    | F_SEAL_FUTURE_WRITE;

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

/// create an anonymous, sealable file.  The region starts empty; `ftruncate`
/// or `fallocate` gives it a size.  The returned handle becomes the node's
/// `shared_handle` and the key for every later operation.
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
        sealing_allowed: flags & MFD_ALLOW_SEALING != 0,
        seals: 0,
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

/// Drop one descriptor reference; free the region only when no mapping or
/// descriptor still names it.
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
    // Linux only accepts seals on a memfd created with MFD_ALLOW_SEALING,
    // and F_SEAL_SEAL freezes the set for good.
    if !r.sealing_allowed || r.seals & F_SEAL_SEAL != 0 {
        return Err(crate::abi::errno::EPERM);
    }
    r.seals |= seals;
    Ok(())
}

/// Resize the file, appending or releasing whole frames as needed.  Live
/// aliases keep their existing pages; new pages are mapped page-by-page by
/// `mmap`/`mremap`, so the backing frames need not be contiguous.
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
    let old_frames = r.phys.len();
    if new_frames == old_frames {
        r.size = size;
        return Ok(());
    }
    if new_frames < old_frames && r.seals & F_SEAL_SHRINK != 0 {
        return Err(crate::abi::errno::EPERM);
    }
    if new_frames > old_frames && r.seals & F_SEAL_GROW != 0 {
        return Err(crate::abi::errno::EPERM);
    }
    if new_frames < old_frames && r.refs != 0 {
        // Shrinking under a live mapping would leave its tail pointing at
        // freed frames; Linux only faults on access past the new EOF.
        return Err(crate::abi::errno::EBUSY);
    }

    if new_frames > old_frames {
        // Append frames rather than moving the region.  Existing aliases keep
        // their old pages; `mmap`/`mremap` map the new tail page-by-page, so
        // the backing frames do not need to be physically contiguous.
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
    if end > size && seals & F_SEAL_GROW == 0 {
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
    let mut flags = vmm::USER_ACCESSIBLE;
    if prot & PROT_WRITE != 0 {
        flags |= vmm::WRITABLE;
    }
    if prot & PROT_EXEC == 0 {
        flags |= vmm::NO_EXECUTE;
    }
    // SAFETY: the frames belong to the region and the VAs are freshly
    // reserved; each page is flushed after mapping
    unsafe {
        for (i, &p) in phys.iter().enumerate() {
            aspace.map_page(va + i * FRAME_SIZE, p, flags);
            vmm::invlpg(va + i * FRAME_SIZE);
        }
    }
    record(va, phys[0], phys.len(), GrantKind::Shared, cur_id(), handle);
    Some(va)
}

/// Map a window of a memfd as a shared alias of its frames.  Every process
/// that maps the same file sees the same bytes, which is exactly the wl_shm
/// contract.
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
        if r.seals & F_SEAL_WRITE != 0 && prot & PROT_WRITE != 0 {
            return Err(crate::abi::errno::EPERM);
        }
        let first = off / FRAME_SIZE;
        // The caller may ask for a length that rounds past EOF: Linux maps
        // the whole partial last page and only faults on access well beyond
        // it.  What must exist is a backing frame for every mapped page.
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

/// SysV shared memory (`shmget` / `shmat` / `shmdt` / `shmctl(IPC_RMID)`),
/// layered on the region store the fork-inheritance grants and the
/// SHM_CREATE/SHM_MAP/SHM_DESTROY syscalls already use: an anonymous
/// `SharedRegion` addressed by its handle, plus a key-row for shmget's
/// find-or-create semantics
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

// frames go back through exactly one path (freed here directly, or through
// `shm_release_n` on last detach), so a segment cannot be freed twice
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
    // IPC_PRIVATE segments register under their own id: the X server's
    // MIT-SHM attach resolves a client segment via shmget(shmid, 0, 0)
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
                // removed segments stay allocated only while still attached;
                // unreachable by key, like linux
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

/// attach: map the segment's frames and return the virtual base. the kernel
/// picks the address; a nonzero `addr` is refused, not mis-mapped
pub fn sysv_shmat(handle: u64, addr: u64) -> Result<usize, i64> {
    if cur_id() == 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    if addr != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    shm_map(handle)
}

/// detach: drop the caller's mapping at `va`; free the segment if it was
/// RMID-removed and this was the last attach
pub fn sysv_shmdt(va: usize) -> Result<(), i64> {
    let owner = cur_id();
    if owner == 0 {
        return Err(crate::abi::errno::EPERM);
    }
    let (frames, handle) = {
        let g = MAPPINGS.lock();
        let m = g.get(&va).filter(|m| {
            matches!(m.kind, GrantKind::Shared) && m.owner == owner
        });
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

/// shmctl(IPC_RMID): mark the segment for destruction; frames go away when
/// the last attached mapping detaches, or right away if none is attached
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


fn active_shared_map() -> BTreeMap<usize, usize> {
    let mut out = BTreeMap::new();
    for (&va, m) in MAPPINGS.lock().iter() {
        if matches!(m.kind, GrantKind::Device | GrantKind::Dma | GrantKind::Shared) {
            for f in 0..m.frames {
                out.insert(va + f * FRAME_SIZE, m.phys_base + f * FRAME_SIZE);
            }
        }
    }
    out
}

pub fn clone_user_as(parent_root: usize) -> Result<usize, i64> {
    let shared = active_shared_map();
    let mut child = vmm::AddressSpace::new();
    child.clone_kernel_half(vmm::kernel_root());
    let parent = vmm::AddressSpace::from_root(parent_root);

    let mut ok = true;
    let mut shared_leaf_vas: BTreeSet<usize> = BTreeSet::new();
    parent.for_each_user_leaf(&mut |va, phys, flags| {
        if !ok {
            return;
        }
        let flags = flags | vmm::PRESENT;
        if let Some(sp) = shared.get(&va) {
            // SAFETY: shared physical frame; freshly built child tables
            unsafe { child.map_page(va, *sp, flags) };
            shared_leaf_vas.insert(va);
            return;
        }
        let np = match pmm::alloc_frame() {
            Some(f) => f,
            None => {
                ok = false;
                return;
            }
        };
        // SAFETY: both aliases live in the kernel half; frame sizes match, so
        // the iterative copy is exact
        unsafe {
            core::ptr::copy_nonoverlapping(
                phys_to_virt(phys) as *const u8,
                phys_to_virt(np) as *mut u8,
                FRAME_SIZE,
            );
            child.map_page(va, np, flags);
        }
    });
    if !ok {
        // abandon what was built: frames back to the PMM
        destroy_user_as(child.root());
        crate::log::kwarn!("clone_user_as: out of frames cloning a user address space");
        // ENOMEM, not ENOSYS
        return Err(crate::abi::errno::ENOMEM);
    }
    // Mirror `teardown_user_space` exactly: one reference per inherited alias
    // (a region may be mapped at several VAs), not one per region.
    let retained: Vec<u64> = MAPPINGS
        .lock()
        .iter()
        .filter(|(&va, m)| m.kind == GrantKind::Shared && shared_leaf_vas.contains(&va))
        .map(|(_, m)| m.handle)
        .collect();
    for handle in retained {
        shm_retain(handle);
    }
    Ok(child.root())
}

pub fn destroy_user_as(root: usize) {
    teardown_user_space(root, true);
}

static DEFERRED_ROOTS: Spinlock<Vec<(usize, u64)>> = Spinlock::new(Vec::new());

pub fn destroy_user_as_deferred_root(root: usize) {
    teardown_user_space(root, false);
    DEFERRED_ROOTS
        .lock()
        .push((root, crate::time::ticks()));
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
        pmm::free_frame(root);
    }
}

fn teardown_user_space(root: usize, drop_root: bool) {
    // the address space is going away, so its break goes with it; a later
    // address space may reuse this root frame.
    crate::task::sched::forget_brk(root);
    let shared: Vec<usize> = active_shared_map().values().copied().collect();
    let space = vmm::AddressSpace::from_root(root);
    let mut shared_leaf_vas: BTreeSet<usize> = BTreeSet::new();
    space.for_each_user_leaf(&mut |va, phys, _flags| {
        if shared.contains(&phys) {
            // shared leaves release through their region refcount below, not here
            shared_leaf_vas.insert(va);
            return;
        }
        pmm::free_frame(phys);
    });
    if drop_root {
        space.for_each_user_table(&mut |table_phys| pmm::free_frame(table_phys));
    } else {
        space.for_each_user_table_keep_root(&mut |table_phys| pmm::free_frame(table_phys));
    }
    // release exactly one mapping set per region per VA this address space held
    let mut sets: BTreeMap<u64, u32> = BTreeMap::new();
    for (&vb, m) in MAPPINGS.lock().iter() {
        if matches!(m.kind, GrantKind::Shared) && shared_leaf_vas.contains(&vb) {
            *sets.entry(m.handle).or_insert(0) += 1;
        }
    }
    for (h, n) in sets {
        shm_release_n(h, n);
    }
}
