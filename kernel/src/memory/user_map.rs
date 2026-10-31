// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! User-space memory grants.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

// `mprotect(2)` protection bits.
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
    /// Hardware device MMIO exposed through a kernel-registered range.
    Device,
    Dma,
    Shared,
}

#[derive(Debug, Clone, Copy)]
pub struct Mapping {
    kind: GrantKind,
    phys_base: usize,
    frames: usize,
    /// Task id that established this grant (lets `SHM_DESTROY` find the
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

/// Physical ranges the kernel authorizes for MMIO mapping: `(start, size)`.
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
    let va = NEXT_ANON_VA.fetch_add(frames * FRAME_SIZE, Ordering::Relaxed);
    Some(va)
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

    // Everything that overlaps *in this address space*, collected first: the table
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

    for (gva, m) in overlapping {
        let gend = gva + m.frames * FRAME_SIZE;
        let cut_lo = if va > gva { va } else { gva };
        let cut_hi = if end < gend { end } else { gend };

        // The overlapping frames, unmap then free.
        let first = (cut_lo - gva) / FRAME_SIZE;
        let last = (cut_hi - gva) / FRAME_SIZE;
        for i in first..last {
            let a = gva + i * FRAME_SIZE;
            // SAFETY: these frames are this process's, named by a grant that is
            unsafe {
                aspace.unmap_page(a);
                vmm::invlpg(a);
            }
        }
        // A device window is a hardware range, not RAM: giving its frames back to
        if m.kind != GrantKind::Device && m.kind != GrantKind::Dma {
            for i in first..last {
                pmm::free_frame(m.phys_base + i * FRAME_SIZE);
            }
        }

        take(gva);

        // Whatever survives becomes its own grant, so a mapping that was larger
        // than the fixed region keeps working on both sides of the hole.
        if cut_lo > gva {
            let kept = (cut_lo - gva) / FRAME_SIZE;
            record(gva, m.phys_base, kept, m.kind, m.owner, m.handle);
        }
        if cut_hi < gend {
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

    // Whatever is still present in the range was never a grant.
    let mut present: Vec<usize> = Vec::new();
    aspace.for_each_user_leaf(&mut |a: usize, _phys: usize, _flags: u64| {
        if va <= a && a < end {
            present.push(a);
        }
    });
    for a in present {
        // SAFETY: the page is mapped in this process's page table at an address
        // the caller has just been given the right to overwrite.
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
    // A half-page address is a caller mistake, and rounding it down would map
    // memory the caller never asked for -- possibly over something it holds.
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
    let mut phys_base = 0usize;
    for i in 0..frames {
        let Some(phys) = pmm::alloc_frame() else {
            // Undo what was already placed.
            for j in 0..i {
                let a = va + j * FRAME_SIZE;
                // SAFETY: unmapping pages this call just mapped.
                unsafe {
                    aspace.unmap_page(a);
                    vmm::invlpg(a);
                }
                pmm::free_frame(phys_base + j * FRAME_SIZE);
            }
            if i > 0 {
                take(va);
            }
            return Err(crate::abi::errno::ENOMEM);
        };
        if i == 0 {
            phys_base = phys;
        }
        // Zero the fresh frame before it becomes reachable.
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
    let mut phys_base = 0usize;
    for i in 0..frames {
        let phys = pmm::alloc_frame()?;
        if i == 0 {
            phys_base = phys;
        }
        // Zero the fresh frame before it becomes reachable.
        unsafe {
            core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, FRAME_SIZE);
            aspace.map_page(va + i * FRAME_SIZE, phys, flags);
            vmm::invlpg(va + i * FRAME_SIZE);
        }
    }
    record(va, phys_base, frames, GrantKind::Anon, cur_id(), 0);
    // The task name turns a bare bump line into an audit trail: when a user
    // process floods memory or dies right after its last bump, the name is
    // what ties the allocations to a suspect.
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
    // Only the exact mapping may be removed.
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
        // back; the VA range was recorded by `map_anon` for this owner.
        unsafe {
            aspace.unmap_page(a);
            vmm::invlpg(a);
        }
    }
    // Recycle the frames only after they are unreachable, so a stray access
    // during the window faults rather than reading somebody else's page.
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
    // Reject a request the kernel cannot express rather than silently rounding
    let known = PROT_READ | PROT_WRITE | PROT_EXEC;
    if prot & !known != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    // An inaccessible mapping has no flags, so a `PROT_NONE` page cannot be
    // represented by clearing bits alone -- it needs the user bit gone too.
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
        // base of exactly `m.frames` frames recorded at `map_anon` time.
        unsafe {
            aspace.remap_page(a, m.phys_base + i * FRAME_SIZE, flags);
            vmm::invlpg(a);
        }
    }
    Ok(())
}

/// Map an authorized device-Memory range into the current process (MMIO for
pub fn map_phys(phys: u64, frames: usize, flags: u64) -> Option<usize> {
    if frames == 0 || !device_range_authorized(phys, frames) {
        return None;
    }
    let as_root = crate::task::sched::current_as_root()?;
    let mut aspace = vmm::AddressSpace::from_root(as_root);
    let va = alloc_va(frames)?;
    // SAFETY: the range is registered device memory, never kernel RAM, and
    // the destination VA is freshly reserved.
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
    // SAFETY: DMA frames are dedicated to this process; VA is freshly chosen.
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
        // SAFETY: mapping is owned by this grant; TLB flushed below.
        let phys = unsafe { aspace.unmap_page(va + i * FRAME_SIZE) };
        if let Some(p) = phys {
            pmm::free_frame(p);
        }
        vmm::invlpg(va + i * FRAME_SIZE);
    }
    Ok(())
}

