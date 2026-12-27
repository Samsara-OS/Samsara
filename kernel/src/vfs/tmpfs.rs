// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! tmpfs: a small writable in-memory filesystem whose regular files are backed by the kernel

use super::{FsError, NodeKind, Vnode, VnodeRef};
use crate::memory::user_map;
use crate::sync::Spinlock;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

const TMPFS_MAGIC: u64 = 0x0102_1994;
const TMPFS_DEV: u32 = 0x544d; // 'TM'
const MAX_FILE: u64 = 512 * 1024 * 1024;

static NEXT_INODE: AtomicU64 = AtomicU64::new(1);

struct TmpDir {
    children: Spinlock<BTreeMap<String, VnodeRef>>,
}

struct TmpInner {
    dir: Option<TmpDir>,
    file_handle: Option<u64>,
    symlink: Option<Spinlock<String>>,
    fifo: Option<crate::pipe::Fifo>,
}

#[derive(Clone)]
struct Meta {
    mode: u32,
    uid: u32,
    gid: u32,
    atime: (i64, u32),
    mtime: (i64, u32),
}

pub struct TmpNode {
    inner: TmpInner,
    meta: Spinlock<Meta>,
    ino: u64,
}

impl Drop for TmpNode {
    fn drop(&mut self) {
        if let Some(handle) = self.inner.file_handle {
            user_map::memfd_release_fd(handle);
        }
    }
}

fn now() -> (i64, u32) {
    (crate::rtc::epoch_secs(), 0)
}

fn map_err(error: i64) -> FsError {
    match error {
        -1 => FsError::Permission,
        -2 => FsError::NotFound,
        -12 => FsError::OutOfSpace,
        -13 => FsError::AccessDenied,
        -16 => FsError::Busy,
        -17 => FsError::Exists,
        -22 => FsError::Invalid,
        -28 => FsError::OutOfSpace,
        -95 => FsError::OperationNotSupported,
        _ => FsError::IoError,
    }
}

impl TmpNode {
    fn new_dir(uid: u32, gid: u32, mode: u32) -> VnodeRef {
        let stamp = now();
        Arc::new(TmpNode {
            inner: TmpInner {
                dir: Some(TmpDir {
                    children: Spinlock::new(BTreeMap::new()),
                }),
                file_handle: None,
                symlink: None,
                fifo: None,
            },
            meta: Spinlock::new(Meta {
                mode,
                uid,
                gid,
                atime: stamp,
                mtime: stamp,
            }),
            ino: NEXT_INODE.fetch_add(1, Ordering::Relaxed),
        })
    }

    fn new_file(uid: u32, gid: u32, mode: u32) -> Result<VnodeRef, FsError> {
        let handle = user_map::memfd_create(0).map_err(map_err)?;
        // The inode owns one region reference
        user_map::memfd_retain_fd(handle);
        let stamp = now();
        Ok(Arc::new(TmpNode {
            inner: TmpInner {
                dir: None,
                file_handle: Some(handle),
                symlink: None,
                fifo: None,
            },
            meta: Spinlock::new(Meta {
                mode,
                uid,
                gid,
                atime: stamp,
                mtime: stamp,
            }),
            ino: NEXT_INODE.fetch_add(1, Ordering::Relaxed),
        }))
    }

    fn new_symlink(target: &str, uid: u32, gid: u32, mode: u32) -> VnodeRef {
        let stamp = now();
        Arc::new(TmpNode {
            inner: TmpInner {
                dir: None,
                file_handle: None,
                symlink: Some(Spinlock::new(String::from(target))),
                fifo: None,
            },
            meta: Spinlock::new(Meta {
                mode,
                uid,
                gid,
                atime: stamp,
                mtime: stamp,
            }),
            ino: NEXT_INODE.fetch_add(1, Ordering::Relaxed),
        })
    }

    fn new_fifo(uid: u32, gid: u32, mode: u32) -> VnodeRef {
        let stamp = now();
        Arc::new(TmpNode {
            inner: TmpInner {
                dir: None,
                file_handle: None,
                symlink: None,
                fifo: Some(crate::pipe::Fifo::new()),
            },
            meta: Spinlock::new(Meta {
                mode,
                uid,
                gid,
                atime: stamp,
                mtime: stamp,
            }),
            ino: NEXT_INODE.fetch_add(1, Ordering::Relaxed),
        })
    }

