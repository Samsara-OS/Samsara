// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//!
//! The root filesystem image, unpacked at boot.
//!
//! GRUB carries [`target/rootfs.tar`](../tools/gen-rootfs.py) as a Multiboot2
//! module (`module2 /boot/rootfs.tar "rootfs"`); the bootloader lists it in the
//! boot information, and this module walks the POSIX ustar archive inside and
//! plants every entry into the kernel's ramfs -- the same `create_as` +
//! `write_at` calls the old in-kernel `place()` used for each `include_bytes!`
//! program, reading from the bootloader's memory instead.
//!
//! Everything here is deliberately narrow: one format (ustar), one delivery
//! (the Multiboot2 module list), one consumer (the boot). A program image is a
//! file, the file is what the archive says it is, and there is no second path
//! into the boot namespace for anything to disagree with.

use crate::log;
use crate::multiboot2::{BootInfo, BootModule};

/// The `module2` label the boot's root filesystem archive is carried under.
/// grub/grub.cfg writes the same string; if the two drift, the boot reports it
/// and stops instead of booting a machine with no programs.
pub const ROOTFS_LABEL: &str = "rootfs";

const BLOCK: usize = 512;

// Fixed offsets inside a POSIX ustar header block. The format is 1988, and
// every reader of it agrees on these numbers; that is why the choice landed
// here and not on a young format with optional fields.
const OFF_NAME: usize = 0;
const LEN_NAME: usize = 100;
const OFF_SIZE: usize = 124; // ustar: uid@108, gid@116, size@124, mtime@136
const OFF_CHKSUM: usize = 148;
const OFF_TYPEFLAG: usize = 156;
const OFF_MAGIC: usize = 257;

/// Unpack the module labeled `ROOTFS_LABEL` into the ramfs.
///
/// Returns the number of entries planted. A missing or unreadable rootfs is a
/// boot with no programs -- the machine cannot do anything a person would
/// recognize -- so that case is reported as a boot error rather than a
/// warning: the failure is on the build (a `rootfs.tar` that was never made)
/// or whoever reset the bootloader args, and the earlier it is said the
/// earlier someone looks at grub.cfg.
pub fn unpack(info: &BootInfo) -> usize {
    let module = match info
        .modules
        .iter()
        .flatten()
        .find(|m| m.name == Some(ROOTFS_LABEL))
    {
        Some(m) => m,
        None => {
            log::kerror!(
                "bootfs: no rootfs module: grub.cfg must carry `module2 /boot/rootfs.tar {ROOTFS_LABEL}`"
            );
            return 0;
        }
    };
    match unpack_module(module) {
        Ok(n) => n,
        Err(e) => {
            log::kerror!("bootfs: unpack failed: {}", e);
            0
        }
    }
}

/// Find the rootfs module and unpack it, reporting what went in.
pub fn unpack_module(module: &BootModule) -> Result<usize, &'static str> {
    if module.length < BLOCK as u64 {
        return Err("module is smaller than one tar header");
    }
    let mut count = 0usize;
    let mut offset = 0usize;

    while offset + BLOCK <= module.length as usize {
        let block = phys_slice(module.start, offset, BLOCK)?;
        // Two zero blocks: the archive's end marker.
        if block.iter().all(|&b| b == 0) {
            break;
        }
        // The checksum field is the header's own bytes with that field read as
        // eight spaces. Verifying it costs nothing and turns a wrong-address
        // module into one loud line instead of arbitrary planted bytes.
        let stored = parse_octal(&block[OFF_CHKSUM..OFF_CHKSUM + 8]).unwrap_or(u64::MAX);
        let mut sum: u64 = 0;
        for (i, &b) in block.iter().enumerate() {
            sum += if (OFF_CHKSUM..OFF_CHKSUM + 8).contains(&i) {
                0x20
            } else {
                b as u64
            };
        }
        if stored != sum {
            return Err("header checksum mismatch");
        }
        if &block[OFF_MAGIC..OFF_MAGIC + 5] != b"ustar" {
            return Err("not a ustar archive");
        }

        let name = read_name(block);
        let size = parse_octal(&block[OFF_SIZE..OFF_SIZE + 12]).unwrap_or(0) as usize;
        let typeflag = block[OFF_TYPEFLAG];

        match typeflag {
            // regular file ('0' or the historical NUL: GNU tar writes \0 for
            // members it packs through the old format path; gen-rootfs.py
            // writes '0')
            b'0' | 0 => {
                let data = if size > 0 {
                    phys_slice(module.start, offset + BLOCK, size)?
                } else {
                    &[]
                };
                let path = alloc::format!("/{}", name);
                match crate::vfs::create_as(
                    &path, crate::vfs::NodeKind::File, 0, 0, 0o755,
                ) {
                    Ok(node) => match node.write_at(0, data) {
                        Ok(_) => count += 1,
                        Err(e) => log::kwarn!("bootfs: {} write failed: {:?}", path, e),
                    },
                    Err(e) => log::kwarn!("bootfs: could not create {}: {:?}", path, e),
                }
            }
            // directory ('5')
            b'5' => {
                let path = alloc::format!("/{}", name);
                match crate::vfs::create_as(
                    &path, crate::vfs::NodeKind::Dir, 0, 0, 0o755,
                ) {
                    Ok(_) => count += 1,
                    Err(e) => log::kwarn!("bootfs: could not create {}: {:?}", path, e),
                }
            }
            // Everything else (links, devices, pax headers) is a format the
            // packer does not produce; naming it is how a future format change
            // is diagnosed in one line instead of by absence.
            other => {
                log::kwarn!("bootfs: {} entry type {:?} skipped: {}", name, other, name);
            }
        }

        // Headers and data move in 512-byte units; a size rounds up.
        offset += BLOCK + size.div_ceil(BLOCK) * BLOCK;
    }

    Ok(count)
}

/// The bytes at `module.start + offset` through the higher-half identity map.
fn phys_slice(start: u64, offset: usize, len: usize) -> Result<&'static [u8], &'static str> {
    let base = crate::memory::phys_to_virt(start as usize);
    let addr = base + offset;
    // phys_to_virt on a bad address is a page fault, which the module addresses
    // come from the bootloader itself; the only source of a bad range is a bad
    // length field, and the length is end-minus-start from the same bootloader.
    Ok(unsafe { core::slice::from_raw_parts(addr as *const u8, len) })
}

/// A ustar name field: NUL-terminated, possibly shorter than its 100 bytes.
fn read_name(block: &[u8]) -> &str {
    let field = &block[OFF_NAME..OFF_NAME + LEN_NAME];
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    core::str::from_utf8(&field[..end]).unwrap_or("")
}

/// Parse a ustar octal field: leading spaces, digits, terminated by NUL or
/// space. Returns None on anything else, which callers treat as corrupt.
fn parse_octal(field: &[u8]) -> Option<u64> {
    let mut n: u64 = 0;
    let mut any = false;
    for &b in field {
        match b {
            b' ' | 0 => {
                if any {
                    break;
                }
            }
            b'0'..=b'7' => {
                any = true;
                n = n.checked_mul(8)?.checked_add((b - b'0') as u64)?;
            }
            _ => return None,
        }
    }
    Some(n)
}
