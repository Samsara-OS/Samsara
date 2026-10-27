// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Eventfd: an overrunning wait/wake counter exposed as a file, the
//! `eventfd(2)` object Linux programs coordinate threads and event loops
//! with. A writer adds an integer to the counter, a reader takes it back; a
//! read on an empty counter blocks (or `EAGAIN`s under `O_NONBLOCK`), a
//! read on a full one reports what is there.
//!
//! This node follows the *fd-driven readiness protocol* (see
//! `Vnode::waits_in_io`): `fdtab` parks the caller itself -- honouring the
//! fd's `O_NONBLOCK`, its signal state and this node's `poll_park`
//! registration -- and calls `read_at`/`write_at` only when they can
//! complete immediately. The blocking behaviour is Linux's exactly, and it
//! stays correct when `fcntl(F_SETFL, O_NONBLOCK)` flips flags after the
//! eventfd was created: the flag lives on the fd, not on the file.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crate::sync::Spinlock;
use crate::task::TaskId;
use driver_common::{FsError, NodeKind, POLLIN, POLLOUT, Vnode, VnodeRef};

/// The largest value a write may produce. Linux reserves `u64::MAX`
/// (`EINVAL` on the value itself); the counter may never reach it.
pub const EVENTFD_MAX: u64 = u64::MAX - 1;

/// `buf[..8]` must be one little-endian `u64`.
const OP_SIZE: usize = 8;

struct Inner {
    counter: u64,
    read_waiters: VecDeque<TaskId>,
    write_waiters: VecDeque<TaskId>,
    read_pollers: VecDeque<TaskId>,
    write_pollers: VecDeque<TaskId>,
}

struct Eventfd {
    state: Spinlock<Inner>,
    /// `EFD_SEMAPHORE`: every read takes exactly one unit rather than all of
    /// them, so the value reported is always `1`.
    semaphore: bool,
}

/// Create a new eventfd whose counter starts at `initval`.
pub fn create(initval: u64, semaphore: bool) -> VnodeRef {
    Arc::new(Eventfd {
        state: Spinlock::new(Inner {
            counter: initval,
            read_waiters: VecDeque::new(),
            write_waiters: VecDeque::new(),
            read_pollers: VecDeque::new(),
            write_pollers: VecDeque::new(),
        }),
        semaphore,
    })
}

/// Drain the waiters that must wake for one eventfd state transition into a
/// single wake list (same shape as the pipe's).
fn wake_batch(one: &mut VecDeque<TaskId>, all: &mut VecDeque<TaskId>) -> Vec<TaskId> {
    let mut batch = Vec::new();
    if let Some(w) = one.pop_front() {
        batch.push(w);
    }
    batch.extend(all.drain(..));
    batch
}

impl Vnode for Eventfd {
    fn kind(&self) -> NodeKind {
        // `fstat` calls this a FIFO, like Linux does.
        NodeKind::Pipe
    }

    fn waits_in_io(&self) -> bool {
        // The fd-driven readiness protocol, for real: nothing here parks, and
        // an empty counter must block (or `EAGAIN` by the fd's flags) in
        // `fdtab::read`'s wait, not surface out of `read_at` as `EAGAIN` from
        // a *blocking* read. Forgetting this override is the f11/f12 bug: the
        // trait default told fdtab the file blocks internally, so a parked
        // wait never engaged and the blocking-wake test only passed when the
        // scheduler delayed the reader until the writer had already run.
        false
    }

    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        if buf.len() < OP_SIZE {
            return Err(FsError::Invalid);
        }
        let (value, woke) = {
            let mut g = self.state.lock();
            if g.counter == 0 {
                // Nothing to report right now: under the fd-driven protocol
                // the wait belongs to `fdtab::read` (`wait_readable`), never
                // to this method. `WouldBlock` is `EAGAIN` under `O_NONBLOCK`
                // and a private race-retry signal to `fdtab` otherwise.
                return Err(FsError::WouldBlock);
            }
            let one = self.semaphore;
            let value = if one {
                g.counter -= 1;
                1
            } else {
                let value = g.counter;
                g.counter = 0;
                value
            };
            // Space below the ceiling: a writer parked at the ceiling and the
            // write pollers may proceed again.
            let woke = {
                let Inner {
                    write_waiters,
                    write_pollers,
                    ..
                } = &mut *g;
                wake_batch(write_waiters, write_pollers)
            };
            (value, woke)
        };
        for w in woke {
            crate::task::sched::wake(w);
        }
        buf[..OP_SIZE].copy_from_slice(&value.to_le_bytes());
        Ok(OP_SIZE)
    }

    fn write_at(&self, _offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        if buf.len() < OP_SIZE {
            return Err(FsError::Invalid);
        }
        let add = u64::from_le_bytes(buf[..OP_SIZE].try_into().expect("slice fits u64"));
        if add == u64::MAX {
            // Linux's reserved value: adding it is a call for a full counter
            // no read could ever clear, so it is EINVAL instead.
            return Err(FsError::Invalid);
        }
        let woke = {
            let mut g = self.state.lock();
            if add > 0 && g.counter > EVENTFD_MAX - add {
                // The write would overflow the counter and no read can stop
                // it from happening again: under the fd-driven protocol the
                // space wait belongs to `fdtab::write` (`wait_writable`).
                return Err(FsError::WouldBlock);
            }
            let was_empty = g.counter == 0;
            g.counter += add;
            if was_empty && g.counter > 0 {
                // The counter crossed from unreadable to readable: a reader
                // parked on empty and the read pollers may proceed. A write
                // that did not make the counter readable wakes nobody, so a
                // `write(0)` cannot spin the waiters it cannot satisfy.
                let Inner {
                    read_waiters,
                    read_pollers,
                    ..
                } = &mut *g;
                wake_batch(read_waiters, read_pollers)
            } else {
                Vec::new()
            }
        };
        for w in woke {
            crate::task::sched::wake(w);
        }
        Ok(OP_SIZE)
    }

    fn readable_now(&self) -> bool {
        self.state.lock().counter > 0
    }

    fn writable_now(&self) -> bool {
        self.state.lock().counter < EVENTFD_MAX
    }

    fn poll_events(&self, _interest: u16) -> u16 {
        let g = self.state.lock();
        let mut r = 0;
        if g.counter > 0 {
            r |= POLLIN;
        }
        if g.counter < EVENTFD_MAX {
            r |= POLLOUT;
        }
        r
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        let cur = crate::task::TaskId(task);
        let want_read = interest & POLLIN != 0;
        let want_write = interest & POLLOUT != 0;
        let mut g = self.state.lock();
        // There is no read-or-write split here as with a pipe: one fd, two
        // directions, both driven by the same counter.
        if want_read && g.counter > 0 {
            return true;
        }
        if want_write && g.counter < EVENTFD_MAX {
            return true;
        }
        if want_read && !g.read_pollers.contains(&cur) {
            g.read_pollers.push_back(cur);
        }
        if want_write && !g.write_pollers.contains(&cur) {
            g.write_pollers.push_back(cur);
        }
        false
    }

    fn poll_cancel(&self, task: usize) {
        let cur = crate::task::TaskId(task);
        let mut g = self.state.lock();
        g.read_pollers.retain(|t| *t != cur);
        g.write_pollers.retain(|t| *t != cur);
    }
}

// `on_open`/`on_close` need to do nothing and use the trait defaults: an
// eventfd never observes EOF (`read` on an empty counter blocks, Linux has no
// "all writers gone" state), so its waiters have nothing to be woken for and
// nothing to drain.
