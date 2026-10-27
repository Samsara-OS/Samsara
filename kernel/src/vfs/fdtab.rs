// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Per-task file descriptor registry.

use super::{FdTable, FsError, Vnode, VnodeRef};
use core::sync::atomic::Ordering;
use crate::sync::Spinlock;
use alloc::collections::BTreeMap;
use alloc::boxed::Box;
use alloc::vec::Vec;

/// The task whose descriptor table `task` uses.
fn key(task: usize) -> usize {
    crate::task::sched::fdtab_key(task)
}

static TABLES: Spinlock<BTreeMap<usize, Box<FdTable>>> = Spinlock::new(BTreeMap::new());

/// Install `node` for `task`; returns the new descriptor number.
pub fn install(task: usize, node: VnodeRef) -> usize {
    install_with(task, node, super::O_RDWR)
}

/// Install `node` for `task` with an explicit access mode (`O_*`), otherwise
/// like [`install`].
pub fn install_with(task: usize, node: VnodeRef, access: u32) -> usize {
    install_full(task, node, access, 0)
}

/// Install `node` for `task` with an access mode and a set of status flags
/// (see `O_*`) — the pair `open` derives from its `flags` argument.
pub fn install_full(task: usize, node: VnodeRef, access: u32, status: u32) -> usize {
    let mut tables = TABLES.lock();
    let fd = tables
        .entry(key(task))
        .or_default()
        .install_full(node.clone(), access, status);
    node.on_open();
    fd
}

/// Install `node` for `task` with `FD_CLOEXEC` set on the new descriptor.
pub fn install_full_cloexec(
    task: usize,
    node: VnodeRef,
    access: u32,
    status: u32,
    cloexec: bool,
) -> usize {
    let mut tables = TABLES.lock();
    let fd = tables
        .entry(key(task))
        .or_default()
        .install_full_cloexec(node.clone(), access, status, cloexec);
    node.on_open();
    fd
}

/// Whether `task`'s descriptor `fd` has `FD_CLOEXEC` set.
pub fn fd_cloexec(task: usize, fd: usize) -> Result<bool, FsError> {
    let tables = TABLES.lock();
    let h = tables.get(&key(task)).ok_or(FsError::BadDescriptor)?;
    h.fds
        .get(fd)
        .and_then(|s| s.as_ref())
        .map(|h| h.cloexec)
        .ok_or(FsError::BadDescriptor)
}

/// Set or clear `FD_CLOEXEC` on `task`'s descriptor `fd`.
pub fn set_fd_cloexec(task: usize, fd: usize, cloexec: bool) -> Result<(), FsError> {
    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    h.cloexec = cloexec;
    Ok(())
}

/// Close every `FD_CLOEXEC` descriptor of `task`, for `execve`.
pub fn close_cloexec(task: usize) {
    let mut tables = TABLES.lock();
    let Some(table) = tables.get_mut(&key(task)) else {
        return;
    };
    let mut closed: Vec<VnodeRef> = Vec::new();
    for slot in table.fds.iter_mut() {
        if let Some(h) = slot {
            if h.cloexec {
                closed.push(h.node.clone());
                *slot = None;
            }
        }
    }
    drop(tables);
    for node in closed {
        node.on_close();
    }
}

/// Install a socket for `task`, recording the endpoint handle beside the node.
pub fn install_socket(
    task: usize,
    node: VnodeRef,
    status: u32,
    socket: crate::socket::SocketHandle,
) -> usize {
    install_socket_cloexec(task, node, status, socket, false)
}

/// As [`install_socket`], with `FD_CLOEXEC` set on the new descriptor.
pub fn install_socket_cloexec(
    task: usize,
    node: VnodeRef,
    status: u32,
    socket: crate::socket::SocketHandle,
    cloexec: bool,
) -> usize {
    let mut tables = TABLES.lock();
    let fd = tables
        .entry(key(task))
        .or_default()
        .install_socket_cloexec(node.clone(), super::O_RDWR, status, Some(socket), cloexec);
    node.on_open();
    fd
}

/// The socket endpoint behind `task`'s descriptor `fd`.
pub fn socket_of(task: usize, fd: usize) -> Result<crate::socket::SocketHandle, FsError> {
    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    h.socket.clone().ok_or(FsError::NotASocket)
}

