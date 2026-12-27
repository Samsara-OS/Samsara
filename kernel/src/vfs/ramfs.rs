// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! ramfs: a fully in-memory filesystem with mutable files and directories.

use super::{FsError, NodeKind, Vnode, VnodeRef};
use crate::sync::Spinlock;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// Per-file size cap, so one bad writer cannot exhaust the heap.
const MAX_FILE: usize = 512 * 1024 * 1024;

struct RamFile {
    data: Spinlock<Vec<u8>>,
}

struct RamDir {
    children: Spinlock<BTreeMap<String, VnodeRef>>,
}

enum Inner {
    File(RamFile),
    Dir(RamDir),
    /// A symbolic link.
    Symlink(Spinlock<String>),
    /// A named FIFO.
    Fifo(crate::pipe::Fifo),
}

/// Permission/ownership metadata shared by files and directories.
#[derive(Clone)]
struct Meta {
    mode: u32,
    uid: u32,
    gid: u32,
    /// Access time, as (seconds, nanoseconds) since the Unix epoch.
    atime: (i64, u32),
    /// Creation and content-change time, as (seconds, nanoseconds) since the Unix epoch.
    mtime: (i64, u32),
}

/// Source of inode numbers.
static NEXT_INODE: AtomicU64 = AtomicU64::new(1);

/// The device number reported for the ramfs.
const RAMFS_DEV: u32 = 0x5241; // 'RA'

/// A ramfs vnode.
pub struct RamNode {
    inner: Inner,
    meta: Spinlock<Meta>,
    ino: u64,
}

