// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//! Words from the bootloader's kernel command line.
//!
//! The multiboot2 `cmdline` tag is free text: GRUB passes whatever follows
//! `multiboot2 /boot/samsara.bin` in grub.cfg, the kernel sees it verbatim,
//! and the whole line is logged at boot by the kernel start routine, for
//! the record. What this module does with it is deliberately small -- boot-time
//! policy switches, parsed once, no allocation, no shell grammar -- because a
//! command-line parser is code that runs before there is anywhere to be
//! wrong in slowly.
//!
//! The switch the kernel reads at the moment concerns where the session's
//! files come from. The safe answer is always the unpacked rootfs module
//! ([`crate::bootfs`]) -- RAM -- and it is the default: a machine whose NVMe
//! carries ext2 filesystems has them detected, registered as block devices,
//! and *not mounted*, so a boot on unknown hardware cannot write the disk
//! through the filesystem layer no matter what the disk holds. The
//! disk-root development boot ([`crate::drivers::ext2`], the ext2 image
//! built by tools/gen-ext2-testimg.sh) exists as the explicit opt-in.
//!
//! ```text
//! root=ramfs   (default)  run from the rootfs module; disk never mounted
//! root=ext2              mount the first ext2 block device over /
//! ```

/// Where the session's files come from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Root {
    /// The unpacked rootfs module. Disk filesystems are detected but never
    /// mounted: the session cannot touch the disk through the filesystem
    /// layer, so a hardware test boot is observation-only by construction.
    Ramfs,
    /// The first mountable ext2 block device, mounted over `/` --
    /// `drivers::ext2::mount_first`. Every exec and every write resolves
    /// against the disk; the development image's behavior, opt-in.
    Ext2,
}

/// Parse the session's root choice out of the boot command line.
///
/// Words are whitespace-separated; `root=` is the only prefix looked at
/// here. The first `root=` word wins (a later one in the same line is
/// ignored -- the boot log shows the whole line, so the mixed case is
/// visible). Any unrecognized value after `root=` falls back to
/// [`Root::Ramfs`]: a typo in a disk-root attempt costs a disk-root boot
/// not happening, which is the right direction for a mistake to fail in.
///
/// No command line at all defaults to [`Root::Ramfs`] -- which is what
/// every boot without a `cmdline` tag gets, including the multiboot2
/// paths that carry modules but no words.
pub fn root(cmdline: Option<&str>) -> Root {
    match cmdline {
        Some(line) => {
            // `split_whitespace` is core `str`, not alloc: the parser stays
            // usable before the allocator itself is up if it ever needs to be.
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
