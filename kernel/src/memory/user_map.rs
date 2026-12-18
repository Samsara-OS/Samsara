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
    /// Physical base for grants whose backing is a contiguous or aliased
    /// range (shared memory, device windows, DMA).  Anonymous mappings are
    /// populated page by page, so they leave this zero and are freed through
    /// their page-table translations instead.
    phys_base: usize,
    frames: usize,
    /// address-space root that established this grant (lets `SHM_DESTROY`
    /// find it); threads of one process share it
    owner: u64,
    handle: u64,
    /// mmap-style protection bits, kept so a lazily populated page is mapped
    /// with the protection in force when it faults.
    prot: u32,
    /// the range is reserved but its anonymous pages are populated on fault.
    lazy: bool,
}

fn cur_id() -> u64 {
    // Grants belong to the address space, not to one thread of it.  CLONE_VM
    // threads share page tables, and Mesa frees mappings from a worker
    // thread other than the one that created them; a task-id owner made
    // those frees miss and leak every frame.
    crate::task::sched::current_as_root()
        .map(|root| root as u64)
        .unwrap_or(0)
}

static NEXT_ANON_VA: AtomicUsize = AtomicUsize::new(0x0000_4000_0000);

/// Grants are keyed by `(address-space root, virtual address)`.  One process's
/// stack, heap and mmap regions routinely sit at the same addresses as another
/// process's, so a VA-only key would let one address space overwrite another's
/// record (and would make a page fault resolve to the wrong grant).
static MAPPINGS: Spinlock<BTreeMap<(u64, usize), Mapping>> = Spinlock::new(BTreeMap::new());

/// Extra references to a physical frame beyond the first mapping.  Fork adds
/// one per shared leaf; teardown and CoW faults remove one.  A frame with a
/// zero/absent count has exactly one remaining owner, so it is freed when that
/// owner lets go.
static COW_SHARES: Spinlock<BTreeMap<usize, u32>> = Spinlock::new(BTreeMap::new());

fn cow_share(phys: usize) {
    *COW_SHARES.lock().entry(phys).or_insert(0) += 1;
}

fn cow_refs(phys: usize) -> u32 {
    COW_SHARES.lock().get(&phys).copied().unwrap_or(0)
}

