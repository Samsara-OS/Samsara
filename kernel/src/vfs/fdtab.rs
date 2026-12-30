// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Per-task file descriptor registry.

use super::{FdTable, FileHandle, FsError, Vnode, VnodeRef};
use core::sync::atomic::Ordering;
use crate::sync::Spinlock;
use alloc::collections::BTreeMap;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// the task whose descriptor table task uses.
pub(crate) fn key(task: usize) -> usize {
    crate::task::sched::fdtab_key(task)
}

static TABLES: Spinlock<BTreeMap<usize, Box<FdTable>>> = Spinlock::new(BTreeMap::new());

/// split a normalized absolute path into its parent directory and final component.
fn split_entry_path(path: &str) -> Option<(&str, &str)> {
    let pos = path.rfind('/')?;
    let name = &path[pos + 1..];
    if name.is_empty() {
        return None;
    }
    let parent = if pos == 0 { "/" } else { &path[..pos] };
    Some((parent, name))
}

/// Emit `IN_CLOSE_WRITE` for a descriptor that was open for writing and is now closed.
fn notify_close_write(handle: &FileHandle) {
    if let Some(task) = crate::task::sched::current_task_id() {
        super::locks::closed(&handle.node, key(task.0));
    }
    if handle.access == super::O_RDONLY {
        return;
    }
    let Some(path) = handle.path.as_deref() else {
        return;
    };
    if let Some((parent, name)) = split_entry_path(path) {
        crate::inotify::notify(parent, name, false, crate::inotify::IN_CLOSE_WRITE);
    }
}

/// install node for task; returns the new fd number.
pub fn install(task: usize, node: VnodeRef) -> usize {
    install_with(task, node, super::O_RDWR)
}

/// install node for task with an explicit access mode (o_*).
pub fn install_with(task: usize, node: VnodeRef, access: u32) -> usize {
    install_full(task, node, access, 0)
}

/// install node for task with access mode + status flags
pub fn install_full(task: usize, node: VnodeRef, access: u32, status: u32) -> usize {
    let mut tables = TABLES.lock();
    let fd = tables
        .entry(key(task))
        .or_default()
        .install_full(node.clone(), access, status);
    node.on_open();
    fd
}

/// install node for task, optionally setting fd_cloexec.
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

/// install node for task with access mode, status flags, cloexec
pub fn install_full_path(
    task: usize,
    node: VnodeRef,
    access: u32,
    status: u32,
    cloexec: bool,
    path: &str,
) -> usize {
    let mut tables = TABLES.lock();
    let fd = tables
        .entry(key(task))
        .or_default()
        .install_full_path(node.clone(), access, status, cloexec, path);
    node.on_open();
    fd
}

/// install an `O_PATH` descriptor for task, keeping its absolute path.
pub fn install_path_only(
    task: usize,
    node: VnodeRef,
    status: u32,
    cloexec: bool,
    path: &str,
) -> usize {
    let mut tables = TABLES.lock();
    let fd = tables
        .entry(key(task))
        .or_default()
        .install_path_only(node.clone(), status, cloexec, path);
    node.on_open();
    fd
}

/// the absolute path task's fd was opened through, if one was recorded.
pub fn path_of(task: usize, fd: usize) -> Result<String, FsError> {
    let tables = TABLES.lock();
    tables
        .get(&key(task))
        .and_then(|t| t.fds.get(fd))
        .and_then(|s| s.as_ref())
        .and_then(|h| h.path.clone())
        .ok_or(FsError::NotFound)
}

/// open file descriptors belonging to task, in ascending order.
pub fn open_fds(task: usize) -> Vec<usize> {
    let tables = TABLES.lock();
    let Some(t) = tables.get(&key(task)) else {
        return Vec::new();
    };
    t.fds
        .iter()
        .enumerate()
        .filter_map(|(fd, slot)| slot.as_ref().map(|_| fd))
        .collect()
}

/// Text for `/proc/<pid>/fdinfo/<fd>`.
pub fn fdinfo_text(task: usize, fd: usize) -> Result<String, FsError> {
    let tables = TABLES.lock();
    let h = tables
        .get(&key(task))
        .and_then(|t| t.fds.get(fd))
        .and_then(|s| s.as_ref())
        .ok_or(FsError::BadDescriptor)?;
    let mnt_id = h
        .path
        .as_deref()
        .map(crate::vfs::mount_id)
        .unwrap_or(1);
    let flags = h.access | h.status;
    Ok(alloc::format!(
        "pos:\t{}\nflags:\t{:o}\nmnt_id:\t{}\n",
        h.offset.load(Ordering::Relaxed),
        flags,
        mnt_id
    ))
}

