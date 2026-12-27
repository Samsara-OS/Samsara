// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa
//! the root filesystem image, unpacked at boot.

use crate::log;
use crate::multiboot2::{BootInfo, BootModule};

pub const ROOTFS_LABEL: &str = "rootfs";

const BLOCK: usize = 512;

// fixed offsets in a posix ustar header block.
const OFF_NAME: usize = 0;
const LEN_NAME: usize = 100;
const OFF_LINKNAME: usize = 157;
const LEN_LINKNAME: usize = 100;
const OFF_PREFIX: usize = 345;
const LEN_PREFIX: usize = 155;
const OFF_MODE: usize = 100;
const LEN_MODE: usize = 8;
const OFF_SIZE: usize = 124; // ustar: uid@108, gid@116, size@124, mtime@136
const OFF_CHKSUM: usize = 148;
const OFF_TYPEFLAG: usize = 156;
const OFF_MAGIC: usize = 257;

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
        Ok(n) => {
            // The archive contents now live in ramfs; reclaim the module's RAM.
            crate::memory::pmm::release_range(module.start as usize, module.length as usize);
            n
        }
        Err(e) => {
            log::kerror!("bootfs: unpack failed: {}", e);
            0
        }
    }
}

pub fn unpack_module(module: &BootModule) -> Result<usize, &'static str> {
    if module.length < BLOCK as u64 {
        return Err("module is smaller than one tar header");
    }
    let mut count = 0usize;
    let mut offset = 0usize;

    while offset + BLOCK <= module.length as usize {
        let block = phys_slice(module.start, offset, BLOCK)?;
        // two zero blocks: end of archive.
        if block.iter().all(|&b| b == 0) {
            break;
        }
        // checksum: header bytes with that field read as spaces.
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

        let name = read_name(block)?;
        let size = parse_octal(&block[OFF_SIZE..OFF_SIZE + 12]).unwrap_or(0) as usize;
        let mode = parse_octal(&block[OFF_MODE..OFF_MODE + LEN_MODE])
            .unwrap_or(0) as u32 & 0o7777;
        let typeflag = block[OFF_TYPEFLAG];

        match typeflag {
            // regular file ('0' or the historical NUL, as gnu tar writes)
            b'0' | 0 => {
                let data = if size > 0 {
                    phys_slice(module.start, offset + BLOCK, size)?
                } else {
                    &[]
                };
                let path = alloc::format!("/{}", name);
                match crate::vfs::create_as(&path, crate::vfs::NodeKind::File, 0, 0, mode) {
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
                match crate::vfs::create_as(&path, crate::vfs::NodeKind::Dir, 0, 0, mode) {
                    Ok(_) => count += 1,
                    Err(e) => log::kwarn!("bootfs: could not create {}: {:?}", path, e),
                }
            }
            // symbolic link ('2')
            b'2' => {
                let target = read_field(block, OFF_LINKNAME, LEN_LINKNAME)?;
                let (parent, leaf) = name.rsplit_once('/').unwrap_or(("", name.as_str()));
                let parent = if parent.is_empty() {
                    "/"
                } else {
                    // The archive path has no leading slash
                    parent
                };
                let parent_path = if parent == "/" {
                    alloc::string::String::from(parent)
                } else {
                    alloc::format!("/{parent}")
                };
                match crate::vfs::resolve(&parent_path) {
                    Ok(dir) => match dir.create_symlink(leaf, target, 0, 0, mode) {
                        Ok(_) => count += 1,
                        Err(e) => log::kwarn!("bootfs: could not create symlink {}: {:?}", name, e),
                    },
                    Err(e) => log::kwarn!(
                        "bootfs: could not resolve symlink parent {}: {:?}",
                        parent_path,
                        e
                    ),
                }
            }
            // links, devices, pax headers: not our format, skip.
            other => {
                log::kwarn!("bootfs: {} entry type {:?} skipped: {}", name, other, name);
            }
        }

        // headers and data move in 512-byte units; size rounds up.
        offset += BLOCK + size.div_ceil(BLOCK) * BLOCK;
    }

    Ok(count)
}

fn phys_slice(start: u64, offset: usize, len: usize) -> Result<&'static [u8], &'static str> {
    let base = crate::memory::phys_to_virt(start as usize);
    let addr = base + offset;
    // bad address here page faults; module addresses come from the bootloader.
    Ok(unsafe { core::slice::from_raw_parts(addr as *const u8, len) })
}

fn read_field(block: &[u8], offset: usize, len: usize) -> Result<&str, &'static str> {
    let field = &block[offset..offset + len];
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    core::str::from_utf8(&field[..end]).map_err(|_| "non-UTF-8 path in ustar archive")
}

fn read_name(block: &[u8]) -> Result<alloc::string::String, &'static str> {
    let name = read_field(block, OFF_NAME, LEN_NAME)?;
    let prefix = read_field(block, OFF_PREFIX, LEN_PREFIX)?;
    let path = if prefix.is_empty() {
        alloc::string::String::from(name)
    } else {
        alloc::format!("{prefix}/{name}")
    };
    let path = path.trim_end_matches('/');
    if path.is_empty()
        || path.starts_with('/')
        || path.split('/').any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err("unsafe path in ustar archive");
    }
    Ok(alloc::string::String::from(path))
}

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
