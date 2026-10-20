// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! On-disk ext2 data structures: superblock, block group descriptors, inodes
//! and directory entries, with the accessor arithmetic each carries.
//!
//! These are byte-level layouts read with unaligned loads from device blocks;
//! nothing here allocates. Field names are the on-disk names (`s_*`, `bg_*`,
//! `i_*`) so the spec's tables carry over without translation.

#![allow(missing_docs)]

/// The superblock signature at offset 56: `0xEF53`.
pub const EXT2_MAGIC: u16 = 0xEF53;

/// Root directory inode number. By definition.
pub const EXT2_ROOT_INO: u32 = 2;

/// Number of direct block pointers in an inode.
pub const EXT2_NDIR_BLOCKS: usize = 12;
/// Index of the single-indirect pointer.
pub const EXT2_IND_BLOCK: usize = 12;
/// Index of the double-indirect pointer.
pub const EXT2_DIND_BLOCK: usize = 13;
/// Index of the triple-indirect pointer.
pub const EXT2_TIND_BLOCK: usize = 14;
/// Total pointer slots (`i_block` length).
pub const EXT2_N_BLOCKS: usize = 15;

/// Directory entry file types (the `file_type` byte; relied on only when the
/// filesystem declares the FILETYPE incompat feature).
pub const EXT2_FT_UNKNOWN: u8 = 0;
pub const EXT2_FT_REG_FILE: u8 = 1;
pub const EXT2_FT_DIR: u8 = 2;
pub const EXT2_FT_CHRDEV: u8 = 3;
pub const EXT2_FT_BLKDEV: u8 = 4;
pub const EXT2_FT_FIFO: u8 = 5;
pub const EXT2_FT_SOCK: u8 = 6;
pub const EXT2_FT_SYMLINK: u8 = 7;

// ---- feature masks ---------------------------------------------------------

/// Incompatible features this driver implements: FILETYPE only. Anything else
/// in `s_feature_incompat` (extents, journals, 64-bit groups) changes the
/// on-disk layout in ways this driver would misparse, so mounting such a
/// filesystem is refused, loudly, at mount time — never mid-operation.
pub const EXT2_SUPPORTED_INCOMPAT: u32 = 0x0002;
/// FEATURE_INCOMPAT_FILETYPE.
pub const EXT2_FEATURE_INCOMPAT_FILETYPE: u32 = 0x0002;

/// Read-only-required features this driver tolerates: sparse superblocks and
/// large files, both of which are layout-compatible with what it reads.
pub const EXT2_SUPPORTED_RO_COMPAT: u32 = 0x0001 | 0x0002;
pub const EXT2_FEATURE_RO_COMPAT_SPARSE_SUPER: u32 = 0x0001;
pub const EXT2_FEATURE_RO_COMPAT_LARGE_FILE: u32 = 0x0002;

// ---- mode constants --------------------------------------------------------

pub const S_IFMT: u16 = 0xF000;
pub const S_IFSOCK: u16 = 0xC000;
pub const S_IFLNK: u16 = 0xA000;
pub const S_IFREG: u16 = 0x8000;
pub const S_IFBLK: u16 = 0x6000;
pub const S_IFDIR: u16 = 0x4000;
pub const S_IFCHR: u16 = 0x2000;
pub const S_IFIFO: u16 = 0x1000;

/// The on-disk superblock, at byte 1024 of the filesystem.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Ext2SuperBlock {
    pub s_inodes_count: u32,
    pub s_blocks_count: u32,
    pub s_r_blocks_count: u32,
    pub s_free_blocks_count: u32,
    pub s_free_inodes_count: u32,
    pub s_first_data_block: u32,
    pub s_log_block_size: u32,
    pub s_log_frag_size: u32,
    pub s_blocks_per_group: u32,
    pub s_frags_per_group: u32,
    pub s_inodes_per_group: u32,
    pub s_mtime: u32,
    pub s_wtime: u32,
    pub s_mnt_count: u16,
    pub s_max_mnt_count: u16,
    pub s_magic: u16,
    pub s_state: u16,
    pub s_errors: u16,
    pub s_minor_rev_level: u16,
    pub s_lastcheck: u32,
    pub s_checkinterval: u32,
    pub s_creator_os: u32,
    pub s_rev_level: u32,
    pub s_def_resuid: u16,
    pub s_def_resgid: u16,
    // Revision 1 extended fields.
    pub s_first_ino: u32,
    pub s_inode_size: u16,
    pub s_block_group_nr: u16,
    pub s_feature_compat: u32,
    pub s_feature_incompat: u32,
    pub s_feature_ro_compat: u32,
    pub s_uuid: [u8; 16],
    pub s_volume_name: [u8; 16],
    pub s_last_mounted: [u8; 64],
    pub s_algo_bitmap: u32,
    // Padding: the field block ends within the 1024-byte structure.
    pub _padding: [u8; 820 - 204],
}