/// Whether `task`'s descriptor `fd` has `O_NONBLOCK` set.
pub fn fd_nonblock(task: usize, fd: usize) -> Result<bool, FsError> {
    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    Ok(h.status & super::O_NONBLOCK != 0)
}

/// The vnode behind `task`'s descriptor `fd`.
pub fn node_of(task: usize, fd: usize) -> Result<VnodeRef, FsError> {
    let tables = TABLES.lock();
    let h = tables.get(&key(task)).ok_or(FsError::BadDescriptor)?;
    h.get(fd)
}
/// Move `task`'s descriptor `fd` to `offset`, per `lseek(2)`'s `whence`.
pub fn seek(task: usize, fd: usize, offset: i64, whence: u32) -> Result<u64, FsError> {
    // `lseek`'s three bases. Anything else is a caller bug.
    const SEEK_SET: u32 = 0;
    const SEEK_CUR: u32 = 1;
    const SEEK_END: u32 = 2;

    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;

    if !h.node.is_seekable() {
        return Err(FsError::IllegalSeek);
    }

    let base: i64 = match whence {
        SEEK_SET => 0,
        SEEK_CUR => h.offset.load(Ordering::Relaxed) as i64,
        SEEK_END => h.node.file_size() as i64,
        _ => return Err(FsError::Invalid),
    };
    // Compute in i128 so a hostile `offset` near i64::MAX cannot wrap through
    // a negative intermediate and slip past the bounds check.
    let target = base as i128 + offset as i128;
    if target < 0 {
        return Err(FsError::Invalid);
    }
    let target = target as u64;
    h.offset.store(target, Ordering::Relaxed);
    Ok(target)
}

/// Duplicate `task`'s descriptor `oldfd` into the lowest free slot.
pub fn dup(task: usize, oldfd: usize) -> Result<usize, FsError> {
    let mut tables = TABLES.lock();
    let table = tables.get_mut(&key(task)).ok_or(FsError::BadDescriptor)?;
    let mut handle = table.description(oldfd)?;
    // `dup` and `dup2` clear `FD_CLOEXEC` on the new descriptor, and only on the
    handle.cloexec = false;
    Ok(table.install_description(handle))
}

/// As [`dup`], but onto the lowest free descriptor at or above `floor`, for
pub fn dup_at_least(task: usize, oldfd: usize, floor: usize) -> Result<usize, FsError> {
    let mut tables = TABLES.lock();
    let table = tables.get_mut(&key(task)).ok_or(FsError::BadDescriptor)?;
    let mut handle = table.description(oldfd)?;
    handle.cloexec = false;
    // Bounded so a caller cannot make this walk the whole descriptor space.
    const MAX_SCAN: usize = 4096;
    let mut candidate = floor;
    while candidate < floor.saturating_add(MAX_SCAN) {
        if !table.is_open(candidate) {
            return table.install_at(candidate, handle);
        }
        candidate += 1;
    }
    Err(FsError::BadDescriptor)
}

/// As [`dup`], but into a specific slot, for `dup2(2)`.
pub fn dup2(task: usize, oldfd: usize, newfd: usize) -> Result<usize, FsError> {
    if oldfd == newfd {
        // Still a validity check, so dup2 on a bad descriptor is EBADF rather
        // than a silent success.
        let mut tables = TABLES.lock();
        let table = tables.get(&key(task)).ok_or(FsError::BadDescriptor)?;
        table.description(oldfd)?;
        return Ok(newfd);
    }
    let mut tables = TABLES.lock();
    let table = tables.get_mut(&key(task)).ok_or(FsError::BadDescriptor)?;
    let mut handle = table.description(oldfd)?;
    handle.cloexec = false;
    // Replaces whatever was in the slot, and closes it.
    let displaced = table.replace_at(newfd, handle);
    if let Some(old) = displaced {
        old.node.on_close();
    }
    Ok(newfd)
}

/// Current status flags of `task`'s descriptor (`F_GETFL`).
pub fn fd_status(task: usize, fd: usize) -> Result<u32, FsError> {
    let mut tables = TABLES.lock();
    tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .map(|h| h.status)
        .ok_or(FsError::BadDescriptor)
}

/// Replace the status flags of `task`'s descriptor (`F_SETFL`).
pub fn set_fd_status(task: usize, fd: usize, status: u32) -> Result<(), FsError> {
    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    h.status = status & super::F_SETFL_MASK;
    Ok(())
}

