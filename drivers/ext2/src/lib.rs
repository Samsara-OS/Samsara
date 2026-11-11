// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! ext2 filesystem for Samsara.

#![no_std]
#![allow(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;


use driver_common::{
    BlockDevice, DriverError, DriverResult, FsError, VnodeRef, vfs_mount, kerror, kinfo, kdebug,
};

pub mod fs;
pub mod structs;
pub mod superblock;

use structs::EXT2_ROOT_INO;

pub fn mount_first(
    path: &str,
    candidates: &[(String, Arc<dyn BlockDevice>)],
) -> DriverResult<()> {
    kdebug!("ext2: probing {} block device(s) for a mountable root", candidates.len());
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
