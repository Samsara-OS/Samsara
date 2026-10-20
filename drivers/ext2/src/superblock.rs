// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! The in-memory ext2 superblock and every metadata operation: inode
//! read/write, fs-block I/O, indirect resolution, the block/inode allocators,
//! directory entry editing and truncate.
//!
//! Two layers of addressing live here and must never be confused:
//!
//!  * an **fs block** is the filesystem's allocation unit (`1024 << log`);
//!  * an **LBA** is the device's addressing unit (`device.block_size()`).
//!
//! Every device handoff converts explicitly; nothing assumes the two sizes
//! are equal.
//!
//! Serialization: one `Mutex` (`meta`) guards every read-modify-write of
//! allocator state — bitmaps, group descriptors, superblock counters and the
//! inode table — so two concurrent writers can never interleave an allocation
//! of the same block. Plain reads (file data through `resolve_block`) skip
//! the lock. Functions suffixed `_locked` require the caller to hold it.

#![allow(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use driver_common::{
    BlockDevice, DriverError, FsError, NodeKind, Vnode, VnodeRef, kerror, kinfo,
};

use crate::structs::*;

/// Map a driver error onto the closest VFS answer.
fn to_fs_error(e: DriverError) -> FsError {
    match e {
        DriverError::NotSupported => FsError::NotSupported,
        DriverError::NotFound => FsError::NotFound,
        DriverError::InvalidArgument => FsError::Invalid,
        DriverError::OutOfMemory => FsError::OutOfSpace,
        _ => FsError::IoError,
    }
}

/// Raw contents of one indirect pointer block, cached by fs block number.
/// Sized for sequential walks: a sequential file touches one L2 block plus
/// the L1 block under the current L2 slot, so a handful of slots absorb
/// entire megabytes of otherwise disk-bound resolution.
const PTR_CACHE_SLOTS: usize = 16;
type PtrCache = Vec<Option<(u64, Vec<u8>)>>;

/// The live filesystem: a validated device plus parsed superblock state.
pub struct Ext2Super {
    device: Arc<dyn BlockDevice>,
    /// Authoritative superblock copy (free counts mutate here).
    raw: Mutex<Ext2SuperBlock>,
    /// Block group descriptor table.
    bgdt: Mutex<Vec<Ext2BlockGroupDesc>>,
    /// Filesystem block size, bytes.
    pub block_size: usize,
    /// Inode size as declared.
    pub inode_size: usize,
    /// Per-group constants, from the superblock.
    pub inodes_per_group: u32,
    pub blocks_per_group: u32,
    pub group_count: u32,
    /// Guards all allocator mutation and inode-table writes.
    meta: Mutex<()>,
    device_block_size: u64,
    /// Indirect pointer block cache. Every cache line lives here; entries
    /// are evicted round-robin and updated in place by pointer writes.
    ptr_cache: Mutex<(PtrCache, u64)>,
    /// Entries this filesystem holds only in memory, keyed by parent inode.
    ///
    /// `bind(2)` of a UNIX socket attaches an in-memory endpoint vnode to a
    /// directory. The entry cannot go on disk -- it does not name an ext2
    /// inode -- and cannot live on the directory vnode either, because a
    /// lookup constructs a fresh vnode object each time and the name would
    /// evaporate between the bind and the peer's connect. This list is the
    /// one object that lives as long as the mount, so the entry lives as
    /// long as the socket does: POSIX says the name lasts until the socket
    /// is closed or unlinked, and the mount being unmounted is the socket's
    /// lifetime ending anyway.
    linked: Mutex<Vec<(u32, String, VnodeRef)>>,
}

impl Ext2Super {
    /// Probe `device` for an ext2 filesystem and parse it.
    pub fn read(device: Arc<dyn BlockDevice>) -> Result<Arc<Self>, FsError> {
        let device_block_size = device.block_size() as u64;
        if device_block_size == 0 {
            return Err(FsError::Invalid);
        }

        // The superblock sits at byte 1024. Read from LBA 0 enough bytes to
        // cover it, whatever the device's LBA size is.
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
            return Err(FsError::NotFound);
        }

        // Refuse filesystems this driver would misparse. A wrong mount fails
        // here, loudly, instead of corrupting later.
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