/// Drop one reference.  Returns true when the caller owns the last reference
/// and may return the frame to the PMM.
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
/// A lazily populated grant has reserved the address without installing PTEs,
/// so the page tables alone are not enough: the grant record counts as use.
fn va_range_free(aspace: &vmm::AddressSpace, va: usize, frames: usize) -> bool {
    let Some(len) = frames.checked_mul(FRAME_SIZE) else {
        return false;
    };
    let Some(end) = va.checked_add(len) else {
        return false;
    };
    // Walk only present leaves instead of probing every 4 KiB of a multi-GB
    // reservation (a 6 GB Wasm guard would otherwise take 1.5M page-table
    // translations just to choose an address).
    let mut occupied = false;
    aspace.for_each_user_leaf(&mut |a: usize, _phys: usize, _flags: u64| {
        if va <= a && a < end {
            occupied = true;
        }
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
    MAPPINGS.lock().iter().any(|(&(o, gva), m)| {
        o == owner && gva < end && va < gva + m.frames * FRAME_SIZE
    })
}

/// A range is free for a new mapping when neither page tables nor grant
/// metadata already describe it.
pub fn range_is_free(va: usize, frames: usize) -> bool {
    let Some(root) = crate::task::sched::current_as_root() else {
        return false;
    };
    let aspace = vmm::AddressSpace::from_root(root);
    va_range_free(&aspace, va, frames)
}

/// Whether `va .. va + frames * PAGE` belongs to the current address space,
/// even if its pages have not faulted in yet.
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
        .filter(|(&(owner, gva), m)| {
            let gend = gva + m.frames * FRAME_SIZE;
            owner == me && gva < end && va < gend
        })
        .map(|(&(_, gva), &m)| (gva, m))
        .collect();

    let mut aspace = vmm::AddressSpace::from_root(as_root);

    let mut release: Vec<u64> = Vec::new();
    let mut retain: Vec<u64> = Vec::new();
    for (gva, m) in overlapping {
        let gend = gva + m.frames * FRAME_SIZE;
        let cut_lo = if va > gva { va } else { gva };
        let cut_hi = if end < gend { end } else { gend };

        // Overlapping frames: unmap and, for anonymous RAM, free the frame
        // the page table actually names.  Lazy mappings may have no page, and
        // a forked or split mapping need not be physically contiguous.
        let first = (cut_lo - gva) / FRAME_SIZE;
        let last = (cut_hi - gva) / FRAME_SIZE;
        if m.kind == GrantKind::Anon && m.lazy {
            // Multi-GB reservations can be unmapped with only a handful of
            // faulted pages; walk the present user leaves instead of every
            // page of the reservation.
            let mut present = Vec::new();
            aspace.for_each_user_leaf(&mut |a: usize, _phys: usize, _flags: u64| {
                if cut_lo <= a && a < cut_hi {
                    present.push(a);
                }
            });
            for a in present {
                unsafe {
                    let phys = aspace.unmap_page(a);
                    vmm::invlpg(a);
                    if let Some(p) = phys {
                        if cow_drop(p) {
                            pmm::free_frame(p);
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
                                pmm::free_frame(p);
                            }
                        }
                    }
                }
            }
        }

        take_owned(me, gva);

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
        // Anonymous grants are addressed through their page tables, so the
        // surviving halves keep no physical base.  The aliased kinds keep the
        // base of their backing range.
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
                gva, base_at(0), kept, m.kind, m.owner, m.handle, m.prot, m.lazy,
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

/// Eagerly populated anonymous mapping at a caller-chosen address.  Kept for
/// callers that must have the pages present immediately (the file-backed
/// `mmap` path copies into them before returning).
pub fn map_anon_at(frames: usize, va: usize) -> Result<usize, i64> {
    map_anon_at_mode(frames, va, false, PROT_READ | PROT_WRITE)
}

/// Reserve anonymous address space and populate its pages on first touch.
pub fn map_anon_at_lazy(frames: usize, va: usize) -> Result<usize, i64> {
    map_anon_at_lazy_prot(frames, va, PROT_READ | PROT_WRITE)
}

/// Like `map_anon_at_lazy`, recording the caller's protection immediately.
/// This is the multi-gigabyte reservation path (Wasm/JIT guard regions): it
/// installs no PTEs and commits no physical RAM until a page faults in.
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

    let owner = cur_id();
    if lazy {
        record_full(
            va, 0, frames, GrantKind::Anon, owner, 0, prot, true,
        );
        crate::log::kdebug!("umem: anon {} frames lazily at {:#x}", frames, va);
        return Ok(va);
    }

    let mut aspace = vmm::AddressSpace::from_root(as_root);
    let flags = pte_flags(prot);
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
    record_full(va, phys_base, frames, GrantKind::Anon, owner, 0, prot, false);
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
    record_full(
        va,
        phys,
        frames,
        kind,
        owner,
        handle,
        PROT_READ | PROT_WRITE,
        false,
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
        },
    );
}

/// Page-table flags for a protection mask.  A PROT_NONE page stays present
/// when mprotect remaps it, but loses the user bit.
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
    for i in 0..m.frames {
        let a = va + i * FRAME_SIZE;
        // SAFETY: these are the frames this process mapped and is now giving
        // back; the VA range was recorded by `map_anon` for this owner
        unsafe {
            let phys = aspace.unmap_page(a);
            vmm::invlpg(a);
            // recycle only after unreachable, so a stray access during the
            // window faults instead of reading someone else's page
            if let Some(p) = phys {
                if cow_drop(p) {
                    pmm::free_frame(p);
                }
            }
        }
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
    // The shared range path already knows how to split lazy metadata, skip
    // pages that have not faulted in, and keep CoW pages read-only.
    protect_range(va, size, prot)
}