/// whether task's fd has fd_cloexec set.
pub fn fd_cloexec(task: usize, fd: usize) -> Result<bool, FsError> {
    let tables = TABLES.lock();
    let h = tables.get(&key(task)).ok_or(FsError::BadDescriptor)?;
    h.fds
        .get(fd)
        .and_then(|s| s.as_ref())
        .map(|h| h.cloexec)
        .ok_or(FsError::BadDescriptor)
}

/// set or clear fd_cloexec on task's fd.
pub fn set_fd_cloexec(task: usize, fd: usize, cloexec: bool) -> Result<(), FsError> {
    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    h.cloexec = cloexec;
    Ok(())
}

/// close every fd_cloexec descriptor of task, for execve.
pub fn close_cloexec(task: usize) {
    let mut tables = TABLES.lock();
    let Some(table) = tables.get_mut(&key(task)) else {
        return;
    };
    let mut closed: Vec<FileHandle> = Vec::new();
    for slot in table.fds.iter_mut() {
        if let Some(h) = slot {
            if h.cloexec {
                closed.push(slot.take().expect("checked above"));
            }
        }
    }
    drop(tables);
    for handle in closed {
        notify_close_write(&handle);
        handle.node.on_close();
    }
}

/// close every fd in the inclusive range, for close_range(2).
pub fn close_range(task: usize, first: usize, last: usize) -> Result<(), FsError> {
    let mut closed: Vec<FileHandle> = Vec::new();
    {
        let mut tables = TABLES.lock();
        let table = tables.get_mut(&key(task)).ok_or(FsError::BadDescriptor)?;
        if table.fds.len() <= first {
            return Ok(());
        }
        let end = last.min(table.fds.len() - 1);
        for slot in &mut table.fds[first..=end] {
            if let Some(h) = slot.take() {
                closed.push(h);
            }
        }
    }
    for handle in closed {
        notify_close_write(&handle);
        handle.node.on_close();
    }
    Ok(())
}

/// mark every fd in the inclusive range close-on-exec, for close_range(..., CLOSE_RANGE_CLOEXEC).
pub fn set_cloexec_range(task: usize, first: usize, last: usize) -> Result<(), FsError> {
    let mut tables = TABLES.lock();
    let table = tables.get_mut(&key(task)).ok_or(FsError::BadDescriptor)?;
    if table.fds.len() <= first {
        return Ok(());
    }
    let end = last.min(table.fds.len() - 1);
    for slot in &mut table.fds[first..=end] {
        if let Some(h) = slot.as_mut() {
            h.cloexec = true;
        }
    }
    Ok(())
}

/// install a socket for task, recording the endpoint handle beside the node.
pub fn install_socket(
    task: usize,
    node: VnodeRef,
    status: u32,
    socket: crate::socket::SocketHandle,
) -> usize {
    install_socket_cloexec(task, node, status, socket, false)
}

/// as install_socket, with fd_cloexec set on the new descriptor.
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

/// the socket endpoint behind task's fd.
pub fn socket_of(task: usize, fd: usize) -> Result<crate::socket::SocketHandle, FsError> {
    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    h.socket.clone().ok_or(FsError::NotASocket)
}

/// whether task's fd has o_nonblock set.
pub fn fd_nonblock(task: usize, fd: usize) -> Result<bool, FsError> {
    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    Ok(h.status & super::O_NONBLOCK != 0)
}

/// the vnode behind task's fd.
pub fn node_of(task: usize, fd: usize) -> Result<VnodeRef, FsError> {
    let tables = TABLES.lock();
    let h = tables.get(&key(task)).ok_or(FsError::BadDescriptor)?;
    h.get(fd)
}
/// lseek on task's fd.
pub fn seek(task: usize, fd: usize, offset: i64, whence: u32) -> Result<u64, FsError> {
    // lseek's three bases; anything else is a caller bug.
    const SEEK_SET: u32 = 0;
    const SEEK_CUR: u32 = 1;
    const SEEK_END: u32 = 2;

    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    if h.path_only {
        return Err(FsError::BadDescriptor);
    }

    // Directories carry a listing cookie in the same offset field and Linux permits lseek
    if !h.node.is_seekable() && h.node.kind() != super::NodeKind::Dir {
        return Err(FsError::IllegalSeek);
    }

    let base: i64 = match whence {
        SEEK_SET => 0,
        SEEK_CUR => h.offset.load(Ordering::Relaxed) as i64,
        SEEK_END => h.node.file_size() as i64,
        _ => return Err(FsError::Invalid),
    };
    // i128 math so a hostile offset near i64
    let target = base as i128 + offset as i128;
    if target < 0 {
        return Err(FsError::Invalid);
    }
    let target = target as u64;
    h.offset.store(target, Ordering::Relaxed);
    Ok(target)
}

