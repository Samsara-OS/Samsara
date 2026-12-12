// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! in-memory ext2 superblock and all metadata operations.

#![allow(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use driver_common::{
    BlockDevice, DriverError, FsError, NodeKind, Vnode, VnodeRef, kerror, kinfo, kdebug,
};

use crate::structs::*;

fn to_fs_error(e: DriverError) -> FsError {
    match e {
        DriverError::NotSupported => FsError::NotSupported,
        DriverError::NotFound => FsError::NotFound,
        DriverError::InvalidArgument => FsError::Invalid,
        DriverError::OutOfMemory => FsError::OutOfSpace,
        _ => FsError::IoError,
    }
}

const PTR_CACHE_SLOTS: usize = 16;
type PtrCache = Vec<Option<(u64, Vec<u8>)>>;

pub struct Ext2Super {
    device: Arc<dyn BlockDevice>,
    raw: Mutex<Ext2SuperBlock>,
    bgdt: Mutex<Vec<Ext2BlockGroupDesc>>,
    pub block_size: usize,
    pub inode_size: usize,
    pub inodes_per_group: u32,
    pub blocks_per_group: u32,
    pub group_count: u32,
    meta: Mutex<()>,
    device_block_size: u64,
    ptr_cache: Mutex<(PtrCache, u64)>,
    linked: Mutex<Vec<(u32, String, VnodeRef)>>,
}

impl Ext2Super {
    pub fn read(device: Arc<dyn BlockDevice>) -> Result<Arc<Self>, FsError> {
        let device_block_size = device.block_size() as u64;
        if device_block_size == 0 {
            return Err(FsError::Invalid);
        }

        // the superblock lives at byte 1024; read enough lbas from 0 to cover it.
        let dbsz = device_block_size as usize;
        let read_bytes = 2048usize.max(dbsz);
        let read_lbas = read_bytes.div_ceil(dbsz);
        let mut buf = alloc::vec![0u8; read_lbas * dbsz];
        device.read_blocks(0, &mut buf).map_err(to_fs_error)?;

        if buf.len() < 1024 + core::mem::size_of::<Ext2SuperBlock>() {
            return Err(FsError::Invalid);
        }
        let raw: Ext2SuperBlock = unsafe {
            core::ptr::read_unaligned(buf.as_ptr().add(1024) as *const Ext2SuperBlock)
        };
        if raw.s_magic != EXT2_MAGIC {
            kdebug!(
                "ext2: magic mismatch: read {:#06x}, want {:#06x}; first superblock bytes {:02x?}",
                raw.s_magic,
                EXT2_MAGIC,
                &buf[1024..1032]
            );
            return Err(FsError::NotFound);
        }

        // refuse filesystems this driver would misparse, loudly, before any damage.
        let unsupported = raw.s_feature_incompat & !EXT2_SUPPORTED_INCOMPAT;
        if unsupported != 0 {
            kerror!("ext2: unsupported INCOMPAT features {:#x}", unsupported);
            return Err(FsError::NotSupported);
        }
        let unsupported_ro = raw.s_feature_ro_compat & !EXT2_SUPPORTED_RO_COMPAT;
        if unsupported_ro != 0 {
            kerror!("ext2: unsupported RO_COMPAT features {:#x}", unsupported_ro);
            return Err(FsError::NotSupported);
        }

        let block_size = raw.block_size();
        if (block_size as u64) < device_block_size {
            kerror!("ext2: fs block {} smaller than device LBA {}", block_size, device_block_size);
            return Err(FsError::NotSupported);
        }

        // geometry must be sane or every block number below is fiction;
        // the zero checks double as division guards.
        let group_count = raw.block_group_count();
        if group_count == 0 || raw.s_blocks_per_group == 0 || raw.s_inodes_per_group == 0 {
            kerror!("ext2: degenerate geometry, refusing to mount");
            return Err(FsError::Invalid);
        }
        let inode_size = raw.inode_size();
        if !(128..=4096).contains(&inode_size) {
            return Err(FsError::Invalid);
        }

        // bgdt sits just past the first data block (fs block 1; block 0 is
        // only half used at 1 kib).
        let bgdt_block = raw.s_first_data_block as u64 + 1;
        let total_blocks = raw.s_blocks_count as u64;
        if bgdt_block >= total_blocks {
            return Err(FsError::Invalid);
        }

        let bgdt_bytes = group_count as usize * core::mem::size_of::<Ext2BlockGroupDesc>();
        let bgdt_start_lba = (bgdt_block * block_size as u64) / device_block_size;
        let bgdt_lba_count = bgdt_bytes.div_ceil(dbsz);
        let mut bgdt_buf = alloc::vec![0u8; bgdt_lba_count * dbsz];
        device
            .read_blocks(bgdt_start_lba, &mut bgdt_buf)
            .map_err(to_fs_error)?;

        let mut groups = Vec::with_capacity(group_count as usize);
        for i in 0..group_count as usize {
            let off = i * core::mem::size_of::<Ext2BlockGroupDesc>();
            if off + core::mem::size_of::<Ext2BlockGroupDesc>() > bgdt_buf.len() {
                return Err(FsError::Invalid);
            }
            let desc: Ext2BlockGroupDesc = unsafe {
                core::ptr::read_unaligned(bgdt_buf.as_ptr().add(off) as *const Ext2BlockGroupDesc)
            };
            groups.push(desc);
        }

        // every group descriptor must name blocks that exist.
        let fs_blocks = total_blocks;
        for g in &groups {
            let lim = g.bg_block_bitmap.max(g.bg_inode_bitmap.max(g.bg_inode_table)) as u64;
            if lim >= fs_blocks {
                kerror!("ext2: group descriptor points past the device");
                return Err(FsError::Invalid);
            }
        }

        kinfo!(
            "ext2: block_size={}, inodes={}, blocks={}, groups={}, inode_size={}",
            block_size,
            raw.s_inodes_count,
            raw.s_blocks_count,
            group_count,
            inode_size,
        );

        Ok(Arc::new(Self {
            device,
            raw: Mutex::new(raw),
            bgdt: Mutex::new(groups),
            block_size,
            inode_size,
            inodes_per_group: raw.s_inodes_per_group,
            blocks_per_group: raw.s_blocks_per_group,
            group_count,
            meta: Mutex::new(()),
            device_block_size,
            ptr_cache: Mutex::new(
                (alloc::vec![None; PTR_CACHE_SLOTS], 0),
            ),
            linked: Mutex::new(Vec::new()),
        }))
    }