/// Split lazy grants at a changed protection range.  A partial mprotect of a
/// reserved region must leave the untouched head and tail with their old bits,
/// otherwise a later fault would map them with the wrong protection.
fn protect_lazy_metadata(owner: u64, va: usize, end: usize, prot: u32) {
    let mut g = MAPPINGS.lock();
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
            handle: 0,
            prot: bits,
            lazy: true,
        };
        if cut_lo > gva {
            g.insert((owner, gva), piece(gva, cut_lo, m.prot));
        }
        g.insert((owner, cut_lo), piece(cut_lo, cut_hi, prot));
        if cut_hi < gend {
            g.insert((owner, cut_hi), piece(cut_hi, gend, m.prot));
        }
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

    // Snapshot reservations once: checking the grant map inside the page loop
    // turned mprotect of a multi-GB lazily reserved range into O(pages * grants)
    // lock acquisitions and made PROT_NONE -> RW transitions unusably slow.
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
                    // A frame still shared with a forked address space must
                    // stay read-only and CoW-marked; the write fault will
                    // make the private copy.
                    if cow_refs(frame) > 0 {
                        page_flags &= !vmm::WRITABLE;
                        page_flags |= vmm::COW;
                    }
                } else {
                    page_flags &= !vmm::COW;
                }
                // SAFETY: the target page is already mapped in the current
                // user's address space; only its leaf permissions are changed.
                unsafe {
                    aspace.remap_page(page, frame, page_flags);
                    vmm::invlpg(page);
                }
            }
            None => {
                // A lazy grant may have no PTE yet.  Anything else absent is
                // the EFAULT mprotect has always reported here.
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
    Ok(())
}

/// Populate one lazily reserved page.  The grant lock is held across the
/// allocation and page-table write so a concurrent munmap cannot free the
/// range underneath us; the lock order is grant -> PMM, the same order the
/// teardown paths use.
fn populate_page(owner: u64, page: usize, write: bool, execute: bool) -> bool {
    let g = MAPPINGS.lock();
    let Some((_start, m)) = lookup_containing_locked(&g, owner, page) else {
        return false;
    };
    if m.kind != GrantKind::Anon || !m.lazy {
        return false;
    }
    if write && m.prot & PROT_WRITE == 0 {
        return false;
    }
    if execute && m.prot & PROT_EXEC == 0 {
        return false;
    }
    if !write && !execute && m.prot & (PROT_READ | PROT_WRITE | PROT_EXEC) == 0 {
        return false;
    }

    let Some(phys) = pmm::alloc_frame() else {
        return false;
    };
    // zero before the page becomes reachable
    unsafe {
        core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, FRAME_SIZE);
    }
    let mut aspace = vmm::AddressSpace::from_root(owner as usize);
    let mapped = unsafe { aspace.try_map_page(page, phys, pte_flags(m.prot)) };
    if !mapped {
        // Another thread may have won the race for this page.  That is a
        // successful fault if the page is now present; otherwise the
        // page-table allocation failed.
        let present = aspace.translate(page).is_some();
        pmm::free_frame(phys);
        return present;
    }
    vmm::invlpg(page);
    true
}