/// dup task's oldfd into the lowest free slot.
pub fn dup(task: usize, oldfd: usize) -> Result<usize, FsError> {
    let mut tables = TABLES.lock();
    let table = tables.get_mut(&key(task)).ok_or(FsError::BadDescriptor)?;
    let mut handle = table.description(oldfd)?;
    // dup clears fd_cloexec on the new descriptor, and only on it.
    handle.cloexec = false;
    let node = handle.node.clone();
    let fd = table.install_description(handle);
    // The new descriptor is a second reference to the same vnode.
    node.on_open();
    Ok(fd)
}

/// dup onto the lowest free fd at or above floor (fcntl fdup).
pub fn dup_at_least(task: usize, oldfd: usize, floor: usize) -> Result<usize, FsError> {
    dup_at_least_with_cloexec(task, oldfd, floor, false)
}

/// dup task's oldfd at or above floor
pub fn dup_at_least_with_cloexec(
    task: usize,
    oldfd: usize,
    floor: usize,
    cloexec: bool,
) -> Result<usize, FsError> {
    let mut tables = TABLES.lock();
    let table = tables.get_mut(&key(task)).ok_or(FsError::BadDescriptor)?;
    let mut handle = table.description(oldfd)?;
    handle.cloexec = cloexec;
    let node = handle.node.clone();
    // bounded so a caller cannot walk the fd space.
    const MAX_SCAN: usize = 4096;
    let mut candidate = floor;
    while candidate < floor.saturating_add(MAX_SCAN) {
        if !table.is_open(candidate) {
            let fd = table.install_at(candidate, handle)?;
            // The new descriptor is a second reference to the same vnode.
            node.on_open();
            return Ok(fd);
        }
        candidate += 1;
    }
    Err(FsError::BadDescriptor)
}

/// dup into a specific slot, for dup2(2).
pub fn dup2(task: usize, oldfd: usize, newfd: usize) -> Result<usize, FsError> {
    if oldfd == newfd {
        // still a validity check: dup2 on a bad descriptor is ebadf, not a silent success.
        let mut tables = TABLES.lock();
        let table = tables.get(&key(task)).ok_or(FsError::BadDescriptor)?;
        table.description(oldfd)?;
        return Ok(newfd);
    }
    let mut tables = TABLES.lock();
    let table = tables.get_mut(&key(task)).ok_or(FsError::BadDescriptor)?;
    let mut handle = table.description(oldfd)?;
    handle.cloexec = false;
    let node = handle.node.clone();
    // displaces whatever was in the slot and closes it.
    let displaced = table.replace_at(newfd, handle);
    if let Some(old) = displaced {
        notify_close_write(&old);
        old.node.on_close();
    }
    // The target slot now holds a second reference to the same vnode.
    node.on_open();
    Ok(newfd)
}

/// status flags of task's fd (f_getfl).
pub fn fd_status(task: usize, fd: usize) -> Result<u32, FsError> {
    let mut tables = TABLES.lock();
    tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .map(|h| h.status)
        .ok_or(FsError::BadDescriptor)
}

/// replace the status flags of task's fd (f_setfl).
pub fn set_fd_status(task: usize, fd: usize, status: u32) -> Result<(), FsError> {
    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    h.status = status & super::F_SETFL_MASK;
    Ok(())
}

/// access mode plus status flags of task's fd.
pub fn fd_flags(task: usize, fd: usize) -> Result<(u32, u32), FsError> {
    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    Ok((
        if h.path_only {
            h.access | super::O_PATH
        } else {
            h.access
        },
        h.status,
    ))
}

/// the vnode behind task's fd.
pub fn get(task: usize, fd: usize) -> Result<VnodeRef, FsError> {
    TABLES
        .lock()
        .get(&key(task))
        .and_then(|t| t.get(fd).ok())
        .ok_or(FsError::BadDescriptor)
}

/// the vnode plus its open access mode; poll masks readiness by it.
pub fn get_with_access(task: usize, fd: usize) -> Result<(VnodeRef, u32), FsError> {
    TABLES
        .lock()
        .get(&key(task))
        .and_then(|t| t.get_with_access(fd).ok())
        .ok_or(FsError::BadDescriptor)
}

/// close task's fd; on_close feeds the vnode pipe eof/epipe wakeups.
pub fn close(task: usize, fd: usize) -> Result<VnodeRef, FsError> {
    let handle = match TABLES.lock().get_mut(&key(task)) {
        Some(t) => t.take(fd),
        None => Err(FsError::BadDescriptor),
    }?;
    notify_close_write(&handle);
    let node = handle.node;
    node.on_close();
    Ok(node)
}

