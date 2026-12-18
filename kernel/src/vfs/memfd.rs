// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Anonymous, sealable files backing `wl_shm` pools.
//!
//! The physical pages live in the shared-region store in `memory::user_map`;
//! this vnode is the descriptor-side face of one such region.  Reference
//! counting is split: `on_open`/`on_close` track the descriptors, while the
//! region itself keeps its frames alive until both descriptors and every
//! `MAP_SHARED` alias are gone.

use super::{FsError, NodeKind, Vnode};
use crate::memory::user_map;
use alloc::string::String;

/// `TMPFS_MAGIC`, what `fstatfs` reports for an anonymous file.
const TMPFS_MAGIC: u64 = 0x0102_1994;

pub struct MemFd {
    handle: u64,
    // Retained for diagnostics and future /proc reporting.
    #[allow(dead_code)]
    name: String,
}

impl MemFd {
    pub fn new(handle: u64, name: String) -> Self {
        Self { handle, name }
    }

    pub fn handle(&self) -> u64 {
        self.handle
    }
}

/// Translate the user_map errno space into the vnode error space.  Only the
/// errors these calls actually produce matter; the fallback is a plain I/O
/// error so a caller cannot mistake it for success.
fn to_fs(error: i64) -> FsError {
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

impl Vnode for MemFd {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn mode(&self) -> u32 {
        0o600
    }

    fn on_open(&self) {
        user_map::memfd_retain_fd(self.handle);
    }

    fn on_close(&self) {
        user_map::memfd_release_fd(self.handle);
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        user_map::memfd_read(self.handle, offset, buf).map_err(to_fs)
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        user_map::memfd_write(self.handle, offset, buf).map_err(to_fs)
    }

    fn truncate(&self) -> Result<(), FsError> {
        user_map::memfd_resize(self.handle, 0).map_err(to_fs)
    }

    fn set_size(&self, size: u64) -> Result<(), FsError> {
        user_map::memfd_resize(self.handle, size).map_err(to_fs)
    }

    fn size_hint(&self) -> u64 {
        user_map::memfd_size(self.handle).unwrap_or(0)
    }

    fn file_size(&self) -> u64 {
        self.size_hint()
    }

    fn is_seekable(&self) -> bool {
        true
    }

    fn inode(&self) -> u64 {
        self.handle
    }

    fn shared_handle(&self) -> Option<u64> {
        Some(self.handle)
    }

    fn seals(&self) -> Option<u32> {
        user_map::memfd_seals(self.handle).ok()
    }

    fn add_seals(&self, seals: u32) -> Result<(), FsError> {
        user_map::memfd_add_seals(self.handle, seals).map_err(to_fs)
    }

    fn fs_type(&self) -> u64 {
        TMPFS_MAGIC
    }

    fn mtime(&self) -> Option<(i64, u32)> {
        Some((0, 0))
    }
}
