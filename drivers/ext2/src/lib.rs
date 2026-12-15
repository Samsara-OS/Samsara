// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! ext2 filesystem for samsara.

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

pub fn mount_device(
    path: &str,
    name: &str,
    dev: Arc<dyn BlockDevice>,
) -> DriverResult<()> {
    let sb = match superblock::Ext2Super::read(dev) {
        Ok(sb) => sb,
        Err(FsError::NotFound) => return Err(DriverError::NotFound),
        Err(e) => {
            kerror!("ext2: {} refused as an ext2 mount: {:?}", name, e);
            return Err(DriverError::IoError);
        }
    };
    let root: VnodeRef = match crate::fs::node_for(&sb, EXT2_ROOT_INO) {
        Ok(v) => v,
        Err(e) => {
            kerror!("ext2: {} has a valid signature but a broken root: {:?}", name, e);
            return Err(DriverError::IoError);
        }
    };
    kinfo!("ext2: mounting {} at {}", name, path);
    unsafe { vfs_mount(path, Arc::clone(&root)) }
        .map_err(|_| DriverError::IoError)?;
    driver_common::set_mount_source(
        path,
        &alloc::format!("/dev/{}", name),
        "ext2",
    );
    kinfo!("ext2: mounted {} at {}", name, path);
    Ok(())
}

pub fn mount_first(
    path: &str,
    candidates: &[(String, Arc<dyn BlockDevice>)],
) -> DriverResult<()> {
    kdebug!("ext2: probing {} block device(s) for a mountable root", candidates.len());
    for (name, dev) in candidates {
        if mount_device(path, name, Arc::clone(dev)).is_ok() {
            return Ok(());
        }
    }
    Err(DriverError::NotFound)
}