/// The three values `F_GETFL` reports: access mode plus status flags.
pub fn fd_flags(task: usize, fd: usize) -> Result<(u32, u32), FsError> {
    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    Ok((h.access, h.status))
}

/// Look up the vnode behind `task`'s descriptor.
pub fn get(task: usize, fd: usize) -> Result<VnodeRef, FsError> {
    TABLES
        .lock()
        .get(&key(task))
        .and_then(|t| t.get(fd).ok())
        .ok_or(FsError::BadDescriptor)
}

/// Look up the vnode and its open access mode for `task`'s descriptor.
/// The `poll` syscall uses this to mask readiness by the open mode.
pub fn get_with_access(task: usize, fd: usize) -> Result<(VnodeRef, u32), FsError> {
    TABLES
        .lock()
        .get(&key(task))
        .and_then(|t| t.get_with_access(fd).ok())
        .ok_or(FsError::BadDescriptor)
}

/// Close `task`'s descriptor, notifying the vnode that one fewer open file
/// description references it (pipes use this for EOF/`EPIPE` wakeups).
pub fn close(task: usize, fd: usize) -> Result<VnodeRef, FsError> {
    let node = match TABLES.lock().get_mut(&key(task)) {
        Some(t) => t.close(fd),
        None => Err(FsError::BadDescriptor),
    }?;
    node.on_close();
    Ok(node)
}

/// Offset-aware read through `task`'s descriptor.
pub fn read(task: usize, fd: usize, buf: &mut [u8]) -> Result<usize, FsError> {
    let (node, offset, access, status) = {
        let mut tables = TABLES.lock();
        let h = tables
            .get_mut(&key(task))
            .and_then(|t| t.get_mut(fd))
            .ok_or(FsError::BadDescriptor)?;
        (h.node.clone(), h.offset.load(Ordering::Relaxed), h.access, h.status)
    };
    if access == super::O_WRONLY {
        return Err(FsError::BadDescriptor);
    }
    if buf.is_empty() {
        return Ok(0);
    }
    // A terminal is the one node where "no input yet" is a normal state rather
    // than an error, so `read_at` must not be entered blind. The fd-driven
    // nodes (`!waits_in_io`, see the trait) share this shape for the same
    // reason plus one more: `O_NONBLOCK` and the signal state are fd facts a
    // `Vnode` never sees, so the wait belongs here.
    let n = if node.is_terminal() || !node.waits_in_io() {
        wait_readable(task, &node, status)?;
        loop {
            match node.read_at(offset, buf) {
                // Lost the race with another reader of the same description:
                // restart the wait in blocking mode rather than report
                // `EAGAIN` out of nowhere. Nonblocking fds get `WouldBlock`
                // from `wait_readable` first and feed `EAGAIN` honestly.
                Ok(n) => break n,
                Err(FsError::WouldBlock) if status & super::O_NONBLOCK == 0 => continue,
                Err(e) => return Err(e),
            }
        }
    } else {
        node.read_at(offset, buf)?
    };
    {
        let mut tables = TABLES.lock();
        if let Some(h) = tables.get_mut(&key(task)).and_then(|t| t.get_mut(fd)) {
            h.offset.store(offset + n as u64, Ordering::Relaxed);
        }
    }
    Ok(n)
}

/// Block until `node` reports readable, or return `EAGAIN` when the descriptor
fn wait_readable(task: usize, node: &VnodeRef, status: u32) -> Result<(), FsError> {
    loop {
        if node.readable_now() {
            return Ok(());
        }
        if status & super::O_NONBLOCK != 0 {
            // TEMP eventfd diagnosis: who is reaching the EAGAIN exit here,
            // with which fd status. Remove with the diagnostic.
            crate::log::kdebug!(
                "wtr: nb-eagain task={} status={:#x}",
                task,
                status
            );
            return Err(FsError::WouldBlock);
        }
        if crate::sig::deliverable_now() {
            if crate::sig::should_restart() {
                crate::sig::defer_pending();
            } else {
                return Err(FsError::Interrupted);
            }
        }
        // `poll_park` re-checks readiness under the device's own lock and
        if node.poll_park(task, driver_common::POLLIN) {
            continue;
        }
        // Nothing registered and nothing ready would spin forever, so a device
        if crate::task::sched::current_task_id().is_none() {
            return Err(FsError::WouldBlock);
        }
        crate::task::sched::block_until(None);
    }
}