    // ---- entries held only in memory ---------------------------------------

    pub fn linked_lookup(&self, parent: u32, name: &str) -> Option<VnodeRef> {
        self.linked
            .lock()
            .iter()
            .find(|(p, n, _)| *p == parent && n == name)
            .map(|(_, _, node)| Arc::clone(node))
    }

    pub fn linked_any(&self, parent: u32) -> bool {
        self.linked.lock().iter().any(|(p, _, _)| *p == parent)
    }

    pub fn linked_attach(
        &self,
        parent: u32,
        name: &str,
        node: VnodeRef,
    ) -> Result<(), FsError> {
        for (_ft, ename) in {
            self.read_dir_entries(parent)?
                .into_iter()
                .map(|(_, ft, ename)| (ft, ename))
        } {
            if ename == name.as_bytes() {
                return Err(FsError::Exists);
            }
        }
        let mut linked = self.linked.lock();
        if linked.iter().any(|(p, n, _)| *p == parent && n == name) {
            return Err(FsError::Exists);
        }
        linked.push((parent, String::from(name), node));
        Ok(())
    }

    pub fn linked_remove(&self, parent: u32, name: &str) -> bool {
        let mut linked = self.linked.lock();
        match linked.iter().position(|(p, n, _)| *p == parent && n == name) {
            Some(i) => {
                linked.remove(i);
                true
            }
            None => false,
        }
    }

    pub fn linked_list(&self, parent: u32) -> Vec<(String, VnodeRef)> {
        self.linked
            .lock()
            .iter()
            .filter(|(p, _, _)| *p == parent)
            .map(|(_, n, node)| (n.clone(), Arc::clone(node)))
            .collect()
    }

    pub fn device(&self) -> &Arc<dyn BlockDevice> {
        &self.device
    }

    // ---- fs block level ----------------------------------------------------

    pub fn read_block(&self, block: u64, buf: &mut [u8]) -> Result<(), FsError> {
        if buf.len() < self.block_size {
            return Err(FsError::Invalid);
        }
        let lba = (block * self.block_size as u64) / self.device_block_size;
        let lba_count = self.block_size.div_ceil(self.device_block_size as usize);
        let mut tmp = alloc::vec![0u8; lba_count * self.device_block_size as usize];
        self.device.read_blocks(lba, &mut tmp).map_err(to_fs_error)?;
        buf[..self.block_size].copy_from_slice(&tmp[..self.block_size]);
        Ok(())
    }

    pub fn read_block_run(&self, start_block: u64, count: usize, buf: &mut [u8]) -> Result<(), FsError> {
        if count == 0 || buf.len() < count * self.block_size {
            return Err(FsError::Invalid);
        }
        let lba = (start_block * self.block_size as u64) / self.device_block_size;
        let lba_count = (count as u64 * self.block_size as u64).div_ceil(self.device_block_size);
        let mut tmp = alloc::vec![0u8; lba_count as usize * self.device_block_size as usize];
        self.device.read_blocks(lba, &mut tmp).map_err(to_fs_error)?;
        buf[..count * self.block_size].copy_from_slice(&tmp[..count * self.block_size]);
        Ok(())
    }

    pub fn write_fs_block(&self, block: u64, buf: &[u8]) -> Result<(), FsError> {
        if buf.len() < self.block_size {
            return Err(FsError::Invalid);
        }
        let lba = (block * self.block_size as u64) / self.device_block_size;
        let lba_count = self.block_size.div_ceil(self.device_block_size as usize);
        let mut tmp = alloc::vec![0u8; lba_count * self.device_block_size as usize];
        tmp[..self.block_size].copy_from_slice(&buf[..self.block_size]);
        self.device.write_blocks(lba, &tmp).map_err(to_fs_error)?;
        Ok(())
    }

    fn zero_block(&self, block: u64) -> Result<(), FsError> {
        self.write_fs_block(block, &alloc::vec![0u8; self.block_size])
    }