impl RamNode {
    fn new(inner: Inner, uid: u32, gid: u32, mode: u32) -> VnodeRef {
        let stamp = now();
        Arc::new(RamNode {
            inner,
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

    /// Touch the content-change time, for a write or a truncate.
    fn touch(&self) {
        self.meta.lock().mtime = now();
    }
}

/// Wall-clock `(secs, nanos)` for stamping nodes.
fn now() -> (i64, u32) {
    (crate::rtc::epoch_secs(), 0)
}

impl Vnode for RamNode {
    fn kind(&self) -> NodeKind {
        match self.inner {
            Inner::File(_) => NodeKind::File,
            Inner::Dir(_) => NodeKind::Dir,
            Inner::Symlink(_) => NodeKind::Symlink,
            Inner::Fifo(_) => NodeKind::Pipe,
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
        match &self.inner {
            Inner::File(f) => {
                f.data.lock().clear();
                self.touch();
                Ok(())
            }
            Inner::Dir(_) => Err(FsError::IsADirectory),
            Inner::Fifo(_) => Err(FsError::Invalid),
            // Truncating a symlink has nothing to truncate.
            Inner::Symlink(_) => Err(FsError::AccessDenied),
        }
    }

    fn set_size(&self, size: u64) -> Result<(), FsError> {
        match &self.inner {
            Inner::File(f) => {
                let size = usize::try_from(size).map_err(|_| FsError::OutOfSpace)?;
                if size > MAX_FILE {
                    return Err(FsError::OutOfSpace);
                }
                // Growing zero-fills, shrinking drops the tail
                f.data.lock().resize(size, 0);
                self.touch();
                Ok(())
            }
            Inner::Dir(_) => Err(FsError::IsADirectory),
            Inner::Fifo(_) => Err(FsError::Invalid),
            Inner::Symlink(_) => Err(FsError::AccessDenied),
        }
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        match &self.inner {
            Inner::File(f) => {
                let data = f.data.lock();
                let start = (offset as usize).min(data.len());
                let end = (start + buf.len()).min(data.len());
                let n = end - start;
                buf[..n].copy_from_slice(&data[start..end]);
                Ok(n)
            }
            Inner::Dir(_) => Err(FsError::IsADirectory),
            // A FIFO is reached through an opened stream endpoint, not the inode.
            Inner::Fifo(_) => Err(FsError::Invalid),
            // A symlink's target is not readable.
            Inner::Symlink(_) => Err(FsError::AccessDenied),
        }
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        match &self.inner {
            // A FIFO is reached through an opened stream endpoint, not the inode.
            Inner::Fifo(_) => Err(FsError::Invalid),
            // A symlink is immutable through the normal file path, for the same
            Inner::Symlink(_) => Err(FsError::AccessDenied),
            Inner::File(f) => {
                let mut data = f.data.lock();
                let off = (offset as usize).min(MAX_FILE);
                let end = off + buf.len();
                if end > MAX_FILE {
                    return Err(FsError::OutOfSpace);
                }
                // Always grow to fit: extending past EOF appends/zero-fills.
                if data.len() < end {
                    data.resize(end, 0);
                }
                data[off..end].copy_from_slice(buf);
                // A write changes the contents, so the modification time has
                drop(data);
                self.touch();
                Ok(buf.len())
            }
            Inner::Dir(_) => Err(FsError::IsADirectory),
        }
    }

    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        match &self.inner {
            Inner::Dir(d) => d
                .children
                .lock()
                .get(name)
                .cloned()
                .ok_or(FsError::NotFound),
            Inner::File(_) | Inner::Symlink(_) | Inner::Fifo(_) => {
                Err(FsError::NotADirectory)
            }
        }
    }

    fn symlink_target(&self) -> Option<String> {
        match &self.inner {
            Inner::Symlink(t) => Some(t.lock().clone()),
            _ => None,
        }
    }

    fn open_fifo(
        &self,
        access: u32,
        nonblock: bool,
        inode: VnodeRef,
    ) -> Result<VnodeRef, FsError> {
        match &self.inner {
            Inner::Fifo(fifo) => fifo.open(access, nonblock, inode),
            _ => Err(FsError::NotSupported),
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
        match &self.inner {
            Inner::Dir(d) => {
                let mut kids = d.children.lock();
                if kids.contains_key(name) {
                    return Err(FsError::Exists);
                }
                let node = RamNode::new(
                    Inner::Symlink(Spinlock::new(String::from(target))),
                    uid,
                    gid,
                    mode,
                );
                kids.insert(String::from(name), node.clone());
                Ok(node)
            }
            // A symlink is not a directory, whatever its target happens to be.
            Inner::File(_) | Inner::Symlink(_) | Inner::Fifo(_) => {
                Err(FsError::NotADirectory)
            }
        }
    }

    fn create_anonymous_file(&self, uid: u32, gid: u32, mode: u32) -> Result<VnodeRef, FsError> {
        match &self.inner {
            Inner::Dir(_) => Ok(RamNode::new(
                Inner::File(RamFile {
                    data: Spinlock::new(Vec::new()),
                }),
                uid,
                gid,
                mode,
            )),
            Inner::File(_) | Inner::Symlink(_) | Inner::Fifo(_) => {
                Err(FsError::NotADirectory)
            }
        }
    }

    fn create_child(&self, name: &str, kind: NodeKind, uid: u32, gid: u32, mode: u32) -> Result<VnodeRef, FsError> {
        match &self.inner {
            Inner::Dir(d) => {
                let mut kids = d.children.lock();
                if kids.contains_key(name) {
                    return Err(FsError::Exists);
                }
                let node: VnodeRef = match kind {
                    NodeKind::Dir => RamNode::new(
                        Inner::Dir(RamDir {
                            children: Spinlock::new(BTreeMap::new()),
                        }),
                        uid,
                        gid,
                        mode,
                    ),
                    NodeKind::Pipe => RamNode::new(
                        Inner::Fifo(crate::pipe::Fifo::new()),
                        uid,
                        gid,
                        mode,
                    ),
                    _ => RamNode::new(
                        Inner::File(RamFile {
                            data: Spinlock::new(Vec::new()),
                        }),
                        uid,
                        gid,
                        mode,
                    ),
                };
                kids.insert(String::from(name), node.clone());
                Ok(node)
            }
            Inner::File(_) | Inner::Symlink(_) | Inner::Fifo(_) => {
                Err(FsError::NotADirectory)
            }
        }
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        match &self.inner {
            Inner::Dir(d) => {
                let mut out: Vec<(String, NodeKind)> = d
                    .children
                    .lock()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.kind()))
                    .collect();
                out.sort();
                Ok(out)
            }
            Inner::File(_) | Inner::Symlink(_) | Inner::Fifo(_) => {
                Err(FsError::NotADirectory)
            }
        }
    }

    fn remove_child(&self, name: &str) -> Result<(), FsError> {
        match &self.inner {
            Inner::Dir(d) => {
                d.children
                    .lock()
                    .remove(name)
                    .map(|_| ())
                    .ok_or(FsError::NotFound)
            }
            Inner::File(_) | Inner::Symlink(_) | Inner::Fifo(_) => {
                Err(FsError::NotADirectory)
            }
        }
    }

    fn attach_child(&self, name: &str, node: VnodeRef) -> Result<(), FsError> {
        match &self.inner {
            Inner::Dir(d) => {
                let mut kids = d.children.lock();
                // Refuse to clobber.
                if kids.contains_key(name) {
                    return Err(FsError::Exists);
                }
                kids.insert(String::from(name), node);
                Ok(())
            }
            Inner::File(_) | Inner::Symlink(_) | Inner::Fifo(_) => {
                Err(FsError::NotADirectory)
            }
        }
    }

    fn size_hint(&self) -> u64 {
        match &self.inner {
            Inner::File(f) => f.data.lock().len() as u64,
            // A symlink's size is its target's length, as on every other system.
            Inner::Symlink(t) => t.lock().len() as u64,
            Inner::Dir(_) | Inner::Fifo(_) => 0,
        }
    }

    fn is_seekable(&self) -> bool {
        // A directory's "offset" is a cookie into a listing, not a byte count,
        matches!(self.inner, Inner::File(_))
    }

    fn file_size(&self) -> u64 {
        self.size_hint()
    }

    fn inode(&self) -> u64 {
        self.ino
    }

    fn device(&self) -> u32 {
        RAMFS_DEV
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

/// Create and return the empty ramfs root directory.
pub fn new_root() -> VnodeRef {
    RamNode::new(
        Inner::Dir(RamDir {
            children: Spinlock::new(BTreeMap::new()),
        }),
        0,
        0,
        0o755,
    )
}
