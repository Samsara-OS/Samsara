// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Per-task file descriptor registry.
//!
//! Current limitation: descriptors live in a global map keyed by task id
//! rather than inside the TCB; this moves into the task struct together
//! with per-task kernel stacks once user tasks arrive.

use super::{FdTable, FsError, Vnode, VnodeRef};
use core::sync::atomic::Ordering;
use crate::sync::Spinlock;
use alloc::collections::BTreeMap;
use alloc::boxed::Box;
use alloc::vec::Vec;

/// The task whose descriptor table `task` uses.
///
/// Threads share one, because that is what `CLONE_FILES` means, and a program
/// that opens a descriptor on one thread and uses it on another is not writing
/// a strange program -- it is the ordinary way to hand a file to a thread that
/// will do the work. Keying the table by task id and handing a thread a copy of
/// its parent's would make that fail in the most confusing way available: the
/// descriptor number looks valid, the operation on it says `EBADF`, and nothing
/// anywhere says the two threads have different tables.
///
/// A process still keys by itself, so a forked child keeps its own table and
/// closing a descriptor in the child does not close it in the parent.
fn key(task: usize) -> usize {
    crate::task::sched::fdtab_key(task)
}

static TABLES: Spinlock<BTreeMap<usize, Box<FdTable>>> = Spinlock::new(BTreeMap::new());

/// Install `node` for `task`; returns the new descriptor number.
///
/// The vnode is told a new open file description references it, so vnodes
/// that track open instances (pipes) can count this descriptor.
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
///
/// For `open(O_CLOEXEC)` and `socket(SOCK_CLOEXEC)`. The bit belongs to the
/// descriptor being created, not to the description it names, so it is set
/// during the install rather than after it -- there is no window in which the
/// descriptor exists without the property the caller asked for.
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
///
/// Only these, and that is the point of the flag: the descriptors that survive
/// an exec are the ones not marked, and a program that opened a socket and then
/// execs a long-running child must not leak that socket into the child. The
/// `on_close` notification is made for each one, so a pipe whose only reader was
/// close-on-exec wakes its writer with `EPIPE` in the new image rather than
/// hanging on a descriptor nobody will ever close.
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
///
/// The handle is what `recv`/`send`/`accept` resolve their descriptor through,
/// so it is stored at install time rather than looked up from the node index on
/// every call. See [`crate::vfs::FileHandle::socket`].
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
///
/// [`FsError::NotASocket`] rather than [`FsError::BadDescriptor`] for a
/// descriptor that is open but is not a socket: the descriptor is fine and the
/// object is the wrong kind, and a caller that mistook that for a bad argument
/// would go looking for a bug in its own call.
pub fn socket_of(task: usize, fd: usize) -> Result<crate::socket::SocketHandle, FsError> {
    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    h.socket.clone().ok_or(FsError::NotASocket)
}

/// Whether `task`'s descriptor `fd` has `O_NONBLOCK` set.
///
/// Read by the socket syscalls, which pass it down rather than resolving
/// blocking behaviour from the descriptor's access mode -- a descriptor opened
/// `O_RDWR` is readable and writable, and "do not block" is orthogonal to both.
pub fn fd_nonblock(task: usize, fd: usize) -> Result<bool, FsError> {
    let mut tables = TABLES.lock();
    let h = tables
        .get_mut(&key(task))
        .and_then(|t| t.get_mut(fd))
        .ok_or(FsError::BadDescriptor)?;
    Ok(h.status & super::O_NONBLOCK != 0)
}