    // ---- inode table -------------------------------------------------------

    fn inode_location(&self, ino: u32) -> Result<(u64, usize), FsError> {
        if ino == 0 {
            return Err(FsError::Invalid);
        }
        let group = ((ino - 1) / self.inodes_per_group) as usize;
        let index = ((ino - 1) % self.inodes_per_group) as usize;
        let bgdt = self.bgdt.lock();
        if group >= bgdt.len() {
            return Err(FsError::NotFound);
        }
        let table = bgdt[group].bg_inode_table as u64;
        let byte_offset = table * self.block_size as u64 + (index * self.inode_size) as u64;
        let lba = byte_offset / self.device_block_size;
        let off = (byte_offset % self.device_block_size) as usize;
        Ok((lba, off))
    }

    pub fn read_inode(&self, ino: u32) -> Result<Ext2Inode, FsError> {
        let (lba, off) = self.inode_location(ino)?;
        let dbsz = self.device_block_size as usize;
        let num_lbas = (off + self.inode_size).div_ceil(dbsz);
        let mut buf = alloc::vec![0u8; num_lbas * dbsz];
        self.device.read_blocks(lba, &mut buf).map_err(to_fs_error)?;
        if off + core::mem::size_of::<Ext2Inode>() > buf.len() {
            return Err(FsError::Invalid);
        }
        let raw: Ext2Inode = unsafe {
            core::ptr::read_unaligned(buf.as_ptr().add(off) as *const Ext2Inode)
        };
        Ok(raw)
    }

    fn write_inode_locked(&self, ino: u32, inode: &Ext2Inode) -> Result<(), FsError> {
        let (lba, off) = self.inode_location(ino)?;
        let dbsz = self.device_block_size as usize;
        let num_lbas = (off + self.inode_size).div_ceil(dbsz);
        let mut buf = alloc::vec![0u8; num_lbas * dbsz];
        self.device.read_blocks(lba, &mut buf).map_err(to_fs_error)?;
        if off + core::mem::size_of::<Ext2Inode>() > buf.len() {
            return Err(FsError::Invalid);
        }
        let bytes = unsafe {
            core::slice::from_raw_parts(
                inode as *const Ext2Inode as *const u8,
                core::mem::size_of::<Ext2Inode>(),
            )
        };
        buf[off..off + core::mem::size_of::<Ext2Inode>()].copy_from_slice(&bytes);
        self.device.write_blocks(lba, &buf).map_err(to_fs_error)?;
        Ok(())
    }

