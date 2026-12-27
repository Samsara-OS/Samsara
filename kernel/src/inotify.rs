// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! inotify: filesystem event watches for udev and other monitors.

use crate::sync::Spinlock;
use crate::task::TaskId;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use driver_common::{FsError, NodeKind, POLLIN, Vnode, VnodeRef};

/// `IN_ACCESS`.
pub const IN_ACCESS: u32 = 0x0000_0001;
/// `IN_MODIFY`.
pub const IN_MODIFY: u32 = 0x0000_0002;
/// `IN_ATTRIB`.
pub const IN_ATTRIB: u32 = 0x0000_0004;
/// `IN_CLOSE_WRITE`.
pub const IN_CLOSE_WRITE: u32 = 0x0000_0008;
/// `IN_CLOSE_NOWRITE`.
pub const IN_CLOSE_NOWRITE: u32 = 0x0000_0010;
/// `IN_OPEN`.
pub const IN_OPEN: u32 = 0x0000_0020;
/// `IN_MOVED_FROM`.
pub const IN_MOVED_FROM: u32 = 0x0000_0040;
/// `IN_MOVED_TO`.
pub const IN_MOVED_TO: u32 = 0x0000_0080;
/// `IN_CREATE`.
pub const IN_CREATE: u32 = 0x0000_0100;
/// `IN_DELETE`.
pub const IN_DELETE: u32 = 0x0000_0200;
/// `IN_DELETE_SELF`.
pub const IN_DELETE_SELF: u32 = 0x0000_0400;
/// `IN_MOVE_SELF`.
pub const IN_MOVE_SELF: u32 = 0x0000_0800;
/// `IN_IGNORED`: the watch was removed or the watched object disappeared.
pub const IN_IGNORED: u32 = 0x0000_8000;
/// `IN_ISDIR`.
pub const IN_ISDIR: u32 = 0x4000_0000;
/// `IN_MASK_ADD`.
pub const IN_MASK_ADD: u32 = 0x2000_0000;

const EVENT_MASK: u32 = 0x0000_0fff;

struct Watch {
    wd: i32,
    path: String,
    mask: u32,
}

struct Inner {
    watches: Vec<Watch>,
    queue: VecDeque<Vec<u8>>,
    waiters: VecDeque<TaskId>,
    pollers: VecDeque<TaskId>,
}