/// Make every page of a user range present, populating lazy anonymous
/// grants as needed.  Syscall buffer validation uses this instead of a bare
/// translation check: on Linux, touching a reserved page is what faults it
/// in, and `read(fd, mmap_buffer, n)` does exactly that without a prior user
/// store.
pub fn ensure_user_range(ptr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let Some(end) = ptr.checked_add(len) else {
        return false;
    };
    let Some(root) = crate::task::sched::current_as_root() else {
        return false;
    };
    let aspace = vmm::AddressSpace::from_root(root);
    let mut page = ptr & !(FRAME_SIZE - 1);
    let last = (end - 1) & !(FRAME_SIZE - 1);
    while page <= last {
        match aspace.translate(page) {
            Some((_, entry)) => {
                // A syscall may write through the mutable slice user_bytes()
                // hands it.  Break a shared CoW page first so that write does
                // not fault in ring 0.  A read-only mapping simply stays
                // read-only; the syscall is expected to read it.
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

/// A write to a CoW page: either make it writable again when this is the last
/// mapping, or copy the frame and leave the old one to the other mappings.
fn cow_fault(addr: usize, error: u64) -> bool {
    if error & (PF_PRESENT | PF_WRITE | PF_USER) != (PF_PRESENT | PF_WRITE | PF_USER) {
        return false;
    }
    let Some(root) = crate::task::sched::current_as_root() else {
        return false;
    };
    let page = addr & !(FRAME_SIZE - 1);
    let mut aspace = vmm::AddressSpace::from_root(root);
    // Serialize with munmap/discard, which also mutate these tables under the
    // grant lock.
    let g = MAPPINGS.lock();
    let Some((phys, entry)) = aspace.translate(page) else {
        return false;
    };
    let frame = phys & !(FRAME_SIZE - 1);
    if entry & vmm::USER_ACCESSIBLE == 0 {
        return false;
    }
    if entry & vmm::COW == 0 {
        // Another cpu may have completed this fault between the CPU raising
        // it and us taking the lock.  Writability is the proof it is done.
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
        // No other address space names this frame: drop the CoW marker and
        // restore write access in place.
        unsafe { aspace.remap_page(page, frame, new_flags) };
        vmm::invlpg(page);
        return true;
    }

    let Some(copy) = pmm::alloc_frame() else {
        return false;
    };
    // SAFETY: both frames are PMM-owned and distinct; the old one cannot be
    // freed while we hold the grant lock and a share reference.
    unsafe {
        core::ptr::copy_nonoverlapping(
            phys_to_virt(frame) as *const u8,
            phys_to_virt(copy) as *mut u8,
            FRAME_SIZE,
        );
        aspace.remap_page(page, copy, new_flags);
    }
    vmm::invlpg(page);
    // This mapping no longer names the old frame.  If a concurrent teardown
    // already removed the other share, the drop reports the last owner and
    // the old frame can go too.
    if cow_drop(frame) {
        pmm::free_frame(frame);
    }
    true
}

/// `madvise(MADV_DONTNEED)` for lazily reserved anonymous ranges: drop the
/// pages but keep the reservation, so the next touch faults in zeroes again.
/// Shared and eagerly backed ranges are left alone (file-backed DONTNEED has
/// to reload from the file, which this path does not model).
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
    while page < end {
        let m = lookup_containing_locked(&g, owner, page).map(|(_, m)| m);
        if m.is_none() && aspace.translate(page).is_none() {
            return Err(crate::abi::errno::ENOMEM);
        }
        if let Some(m) = m {
            if m.kind == GrantKind::Anon && m.lazy {
                // SAFETY: the page belongs to this address space's grant;
                // the grant record stays, only the populated page goes.
                unsafe {
                    let phys = aspace.unmap_page(page);
                    vmm::invlpg(page);
                    if let Some(p) = phys {
                        if cow_drop(p) {
                            pmm::free_frame(p);
                        }
                    }
                }
            }
        }
        page += FRAME_SIZE;
    }
    Ok(())
}

/// Ring-3 page-fault entry.  Returns true when the fault was handled: a CoW
/// write, or a not-present access to a lazily reserved anonymous grant.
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
    record_full(
        va,
        phys[0],
        phys.len(),
        GrantKind::Shared,
        cur_id(),
        handle,
        PROT_READ | PROT_WRITE,
        false,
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
    if seals & F_SEAL_WRITE != 0 {
        // Linux refuses F_SEAL_WRITE while a writable shared mapping exists:
        // sealing it would leave that live writable alias bypassing the seal.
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
    let old_size = r.size;
    let old_frames = r.phys.len();
    // Seals constrain the logical size, not just the frame count: a change
    // that stays within one page still grows or shrinks the file.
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
    // SAFETY: the frames belong to the region and the VAs are freshly
    // reserved; each page is flushed after mapping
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
    );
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
        if prot & PROT_WRITE != 0
            && r.seals & (F_SEAL_WRITE | F_SEAL_FUTURE_WRITE) != 0
        {
            return Err(crate::abi::errno::EPERM);
        }
        if prot & PROT_EXEC != 0 && r.seals & F_SEAL_EXEC != 0 {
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


/// Every virtual page of `owner` backed by a shared/device/DMA grant.  These
/// leaves are aliases: a forked child must point at the same physical page,
/// and teardown must not return that page to the PMM.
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
    // Parent PTEs are demoted to read-only below.  If other threads still run
    // in this address space, their stale writable TLB entries must go too.
    let shootdown = crate::task::sched::count_users_of_root(parent_root) > 1;

    // Collect first: the parent's PTEs are demoted below, and walking the
    // tables while changing them would be both a borrow problem and a
    // half-observed walk.
    let mut leaves: Vec<(usize, usize, u64)> = Vec::new();
    parent.for_each_user_leaf(&mut |va, phys, flags| leaves.push((va, phys, flags)));

    // (va, phys, original leaf flags) for private leaves already shared, so a
    // later page-table allocation failure can put the parent back exactly as
    // it was.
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

        // Private page: the child aliases it and both sides become read-only
        // if either could write.  The CoW bit turns the next write into a
        // copy instead of letting the two address spaces scribble on one
        // another.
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
            // Undo this leaf before the common rollback below.  A concurrent
            // CoW fault may already have replaced it with a private copy;
            // never overwrite that newer mapping.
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
        // The child only holds aliases: freeing its tables first is enough,
        // and must not free the frames the parent still maps.
        let space = vmm::AddressSpace::from_root(child.root());
        space.for_each_user_table(&mut |table_phys| pmm::free_frame(table_phys));
        // Put every already-shared parent page back and drop the share we
        // added.  If a concurrent CoW fault replaced a PTE, leave its newer
        // mapping alone and only give the share back.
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

    // The grant records belong to an address space, so the child needs its
    // own copies.  Lazy ranges have no leaves at all; without this they would
    // fault in the child and find no grant to justify the page.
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
                // the child's anon pages were copied above; they are no
                // longer the parent's contiguous range
                copy.phys_base = 0;
            }
            g.insert((child_owner, *va), copy);
        }
    }

    // One region reference per inherited shared alias, matching the release
    // teardown will do for the child.
    for (_, m) in &parent_maps {
        if m.kind == GrantKind::Shared {
            shm_retain(m.handle);
        }
    }
    Ok(child.root())
}

pub fn destroy_user_as(root: usize) {
    teardown_user_space(root, true);
}

static DEFERRED_ROOTS: Spinlock<Vec<(usize, u64)>> = Spinlock::new(Vec::new());

pub fn destroy_user_as_deferred_root(root: usize) {
    // Do not touch the page tables here.  The task that owned this root may
    // still be executing on another cpu (terminate does not stop it), so
    // walking or freeing its leaves now is a use-after-free.  Queue the whole
    // teardown; reap_dead_user_roots runs it once no cpu is using the root.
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
    // the address space is going away, so its break goes with it; a later
    // address space may reuse this root frame.
    crate::task::sched::forget_brk(root);
    let owner = root as u64;
    let shared = shared_va_set(owner);
    let space = vmm::AddressSpace::from_root(root);
    space.for_each_user_leaf(&mut |va, phys, _flags| {
        if shared.contains(&va) {
            // shared/device leaves release through their region refcount
            // below (or belong to hardware), not the PMM here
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
        if m.kind == GrantKind::Shared {
            *sets.entry(m.handle).or_insert(0) += 1;
        }
    }
    for (h, n) in sets {
        shm_release_n(h, n);
    }
    // The root is finished: its grant records must not survive to be matched
    // by a later address space that reuses the same VA (or root frame).
    MAPPINGS.lock().retain(|&(o, _), _| o != owner);
}