/// The vnode behind `task`'s descriptor `fd`.
///
/// This is `fstat(2)`'s first half: the caller needs the node, not a
/// synthesized answer, so that a descriptor naming a pipe reports a pipe and
/// one naming a terminal reports a terminal.
pub fn node_of(task: usize, fd: usize) -> Result<VnodeRef, FsError> {
    let tables = TABLES.lock();
    let h = tables.get(&key(task)).ok_or(FsError::BadDescriptor)?;
    h.get(fd)
}
/// Move `task`'s descriptor `fd` to `offset`, per `lseek(2)`'s `whence`.
///
/// Returns the new absolute position. `FsError::IllegalSeek` for a stream,
/// which is what tells stdio the descriptor cannot be repositioned.
///
/// Seeking past the end of a file is *legal* and is how a program makes a
/// sparse hole to write into; only a negative resulting position is an error,
/// and that is `EINVAL` rather than `ESPIPE` so a caller can tell a bad offset
/// from a bad descriptor.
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
///
/// The duplicate refers to the *same* open file description, so it shares the
/// file offset rather than getting one of its own -- see `FileHandle::offset`.
/// This is what `dup(2)`, `dup2(2)` and every shell redirection are built on,
/// and getting the sharing wrong is not a subtle bug: a program that writes
/// through one descriptor and reads through the other would find the read
/// position following from the write, or not following at all, depending on
/// which mistake was made.
///
/// The access mode and status flags are copied as well, so the duplicate cannot
/// be more privileged than its original.
pub fn dup(task: usize, oldfd: usize) -> Result<usize, FsError> {
    let mut tables = TABLES.lock();
    let table = tables.get_mut(&key(task)).ok_or(FsError::BadDescriptor)?;
    let mut handle = table.description(oldfd)?;
    // `dup` and `dup2` clear `FD_CLOEXEC` on the new descriptor, and only on the
    // new one. This is what makes the flag useful at all: a program duplicates a
    // descriptor it wants to keep across an exec *from* one marked close-on-exec
    // *to* one that is not, and the usual reason to want the marked one is that
    // it was created with `O_CLOEXEC` and should die if it was never duplicated.
    // Copying the bit would make the duplicate die too, which is the opposite of
    // what every caller wants and impossible to work around from outside.
    handle.cloexec = false;
    Ok(table.install_description(handle))
}

/// As [`dup`], but onto the lowest free descriptor at or above `floor`, for
/// `fcntl(F_DUPFD)`.
///
/// The floor is the entire point and [`dup`] cannot provide it. A program that
/// wants a duplicate *out of the way* -- a shell moving `/dev/tty` clear of its
/// own descriptors 0-2 before rearranging them -- cannot use the lowest free
/// descriptor, because the lowest free descriptor is the one it is trying to
/// avoid. `dup2` is not a substitute either: it closes whatever occupies the
/// slot it is given, so using it to probe for a free one would destroy the very
/// descriptors being protected.
pub fn dup_at_least(task: usize, oldfd: usize, floor: usize) -> Result<usize, FsError> {
    let mut tables = TABLES.lock();
    let table = tables.get_mut(&key(task)).ok_or(FsError::BadDescriptor)?;
    let mut handle = table.description(oldfd)?;
    handle.cloexec = false;
    // Bounded so a caller cannot make this walk the whole descriptor space. The
    // limit is well above any real process's needs and is reported as EINVAL
    // rather than looping: a floor past it is a caller bug, not a full table.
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
///
/// `newfd == oldfd` is *not* an error and must not close anything: POSIX
/// requires dup2 to succeed and leave the descriptor alone in that case.
/// Treating it as a no-op-by-error would make a program that checks the return
/// value close a descriptor it meant to keep.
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
    // Replaces whatever was in the slot, and closes it. The displaced
    // descriptor's vnode is told the reference is gone, which is what lets a
    // pipe see its last reader disappear.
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

/// Replace the status flags of `task`'s descriptor (`F_SETFL`). Only the bits
/// in `F_SETFL_MASK` are honored; the access mode is fixed at `open` time and
/// cannot be changed this way.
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
///
/// The table lock is released before the vnode is invoked: a blocking vnode
/// (a pipe) parks this thread while waiting for data, and a writer on another
/// task must be able to reach the table (and the pipe) to make progress.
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
    // than end-of-file. A libc's stdio calls `read` in a loop and treats 0 as
    // EOF, so returning 0 here would make every interactive program exit the
    // instant it started. Wait for input instead, unless the descriptor was
    // opened `O_NONBLOCK`.
    if node.is_terminal() {
        wait_readable(task, &node, status)?;
    }
    let n = node.read_at(offset, buf)?;
    {
        let mut tables = TABLES.lock();
        if let Some(h) = tables.get_mut(&key(task)).and_then(|t| t.get_mut(fd)) {
            h.offset.store(offset + n as u64, Ordering::Relaxed);
        }
    }
    Ok(n)
}

/// Block until `node` reports readable, or return `EAGAIN` when the descriptor
/// is non-blocking.
///
/// The loop re-checks for a deliverable signal before each park so `^C` and a
/// `kill` interrupt a pending read rather than waiting out the whole wait.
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
        // `poll_park` re-checks readiness under the device's own lock and
        // registers the task, so input arriving between the probe above and
        // this call cannot be lost. A `true` means it is already readable.
        if node.poll_park(task, driver_common::POLLIN) {
            continue;
        }
        // Nothing registered and nothing ready would spin forever, so a device
        // that cannot be woken yields the CPU and retries on the next tick.
        //
        // The boot context has no task to park and no one to wake it, so a
        // kernel-side read must not wait at all: there is no scheduler tick
        // coming to release it. Report "would block" instead of hanging.
        if crate::task::sched::current_task_id().is_none() {
            return Err(FsError::WouldBlock);
        }
        crate::task::sched::block_until(None);
    }
}

