// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! pipes: kernel-mediated byte streams between processes.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::sync::Spinlock;
use crate::task::TaskId;
use driver_common::{FsError, NodeKind, Vnode, VnodeRef};

/// max size below which a single write is atomic (posix pipe_buf).
pub const PIPE_BUF: usize = 4096;
pub const PIPE_CAPACITY: usize = 64 * 1024;

/// ring-index mask; `PIPE_CAPACITY` must stay a power of two.
const RING_MASK: usize = PIPE_CAPACITY - 1;

struct Inner {
    buf: Vec<u8>,
    head: usize,
    len: usize,
    readers: usize,
    writers: usize,
    open_waiters: VecDeque<TaskId>,
    read_waiters: VecDeque<TaskId>,
    write_waiters: VecDeque<TaskId>,
    read_pollers: VecDeque<TaskId>,
    write_pollers: VecDeque<TaskId>,
}

impl Inner {
    fn space(&self) -> usize {
        PIPE_CAPACITY - self.len
    }

    /// copy `bytes` into the ring at the tail; caller must have room.
    fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.buf[(self.head + self.len) & RING_MASK] = b;
            self.len += 1;
        }
    }

    fn pop_into(&mut self, out: &mut [u8]) -> usize {
        let n = self.len.min(out.len());
        for i in 0..n {
            out[i] = self.buf[(self.head + i) & RING_MASK];
        }
        self.head = (self.head + n) & RING_MASK;
        self.len -= n;
        n
    }
}

struct PipeCore {
    state: Spinlock<Inner>,
}