    pub fn write_inode_metadata(
        &self,
        ino: u32,
        mode: Option<u32>,
        uid: Option<u32>,
        gid: Option<u32>,
    ) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        let mut inode = self.read_inode(ino)?;
        if let Some(m) = mode {
            inode.i_mode = (inode.i_mode & S_IFMT) | ((m & 0o7777) as u16);
        }
        if let Some(u) = uid {
            inode.set_uid(u);
        }
        if let Some(g) = gid {
            inode.set_gid(g);
        }
        self.write_inode_locked(ino, &inode)
    }

    pub fn write_inode_times(
        &self,
        ino: u32,
        atime: Option<(i64, u32)>,
        mtime: Option<(i64, u32)>,
    ) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        let mut inode = self.read_inode(ino)?;
        if let Some((secs, _nanos)) = atime {
            inode.i_atime = secs as u32;
        }
        if let Some((secs, _nanos)) = mtime {
            inode.i_mtime = secs as u32;
        }
        self.write_inode_locked(ino, &inode)
    }

    // ---- indirect trees ----------------------------------------------------

    fn read_block_ptr(&self, block: u64, index: usize) -> Result<u64, FsError> {
        let off = index * 4;
        if off + 4 > self.block_size {
            return Err(FsError::Invalid);
        }
        {
            let cache = self.ptr_cache.lock();
            for e in cache.0.iter().flatten() {
                if e.0 == block {
                    let b = &e.1;
                    return Ok(u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
                        as u64);
                }
            }
        }
        let mut buf = alloc::vec![0u8; self.block_size];
        self.read_block(block, &mut buf)?;
        let v = u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]) as u64;
        let mut cache = self.ptr_cache.lock();
        let slot = (cache.1 % PTR_CACHE_SLOTS as u64) as usize;
        cache.1 += 1;
        cache.0[slot] = Some((block, buf));
        Ok(v)
    }

    fn write_block_ptr(&self, block: u64, index: usize, value: u64) -> Result<(), FsError> {
        let mut buf = alloc::vec![0u8; self.block_size];
        self.read_block(block, &mut buf)?;
        let off = index * 4;
        if off + 4 > buf.len() {
            return Err(FsError::Invalid);
        }
        buf[off..off + 4].copy_from_slice(&(value as u32).to_le_bytes());
        self.write_fs_block(block, &buf)?;
        let mut cache = self.ptr_cache.lock();
        for e in cache.0.iter_mut().flatten() {
            if e.0 == block {
                e.1.copy_from_slice(&buf);
                break;
            }
        }
        Ok(())
    }

    pub fn resolve_block(&self, inode: &Ext2Inode, logical: u64) -> Result<u64, FsError> {
        let ptrs = (self.block_size / 4) as u64;
        let lb = logical;

        if lb < EXT2_NDIR_BLOCKS as u64 {
            return Ok(inode.i_block[lb as usize] as u64);
        }
        let lb = lb - EXT2_NDIR_BLOCKS as u64;

        if lb < ptrs {
            let ind = inode.i_block[EXT2_IND_BLOCK] as u64;
            if ind == 0 {
                return Ok(0);
            }
            return self.read_block_ptr(ind, lb as usize);
        }
        let lb = lb - ptrs;

        if lb < ptrs * ptrs {
            let dind = inode.i_block[EXT2_DIND_BLOCK] as u64;
            if dind == 0 {
                return Ok(0);
            }
            let ind = self.read_block_ptr(dind, (lb / ptrs) as usize)?;
            if ind == 0 {
                return Ok(0);
            }
            return self.read_block_ptr(ind, (lb % ptrs) as usize);
        }
        let lb = lb - ptrs * ptrs;

        if lb < ptrs * ptrs * ptrs {
            let tind = inode.i_block[EXT2_TIND_BLOCK] as u64;
            if tind == 0 {
                return Ok(0);
            }
            let dind = self.read_block_ptr(tind, (lb / (ptrs * ptrs)) as usize)?;
            if dind == 0 {
                return Ok(0);
            }
            let ind = self.read_block_ptr(dind, ((lb % (ptrs * ptrs)) / ptrs) as usize)?;
            if ind == 0 {
                return Ok(0);
            }
            return self.read_block_ptr(ind, (lb % ptrs) as usize);
        }

        Err(FsError::Invalid)
    }

    // ---- allocator (all functions below assume `meta` is held) -------------

    fn alloc_block_locked(&self, preferred_group: u32) -> Result<u64, FsError> {
        let mut bgdt = self.bgdt.lock();
        let group_count = bgdt.len();

        for offset in 0..group_count {
            let group = (preferred_group as usize + offset) % group_count;
            if bgdt[group].bg_free_blocks_count == 0 {
                continue;
            }
            let bitmap_block = bgdt[group].bg_block_bitmap as u64;
            let mut bitmap = alloc::vec![0u8; self.block_size];
            self.read_block(bitmap_block, &mut bitmap)?;

            for byte_idx in 0..self.block_size {
                if bitmap[byte_idx] == 0xFF {
                    continue;
                }
                for bit in 0..8u32 {
                    if bitmap[byte_idx] & (1 << bit) == 0 {
                        // mark it, write the bitmap back, drop both free counts.
                        bitmap[byte_idx] |= 1 << bit;
                        self.write_fs_block(bitmap_block, &bitmap)?;

                        bgdt[group].bg_free_blocks_count -= 1;

                        let block = group as u64 * self.blocks_per_group as u64
                            + self.raw.lock().s_first_data_block as u64
                            + byte_idx as u64 * 8
                            + bit as u64;

                        self.raw.lock().s_free_blocks_count -= 1;
                        return Ok(block);
                    }
                }
            }
        }
        Err(FsError::OutOfSpace)
    }

    fn free_block_locked(&self, block: u64) -> Result<(), FsError> {
        let first = self.raw.lock().s_first_data_block as u64;
        let relative = block - first;
        let group = (relative / self.blocks_per_group as u64) as usize;
        let index = (relative % self.blocks_per_group as u64) as usize;

        let mut bgdt = self.bgdt.lock();
        if group >= bgdt.len() {
            return Err(FsError::Invalid);
        }
        let bitmap_block = bgdt[group].bg_block_bitmap as u64;
        let mut bitmap = alloc::vec![0u8; self.block_size];
        self.read_block(bitmap_block, &mut bitmap)?;

        let byte_idx = index / 8;
        let bit = index % 8;
        if bitmap[byte_idx] & (1 << bit) == 0 {
            // double free: on-media corruption, not a bug here. refuse and bail.
            kerror!("ext2: double free of block {}", block);
            return Err(FsError::IoError);
        }
        bitmap[byte_idx] &= !(1 << bit);
        self.write_fs_block(bitmap_block, &bitmap)?;

        bgdt[group].bg_free_blocks_count += 1;
        self.raw.lock().s_free_blocks_count += 1;
        Ok(())
    }

    fn alloc_inode_locked(&self, preferred_group: u32) -> Result<u32, FsError> {
        let mut bgdt = self.bgdt.lock();
        let group_count = bgdt.len();

        for offset in 0..group_count {
            let group = (preferred_group as usize + offset) % group_count;
            if bgdt[group].bg_free_inodes_count == 0 {
                continue;
            }
            let bitmap_block = bgdt[group].bg_inode_bitmap as u64;
            let mut bitmap = alloc::vec![0u8; self.block_size];
            self.read_block(bitmap_block, &mut bitmap)?;

            for byte_idx in 0..self.block_size {
                if bitmap[byte_idx] == 0xFF {
                    continue;
                }
                for bit in 0..8u32 {
                    if bitmap[byte_idx] & (1 << bit) == 0 {
                        bitmap[byte_idx] |= 1 << bit;
                        self.write_fs_block(bitmap_block, &bitmap)?;

                        bgdt[group].bg_free_inodes_count -= 1;

                        let ino = group as u32 * self.inodes_per_group
                            + byte_idx as u32 * 8
                            + bit
                            + 1;
                        self.raw.lock().s_free_inodes_count -= 1;
                        return Ok(ino);
                    }
                }
            }
        }
        Err(FsError::OutOfSpace)
    }

    fn free_inode_locked(&self, ino: u32) -> Result<(), FsError> {
        let group = ((ino - 1) / self.inodes_per_group) as usize;
        let index = ((ino - 1) % self.inodes_per_group) as usize;

        let mut bgdt = self.bgdt.lock();
        if group >= bgdt.len() {
            return Err(FsError::Invalid);
        }
        let bitmap_block = bgdt[group].bg_inode_bitmap as u64;
        let mut bitmap = alloc::vec![0u8; self.block_size];
        self.read_block(bitmap_block, &mut bitmap)?;

        let byte_idx = index / 8;
        let bit = index % 8;
        bitmap[byte_idx] &= !(1 << bit);
        self.write_fs_block(bitmap_block, &bitmap)?;

        bgdt[group].bg_free_inodes_count += 1;
        self.raw.lock().s_free_inodes_count += 1;
        Ok(())
    }

    fn free_subtree_locked(&self, block: u64, level: u32) -> Result<usize, FsError> {
        if block == 0 {
            return Ok(0);
        }
        let mut freed = 0usize;
        if level > 0 {
            let mut buf = alloc::vec![0u8; self.block_size];
            self.read_block(block, &mut buf)?;
            let ptrs = self.block_size / 4;
            for i in 0..ptrs {
                let off = i * 4;
                let child = u32::from_le_bytes([
                    buf[off],
                    buf[off + 1],
                    buf[off + 2],
                    buf[off + 3],
                ]) as u64;
                freed += self.free_subtree_locked(child, level - 1)?;
            }
        }
        self.free_block_locked(block)?;
        Ok(freed + 1)
    }

    fn free_inode_data_locked(&self, ino: u32, inode: &mut Ext2Inode) -> Result<(), FsError> {
        let was_dir = inode.is_dir();
        let sectors_per_block = (self.block_size / 512) as u32;

        // fast symlinks keep their target inline in i_block and own no data
        // blocks; clearing their pointers would destroy the target.
        if !inode.is_fast_symlink() {
            for i in 0..EXT2_NDIR_BLOCKS {
                let block = inode.i_block[i] as u64;
                if block != 0 {
                    self.free_block_locked(block)?;
                    inode.i_block[i] = 0;
                }
            }
            self.free_subtree_locked(inode.i_block[EXT2_IND_BLOCK] as u64, 1)?;
            self.free_subtree_locked(inode.i_block[EXT2_DIND_BLOCK] as u64, 2)?;
            self.free_subtree_locked(inode.i_block[EXT2_TIND_BLOCK] as u64, 3)?;
            inode.i_block[EXT2_IND_BLOCK] = 0;
            inode.i_block[EXT2_DIND_BLOCK] = 0;
            inode.i_block[EXT2_TIND_BLOCK] = 0;
        }
        inode.i_blocks = 0;
        inode.i_size = 0;
        inode.i_dir_acl = 0;
        self.write_inode_locked(ino, inode)?;

        if was_dir {
            let group = ((ino - 1) / self.inodes_per_group) as usize;
            let mut bgdt = self.bgdt.lock();
            if group < bgdt.len() {
                bgdt[group].bg_used_dirs_count = bgdt[group].bg_used_dirs_count.saturating_sub(1);
            }
        }
        Ok(())
    }

    pub fn truncate_to_zero(&self, ino: u32) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        let mut inode = self.read_inode(ino)?;
        if inode.is_dir() {
            return Err(FsError::IsADirectory);
        }
        self.free_inode_data_locked(ino, &mut inode)
    }

    pub fn alloc_block_for_inode(&self, ino: u32, logical: u64) -> Result<(Ext2Inode, u64), FsError> {
        let mut inode = self.read_inode(ino)?;
        let block = self.grow_inode_locked(ino, &mut inode, logical)?;
        Ok((inode, block))
    }

    pub fn grow_inode_locked(
        &self,
        ino: u32,
        inode: &mut Ext2Inode,
        logical: u64,
    ) -> Result<u64, FsError> {
        let _guard = self.meta.lock();
        self.grow_inode_nolock(ino, inode, logical)
    }

    fn grow_inode_nolock(
        &self,
        ino: u32,
        inode: &mut Ext2Inode,
        logical: u64,
    ) -> Result<u64, FsError> {
        let preferred_group = (ino - 1) / self.inodes_per_group;
        let new_block = self.alloc_block_locked(preferred_group)?;

        // zero before anything points at the block: a concurrent reader must
        // never see stale media data.
        self.zero_block(new_block)?;
        let mut fresh_blocks: Vec<u64> = Vec::new();
        let added = match self.map_in_locked(
            inode,
            logical,
            new_block,
            preferred_group,
            &mut fresh_blocks,
        ) {
            Ok(added) => added,
            Err(e) => {
                // roll back every block this allocation created, newest first.
                for b in fresh_blocks.iter().rev() {
                    let _ = self.free_subtree_locked(*b, 0);
                }
                let _ = self.free_block_locked(new_block);
                let _ = self.write_inode_locked(ino, &inode);
                return Err(e);
            }
        };
        inode.i_blocks = inode.i_blocks.saturating_add(added);
        self.write_inode_locked(ino, &inode)?;
        Ok(new_block)
    }

    /// wire `new_block` into `inode`'s tree at `logical`.
    fn map_in_locked(
        &self,
        inode: &mut Ext2Inode,
        logical: u64,
        new_block: u64,
        preferred_group: u32,
        fresh: &mut Vec<u64>,
    ) -> Result<u32, FsError> {
        let ptrs = (self.block_size / 4) as u64;
        let sectors = (self.block_size / 512) as u32;

        if logical < EXT2_NDIR_BLOCKS as u64 {
            inode.i_block[logical as usize] = new_block as u32;
            return Ok(sectors);
        }

        let lb = logical - EXT2_NDIR_BLOCKS as u64;
        let (slot, level, offset) = if lb < ptrs {
            (EXT2_IND_BLOCK, 1u32, lb)
        } else if lb < ptrs.pow(2) {
            (EXT2_DIND_BLOCK, 2, lb - ptrs)
        } else if lb < ptrs.pow(3) {
            (EXT2_TIND_BLOCK, 3, lb - ptrs.pow(2))
        } else {
            return Err(FsError::Invalid);
        };

        let mut added = sectors; // the data block itself
        if inode.i_block[slot] == 0 {
            let ind = self.alloc_block_locked(preferred_group)?;
            self.zero_block(ind)?;
            inode.i_block[slot] = ind as u32;
            fresh.push(ind);
            added += sectors;
        }

        added += self.map_into_ptr_locked(
            &mut inode.i_block[slot],
            level,
            offset,
            new_block,
            preferred_group,
            fresh,
        )? as u32;
        Ok(added)
    }

    fn map_into_ptr_locked(
        &self,
        slot: &mut u32,
        level: u32,
        offset: u64,
        new_block: u64,
        preferred_group: u32,
        fresh: &mut Vec<u64>,
    ) -> Result<usize, FsError> {
        if level == 1 {
            // one level above data: this entry points straight at the block.
            self.write_block_ptr(*slot as u64, offset as usize, new_block)?;
            return Ok(0);
        }
        let ptrs = (self.block_size / 4) as u64;
        // data blocks covered by each child subtree at this level.
        let subtree = ptrs.pow(level - 1);
        let index = (offset / subtree) as usize;

        let child = self.read_block_ptr(*slot as u64, index)?;
        let mut allocated = 0usize;
        let mut child32 = child as u32;
        if child == 0 {
            child32 = self.alloc_block_locked(preferred_group)? as u32;
            self.zero_block(child32 as u64)?;
            self.write_block_ptr(*slot as u64, index, child32 as u64)?;
            fresh.push(child32 as u64);
            allocated += 1;
        }
        allocated += self.map_into_ptr_locked(
            &mut child32,
            level - 1,
            offset % subtree,
            new_block,
            preferred_group,
            fresh,
        )?;
        Ok(allocated)
    }

    pub fn write_inode_full(&self, ino: u32, inode: &Ext2Inode) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        self.write_inode_locked(ino, inode)
    }

    pub fn stats(&self) -> (u64, u64, u64, u64) {
        let raw = self.raw.lock();
        (
            raw.s_blocks_count as u64,
            raw.s_free_blocks_count as u64,
            raw.s_inodes_count as u64,
            raw.s_free_inodes_count as u64,
        )
    }

    // ---- inode lifecycle (public wrappers over the locked internals) -------

    pub fn create_inode(
        &self,
        mode_type: u16,
        perm: u32,
        uid: u32,
        gid: u32,
        links: u16,
    ) -> Result<(u32, Ext2Inode), FsError> {
        let _guard = self.meta.lock();
        self.create_inode_no_lock(mode_type, perm, uid, gid, links)
    }

    /// body of `create_inode` without taking `meta`; caller holds it.
    fn create_inode_no_lock(
        &self,
        mode_type: u16,
        perm: u32,
        uid: u32,
        gid: u32,
        links: u16,
    ) -> Result<(u32, Ext2Inode), FsError> {
        let preferred = 0;
        let ino = self.alloc_inode_locked(preferred)?;
        let mut inode = Ext2Inode {
            i_mode: mode_type | ((perm & 0o7777) as u16),
            i_uid: 0,
            i_size: 0,
            i_atime: 0,
            i_ctime: 0,
            i_mtime: 0,
            i_dtime: 0,
            i_gid: 0,
            i_links_count: links,
            i_blocks: 0,
            i_flags: 0,
            i_osd1: 0,
            i_block: [0; EXT2_N_BLOCKS],
            i_generation: 0,
            i_file_acl: 0,
            i_dir_acl: 0,
            i_faddr: 0,
            i_osd2: [0; 12],
        };
        inode.set_uid(uid);
        inode.set_gid(gid);
        self.write_inode_locked(ino, &inode)?;
        Ok((ino, inode))
    }

    pub fn unlink_inode(&self, ino: u32) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        let mut inode = self.read_inode(ino)?;
        if inode.i_links_count > 1 {
            inode.i_links_count -= 1;
            self.write_inode_locked(ino, &inode)?;
            return Ok(());
        }
        self.free_inode_data_locked(ino, &mut inode)?;
        inode.i_links_count = 0;
        self.free_inode_locked(ino)?;
        self.write_inode_locked(ino, &inode)
    }

    pub fn link_inode(&self, ino: u32) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        let mut inode = self.read_inode(ino)?;
        if inode.i_links_count == 0 {
            return Err(FsError::NotFound);
        }
        inode.i_links_count = inode.i_links_count.saturating_add(1);
        self.write_inode_locked(ino, &inode)
    }

    pub fn drop_dir_link(&self, parent_ino: u32) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        let mut inode = self.read_inode(parent_ino)?;
        if inode.is_dir() && inode.i_links_count > 0 {
            inode.i_links_count -= 1;
            self.write_inode_locked(parent_ino, &inode)?;
        }
        Ok(())
    }

    pub fn bump_dir_link(&self, parent_ino: u32) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        let mut inode = self.read_inode(parent_ino)?;
        if inode.is_dir() {
            inode.i_links_count = inode.i_links_count.saturating_add(1);
            self.write_inode_locked(parent_ino, &inode)?;
        }
        Ok(())
    }

    pub fn create_fast_symlink_inode(
        &self,
        target: &[u8],
        uid: u32,
        gid: u32,
    ) -> Result<(u32, Ext2Inode), FsError> {
        if target.len() > 60 {
            return Err(FsError::Invalid);
        }
        let _guard = self.meta.lock();
        let (ino, mut inode) = self.create_inode_no_lock(S_IFLNK, 0o777, uid, gid, 1)?;
        // the target rides where block pointers would; i_size is its length,
        // and i_blocks == 0 marks it fast.
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(
                inode.i_block.as_mut_ptr() as *mut u8,
                core::mem::size_of::<[u32; EXT2_N_BLOCKS]>(),
            )
        };
        bytes[..target.len()].copy_from_slice(target);
        inode.i_size = target.len() as u32;
        self.write_inode_locked(ino, &inode)?;
        Ok((ino, inode))
    }

    // ---- directory entries -------------------------------------------------

    pub fn read_dir_entries(&self, dir_ino: u32) -> Result<Vec<(u32, u8, Vec<u8>)>, FsError> {
        let inode = self.read_inode(dir_ino)?;
        if !inode.is_dir() {
            return Err(FsError::NotADirectory);
        }
        let dir_size = inode.size() as usize;
        let sb_block_size = self.block_size;
        let num_blocks = dir_size.div_ceil(sb_block_size);

        let mut entries = Vec::new();
        let mut offset = 0usize;
        for b in 0..num_blocks {
            let disk = self.resolve_block(&inode, b as u64)?;
            if disk == 0 {
                offset += sb_block_size;
                continue;
            }
            let mut buf = alloc::vec![0u8; sb_block_size];
            self.read_block(disk, &mut buf)?;

            let mut pos = 0usize;
            while pos + core::mem::size_of::<Ext2DirEntry>() <= sb_block_size
                && offset + pos < dir_size
            {
                let entry: Ext2DirEntry = unsafe {
                    core::ptr::read_unaligned(
                        buf.as_slice().as_ptr().add(pos) as *const Ext2DirEntry
                    )
                };
                // rec_len == 0 is corruption; stopping beats looping forever.
                if entry.rec_len == 0 {
                    break;
                }
                if entry.inode != 0 && entry.name_len > 0 {
                    let name_start = pos + core::mem::size_of::<Ext2DirEntry>();
                    let name_end = name_start + entry.name_len as usize;
                    if name_end <= buf.len() {
                        entries.push((entry.inode, entry.file_type, buf[name_start..name_end].to_vec()));
                    }
                }
                pos += entry.rec_len as usize;
            }
            offset += sb_block_size;
        }
        Ok(entries)
    }

    pub fn add_dir_entry(
        &self,
        dir_ino: u32,
        child_ino: u32,
        file_type: u8,
        name: &[u8],
    ) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        let mut dir_inode = self.read_inode(dir_ino)?;
        if !dir_inode.is_dir() {
            return Err(FsError::NotADirectory);
        }
        if name.len() > 255 {
            return Err(FsError::Invalid);
        }
        let dir_size = dir_inode.size() as usize;
        let sb_block_size = self.block_size;
        let num_blocks = dir_size.div_ceil(sb_block_size);
        let header = core::mem::size_of::<Ext2DirEntry>();
        let needed = (header + name.len()).div_ceil(4) * 4;

        // scan existing blocks for a hole big enough.
        for b in 0..num_blocks {
            let disk = self.resolve_block(&dir_inode, b as u64)?;
            if disk == 0 {
                continue;
            }
            let mut buf = alloc::vec![0u8; sb_block_size];
            self.read_block(disk, &mut buf)?;
            let mut pos = 0usize;
            while pos + header <= sb_block_size {
                let entry: Ext2DirEntry = unsafe {
                    core::ptr::read_unaligned(buf.as_ptr().add(pos) as *const Ext2DirEntry)
                };
                if entry.rec_len == 0 {
                    break;
                }
                let used = if entry.inode != 0 {
                    (header + entry.name_len as usize).div_ceil(4) * 4
                } else {
                    0
                };
                if entry.rec_len as usize - used >= needed {
                    if entry.inode != 0 {
                        // shrink the live entry and fit the new one after it.
                        let new_rec_len = used as u16;
                        buf[pos + 4..pos + 6].copy_from_slice(&new_rec_len.to_le_bytes());
                        let new_pos = pos + used;
                        let new_entry = Ext2DirEntry {
                            inode: child_ino,
                            rec_len: entry.rec_len - new_rec_len,
                            name_len: name.len() as u8,
                            file_type,
                        };
                        let bytes = entry_as_bytes(&new_entry);
                        buf[new_pos..new_pos + header].copy_from_slice(&bytes);
                        buf[new_pos + header..new_pos + header + name.len()]
                            .copy_from_slice(name);
                    } else {
                        // a dead entry's whole rec_len is free space.
                        let new_entry = Ext2DirEntry {
                            inode: child_ino,
                            rec_len: entry.rec_len,
                            name_len: name.len() as u8,
                            file_type,
                        };
                        let bytes = entry_as_bytes(&new_entry);
                        buf[pos..pos + header].copy_from_slice(&bytes);
                        buf[pos + header..pos + header + name.len()].copy_from_slice(name);
                    }
                    self.write_fs_block(disk, &buf)?;
                    return Ok(());
                }
                pos += entry.rec_len as usize;
            }
        }

        // no space anywhere: grow the directory by one block.
        let new_logical = num_blocks as u64;
        let new_disk = self.grow_inode_nolock(dir_ino, &mut dir_inode, new_logical)?;

        let mut buf = alloc::vec![0u8; sb_block_size];
        let new_entry = Ext2DirEntry {
            inode: child_ino,
            rec_len: sb_block_size as u16,
            name_len: name.len() as u8,
            file_type,
        };
        let bytes = entry_as_bytes(&new_entry);
        buf[..header].copy_from_slice(&bytes);
        buf[header..header + name.len()].copy_from_slice(name);
        self.write_fs_block(new_disk, &buf)?;

        // the directory grew: size is now whole blocks.
        let new_lba_size = (new_logical + 1) * sb_block_size as u64;
        dir_inode.i_size = new_lba_size as u32;
        if dir_inode.i_mode & S_IFMT == S_IFREG {
            dir_inode.i_dir_acl = (new_lba_size >> 32) as u32;
        }
        self.write_inode_locked(dir_ino, &dir_inode)?;
        Ok(())
    }

    pub fn remove_dir_entry(&self, dir_ino: u32, name: &[u8]) -> Result<u32, FsError> {
        let _guard = self.meta.lock();
        let inode = self.read_inode(dir_ino)?;
        if !inode.is_dir() {
            return Err(FsError::NotADirectory);
        }
        let dir_size = inode.size() as usize;
        let sb_block_size = self.block_size;
        let num_blocks = dir_size.div_ceil(sb_block_size);
        let header = core::mem::size_of::<Ext2DirEntry>();

        for b in 0..num_blocks {
            let disk = self.resolve_block(&inode, b as u64)?;
            if disk == 0 {
                continue;
            }
            let mut buf = alloc::vec![0u8; sb_block_size];
            self.read_block(disk, &mut buf)?;
            let mut pos = 0usize;
            let mut prev_pos: Option<usize> = None;
            while pos + header <= sb_block_size {
                let entry: Ext2DirEntry = unsafe {
                    core::ptr::read_unaligned(buf.as_ptr().add(pos) as *const Ext2DirEntry)
                };
                if entry.rec_len == 0 {
                    break;
                }
                if entry.inode != 0 && entry.name_len as usize == name.len() {
                    let name_start = pos + header;
                    if &buf[name_start..name_start + name.len()] == name {
                        let removed_ino = entry.inode;
                        match prev_pos {
                            Some(pp) => {
                                let prev_len = u16::from_le_bytes([buf[pp + 4], buf[pp + 5]]);
                                let merged = prev_len + entry.rec_len;
                                buf[pp + 4..pp + 6].copy_from_slice(&merged.to_le_bytes());
                            }
                            None => {
                                // first entry in the block: nothing before it to
                                // merge into; keep the hole.
                                buf[pos..pos + 4].copy_from_slice(&0u32.to_le_bytes());
                            }
                        }
                        self.write_fs_block(disk, &buf)?;
                        return Ok(removed_ino);
                    }
                }
                prev_pos = Some(pos);
                pos += entry.rec_len as usize;
            }
        }
        Err(FsError::NotFound)
    }

    /// empty apart from `.` and `..`, as rmdir needs.
    pub fn dir_is_empty(&self, dir_ino: u32) -> Result<bool, FsError> {
        for (ino, _, name) in self.read_dir_entries(dir_ino)? {
            if name.as_slice() == b"." || name.as_slice() == b".." {
                continue;
            }
            let _ = ino;
            return Ok(false);
        }
        Ok(true)
    }
}

/// serialize a dirent header in the on-disk little-endian layout.
fn entry_as_bytes(entry: &Ext2DirEntry) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[0..4].copy_from_slice(&entry.inode.to_le_bytes());
    out[4..6].copy_from_slice(&entry.rec_len.to_le_bytes());
    out[6] = entry.name_len;
    out[7] = entry.file_type;
    out
}
