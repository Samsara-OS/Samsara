// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! epoll: the readiness-notification object behind `epoll_create(2)`.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::Spinlock;
use crate::task::TaskId;
use driver_common::{FsError, NodeKind, Vnode, VnodeRef};

/// one descriptor registered in an epoll instance.
#[derive(Clone, Copy)]
pub struct Entry {
    /// the descriptor number as seen by the owning process.
    pub fd: i32,
    /// raw `EPOLL*` interest mask.
    pub events: u32,
    /// caller cookie returned verbatim from `epoll_wait`.
    pub data: u64,
}

/// the mutable half of an epoll instance.
pub struct EpollState {
    entries: Spinlock<Vec<Entry>>,
    /// bumped by every `epoll_ctl`, so a wait in progress knows its copy is stale.
    generation: AtomicU64,
    /// tasks currently waiting on this instance.
    watchers: Spinlock<Vec<TaskId>>,
}

impl EpollState {
    /// register `fd`; an existing registration is an error, as on linux.
    pub fn add(&self, entry: Entry) -> Result<(), FsError> {
        let mut entries = self.entries.lock();
        if entries.iter().any(|e| e.fd == entry.fd) {
            return Err(FsError::Exists);
        }
        entries.push(entry);
        drop(entries);
        self.changed();
        Ok(())
    }

    /// replace the interest mask and cookie of an existing registration.
    pub fn modify(&self, entry: Entry) -> Result<(), FsError> {
        let mut entries = self.entries.lock();
        match entries.iter_mut().find(|e| e.fd == entry.fd) {
            Some(slot) => {
                slot.events = entry.events;
                slot.data = entry.data;
                drop(entries);
                self.changed();
                Ok(())
            }
            None => Err(FsError::NotFound),
        }
    }

    /// drop a registration.
    pub fn delete(&self, fd: i32) -> Result<(), FsError> {
        let mut entries = self.entries.lock();
        match entries.iter().position(|e| e.fd == fd) {
            Some(i) => {
                entries.remove(i);
                Ok(())
            }
            None => Err(FsError::NotFound),
        }
    }

    /// copy the armed registrations out for a wait round.
    pub fn snapshot(&self) -> Vec<Entry> {
        self.entries
            .lock()
            .iter()
            .filter(|e| e.events & EPOLLONESHOT == 0 || e.events != EPOLLONESHOT)
            .copied()
            .collect()
    }

    /// an `EPOLLONESHOT` event was delivered: stay silent until the next `EPOLL_CTL_MOD`.
    pub fn disarm(&self, fd: i32) {
        if let Some(e) = self.entries.lock().iter_mut().find(|e| e.fd == fd) {
            if e.events & EPOLLONESHOT != 0 {
                e.events = EPOLLONESHOT;
            }
        }
    }

    /// current registration generation.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// have `task` woken when the registrations change.
    pub fn watch(&self, task: usize) {
        let mut watchers = self.watchers.lock();
        if !watchers.contains(&TaskId(task)) {
            watchers.push(TaskId(task));
        }
    }

    /// stop waking `task`.
    pub fn unwatch(&self, task: usize) {
        self.watchers.lock().retain(|&t| t != TaskId(task));
    }

    /// Linux applies `epoll_ctl` to a wait already in progress (Rust's async-io relies on
    /// it), so wake the waiters to take a fresh copy.
    fn changed(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let watchers = self.watchers.lock().clone();
        for task in watchers {
            crate::task::sched::wake(task);
        }
    }
}

struct EpollNode {
    id: u64,
    state: Arc<EpollState>,
}

/// The `EPOLL*` bits an epoll instance cares about.
const EPOLLIN: u32 = 0x001;
const EPOLLPRI: u32 = 0x002;
const EPOLLOUT: u32 = 0x004;
const EPOLLONESHOT: u32 = 1 << 30;

