// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! eventfd: an overrunning wait/wake counter exposed as a file

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crate::sync::Spinlock;
use crate::task::TaskId;
use driver_common::{FsError, NodeKind, POLLIN, POLLOUT, Vnode, VnodeRef};

/// largest value a write may produce. linux reserves `u64::MAX` (EINVAL on the value itself)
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
    /// `EFD_SEMAPHORE`: every read takes exactly one unit, so the value reported is always `1`.
    semaphore: bool,
}

/// new eventfd, counter starts at `initval`.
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

/// collect the waiters to wake for one state transition into a single wake list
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
        // fstat calls this a fifo, like linux does.
        NodeKind::Pipe
    }

    fn pollable(&self) -> bool {
        true
    }

    fn waits_in_io(&self) -> bool {
        // fd-driven readiness for real: nothing here parks
        false
    }

    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        if buf.len() < OP_SIZE {
            return Err(FsError::Invalid);
        }
        let (value, woke) = {
            let mut g = self.state.lock();
            if g.counter == 0 {
                // nothing to report: under the fd-driven protocol the wait belongs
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
            // space below the ceiling: a parked writer and the write pollers may proceed again.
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
            // linux's reserved value: adding it would mean a full counter no read could ever clear
            return Err(FsError::Invalid);
        }
        let woke = {
            let mut g = self.state.lock();
            if add > 0 && g.counter > EVENTFD_MAX - add {
                // the write would overflow the counter and no read can stop it happening again
                return Err(FsError::WouldBlock);
            }
            let was_empty = g.counter == 0;
            g.counter += add;
            if was_empty && g.counter > 0 {
                // the counter crossed from unreadable to readable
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

    fn writable_for(&self, buf: &[u8]) -> bool {
        // A malformed write must reach write_at so it can return EINVAL.
        if buf.len() < OP_SIZE {
            return true;
        }
        let add = u64::from_le_bytes(buf[..OP_SIZE].try_into().expect("slice fits u64"));
        if add == u64::MAX {
            return true;
        }
        let g = self.state.lock();
        // The counter has room for this particular add, not merely some room
        g.counter <= EVENTFD_MAX - add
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
        // no read-or-write split here as with a pipe: one fd, two directions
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

// on_open/on_close use the trait defaults