        // Geometry must be self-consistent or every block number derived
        // below is fiction; the zero checks double as division guards.
        let group_count = raw.block_group_count();
        if group_count == 0 || raw.s_blocks_per_group == 0 || raw.s_inodes_per_group == 0 {
            kerror!("ext2: degenerate geometry, refusing to mount");
            return Err(FsError::Invalid);
        }
        let inode_size = raw.inode_size();
        if !(128..=4096).contains(&inode_size) {
            return Err(FsError::Invalid);
        }

        // Block group descriptor table, behind the first data block (fs
        // block 1, or block 1 at 1 KiB where fs block 0 is only half used).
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

        // Every group descriptor must name blocks that exist; a truncated
        // or hostile descriptor table would otherwise hand out block numbers
        // outside the media and the writes would land wherever.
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

    /// The vnode attached to `parent` under `name`, if one is.
    pub fn linked_lookup(&self, parent: u32, name: &str) -> Option<VnodeRef> {
        self.linked
            .lock()
            .iter()
            .find(|(p, n, _)| *p == parent && n == name)
            .map(|(_, _, node)| Arc::clone(node))
    }

    /// Whether any attached entry survives under `parent`.
    pub fn linked_any(&self, parent: u32) -> bool {
        self.linked.lock().iter().any(|(p, _, _)| *p == parent)
    }

    /// Attach `node` under `parent` as `name`, refusing a name the disk or
    /// the list already holds: a socket appears at a path once, and a caller
    /// re-taking a stale name goes through unlink or `SO_REUSEADDR`, not
    /// through a silent overwrite.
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

    /// Drop the attached entry under `parent` at `name`, if one is there.
    /// Unlinking a socket vnode unbinds it: the VFS reports the name gone and
    /// the endpoint loses its last address, which is the POSIX behaviour for
    /// unlinking a bound socket.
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

    /// The entries attached under `parent`, in attach order. `add_dir_entry`
    /// already wrote its names before this was consulted for the same
    /// directory, so no de-duplication with the disk list is needed: an
    /// attach over an occupied name was refused before it got here.
    pub fn linked_list(&self, parent: u32) -> Vec<(String, VnodeRef)> {
        self.linked
            .lock()
            .iter()
            .filter(|(p, _, _)| *p == parent)
            .map(|(_, n, node)| (n.clone(), Arc::clone(node)))
            .collect()
    }

    /// The backing device.
    pub fn device(&self) -> &Arc<dyn BlockDevice> {
        &self.device
    }

    // ---- fs block level ----------------------------------------------------

    /// Read one fs block into `buf` (at least `block_size` bytes).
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

    /// Read `count` consecutively-numbered fs blocks into `buf`. Callers
    /// establish physical consecutiveness first: this is for runs a resolve
    /// walk proved contiguous, and turns N sequential block reads into one
    /// large transfer. Requires `count * block_size <= buf.len()`.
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

    /// Write one fs block from `buf` (`buf` may be longer; only the block is
    /// written).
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

    /// Zero one freshly allocated fs block.
    fn zero_block(&self, block: u64) -> Result<(), FsError> {
        self.write_fs_block(block, &alloc::vec![0u8; self.block_size])
    }

    // ---- inode table -------------------------------------------------------

    /// Locate an inode: (LBA, offset within that LBA).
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

    /// Read one raw inode off the media.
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

    /// Read-modify-write the LBAs containing one inode. Assumes `meta` held.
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

    /// Update permission/ownership/timestamps of one inode on behalf of the
    /// VFS. Takes `meta` itself.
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

    // ---- indirect trees ----------------------------------------------------

    /// Read a single u32 pointer out of an indirect block.
    /// Read one u32 pointer out of an indirect block. Pointer blocks are
    /// cached whole: a sequential walk re-reads the same L1 (and, for doubly
    /// indirect spans, L2) block once per data block if it always went to
    /// disk, which at transfer speeds turns megabyte reads into minutes.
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

    /// Write a single u32 pointer into an indirect block. The cached copy of
    /// the pointer block, if resident, is rewritten too: a cache that a
    /// writer forgets hands out stale disk mappings to every later read.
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

    /// Resolve a logical file block to its physical fs block; 0 = sparse.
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