/// offset-aware read through task's fd.
pub fn read(task: usize, fd: usize, buf: &mut [u8]) -> Result<usize, FsError> {
    let (node, offset, access, status, path_only) = {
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
            h.path_only,
        )
    };
    if access == super::O_WRONLY || path_only {
        return Err(FsError::BadDescriptor);
    }
    if buf.is_empty() {
        return Ok(0);
    }
    // terminals are the one node where "no input yet" is a normal state, not an error
    let n = if node.is_terminal() || !node.waits_in_io() {
        loop {
            wait_readable(task, &node, status)?;
            match node.read_at(offset, buf) {
                Ok(n) => break n,
                // another reader of the same description won the race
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

/// block until node reports readable, or wouldblock if o_nonblock.
fn wait_readable(task: usize, node: &VnodeRef, status: u32) -> Result<(), FsError> {
    loop {
        if node.readable_now() {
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
        // poll_park re-checks readiness under the device's own lock.
        if node.poll_park(task, driver_common::POLLIN) {
            continue;
        }
        // nothing registered and nothing ready would spin forever.
        if crate::task::sched::current_task_id().is_none() {
            return Err(FsError::WouldBlock);
        }
        crate::task::sched::block_until(None);
    }
}

/// block until node reports writable, or wouldblock if o_nonblock.
fn wait_writable(task: usize, node: &VnodeRef, status: u32, buf: &[u8]) -> Result<(), FsError> {
    loop {
        if node.writable_for(buf) {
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
        if node.poll_park_write(task, buf) {
            continue;
        }
        if crate::task::sched::current_task_id().is_none() {
            return Err(FsError::WouldBlock);
        }
        crate::task::sched::block_until(None);
    }
}
/// offset-aware write through task's fd.
pub fn write(task: usize, fd: usize, buf: &[u8]) -> Result<usize, FsError> {
    let (node, offset, access, status, path_only) = {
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
            h.path_only,
        )
    };
    if access == super::O_RDONLY || path_only {
        return Err(FsError::BadDescriptor);
    }
    let n = if !node.waits_in_io() {
        // fd-driven nodes (see waits_in_io) never block inside write_at
        loop {
            wait_writable(task, &node, status, buf)?;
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

/// pwrite: write through fd at an explicit offset, no cursor.
pub fn write_offset(task: usize, fd: usize, buf: &[u8], offset: i64) -> Result<usize, FsError> {
    if offset < 0 {
        return Err(FsError::Invalid);
    }
    let (node, access) = get_with_access(task, fd)?;
    if access == super::O_RDONLY || fd_path_only(task, fd)? {
        return Err(FsError::BadDescriptor);
    }
    node.write_at(offset as u64, buf)
}

/// pread: read-side mirror of write_offset.
pub fn read_offset(task: usize, fd: usize, buf: &mut [u8], offset: i64) -> Result<usize, FsError> {
    if offset < 0 {
        return Err(FsError::Invalid);
    }
    let (node, access) = get_with_access(task, fd)?;
    if access == super::O_WRONLY || fd_path_only(task, fd)? {
        return Err(FsError::BadDescriptor);
    }
    node.read_at(offset as u64, buf)
}

fn fd_path_only(task: usize, fd: usize) -> Result<bool, FsError> {
    let tables = TABLES.lock();
    tables
        .get(&key(task))
        .and_then(|t| t.fds.get(fd))
        .and_then(|s| s.as_ref())
        .map(|h| h.path_only)
        .ok_or(FsError::BadDescriptor)
}

/// Copy the descriptor table (with open file offsets) from `src` to
pub fn copy_table(src: usize, dst: usize) {
    // a forking thread's descriptors live under its process's key, not its own id.
    let src = key(src);
    let (replaced, opened) = {
        let mut tables = TABLES.lock();
        let snapshot = match tables.get(&src) {
            Some(f) => f.fork(),
            None => return,
        };
        // A destination that somehow already has a table must not lose its descriptors without
        let replaced: Vec<FileHandle> = tables
            .remove(&dst)
            .map(|t| t.fds.into_iter().flatten().collect())
            .unwrap_or_default();
        let opened: Vec<VnodeRef> = snapshot
            .fds
            .iter()
            .flatten()
            .map(|h| h.node.clone())
            .collect();
        tables.insert(dst, Box::new(snapshot));
        (replaced, opened)
    };
    for handle in replaced {
        notify_close_write(&handle);
        handle.node.on_close();
    }
    // Every duplicated open file description is one more reference to its vnode.
    for node in opened {
        node.on_open();
    }
}

/// Remove `task`'s whole descriptor table, notifying every vnode that its
pub fn close_all(task: usize) {
    let table = {
        let mut tables = TABLES.lock();
        let k = key(task);
        let table = tables.remove(&k);
        // Drop this group's sharing map entries too
        crate::task::sched::forget_fdtab_key(task, k);
        table
    };
    if let Some(t) = table {
        for h in t.fds.into_iter().flatten() {
            notify_close_write(&h);
            h.node.on_close();
        }
    }
    // Returning the display to the system if this task was drawing on it.
    crate::framebuffer::fb_taker_release(task);
}
