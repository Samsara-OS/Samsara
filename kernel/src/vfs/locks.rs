// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! POSIX advisory record locks (fcntl F_GETLK/F_SETLK/F_SETLKW). sqlite needs these.

use super::VnodeRef;
use crate::sync::Spinlock;
use alloc::sync::Arc;
use alloc::vec::Vec;

pub const F_RDLCK: i16 = 0;
pub const F_WRLCK: i16 = 1;
pub const F_UNLCK: i16 = 2;

#[derive(Clone, Copy)]
pub struct Lock {
    file: usize,
    /// descriptor table of the holder, i.e. the process
    pub owner: usize,
    pub kind: i16,
    pub start: u64,
    /// exclusive; u64::MAX means "to end of file, however far it grows"
    pub end: u64,
}

static LOCKS: Spinlock<Vec<Lock>> = Spinlock::new(Vec::new());

fn identity(node: &VnodeRef) -> usize {
    Arc::as_ptr(node) as *const u8 as usize
}

/// Drop the locks of processes that exited without unlocking.
fn reap(locks: &mut Vec<Lock>) {
    locks.retain(|l| crate::task::sched::proc_task_info(l.owner).is_some());
}

/// The first lock of another process that stops `owner` taking `kind` on the range.
pub fn conflict(node: &VnodeRef, owner: usize, kind: i16, start: u64, end: u64) -> Option<Lock> {
    let file = identity(node);
    let mut locks = LOCKS.lock();
    reap(&mut locks);
    locks
        .iter()
        .find(|l| {
            l.file == file
                && l.owner != owner
                && l.start < end
                && start < l.end
                && (kind == F_WRLCK || l.kind == F_WRLCK)
        })
        .copied()
}

/// Lock, convert or unlock a range. False if another process holds it.
pub fn set(node: &VnodeRef, owner: usize, kind: i16, start: u64, end: u64) -> bool {
    let file = identity(node);
    let mut locks = LOCKS.lock();
    reap(&mut locks);
    let taken = kind != F_UNLCK
        && locks.iter().any(|l| {
            l.file == file
                && l.owner != owner
                && l.start < end
                && start < l.end
                && (kind == F_WRLCK || l.kind == F_WRLCK)
        });
    if taken {
        return false;
    }
    // cut the range out of what this process already holds, then add the new lock
    let mut kept = Vec::with_capacity(locks.len() + 2);
    for l in locks.drain(..) {
        if l.file != file || l.owner != owner || l.end <= start || end <= l.start {
            kept.push(l);
            continue;
        }
        if l.start < start {
            kept.push(Lock { end: start, ..l });
        }
        if end < l.end {
            kept.push(Lock { start: end, ..l });
        }
    }
    if kind != F_UNLCK {
        kept.push(Lock { file, owner, kind, start, end });
    }
    *locks = kept;
    true
}

/// Closing any descriptor of a file releases all the process's locks on it.
pub fn closed(node: &VnodeRef, owner: usize) {
    let file = identity(node);
    LOCKS.lock().retain(|l| l.file != file || l.owner != owner);
}
