// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//! words from the bootloader's kernel command line.

use crate::sync::Spinlock;

/// the bootloader's command line
static CMDLINE: Spinlock<Option<alloc::string::String>> = Spinlock::new(None);

/// Record the command line for `/proc/cmdline`.
pub fn set_cmdline(cmdline: Option<&str>) {
    *CMDLINE.lock() = cmdline.map(alloc::string::String::from);
}

/// `/proc/cmdline` contents: the boot line and a newline, or empty when the loader supplied none.
pub fn cmdline() -> alloc::vec::Vec<u8> {
    let guard = CMDLINE.lock();
    match guard.as_ref() {
        Some(line) => {
            let mut bytes = line.as_bytes().to_vec();
            bytes.push(b'\n');
            bytes
        }
        None => alloc::vec::Vec::new(),
    }
}

/// where the session's files come from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Root {    /// unpacked rootfs module; disk filesystems detected but never mounted,
    /// so a hardware test boot can't write the disk.
    Ramfs,
    /// first mountable ext2 block device, mounted over `/` via `drivers::ext2::mount_first`.
    Ext2,
}

/// parse the session's root choice out of the boot command line.
pub fn root(cmdline: Option<&str>) -> Root {
    match cmdline {
        Some(line) => {
            // split_whitespace is core str, not alloc
            for word in line.split_whitespace() {
                if let Some(value) = word.strip_prefix("root=") {
                    return match value {
                        "ext2" => Root::Ext2,
                        _ => Root::Ramfs,
                    };
                }
            }
            Root::Ramfs
        }
        None => Root::Ramfs,
    }
}