fn new_core() -> Arc<PipeCore> {
    Arc::new(PipeCore {
        state: Spinlock::new(Inner {
            buf: vec![0; PIPE_CAPACITY],
            head: 0,
            len: 0,
            readers: 0,
            writers: 0,
            open_waiters: VecDeque::new(),
            read_waiters: VecDeque::new(),
            write_waiters: VecDeque::new(),
            read_pollers: VecDeque::new(),
            write_pollers: VecDeque::new(),
        }),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndRole {
    Reader,
    Writer,
    Both,
}

impl EndRole {
    fn can_read(self) -> bool {
        matches!(self, EndRole::Reader | EndRole::Both)
    }

    fn can_write(self) -> bool {
        matches!(self, EndRole::Writer | EndRole::Both)
    }
}

struct PipeEnd {
    core: Arc<PipeCore>,
    role: EndRole,
    /// A FIFO open already counted this endpoint before installing the fd.
    preopened: AtomicBool,
    /// The filesystem FIFO inode, for stat/chmod/fchown metadata.
    inode: Option<VnodeRef>,
}

/// Named FIFO state shared by its inode and every endpoint opened on it.
#[derive(Clone)]
pub struct Fifo {
    core: Arc<PipeCore>,
}

impl Fifo {
    pub fn new() -> Fifo {
        Fifo { core: new_core() }
    }

    /// Open a named FIFO endpoint, blocking for a peer where POSIX requires.
    pub fn open(
        &self,
        access: u32,
        nonblock: bool,
        inode: VnodeRef,
    ) -> Result<VnodeRef, FsError> {
        use crate::vfs::{O_RDONLY, O_RDWR, O_WRONLY};
        let role = match access {
            O_RDONLY => EndRole::Reader,
            O_WRONLY => EndRole::Writer,
            O_RDWR => EndRole::Both,
            _ => return Err(FsError::Invalid),
        };

        // O_WRONLY|O_NONBLOCK with no reader fails rather than waiting.
        {
            let mut g = self.core.state.lock();
            if role == EndRole::Writer && nonblock && g.readers == 0 {
                return Err(FsError::NoDevice);
            }
            let woke = count_open(&mut g, role, true);
            drop(g);
            wake_all(woke);
        }

        let need_peer = !nonblock && role != EndRole::Both;
        if need_peer {
            loop {
                let ready = {
                    let g = self.core.state.lock();
                    peer_open_ready(&g, role)
                };
                if ready {
                    break;
                }
                if crate::sig::deliverable_now() {
                    if crate::sig::should_restart() {
                        crate::sig::defer_pending();
                    } else {
                        self.release(role);
                        return Err(FsError::Interrupted);
                    }
                }
                let task = match crate::task::sched::current_task_id() {
                    Some(task) => task,
                    None => {
                        self.release(role);
                        return Err(FsError::WouldBlock);
                    }
                };
                {
                    let mut g = self.core.state.lock();
                    if peer_open_ready(&g, role) {
                        break;
                    }
                    if !g.open_waiters.contains(&task) {
                        g.open_waiters.push_back(task);
                    }
                }
                crate::task::sched::block_current();
                {
                    let mut g = self.core.state.lock();
                    g.open_waiters.retain(|t| *t != task);
                }
            }
        }

        Ok(Arc::new(PipeEnd {
            core: self.core.clone(),
            role,
            preopened: AtomicBool::new(true),
            inode: Some(inode),
        }))
    }

    fn release(&self, role: EndRole) {
        let woke = {
            let mut g = self.core.state.lock();
            count_open(&mut g, role, false)
        };
        wake_all(woke);
    }
}

fn peer_open_ready(g: &Inner, role: EndRole) -> bool {
    match role {
        EndRole::Reader => g.writers > 0,
        EndRole::Writer => g.readers > 0,
        EndRole::Both => true,
    }
}

/// adjust open endpoint counts and collect waiters to wake on state transitions.
fn count_open(g: &mut Inner, role: EndRole, add: bool) -> Vec<TaskId> {
    let old_readers = g.readers;
    let old_writers = g.writers;
    let changes_read = role.can_read();
    let changes_write = role.can_write();
    if add {
        if changes_read {
            g.readers += 1;
        }
        if changes_write {
            g.writers += 1;
        }
    } else {
        if changes_read {
            g.readers = g.readers.saturating_sub(1);
        }
        if changes_write {
            g.writers = g.writers.saturating_sub(1);
        }
    }
    let mut woke: Vec<TaskId> = g.open_waiters.drain(..).collect();
    if changes_read && ((add && old_readers == 0) || (!add && old_readers > 0 && g.readers == 0)) {
        // reader count crossed zero: writers switch between epipe and writable.
        woke.extend(g.write_waiters.drain(..));
        woke.extend(g.write_pollers.drain(..));
    }
    if changes_write && (!add && old_writers > 0 && g.writers == 0) {
        // last writer gone: readers observe eof.
        woke.extend(g.read_waiters.drain(..));
        woke.extend(g.read_pollers.drain(..));
    }
    woke
}

fn wake_all(tasks: Vec<TaskId>) {
    for task in tasks {
        crate::task::sched::wake(task);
    }
}

pub fn create() -> (VnodeRef, VnodeRef) {
    let core = new_core();
    let read: VnodeRef = Arc::new(PipeEnd {
        core: core.clone(),
        role: EndRole::Reader,
        preopened: AtomicBool::new(false),
        inode: None,
    });
    let write: VnodeRef = Arc::new(PipeEnd {
        core,
        role: EndRole::Writer,
        preopened: AtomicBool::new(false),
        inode: None,
    });
    (read, write)
}

/// collect the waiters to wake for one pipe state transition into one batch.
fn wake_batch(one: &mut VecDeque<TaskId>, all: &mut VecDeque<TaskId>) -> Vec<TaskId> {
    let mut batch = Vec::new();
    if let Some(w) = one.pop_front() {
        batch.push(w);
    }
    batch.extend(all.drain(..));
    batch
}

impl PipeEnd {
    fn inode_ref(&self) -> Option<&VnodeRef> {
        self.inode.as_ref()
    }
}

impl Vnode for PipeEnd {
    fn kind(&self) -> NodeKind {
        NodeKind::Pipe
    }

    fn pollable(&self) -> bool {
        true
    }

    fn waits_in_io(&self) -> bool {
        // fdtab drives blocking/nonblocking waits using the readiness methods.
        false
    }

    fn mode(&self) -> u32 {
        self.inode_ref().map_or(0, |node| node.mode())
    }

    fn uid(&self) -> u32 {
        self.inode_ref().map_or(0, |node| node.uid())
    }

    fn gid(&self) -> u32 {
        self.inode_ref().map_or(0, |node| node.gid())
    }

    fn set_mode(&self, mode: u32) -> Result<(), FsError> {
        match self.inode_ref() {
            Some(node) => node.set_mode(mode),
            None => Err(FsError::NotSupported),
        }
    }

    fn set_owner(&self, uid: u32, gid: u32) -> Result<(), FsError> {
        match self.inode_ref() {
            Some(node) => node.set_owner(uid, gid),
            None => Err(FsError::NotSupported),
        }
    }

    fn truncate(&self) -> Result<(), FsError> {
        match self.inode_ref() {
            Some(node) => node.truncate(),
            None => Err(FsError::NotSupported),
        }
    }

    fn set_size(&self, size: u64) -> Result<(), FsError> {
        match self.inode_ref() {
            Some(node) => node.set_size(size),
            None => Err(FsError::NotSupported),
        }
    }

    fn inode(&self) -> u64 {
        self.inode_ref().map_or(0, |node| node.inode())
    }

    fn device(&self) -> u32 {
        self.inode_ref().map_or(0, |node| node.device())
    }

    fn rdev(&self) -> u32 {
        self.inode_ref().map_or(0, |node| node.rdev())
    }

    fn fs_type(&self) -> u64 {
        self.inode_ref().map_or(0, |node| node.fs_type())
    }

    fn mtime(&self) -> Option<(i64, u32)> {
        self.inode_ref().and_then(|node| node.mtime())
    }

    fn set_times(
        &self,
        atime: Option<(i64, u32)>,
        mtime: Option<(i64, u32)>,
    ) -> Result<(), FsError> {
        match self.inode_ref() {
            Some(node) => node.set_times(atime, mtime),
            None => Err(FsError::NotSupported),
        }
    }

    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        if !self.role.can_read() {
            return Err(FsError::BadDescriptor);
        }
        if buf.is_empty() {
            return Ok(0);
        }
        let (result, woke) = {
            let mut g = self.core.state.lock();
            if g.len > 0 {
                let n = g.pop_into(buf);
                // room freed: wake a blocked writer and every write poller.
                let woke = {
                    let Inner {
                        write_waiters,
                        write_pollers,
                        ..
                    } = &mut *g;
                    wake_batch(write_waiters, write_pollers)
                };
                (Ok(n), woke)
            } else if g.writers == 0 {
                // all writer ends gone and nothing left to drain: eof.
                (Ok(0), Vec::new())
            } else {
                (Err(FsError::WouldBlock), Vec::new())
            }
        };
        wake_all(woke);
        result
    }

    fn write_at(&self, _offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        if !self.role.can_write() {
            return Err(FsError::BadDescriptor);
        }
        // A zero-length write is a successful no-op even when the pipe is full
        if buf.is_empty() {
            return Ok(0);
        }
        let atomic = buf.len() <= PIPE_BUF;
        let (result, woke) = {
            let mut g = self.core.state.lock();
            if g.readers == 0 {
                (Err(FsError::BrokenPipe), Vec::new())
            } else {
                let space = g.space();
                if space == 0 || (atomic && space < buf.len()) {
                    (Err(FsError::WouldBlock), Vec::new())
                } else {
                    let take = if atomic {
                        buf.len()
                    } else {
                        space.min(buf.len())
                    };
                    g.push(&buf[..take]);
                    // data arrived: wake a blocked reader and every read poller.
                    let woke = {
                        let Inner {
                            read_waiters,
                            read_pollers,
                            ..
                        } = &mut *g;
                        wake_batch(read_waiters, read_pollers)
                    };
                    (Ok(take), woke)
                }
            }
        };
        wake_all(woke);
        result
    }

    fn readable_now(&self) -> bool {
        if !self.role.can_read() {
            return false;
        }
        let g = self.core.state.lock();
        g.len > 0 || g.writers == 0
    }

    fn writable_now(&self) -> bool {
        if !self.role.can_write() {
            return false;
        }
        let g = self.core.state.lock();
        g.readers > 0 && g.space() > 0
    }

    fn writable_for(&self, buf: &[u8]) -> bool {
        if !self.role.can_write() || buf.is_empty() {
            return true;
        }
        let g = self.core.state.lock();
        if g.readers == 0 {
            // let write_at report EPIPE rather than waiting forever.
            return true;
        }
        let space = g.space();
        if buf.len() <= PIPE_BUF {
            space >= buf.len()
        } else {
            space > 0
        }
    }

    fn poll_events(&self, _interest: u16) -> u16 {
        let g = self.core.state.lock();
        let mut r = 0;
        if self.role.can_read() {
            if g.len > 0 {
                r |= driver_common::POLLIN;
            }
            if g.writers == 0 {
                // EOF is a hangup, not readable data: Linux reports only POLLHUP
                // when an empty pipe has no writers left (read() still returns 0).
                r |= driver_common::POLLHUP;
            }
        }
        if self.role.can_write() {
            if g.readers == 0 {
                // writing would fail with epipe immediately.
                r |= driver_common::POLLERR;
            } else if g.space() > 0 {
                r |= driver_common::POLLOUT;
            }
        }
        r
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        let cur = crate::task::TaskId(task);
        let want_read = interest & driver_common::POLLIN != 0;
        let want_write = interest & driver_common::POLLOUT != 0;
        let mut g = self.core.state.lock();
        if self.role.can_read() && want_read {
            if g.len > 0 || g.writers == 0 {
                return true;
            }
            if !g.read_pollers.contains(&cur) {
                g.read_pollers.push_back(cur);
            }
        }
        if self.role.can_write() && want_write {
            if g.readers == 0 || g.space() > 0 {
                return true;
            }
            if !g.write_pollers.contains(&cur) {
                g.write_pollers.push_back(cur);
            }
        }
        false
    }

    fn poll_park_write(&self, task: usize, buf: &[u8]) -> bool {
        if !self.role.can_write() || buf.is_empty() {
            return true;
        }
        let cur = crate::task::TaskId(task);
        let atomic = buf.len() <= PIPE_BUF;
        let mut g = self.core.state.lock();
        if g.readers == 0 {
            return true;
        }
        let space = g.space();
        let ready = if atomic {
            space >= buf.len()
        } else {
            space > 0
        };
        if ready {
            return true;
        }
        if !g.write_pollers.contains(&cur) {
            g.write_pollers.push_back(cur);
        }
        false
    }

    fn poll_cancel(&self, task: usize) {
        let cur = crate::task::TaskId(task);
        let mut g = self.core.state.lock();
        g.read_pollers.retain(|t| *t != cur);
        g.write_pollers.retain(|t| *t != cur);
    }

    fn on_open(&self) {
        if self.preopened.swap(false, Ordering::AcqRel) {
            return;
        }
        let woke = {
            let mut g = self.core.state.lock();
            count_open(&mut g, self.role, true)
        };
        wake_all(woke);
    }

    fn on_close(&self) {
        let woke = {
            let mut g = self.core.state.lock();
            count_open(&mut g, self.role, false)
        };
        wake_all(woke);
    }
}
