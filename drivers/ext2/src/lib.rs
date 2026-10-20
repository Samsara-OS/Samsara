// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! ext2 filesystem for Samsara.
//!
//! Full read/write support of the classic layout: superblock and block group
//! descriptors, inode allocation, directory trees, indirect (single, double,
//! triple) block mapping, regular files, directories and symlinks. Feature
//! gates match what the driver actually implements — FILETYPE incompat,
//! SPARSE_SUPER and LARGE_FILE ro-compat — and mounts of anything the driver
//! would misparse are refused at mount time rather than corrupted later.
//!
//! Mounting: [`mount_first`] walks a caller-provided list of block devices,
//! probes each for an ext2 signature, and mounts the first valid one over
//! a vfs path (usually `/`), replacing whatever seeded the namespace.

#![no_std]
#![allow(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;


use driver_common::{
    BlockDevice, DriverError, DriverResult, FsError, VnodeRef, vfs_mount, kerror, kinfo,
};

pub mod fs;
pub mod structs;
pub mod superblock;

use structs::EXT2_ROOT_INO;

/// Mount an ext2 filesystem found on any of `candidates` over `path`.
///
/// Each device is probed in order: the first one carrying a valid, supported
/// ext2 superblock wins. On success the root directory vnode is published to
/// the VFS at `path` (that call takes ownership of the Arc clone across the
/// driver boundary, exactly as the kernel's mount entry expects).
pub fn mount_first(
    path: &str,
    candidates: &[(String, Arc<dyn BlockDevice>)],
) -> DriverResult<()> {
    for (name, dev) in candidates {
        match superblock::Ext2Super::read(Arc::clone(dev)) {
            Ok(sb) => {
                let root: VnodeRef = match crate::fs::node_for(&sb, EXT2_ROOT_INO) {
                    Ok(v) => v,
                    Err(e) => {
                        kerror!("ext2: {} has a valid signature but a broken root: {:?}", name, e);
                        continue;
                    }
                };
                kinfo!("ext2: mounting {} at {}", name, path);
                unsafe { vfs_mount(path, Arc::clone(&root)) }
                    .map_err(|_| DriverError::IoError)?;
                kinfo!("ext2: mounted {} at {}", name, path);
                return Ok(());
            }
            // Signature mismatch is the normal answer for a device that is
            // not ext2; keep walking the list without the noise.
            Err(FsError::NotFound) => continue,
            Err(e) => {
                kerror!("ext2: {} refused as an ext2 mount: {:?}", name, e);
            }
        }
    }
    Err(DriverError::NotFound)
}