    /// Allocate one fs block, scanning at and after `preferred_group`.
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
                        // Found a free block: mark it, write the bitmap back,
                        // then drop the group and superblock counters — in
                        // that order, so an interrupted sequence over-reserves
                        // rather than over-frees.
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

    /// Free one fs block in its bitmap and counters.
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
            // Freeing a block the bitmap says is free: on-media corruption,
            // not a bug in this call. Refuse and keep everything else intact.
            kerror!("ext2: double free of block {}", block);
            return Err(FsError::IoError);
        }
        bitmap[byte_idx] &= !(1 << bit);
        self.write_fs_block(bitmap_block, &bitmap)?;

        bgdt[group].bg_free_blocks_count += 1;
        self.raw.lock().s_free_blocks_count += 1;
        Ok(())
    }

    /// Allocate one inode, scanning at and after `preferred_group`.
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

    /// Free one inode in its bitmap and counters.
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

    /// Free a subtree of indirect blocks at `level` (0 = data block). Returns
    /// the number of parents consumed, for `i_blocks` bookkeeping.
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

    /// Free every data block of one inode plus the indirect trees, zero the
    /// tree slots, but keep the inode itself allocated (links intact): the
    /// entry-clearing caller decides its final disposition. Assumes `meta`
    /// held.
    fn free_inode_data_locked(&self, ino: u32, inode: &mut Ext2Inode) -> Result<(), FsError> {
        let was_dir = inode.is_dir();
        let sectors_per_block = (self.block_size / 512) as u32;

        // Fast symlinks keep their target inline in `i_block` and own no
        // data blocks; clearing their pointers would destroy the target.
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

    /// Truncate a file to zero: free its trees, zero its fields, keep the
    /// inode and link count. Public wrapper that takes `meta`.
    pub fn truncate_to_zero(&self, ino: u32) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        let mut inode = self.read_inode(ino)?;
        if inode.is_dir() {
            return Err(FsError::IsADirectory);
        }
        self.free_inode_data_locked(ino, &mut inode)
    }

    /// Allocate a data fs block for inode `ino` at logical index `logical`,
    /// growing the indirect tree as needed and writing everything back.
    /// On failure the allocation of this call is rolled back exactly (the
    /// `fresh` list), leaving pre-existing data untouched.
    pub fn alloc_block_for_inode(&self, ino: u32, logical: u64) -> Result<(Ext2Inode, u64), FsError> {
        let mut inode = self.read_inode(ino)?;
        let block = self.grow_inode_locked(ino, &mut inode, logical)?;
        Ok((inode, block))
    }

    /// The executor behind [`Self::grow_inode`]; takes `meta` itself and
    /// accepts a caller-provided inode so directory growth (which must also
    /// update the size) can run under one lock.
    pub fn grow_inode_locked(
        &self,
        ino: u32,
        inode: &mut Ext2Inode,
        logical: u64,
    ) -> Result<u64, FsError> {
        let _guard = self.meta.lock();
        self.grow_inode_nolock(ino, inode, logical)
    }

    /// Grow `inode` by mapping `logical` to a fresh, zeroed fs block. The
    /// caller holds `meta`.
    fn grow_inode_nolock(
        &self,
        ino: u32,
        inode: &mut Ext2Inode,
        logical: u64,
    ) -> Result<u64, FsError> {
        let preferred_group = (ino - 1) / self.inodes_per_group;
        let new_block = self.alloc_block_locked(preferred_group)?;

        // Zero the new data block before anything points at it: a reader
        // walking the tree concurrently must never see stale media data.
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
                // Roll back every block this allocation created: the tree
                // grew into fresh blocks only, so freeing exactly the ones
                // recorded here cannot touch pre-existing data.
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

    /// Wire `new_block` into `inode`'s tree at `logical`. The top indirect
    /// block is allocated here if missing; deeper levels recurse. Returns the
    /// `i_blocks` increment (data block plus any new indirect blocks) and
    /// records every newly allocated block in `fresh` for rollback.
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

    /// Descend one indirect level, allocating child trees as needed, until
    /// level 1 writes the direct pointer. Newly allocated blocks go into
    /// `fresh` so a failure anywhere below can unwind them exactly.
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
            // One level above data: this entry points straight at the block.
            self.write_block_ptr(*slot as u64, offset as usize, new_block)?;
            return Ok(0);
        }
        let ptrs = (self.block_size / 4) as u64;
        // Data blocks each child subtree of this level covers.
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

    /// Write inode updates of every field through, under `meta`.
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

    /// Allocate an inode of type `mode_type` (`S_IF*` bits) with permission
    /// bits `perm`, owner `uid`/`gid`, and `links` links. Zeroed data tree;
    /// nothing else. Time fields stay zero: the driver has no wall clock, and
    /// a fabricated one would lie worse than an honest zero.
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

    /// The body of `create_inode` without its own lock acquisition, for
    /// callers already inside `meta`.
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

    /// Drop one link of `ino`, freeing the inode and its data only when the
    /// count reaches zero. Called after the directory entry is gone.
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

    /// Raise the link count of `ino` by one: the `link(2)` step that runs
    /// before the new directory entry is written, so an entry that names an
    /// inode with one link can never dangle.
    pub fn link_inode(&self, ino: u32) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        let mut inode = self.read_inode(ino)?;
        if inode.i_links_count == 0 {
            return Err(FsError::NotFound);
        }
        inode.i_links_count = inode.i_links_count.saturating_add(1);
        self.write_inode_locked(ino, &inode)
    }

    /// Reduce the parent's link count when a child directory disappears (its
    /// `..` pointed back here).
    pub fn drop_dir_link(&self, parent_ino: u32) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        let mut inode = self.read_inode(parent_ino)?;
        if inode.is_dir() && inode.i_links_count > 0 {
            inode.i_links_count -= 1;
            self.write_inode_locked(parent_ino, &inode)?;
        }
        Ok(())
    }

    /// Raise the parent's link count when a child directory appears (its
    /// `..` will point back here): the mirror of [`drop_dir_link`].
    pub fn bump_dir_link(&self, parent_ino: u32) -> Result<(), FsError> {
        let _guard = self.meta.lock();
        let mut inode = self.read_inode(parent_ino)?;
        if inode.is_dir() {
            inode.i_links_count = inode.i_links_count.saturating_add(1);
            self.write_inode_locked(parent_ino, &inode)?;
        }
        Ok(())
    }

    /// Serialize one fast symlink: target bytes stored inline in `i_block`,
    /// no data blocks.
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
        // The target rides where block pointers would; i_size carries its
        // length, and i_blocks == 0 marks it fast.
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

    /// Read every (inode, file_type, name) triple of one directory, skipping
    /// dead entries (`inode == 0` holes) instead of stopping on them — a
    /// deleted entry in place is legal media state, not end of data.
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
                // A zero rec_len is a corrupted directory — an infinite loop
                // here would be worse than a wrong answer; stop.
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

    /// Append `(child_ino, file_type, name)` to directory `dir_ino`, reusing
    /// slack space in existing entries or growing the directory by one block.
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

        // Scan existing blocks for a hole big enough.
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
                        // Shrink the live entry and fit the new one after it.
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
                        // A dead entry's whole rec_len is free space.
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

        // No space anywhere: grow the directory by one block.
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

        // The directory grew: size is now whole blocks.
        let new_lba_size = (new_logical + 1) * sb_block_size as u64;
        dir_inode.i_size = new_lba_size as u32;
        if dir_inode.i_mode & S_IFMT == S_IFREG {
            dir_inode.i_dir_acl = (new_lba_size >> 32) as u32;
        }
        self.write_inode_locked(dir_ino, &dir_inode)?;
        Ok(())
    }

    /// Directory-entry remove: merge the victim's rec_len into the previous
    /// entry, or (block-first entry) clear its inode, leaving it as a hole.
    /// Returns the removed inode number.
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
                                // Block-first entry: the merge target would be
                                // a previous block's business; keep the hole.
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

    /// A directory's emptiness as the rmdir caller needs it: the `.` and
    /// `..` names are structural and never counted.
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

/// Serialize a directory entry's header to bytes portable with the layout
/// the `#[repr(C)]` struct read_unaligned loads produce: u32 inode, u16
/// rec_len, u8 name_len, u8 file_type.
fn entry_as_bytes(entry: &Ext2DirEntry) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[0..4].copy_from_slice(&entry.inode.to_le_bytes());
    out[4..6].copy_from_slice(&entry.rec_len.to_le_bytes());
    out[6] = entry.name_len;
    out[7] = entry.file_type;
    out
}