struct Inotify {
    id: u64,
    inner: Spinlock<Inner>,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(4 << 48);
static NEXT_WD: AtomicU64 = AtomicU64::new(1);
static STATES: Spinlock<Vec<(u64, Weak<Inotify>)>> = Spinlock::new(Vec::new());

fn node_of(node: &VnodeRef) -> Result<Arc<Inotify>, FsError> {
    let id = node.special_id().ok_or(FsError::Invalid)?;
    if id >> 48 != 4 {
        return Err(FsError::Invalid);
    }
    let mut states = STATES.lock();
    states.retain(|(_, weak)| weak.strong_count() > 0);
    states
        .iter()
        .find(|(sid, _)| *sid == id)
        .and_then(|(_, weak)| weak.upgrade())
        .ok_or(FsError::BadDescriptor)
}

/// Create an inotify instance; the returned node can be installed on an fd.
pub fn create() -> VnodeRef {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let node = Arc::new(Inotify {
        id,
        inner: Spinlock::new(Inner {
            watches: Vec::new(),
            queue: VecDeque::new(),
            waiters: VecDeque::new(),
            pollers: VecDeque::new(),
        }),
    });
    STATES.lock().push((id, Arc::downgrade(&node)));
    node
}

fn frame(wd: i32, mask: u32, cookie: u32, name: Option<&str>) -> Vec<u8> {
    let name_bytes = name.map(|n| n.as_bytes()).unwrap_or(&[]);
    let len = name_bytes.len();
    let padded = (16 + len + 15) & !15;
    let mut event = alloc::vec![0u8; padded];
    event[0..4].copy_from_slice(&wd.to_le_bytes());
    event[4..8].copy_from_slice(&mask.to_le_bytes());
    event[8..12].copy_from_slice(&cookie.to_le_bytes());
    event[12..16].copy_from_slice(&(len as u32).to_le_bytes());
    event[16..16 + len].copy_from_slice(name_bytes);
    event
}

/// Add or update a watch on `path` for `mask`, returning the watch descriptor.
pub fn add_watch(node: &VnodeRef, path: &str, mask: u32) -> Result<i32, FsError> {
    let inst = node_of(node)?;
    let mut g = inst.inner.lock();
    if let Some(watch) = g.watches.iter_mut().find(|w| w.path == path) {
        if mask & IN_MASK_ADD != 0 {
            watch.mask |= mask & EVENT_MASK;
        } else {
            watch.mask = mask & EVENT_MASK;
        }
        return Ok(watch.wd);
    }
    let wd = NEXT_WD.fetch_add(1, Ordering::Relaxed) as i32;
    g.watches.push(Watch {
        wd,
        path: String::from(path),
        mask: mask & EVENT_MASK,
    });
    Ok(wd)
}

/// Remove the watch `wd` from an inotify instance.
pub fn remove_watch(node: &VnodeRef, wd: i32) -> Result<(), FsError> {
    let inst = node_of(node)?;
    let woke = {
        let mut g = inst.inner.lock();
        let Some(pos) = g.watches.iter().position(|w| w.wd == wd) else {
            return Err(FsError::Invalid);
        };
        g.watches.remove(pos);
        g.queue.push_back(frame(wd, IN_IGNORED, 0, None));
        let mut out: Vec<TaskId> = g.waiters.drain(..).collect();
        out.extend(g.pollers.drain(..));
        out
    };
    for task in woke {
        crate::task::sched::wake(task);
    }
    Ok(())
}

/// Deliver a directory-entry event to every instance watching `parent`.
///
/// `name` is the entry inside `parent`; pass `None` for an event about `parent`
/// itself.
pub fn notify(parent: &str, name: &str, is_dir: bool, event_mask: u32) {
    let full = if parent == "/" {
        alloc::format!("/{}", name)
    } else {
        alloc::format!("{}/{}", parent, name)
    };
    let mut states = STATES.lock();
    let mut instances = Vec::new();
    states.retain(|(_, weak)| {
        if let Some(inst) = weak.upgrade() {
            instances.push(inst);
            true
        } else {
            false
        }
    });
    drop(states);

    for inst in instances {
        let woke = {
            let mut g = inst.inner.lock();
            let mut events: Vec<Vec<u8>> = Vec::new();
            for watch in &g.watches {
                let (wd, matched_name) = if watch.path == parent {
                    (watch.wd, Some(name))
                } else if watch.path == full {
                    (watch.wd, None)
                } else {
                    continue;
                };
                if watch.mask & event_mask == 0 {
                    continue;
                }
                let mut report = event_mask;
                if is_dir && watch.path == parent {
                    report |= IN_ISDIR;
                }
                events.push(frame(wd, report, 0, matched_name));
            }
            if !events.is_empty() {
                for event in events {
                    g.queue.push_back(event);
                }
                let mut out: Vec<TaskId> = g.waiters.drain(..).collect();
                out.extend(g.pollers.drain(..));
                out
            } else {
                Vec::new()
            }
        };
        for task in woke {
            crate::task::sched::wake(task);
        }
    }
}

impl Vnode for Inotify {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn pollable(&self) -> bool {
        true
    }

    fn waits_in_io(&self) -> bool {
        false
    }

    fn special_id(&self) -> Option<u64> {
        Some(self.id)
    }

    fn mode(&self) -> u32 {
        0o600
    }

    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let mut g = self.inner.lock();
        if g.queue.is_empty() {
            return Err(FsError::WouldBlock);
        }
        if buf.len() < g.queue.front().map(|e| e.len()).unwrap_or(0) {
            return Err(FsError::Invalid);
        }
        let mut done = 0usize;
        while let Some(event) = g.queue.front() {
            if done + event.len() > buf.len() {
                break;
            }
            let n = event.len();
            buf[done..done + n].copy_from_slice(event);
            done += n;
            g.queue.pop_front();
        }
        if done == 0 {
            return Err(FsError::WouldBlock);
        }
        Ok(done)
    }

    fn readable_now(&self) -> bool {
        !self.inner.lock().queue.is_empty()
    }

    fn poll_events(&self, _interest: u16) -> u16 {
        if self.readable_now() {
            POLLIN
        } else {
            0
        }
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        let cur = TaskId(task);
        let mut g = self.inner.lock();
        if interest & POLLIN != 0 && !g.queue.is_empty() {
            return true;
        }
        if interest & POLLIN != 0 && !g.pollers.contains(&cur) {
            g.pollers.push_back(cur);
        }
        if !g.waiters.contains(&cur) {
            g.waiters.push_back(cur);
        }
        false
    }

    fn poll_cancel(&self, task: usize) {
        let cur = TaskId(task);
        let mut g = self.inner.lock();
        g.pollers.retain(|t| *t != cur);
        g.waiters.retain(|t| *t != cur);
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        // FIONREAD: bytes of queued events. Qt sizes its read buffer with this.
        if cmd != crate::abi::uapi_ioctl::FIONREAD {
            return Err(FsError::NotSupported);
        }
        let queued: usize = self.inner.lock().queue.iter().map(|e| e.len()).sum();
        let out = data.get_mut(..4).ok_or(FsError::Invalid)?;
        out.copy_from_slice(&(queued as u32).to_le_bytes());
        Ok(())
    }
}