// Shared memory (SHM_CREATE / SHM_MAP / SHM_DESTROY)

const MAX_SHM_FRAMES: usize = 1 << 16;
const MAX_SHM_REGIONS: usize = 256;

struct SharedRegion {
    handle: u64,
    phys: Vec<usize>,
    refs: u32,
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

fn shm_phys_to_handle() -> BTreeMap<usize, u64> {
    let mut out = BTreeMap::new();
    let g = SHM_REGIONS.lock();
    for s in g.iter().flatten() {
        for &p in &s.phys {
            out.insert(p, s.handle);
        }
    }
    out
}

fn shm_map_pages(handle: u64, phys: &[usize]) -> Option<usize> {
    let as_root = crate::task::sched::current_as_root()?;
    let mut aspace = vmm::AddressSpace::from_root(as_root);
    let va = alloc_va(phys.len())?;
    let flags = vmm::USER_ACCESSIBLE | vmm::WRITABLE | vmm::NO_EXECUTE;
    // SAFETY: the frames belong to the region and the VAs are freshly
    // reserved; each page is flushed after mapping.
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
    // A process may legitimately map a region several times (e.g.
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
        // SAFETY: mappings are recorded as ours; TLB flushed after each page.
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
            r.refs == 0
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
        phys,
        refs: 1,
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
        // A peer cannot be destroying the region mid-syscall: destruction only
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

// Address-space cloning / teardown (fork, exec, exit)

/// SysV shared memory (`shmget` / `shmat` / `shmdt` / `shmctl(IPC_RMID)`),
/// layered on the region store the fork-inheritance grants and the
/// SHM_CREATE/SHM_MAP/SHM_DESTROY syscalls already use. A SysV segment is an
/// anonymous `SharedRegion` addressed by its handle, plus a key-row for
/// `shmget`'s find-or-create semantics.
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

// SAFETY-shared with `shm_destroy`: the region's frames are handed back only
// from the one place (freed here directly, or through `shm_release_n` when the
// last attach detaches), so a segment cannot be freed twice.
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
        phys,
        refs: 0,
    }));
    // An IPC_PRIVATE segment is registered under its own id: the X server's
    // MIT-SHM attach resolves a client segment exactly this way, with
    // `shmget(client_shmid, 0, 0)` (see the comment at the top).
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
                // Removed segments stay allocated only while they are still
                // attached; they are unreachable by key, like Linux.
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

/// Attach: map the segment's frames into the calling address space and return
/// the virtual base. The kernel chooses the address (an `addr != 0` attach is
/// refused, not silently mis-mapped).
pub fn sysv_shmat(handle: u64, addr: u64) -> Result<usize, i64> {
    if cur_id() == 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    if addr != 0 {
        return Err(crate::abi::errno::EINVAL);
    }
    shm_map(handle)
}

/// Detach: drop the caller's mapping at `va`, and free the segment if it was
/// `IPC_RMID`-removed while this was the last attach.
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
    // SAFETY: the mapping is recorded as ours.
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

/// `shmctl(IPC_RMID)`: mark the segment for destruction; frames go away when
/// the last attached mapping detaches (or right away if none is attached).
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
        // No one is mapped: free now, the same way a last-detach would.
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
    // Which region each shared *frame* belongs to, so the child's new mapping
    // sets can be refcounted exactly (see `shm_retain`).
    let shm_owner = shm_phys_to_handle();
    let mut child = vmm::AddressSpace::new();
    child.clone_kernel_half(vmm::kernel_root());
    let parent = vmm::AddressSpace::from_root(parent_root);

    let mut ok = true;
    let mut retained: Vec<u64> = Vec::new();
    parent.for_each_user_leaf(&mut |va, phys, flags| {
        if !ok {
            return;
        }
        let flags = flags | vmm::PRESENT;
        if let Some(sp) = shared.get(&va) {
            // SAFETY: shared physical frame; freshly built child tables.
            unsafe { child.map_page(va, *sp, flags) };
            // One new mapping set per region the child inherits — retain once
            if let Some(h) = shm_owner.get(&phys) {
                if !retained.contains(h) {
                    retained.push(*h);
                    shm_retain(*h);
                }
            }
            return;
        }
        let np = match pmm::alloc_frame() {
            Some(f) => f,
            None => {
                ok = false;
                return;
            }
        };
        // SAFETY: both aliases are mapped in the kernel half; frame sizes
        // match, so the iterative copy is exact.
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
        // Abandon whatever was built: return the frames to the PMM.
        destroy_user_as(child.root());
        crate::log::kwarn!("clone_user_as: out of frames cloning a user address space");
        // ENOMEM, not ENOSYS.
        return Err(crate::abi::errno::ENOMEM);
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
    let shared: Vec<usize> = active_shared_map().values().copied().collect();
    let space = vmm::AddressSpace::from_root(root);
    let mut shared_leaf_vas: BTreeSet<usize> = BTreeSet::new();
    space.for_each_user_leaf(&mut |va, phys, _flags| {
        if shared.contains(&phys) {
            // Shared leaves are released through their region refcount below,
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
    // Release exactly one mapping set per region per VA this address space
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
