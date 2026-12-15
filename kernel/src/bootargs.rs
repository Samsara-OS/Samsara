// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//! words from the bootloader's kernel command line.
//!
//! the multiboot2 `cmdline` tag is free text; the whole line is logged at
//! boot for the record. parsing here is deliberately small: boot-time
//! policy switches, parsed once, no allocation.
//!
//! where the session's files come from: `root=ramfs` (default) runs from
//! the rootfs module and never mounts disk filesystems, so a boot on
//! unknown hardware is observation-only. `root=ext2` mounts the first
//! ext2 block device over / (`drivers::ext2`, image built by
//! tools/gen-ext2-testimg.sh), the explicit opt-in.

use crate::sync::Spinlock;

/// the bootloader's command line, copied out of multiboot memory so
/// `/proc/cmdline` can report it after the loader's pages are reused.
static CMDLINE: Spinlock<Option<alloc::string::String>> = Spinlock::new(None);

/// Record the command line for `/proc/cmdline`.  Called once, after the heap
/// exists.
pub fn set_cmdline(cmdline: Option<&str>) {
    *CMDLINE.lock() = cmdline.map(alloc::string::String::from);
}

/// `/proc/cmdline` contents: the boot line and a newline, or empty when the
/// loader supplied none.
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
    /// first mountable ext2 block device, mounted over `/` via
    /// `drivers::ext2::mount_first`. opt-in dev boot.
    Ext2,
}

/// parse the session's root choice out of the boot command line.
///
/// whitespace-separated words; only `root=` is looked at here, the first
/// one wins. unknown values and a missing cmdline both fall back to
/// [`Root::Ramfs`].
pub fn root(cmdline: Option<&str>) -> Root {
    match cmdline {
        Some(line) => {
            // split_whitespace is core str, not alloc: usable before the
            // allocator is up if it ever needs to be.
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