/// Block group descriptor table entry.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Ext2BlockGroupDesc {
    pub bg_block_bitmap: u32,
    pub bg_inode_bitmap: u32,
    pub bg_inode_table: u32,
    pub bg_free_blocks_count: u16,
    pub bg_free_inodes_count: u16,
    pub bg_used_dirs_count: u16,
    pub bg_pad: u16,
    pub bg_reserved: [u8; 12],
}

/// On-disk inode, 128 bytes (larger revision-1 sizes append optional fields
/// discarded here).
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Ext2Inode {
    pub i_mode: u16,
    pub i_uid: u16,
    pub i_size: u32,
    pub i_atime: u32,
    pub i_ctime: u32,
    pub i_mtime: u32,
    pub i_dtime: u32,
    pub i_gid: u16,
    pub i_links_count: u16,
    pub i_blocks: u32,
    pub i_flags: u32,
    pub i_osd1: u32,
    pub i_block: [u32; EXT2_N_BLOCKS],
    pub i_generation: u32,
    pub i_file_acl: u32,
    pub i_dir_acl: u32,
    pub i_faddr: u32,
    pub i_osd2: [u8; 12],
}

/// On-disk directory entry: 8-byte header, name bytes follow.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Ext2DirEntry {
    pub inode: u32,
    /// Total entry length including name, always a multiple of 4.
    pub rec_len: u16,
    pub name_len: u8,
    pub file_type: u8,
}

impl Ext2SuperBlock {
    /// Block size in bytes: `1024 << s_log_block_size`.
    pub fn block_size(&self) -> usize {
        1024usize << self.s_log_block_size
    }

    /// Block group count, rounded up over `s_blocks_per_group`.
    pub fn block_group_count(&self) -> u32 {
        self.s_blocks_count.div_ceil(self.s_blocks_per_group)
    }

    /// Inode size: fixed at 128 for revision 0, `s_inode_size` for rev >= 1.
    pub fn inode_size(&self) -> usize {
        if self.s_rev_level >= 1 {
            self.s_inode_size as usize
        } else {
            128
        }
    }
}

impl Ext2Inode {
    /// Full 64-bit file size. Regular files carry the high half in
    /// `i_dir_acl` (the field is repurposed by the large-file ro-compat
    /// feature); directories only use the low half.
    pub fn size(&self) -> u64 {
        let lo = self.i_size as u64;
        let hi = if self.i_mode & S_IFMT == S_IFREG {
            (self.i_dir_acl as u64) << 32
        } else {
            0
        };
        lo | hi
    }

    /// Owner uid, with the high 16 bits out of the OS-specific area.
    pub fn uid(&self) -> u32 {
        let hi = u16::from_le_bytes([self.i_osd2[4], self.i_osd2[5]]);
        self.i_uid as u32 | ((hi as u32) << 16)
    }

    /// Owner gid, high 16 bits out of the OS-specific area.
    pub fn gid(&self) -> u32 {
        let hi = u16::from_le_bytes([self.i_osd2[6], self.i_osd2[7]]);
        self.i_gid as u32 | ((hi as u32) << 16)
    }

    /// Replace the owner uid, split across both storage slots.
    pub fn set_uid(&mut self, uid: u32) {
        self.i_uid = uid as u16;
        self.i_osd2[4..6].copy_from_slice(&((uid >> 16) as u16).to_le_bytes());
    }

    /// Replace the owner gid.
    pub fn set_gid(&mut self, gid: u32) {
        self.i_gid = gid as u16;
        self.i_osd2[6..8].copy_from_slice(&((gid >> 16) as u16).to_le_bytes());
    }

    /// True when this inode is a directory.
    pub fn is_dir(&self) -> bool {
        self.i_mode & S_IFMT == S_IFDIR
    }

    /// True when this inode is a regular file.
    pub fn is_regular(&self) -> bool {
        self.i_mode & S_IFMT == S_IFREG
    }

    /// True when this inode is a symlink.
    pub fn is_symlink(&self) -> bool {
        self.i_mode & S_IFMT == S_IFLNK
    }

    /// A fast symlink stores its target inline in `i_block` and owns no data
    /// blocks; this distinguishes it from a slow one at inode level.
    pub fn is_fast_symlink(&self) -> bool {
        self.is_symlink() && self.i_blocks == 0 && self.size() <= 60
    }

    /// The inline target bytes of a fast symlink, read out of `i_block`.
    pub fn fast_symlink_target(&self) -> &[u8] {
        let ptr = self.i_block.as_ptr() as *const u8;
        let len = self.size() as usize;
        unsafe { core::slice::from_raw_parts(ptr, len.min(60)) }
    }
}