/// Translate one registration's interest into poll bits.
fn entry_interest(entry: &Entry) -> u16 {
    let mut poll = 0u16;
    if entry.events & EPOLLIN != 0 {
        poll |= driver_common::POLLIN;
    }
    if entry.events & EPOLLPRI != 0 {
        poll |= driver_common::POLLPRI;
    }
    if entry.events & EPOLLOUT != 0 {
        poll |= driver_common::POLLOUT;
    }
    poll
}

/// Apply the access mode of the registered descriptor to its interest mask.
fn access_masked(mut poll: u16, access: u32) -> u16 {
    if access == crate::vfs::O_WRONLY {
        poll &= !driver_common::POLLIN;
    }
    if access == crate::vfs::O_RDONLY {
        poll &= !driver_common::POLLOUT;
    }
    poll
}

impl EpollNode {
    /// Whether any registered descriptor currently has a matching event.
    fn any_ready(&self, task: usize) -> bool {
        let entries = self.state.snapshot();
        for entry in &entries {
            let (node, access) = match crate::vfs::fdtab::get_with_access(task, entry.fd as usize) {
                Ok(pair) => pair,
                Err(_) => continue,
            };
            let want = access_masked(entry_interest(entry), access);
            if want == 0 {
                continue;
            }
            let full = node.poll_events(want);
            if full & (want | driver_common::POLLHUP | driver_common::POLLERR) != 0 {
                return true;
            }
        }
        false
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static STATES: Spinlock<BTreeMap<u64, Arc<EpollState>>> =
    Spinlock::new(BTreeMap::new());

/// allocate a fresh epoll instance and return its vnode.
pub fn create() -> VnodeRef {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let state = Arc::new(EpollState {
        entries: Spinlock::new(Vec::new()),
        generation: AtomicU64::new(0),
        watchers: Spinlock::new(Vec::new()),
    });
    STATES.lock().insert(id, state.clone());
    Arc::new(EpollNode { id, state })
}

/// the state behind an id returned by [`Vnode::special_id`].
pub fn state(id: u64) -> Option<Arc<EpollState>> {
    STATES.lock().get(&id).cloned()
}

impl Vnode for EpollNode {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn pollable(&self) -> bool {
        true
    }

    fn special_id(&self) -> Option<u64> {
        Some(self.id)
    }

    fn read_at(&self, _offset: u64, _buf: &mut [u8]) -> Result<usize, FsError> {
        // linux's epoll fd is not a byte stream.
        Err(FsError::Invalid)
    }

    fn write_at(&self, _offset: u64, _buf: &[u8]) -> Result<usize, FsError> {
        Err(FsError::Invalid)
    }

    fn readable_now(&self) -> bool {
        // rest of the kernel polls readiness through `poll_events`
        false
    }

    fn writable_now(&self) -> bool {
        false
    }

    fn poll_events(&self, _interest: u16) -> u16 {
        match crate::task::sched::current_task_id() {
            Some(task) if self.any_ready(task.0) => driver_common::POLLIN,
            _ => 0,
        }
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        if interest & driver_common::POLLIN == 0 {
            return false;
        }
        // an epoll nested in poll/epoll must notice changes too.
        self.state.watch(task);
        let entries = self.state.snapshot();
        let mut ready = false;
        for entry in &entries {
            let (node, access) = match crate::vfs::fdtab::get_with_access(task, entry.fd as usize) {
                Ok(pair) => pair,
                Err(_) => continue,
            };
            let want = access_masked(entry_interest(entry), access);
            if want == 0 {
                continue;
            }
            if node.poll_park(task, want) {
                ready = true;
            }
        }
        ready
    }

    fn poll_cancel(&self, task: usize) {
        self.state.unwatch(task);
        let entries = self.state.snapshot();
        for entry in &entries {
            if let Ok((node, _)) = crate::vfs::fdtab::get_with_access(task, entry.fd as usize) {
                node.poll_cancel(task);
            }
        }
    }
}

impl Drop for EpollNode {
    fn drop(&mut self) {
        STATES.lock().remove(&self.id);
    }
}