    fn touch(&self) {
        self.meta.lock().mtime = now();
    }

    fn file_handle(&self) -> Option<u64> {
        self.inner.file_handle
    }
}

impl Vnode for TmpNode {
    fn kind(&self) -> NodeKind {
        if self.inner.dir.is_some() {
            NodeKind::Dir
        } else if self.inner.symlink.is_some() {
            NodeKind::Symlink
        } else if self.inner.fifo.is_some() {
            NodeKind::Pipe
        } else {
            NodeKind::File
        }
    }

    fn mode(&self) -> u32 {
        self.meta.lock().mode
    }

    fn uid(&self) -> u32 {
        self.meta.lock().uid
    }

    fn gid(&self) -> u32 {
        self.meta.lock().gid
    }

    fn set_mode(&self, mode: u32) -> Result<(), FsError> {
        self.meta.lock().mode = mode;
        Ok(())
    }

    fn set_owner(&self, uid: u32, gid: u32) -> Result<(), FsError> {
        let mut m = self.meta.lock();
        if uid != u32::MAX {
            m.uid = uid;
        }
        if gid != u32::MAX {
            m.gid = gid;
        }
        Ok(())
    }

    fn truncate(&self) -> Result<(), FsError> {
        let Some(handle) = self.file_handle() else {
            return match self.kind() {
                NodeKind::Dir => Err(FsError::IsADirectory),
                NodeKind::Pipe => Err(FsError::Invalid),
                _ => Err(FsError::AccessDenied),
            };
        };
        user_map::memfd_resize(handle, 0).map_err(map_err)?;
        self.touch();
        Ok(())
    }

    fn set_size(&self, size: u64) -> Result<(), FsError> {
        let Some(handle) = self.file_handle() else {
            return match self.kind() {
                NodeKind::Dir => Err(FsError::IsADirectory),
                NodeKind::Pipe => Err(FsError::Invalid),
                _ => Err(FsError::AccessDenied),
            };
        };
        if size > MAX_FILE {
            return Err(FsError::OutOfSpace);
        }
        user_map::memfd_resize(handle, size).map_err(map_err)?;
        self.touch();
        Ok(())
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let Some(handle) = self.file_handle() else {
            return match self.kind() {
                NodeKind::Dir => Err(FsError::IsADirectory),
                NodeKind::Pipe => Err(FsError::Invalid),
                _ => Err(FsError::AccessDenied),
            };
        };
        user_map::memfd_read(handle, offset, buf).map_err(map_err)
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        let Some(handle) = self.file_handle() else {
            return match self.kind() {
                NodeKind::Dir => Err(FsError::IsADirectory),
                NodeKind::Pipe => Err(FsError::Invalid),
                _ => Err(FsError::AccessDenied),
            };
        };
        // tmpfs files must not inherit memfd sealing semantics above their backing store's max
        let end = offset.saturating_add(buf.len() as u64);
        if end > MAX_FILE {
            return Err(FsError::OutOfSpace);
        }
        let n = user_map::memfd_write(handle, offset, buf).map_err(map_err)?;
        self.touch();
        Ok(n)
    }

    fn shared_handle(&self) -> Option<u64> {
        self.file_handle()
    }

