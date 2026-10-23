// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Bounded byte queues with scheduler-integrated blocking reads.

use crate::sync::Spinlock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

struct Inner {
    data: Vec<u8>,
    waiters: Vec<crate::task::TaskId>,
}

pub struct ByteQueue {
    inner: Spinlock<Inner>,
    overflow: AtomicBool,
}

const MAX_PENDING: usize = 4096;

impl ByteQueue {
    pub const fn new() -> Self {
        Self {
            inner: Spinlock::new(Inner {
                data: Vec::new(),
                waiters: Vec::new(),
            }),
            overflow: AtomicBool::new(false),
        }
    }

    pub fn push(&self, bytes: &[u8]) {
        let wake = {
            let mut q = self.inner.lock();
            for &b in bytes {
                if q.data.len() >= MAX_PENDING {
                    self.overflow.store(true, Ordering::Relaxed);
                    break;
                }
                q.data.push(b);
            }
            !q.waiters.is_empty()
        };
        if wake {
            let ids = {
                let mut q = self.inner.lock();
                core::mem::take(&mut q.waiters)
            };
            for id in ids {
                crate::task::sched::wake(id);
            }
        }
        crate::task::sched::request_resched();
    }

    pub fn has_data(&self) -> bool {
        !self.inner.lock().data.is_empty()
    }

    #[allow(dead_code)]
    pub fn overflowed(&self) -> bool {
        self.overflow.load(Ordering::Relaxed)
    }
}

impl ByteQueue {
    pub fn try_read(&self, buf: &mut [u8]) -> usize {
        let mut q = self.inner.lock();
        if q.data.is_empty() || buf.is_empty() {
            return 0;
        }
        let n = buf.len().min(q.data.len());
        let drained: Vec<u8> = q.data.drain(..n).collect();
        buf[..n].copy_from_slice(&drained);
        n
    }

    pub fn try_read_records(&self, buf: &mut [u8], record: usize) -> usize {
        if record == 0 || buf.len() < record {
            return 0;
        }
        let mut q = self.inner.lock();
        if q.data.len() < record {
            return 0;
        }
        let n = (buf.len().min(q.data.len())) / record * record;
        if n == 0 {
            return 0;
        }
        let drained: Vec<u8> = q.data.drain(..n).collect();
        buf[..n].copy_from_slice(&drained);
        n
    }

    pub fn try_read_variable(&self, buf: &mut [u8], header_len: usize) -> usize {
        if header_len == 0 || header_len > buf.len() {
            return 0;
        }
        let mut q = self.inner.lock();
        if q.data.len() < header_len {
            return 0;
        }
        let total = header_len + q.data[header_len - 1] as usize;
        if q.data.len() < total || buf.len() < total {
            return 0;
        }
        let drained: Vec<u8> = q.data.drain(..total).collect();
        buf[..total].copy_from_slice(&drained);
        total
    }

    pub fn park_reader(&self) {
        let mut q = self.inner.lock();
        if let Some(id) = crate::task::sched::current_task_id() {
            q.waiters.push(id);
        }
    }

    pub fn poll_park(&self) -> bool {
        let mut q = self.inner.lock();
        if !q.data.is_empty() {
            return true;
        }
        if let Some(id) = crate::task::sched::current_task_id() {
            if !q.waiters.contains(&id) {
                q.waiters.push(id);
            }
        }
        false
    }

    pub fn poll_cancel(&self) {
        let mut q = self.inner.lock();
        if let Some(id) = crate::task::sched::current_task_id() {
            q.waiters.retain(|t| *t != id);
        }
    }
}