/// Block until `node` reports writable, or return `EAGAIN` when the
/// descriptor is `O_NONBLOCK`. The fd-driven mirror of [`wait_readable`]; a
/// write readiness protocol needs the same loop: re-check under the device's
/// own lock via `poll_park`, honour signals, park only when registered.
fn wait_writable(task: usize, node: &VnodeRef, status: u32) -> Result<(), FsError> {
    loop {
        if node.writable_now() {
            return Ok(());
        }
        if status & super::O_NONBLOCK != 0 {
            return Err(FsError::WouldBlock);
        }
        if crate::sig::deliverable_now() {
            if crate::sig::should_restart() {
                crate::sig::defer_pending();
            } else {
                return Err(FsError::Interrupted);
            }
        }
        if node.poll_park(task, driver_common::POLLOUT) {
            continue;
        }
        if crate::task::sched::current_task_id().is_none() {
            return Err(FsError::WouldBlock);
        }
        crate::task::sched::block_until(None);
    }
}
/// Offset-aware write through `task`'s descriptor.
pub fn write(task: usize, fd: usize, buf: &[u8]) -> Result<usize, FsError> {
    let (node, offset, access, status) = {
        let mut tables = TABLES.lock();
        let h = tables
            .get_mut(&key(task))
            .and_then(|t| t.get_mut(fd))
            .ok_or(FsError::BadDescriptor)?;
        (
            h.node.clone(),
            h.offset.load(Ordering::Relaxed),
            h.access,
            h.status,
        )
    };
    if access == super::O_RDONLY {
        return Err(FsError::BadDescriptor);
    }
    let n = if !node.waits_in_io() {
        // An fd-driven node (see `Vnode::waits_in_io`) never blocks inside
        // write_at: the space wait happens here, honouring the fd's
        // `O_NONBLOCK`. `WouldBlock` after a granted wait is the race with
        // another writer of the same description -- restart the wait rather
        // than report `EAGAIN` out of nowhere.
        loop {
            wait_writable(task, &node, status)?;
            match node.write_at(offset, buf) {
                Ok(n) => break n,
                Err(FsError::WouldBlock) => continue,
                Err(e) => return Err(e),
            }
        }
    } else {
        node.write_at(offset, buf)?
    };
    {
        let mut tables = TABLES.lock();
        if let Some(h) = tables.get_mut(&key(task)).and_then(|t| t.get_mut(fd)) {
            h.offset.store(offset + n as u64, Ordering::Relaxed);
        }
    }
    Ok(n)
}

/// `pwrite(2)`'s engine: write through `fd` at an explicit offset without
pub fn write_offset(task: usize, fd: usize, buf: &[u8], offset: i64) -> Result<usize, FsError> {
    if offset < 0 {
        return Err(FsError::Invalid);
    }
    let (node, access) = get_with_access(task, fd)?;
    if access == super::O_RDONLY {
        return Err(FsError::BadDescriptor);
    }
    node.write_at(offset as u64, buf)
}

/// `pread(2)`'s engine: the read-side mirror of [`write_offset`].
pub fn read_offset(task: usize, fd: usize, buf: &mut [u8], offset: i64) -> Result<usize, FsError> {
    if offset < 0 {
        return Err(FsError::Invalid);
    }
    let (node, access) = get_with_access(task, fd)?;
    if access == super::O_WRONLY {
        return Err(FsError::BadDescriptor);
    }
    node.read_at(offset as u64, buf)
}

/// Copy the whole descriptor table (with open file offsets) from `src` to
pub fn copy_table(src: usize, dst: usize) {
    let mut tables = TABLES.lock();
    let snapshot = match tables.get(&src) {
        Some(f) => f.fork(),
        None => return,
    };
    let slot = tables.entry(dst).or_default();
    **slot = snapshot;
    // Every duplicated open file description is one more reference to its
    for h in slot.fds.iter().flatten() {
        h.node.on_open();
    }
}

/// Remove `task`'s whole descriptor table, notifying every vnode that its
pub fn close_all(task: usize) {
    let table = {
        let mut tables = TABLES.lock();
        tables.remove(&key(task))
    };
    if let Some(t) = table {
        for h in t.fds.iter().flatten() {
            h.node.on_close();
        }
    }
    // Returning the display to the system if this task was drawing on it.
    crate::framebuffer::fb_taker_release(task);
}
