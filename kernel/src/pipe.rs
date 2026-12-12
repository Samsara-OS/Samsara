// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! pipes: kernel-mediated byte streams between processes.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndRole {
    Reader,
    Writer,
}

struct PipeEnd {
    core: Arc<PipeCore>,
    role: EndRole,
}

pub fn create() -> (VnodeRef, VnodeRef) {
    let core = Arc::new(PipeCore {
        state: Spinlock::new(Inner {
            buf: vec![0; PIPE_CAPACITY],
            head: 0,
            len: 0,
            readers: 0,
            writers: 0,
            read_waiters: VecDeque::new(),
            write_waiters: VecDeque::new(),
            read_pollers: VecDeque::new(),
            write_pollers: VecDeque::new(),
        }),
    });
    let read: VnodeRef = Arc::new(PipeEnd {
        core: core.clone(),
        role: EndRole::Reader,
    });
    let write: VnodeRef = Arc::new(PipeEnd {
        core,
        role: EndRole::Writer,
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

impl Vnode for PipeEnd {
    fn kind(&self) -> NodeKind {
        NodeKind::Pipe
    }

    fn pollable(&self) -> bool {
        true
    }

    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        if self.role != EndRole::Reader {
            return Err(FsError::BadDescriptor);
        }
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            // decide under the lock, park outside it (mirrors the ipc
            // recv_wait pattern: a wake re-checks the state that caused it).
            let (n, woke, parked) = {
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
                    (n, woke, false)
                } else if g.writers == 0 {
                    // all writer ends gone and nothing left to drain: eof.
                    return Ok(0);
                } else {
                    if let Some(cur) = crate::task::sched::current_task_id() {
                        g.read_waiters.push_back(cur);
                    }
                    (0, Vec::new(), true)
                }
            };
            for w in woke {
                crate::task::sched::wake(w);
            }
            if parked {
                // a deliverable catchable/fatal signal interrupts the block.
                if crate::sig::deliverable_now() {
                    {
                        let mut g = self.core.state.lock();
                        if let Some(cur) = crate::task::sched::current_task_id() {
                            g.read_waiters.retain(|t| *t != cur);
                        }
                    }
                    return Err(FsError::Interrupted);
                }
                crate::task::sched::block_current();
            } else {
                return Ok(n);
            }
        }
    }

    fn write_at(&self, _offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        if self.role != EndRole::Writer {
            return Err(FsError::BadDescriptor);
        }
        // A zero-length write is a successful no-op even when the pipe is
        // full; checking space first made it block forever.
        if buf.is_empty() {
            return Ok(0);
        }
        let atomic = buf.len() <= PIPE_BUF;
        loop {
            let (written, woke, parked) = {
                let mut g = self.core.state.lock();
                if g.readers == 0 {
                    return Err(FsError::BrokenPipe);
                }
                let space = g.space();
                if space == 0 || (atomic && space < buf.len()) {
                    // not enough room for a whole atomic write: park for space.
                    if let Some(cur) = crate::task::sched::current_task_id() {
                        g.write_waiters.push_back(cur);
                    }
                    (0, Vec::new(), true)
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
                    (take, woke, false)
                }
            };
            for w in woke {
                crate::task::sched::wake(w);
            }
            if parked {
                if crate::sig::deliverable_now() {
                    {
                        let mut g = self.core.state.lock();
                        if let Some(cur) = crate::task::sched::current_task_id() {
                            g.write_waiters.retain(|t| *t != cur);
                        }
                    }
                    return Err(FsError::Interrupted);
                }
                crate::task::sched::block_current();
            } else {
                return Ok(written);
            }
        }
    }

    fn poll_events(&self, _interest: u16) -> u16 {
        let g = self.core.state.lock();
        match self.role {
            EndRole::Reader => {
                let mut r = 0;
                if g.len > 0 {
                    r |= driver_common::POLLIN;
                }
                if g.writers == 0 {
                    // eof: a read returns 0 immediately, so pollin plus
                    // a hangup notification.
                    r |= driver_common::POLLIN | driver_common::POLLHUP;
                }
                r
            }
            EndRole::Writer => {
                let mut r = 0;
                if g.readers == 0 {
                    // writing would fail with epipe immediately.
                    r |= driver_common::POLLERR;
                } else if g.space() > 0 {
                    r |= driver_common::POLLOUT;
                }
                r
            }
        }
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        let cur = crate::task::TaskId(task);
        let want_read = interest & driver_common::POLLIN != 0;
        let want_write = interest & driver_common::POLLOUT != 0;
        let mut g = self.core.state.lock();
        match self.role {
            EndRole::Reader => {
                // a read end is never writable, so `want_write` contributes
                // nothing here -- and saying otherwise is exactly the bug.
                if want_read && (g.len > 0 || g.writers == 0) {
                    return true;
                }
                if want_read && !g.read_pollers.contains(&cur) {
                    g.read_pollers.push_back(cur);
                }
                false
            }
            EndRole::Writer => {
                // a write end is never readable: reads are not a thing a pipe
                // offers, so `want_read` registers nothing.
                if want_write && (g.readers == 0 || g.space() > 0) {
                    return true;
                }
                if want_write && !g.write_pollers.contains(&cur) {
                    g.write_pollers.push_back(cur);
                }
                false
            }
        }
    }

    fn poll_cancel(&self, task: usize) {
        let cur = crate::task::TaskId(task);
        let mut g = self.core.state.lock();
        g.read_pollers.retain(|t| *t != cur);
        g.write_pollers.retain(|t| *t != cur);
    }

    fn on_open(&self) {
        let mut g = self.core.state.lock();
        match self.role {
            EndRole::Reader => g.readers += 1,
            EndRole::Writer => g.writers += 1,
        }
    }

    fn on_close(&self) {
        let to_wake: Vec<TaskId> = {
            let mut g = self.core.state.lock();
            match self.role {
                EndRole::Reader => {
                    g.readers = g.readers.saturating_sub(1);
                    if g.readers == 0 {
                        // last reader gone: writers observe epipe, write
                        // pollers the same error readiness.
                        let mut waiters: Vec<TaskId> = g.write_waiters.drain(..).collect();
                        waiters.extend(g.write_pollers.drain(..));
                        waiters
                    } else {
                        Vec::new()
                    }
                }
                EndRole::Writer => {
                    g.writers = g.writers.saturating_sub(1);
                    if g.writers == 0 {
                        // last writer gone: readers observe eof, read pollers
                        // the same eof readiness.
                        let mut waiters: Vec<TaskId> = g.read_waiters.drain(..).collect();
                        waiters.extend(g.read_pollers.drain(..));
                        waiters
                    } else {
                        Vec::new()
                    }
                }
            }
        };
        for t in to_wake {
            crate::task::sched::wake(t);
        }
    }
}