/// Offset-aware write through `task`'s descriptor.
///
/// Like [`read`], the table lock is dropped while the vnode runs so a
/// blocking pipe write can park without jamming the writer's own progress.
pub fn write(task: usize, fd: usize, buf: &[u8]) -> Result<usize, FsError> {
    let (node, offset, access) = {
        let mut tables = TABLES.lock();
        let h = tables
            .get_mut(&key(task))
            .and_then(|t| t.get_mut(fd))
            .ok_or(FsError::BadDescriptor)?;
        (h.node.clone(), h.offset.load(Ordering::Relaxed), h.access)
    };
    if access == super::O_RDONLY {
        return Err(FsError::BadDescriptor);
    }
    let n = node.write_at(offset, buf)?;
    {
        let mut tables = TABLES.lock();
        if let Some(h) = tables.get_mut(&key(task)).and_then(|t| t.get_mut(fd)) {
            h.offset.store(offset + n as u64, Ordering::Relaxed);
        }
    }
    Ok(n)
}

/// `pwrite(2)`'s engine: write through `fd` at an explicit offset without
/// reading or moving the descriptor's cursor. A negative offset is a caller
/// bug, and a write-only descriptor stays write-only -- `pwrite` is about the
/// *cursor*, not about relaxing the access modes the descriptor was opened
/// with.
pub fn write_offset(task: usize, fd: usize, buf: &[u8], offset: i64) -> Result<usize, FsError> {
    if offset < 0 {
        return Err(FsError::Invalid);
    }
    let (node, access) = {
        let tables = TABLES.lock();
        let h = tables
            .get(&key(task))
            .and_then(|t| t.get(fd))
            .ok_or(FsError::BadDescriptor)?;
        (h.node.clone(), h.access)
    };
    if access == super::O_RDONLY {
        return Err(FsError::BadDescriptor);
    }
    node.write_at(offset as u64, buf)
}

/// `pread(2)`'s engine: the read-side mirror of [`write_offset`]. No terminal
/// wait either -- a positional read on a terminal has no meaning, and a
/// terminal's `read_at` reports what it has, so the promise "the cursor does
/// not move" is kept exactly by never consulting it.
pub fn read_offset(task: usize, fd: usize, buf: &mut [u8], offset: i64) -> Result<usize, FsError> {
    if offset < 0 {
        return Err(FsError::Invalid);
    }
    let (node, access) = {
        let tables = TABLES.lock();
        let h = tables
            .get(&key(task))
            .and_then(|t| t.get(fd))
            .ok_or(FsError::BadDescriptor)?;
        (h.node.clone(), h.access)
    };
    if access == super::O_WRONLY {
        return Err(FsError::BadDescriptor);
    }
    node.read_at(offset as u64, buf)
}

/// Copy the whole descriptor table (with open file offsets) from `src` to
/// `dst`, creating `dst`'s table if it does not exist yet. Used by `fork` so
/// the child starts with a snapshot of the parent's open files.
pub fn copy_table(src: usize, dst: usize) {
    let mut tables = TABLES.lock();
    let snapshot = match tables.get(&src) {
        Some(f) => f.fork(),
        None => return,
    };
    let slot = tables.entry(dst).or_default();
    **slot = snapshot;
    // Every duplicated open file description is one more reference to its
    // vnode; tally each so instance counters (pipes) stay correct across
    // `fork`.
    for h in slot.fds.iter().flatten() {
        h.node.on_open();
    }
}

/// Remove `task`'s whole descriptor table, notifying every vnode that its
/// open file descriptions have gone away.
///
/// Called from process teardown so descriptors that a process failed to close
/// are released immediately — a dying pipe writer wakes blocked readers with
/// EOF, a dying pipe reader wakes blocked writers with `EPIPE`, and otherwise
/// unreferenced vnodes (and their backing data) drop out of the kernel heap.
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
    //
    // Both teardown routes that matter -- a clean exit and a kill -- come
    // through here, so one hook covers `Xfbdev` finishing and `xinit`'s
    // SIGKILL at teardown alike. A task that never took the fb reaches this and
    // changes nothing.
    crate::framebuffer::fb_taker_release(task);
}