    fn fs_type(&self) -> u64 {
        TMPFS_MAGIC
    }

    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        match &self.inner.dir {
            Some(dir) => dir
                .children
                .lock()
                .get(name)
                .cloned()
                .ok_or(FsError::NotFound),
            None => Err(FsError::NotADirectory),
        }
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        match &self.inner.dir {
            Some(dir) => {
                let mut out: Vec<(String, NodeKind)> = dir
                    .children
                    .lock()
                    .iter()
                    .map(|(name, node)| (name.clone(), node.kind()))
                    .collect();
                out.sort();
                Ok(out)
            }
            None => Err(FsError::NotADirectory),
        }
    }

    fn symlink_target(&self) -> Option<String> {
        self.inner.symlink.as_ref().map(|t| t.lock().clone())
    }

    fn open_fifo(
        &self,
        access: u32,
        nonblock: bool,
        inode: VnodeRef,
    ) -> Result<VnodeRef, FsError> {
        match &self.inner.fifo {
            Some(fifo) => fifo.open(access, nonblock, inode),
            None => Err(FsError::NotSupported),
        }
    }

    fn create_symlink(
        &self,
        name: &str,
        target: &str,
        uid: u32,
        gid: u32,
        mode: u32,
    ) -> Result<VnodeRef, FsError> {
        let Some(dir) = &self.inner.dir else {
            return Err(FsError::NotADirectory);
        };
        let mut kids = dir.children.lock();
        if kids.contains_key(name) {
            return Err(FsError::Exists);
        }
        let node = TmpNode::new_symlink(target, uid, gid, mode);
        kids.insert(String::from(name), node.clone());
        Ok(node)
    }

    fn create_anonymous_file(&self, uid: u32, gid: u32, mode: u32) -> Result<VnodeRef, FsError> {
        if self.inner.dir.is_none() {
            return Err(FsError::NotADirectory);
        }
        TmpNode::new_file(uid, gid, mode)
    }

    fn create_child(
        &self,
        name: &str,
        kind: NodeKind,
        uid: u32,
        gid: u32,
        mode: u32,
    ) -> Result<VnodeRef, FsError> {
        let Some(dir) = &self.inner.dir else {
            return Err(FsError::NotADirectory);
        };
        if dir.children.lock().contains_key(name) {
            return Err(FsError::Exists);
        }
        let node = match kind {
            NodeKind::Dir => TmpNode::new_dir(uid, gid, mode),
            NodeKind::Symlink => TmpNode::new_symlink("", uid, gid, mode),
            NodeKind::Pipe => TmpNode::new_fifo(uid, gid, mode),
            _ => TmpNode::new_file(uid, gid, mode)?,
        };
        let mut kids = dir.children.lock();
        if kids.contains_key(name) {
            return Err(FsError::Exists);
        }
        kids.insert(String::from(name), node.clone());
        Ok(node)
    }

    fn remove_child(&self, name: &str) -> Result<(), FsError> {
        match &self.inner.dir {
            Some(dir) => dir
                .children
                .lock()
                .remove(name)
                .map(|_| ())
                .ok_or(FsError::NotFound),
            None => Err(FsError::NotADirectory),
        }
    }

    fn attach_child(&self, name: &str, node: VnodeRef) -> Result<(), FsError> {
        match &self.inner.dir {
            Some(dir) => {
                let mut kids = dir.children.lock();
                if kids.contains_key(name) {
                    return Err(FsError::Exists);
                }
                kids.insert(String::from(name), node);
                Ok(())
            }
            None => Err(FsError::NotADirectory),
        }
    }

    fn size_hint(&self) -> u64 {
        if let Some(handle) = self.file_handle() {
            return user_map::memfd_size(handle).unwrap_or(0);
        }
        match &self.inner.symlink {
            Some(target) => target.lock().len() as u64,
            None => 0,
        }
    }

    fn is_seekable(&self) -> bool {
        self.file_handle().is_some()
    }

    fn file_size(&self) -> u64 {
        self.size_hint()
    }

    fn inode(&self) -> u64 {
        self.ino
    }

    fn device(&self) -> u32 {
        TMPFS_DEV
    }

    fn mtime(&self) -> Option<(i64, u32)> {
        Some(self.meta.lock().mtime)
    }

    fn set_times(
        &self,
        atime: Option<(i64, u32)>,
        mtime: Option<(i64, u32)>,
    ) -> Result<(), FsError> {
        let mut meta = self.meta.lock();
        if let Some(stamp) = atime {
            meta.atime = stamp;
        }
        if let Some(stamp) = mtime {
            meta.mtime = stamp;
        }
        Ok(())
    }
}

/// Create a fresh tmpfs root directory with the given ownership and mode.
pub fn new_root_with(uid: u32, gid: u32, mode: u32) -> VnodeRef {
    TmpNode::new_dir(uid, gid, mode)
}

/// Create a fresh tmpfs root directory with Linux's default tmpfs attributes.
pub fn new_root() -> VnodeRef {
    new_root_with(0, 0, 0o1777)
}
