// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! VFS vnodes over ext2.
//!
//! Three node types cover the filesystem: directories (lookup, list,
//! create/remove children, symlinks), regular files (byte-exact read/write,
//! truncate-to-zero, metadata changes), and symlinks (targets live in the
//! fast area or in one data block). Every on-disk manipulation goes through
//! `Ext2Super`; these types hold identities and translate vfs questions into
//! metadata operations.

#![allow(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use driver_common::{FsError, NodeKind, Vnode, VnodeRef};

use crate::superblock::Ext2Super;
use crate::structs::*;

/// Build the right vnode flavour for one on-disk inode.
pub fn node_for(sb: &Arc<Ext2Super>, ino: u32) -> Result<VnodeRef, FsError> {
    let inode = sb.read_inode(ino)?;
    match inode.i_mode & S_IFMT {
        S_IFDIR => Ok(Arc::new(DirVnode { sb: Arc::clone(sb), ino }) as VnodeRef),
        S_IFREG => Ok(Arc::new(FileVnode { sb: Arc::clone(sb), ino }) as VnodeRef),
        S_IFLNK => Ok(Arc::new(SymlinkVnode { sb: Arc::clone(sb), ino }) as VnodeRef),
        _ => Err(FsError::NotSupported),
    }
}

// ---------------------------------------------------------------------------
// directory
// ---------------------------------------------------------------------------

pub struct DirVnode {
    sb: Arc<Ext2Super>,
    ino: u32,
}

impl DirVnode {
    fn kind_of(&self, ino: u32, file_type: u8) -> Result<NodeKind, FsError> {
        // The dirent carries the type only when the filesystem declares the
        // FILETYPE feature; fall back to the inode either way.
        match file_type {
            EXT2_FT_REG_FILE => return Ok(NodeKind::File),
            EXT2_FT_DIR => return Ok(NodeKind::Dir),
            EXT2_FT_SYMLINK => return Ok(NodeKind::Symlink),
            _ => {}
        }
        let inode = self.sb.read_inode(ino)?;
        match inode.i_mode & S_IFMT {
            S_IFDIR => Ok(NodeKind::Dir),
            S_IFREG => Ok(NodeKind::File),
            S_IFLNK => Ok(NodeKind::Symlink),
            S_IFCHR | S_IFBLK => Ok(NodeKind::CharDevice),
            _ => Ok(NodeKind::File),
        }
    }

    /// A regular file child, from allocation to directory entry, rolled back
    /// on any failure.
    fn create_file_child(
        &self,
        name: &str,
        uid: u32,
        gid: u32,
        mode: u32,
    ) -> Result<VnodeRef, FsError> {
        let (ino, _inode) =
            self.sb.create_inode(S_IFREG, mode, uid, gid, 1)?;
        match self.sb.add_dir_entry(self.ino, ino, EXT2_FT_REG_FILE, name.as_bytes()) {
            Ok(()) => crate::fs::node_for(&self.sb, ino),
            Err(e) => {
                // The entry never landed; the inode is a leak waiting to
                // be discovered by fsck in every other outcome.
                let _ = self.sb.unlink_inode(ino);
                Err(e)
            }
        }
    }

    /// A directory child: inode, first block carrying `.`/`..`, back link
    /// bookkeeping on the parent, entry, and own vnode.
    fn create_dir_child(
        &self,
        name: &str,
        uid: u32,
        gid: u32,
        mode: u32,
    ) -> Result<VnodeRef, FsError> {
        let (ino, mut inode) = self.sb.create_inode(S_IFDIR, mode, uid, gid, 2)?;
        let result = (|| -> Result<(), FsError> {
            // Dot and dotdot: two entries in the fresh block. Dot's rec_len
            // is 12 (the canonical minimum), dotdot takes the rest.
            let block = self.sb.grow_inode_locked(ino, &mut inode, 0)?;
            let mut buf = alloc::vec![0u8; self.sb.block_size];
            let dotdot_rec = self.sb.block_size as u16 - 12;
            let dot = Ext2DirEntry { inode: ino, rec_len: 12, name_len: 1, file_type: EXT2_FT_DIR };
            buf[0..8].copy_from_slice(&entry_as_bytes(&dot));
            buf[8] = b'.';
            let dotdot = Ext2DirEntry { inode: self.ino, rec_len: dotdot_rec, name_len: 2, file_type: EXT2_FT_DIR };
            buf[12..20].copy_from_slice(&entry_as_bytes(&dotdot));
            buf[20] = b'.';
            buf[21] = b'.';
            self.sb.write_fs_block(block, &buf)?;

            let new_size = self.sb.block_size as u64;
            inode.i_size = new_size as u32;
            if inode.i_mode & S_IFMT == S_IFREG {
                inode.i_dir_acl = (new_size >> 32) as u32;
            }
            self.sb.write_inode_full(ino, &inode)?;

            self.sb.add_dir_entry(self.ino, ino, EXT2_FT_DIR, name.as_bytes())?;
            // The child's `..` points back here; the parent's link count must
            // say that, or the tree's link model drifts until unlinking.
            self.sb.bump_dir_link(self.ino)?;
            Ok(())
        })();
        match result {
            Ok(()) => crate::fs::node_for(&self.sb, ino),
            Err(e) => {
                let _ = self.sb.unlink_inode(ino);
                Err(e)
            }
        }
    }
}

fn entry_as_bytes(entry: &Ext2DirEntry) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[0..4].copy_from_slice(&entry.inode.to_le_bytes());
    out[4..6].copy_from_slice(&entry.rec_len.to_le_bytes());
    out[6] = entry.name_len;
    out[7] = entry.file_type;
    out
}

// Every `disk_identity` calls this for the filesystem half of the tuple. The
// superblock's address is stable for as long as any vnode of the filesystem
// exists (each holds the [`Arc`]), which is exactly how long the identity can
// be asked about.
fn fs_tag(sb: &Arc<Ext2Super>) -> u64 {
    core::ptr::from_ref(sb.as_ref()) as u64
}

impl Vnode for DirVnode {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        for (ino, _ft, ename) in self.sb.read_dir_entries(self.ino)? {
            if ename == name.as_bytes() {
                return crate::fs::node_for(&self.sb, ino);
            }
        }
        Err(FsError::NotFound)
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        let mut out = Vec::new();
        for (ino, ft, ename) in self.sb.read_dir_entries(self.ino)? {
            // Dot and dotdot are structural; the VFS has its own model for
            // them and repeating them here shows every listing twice.
            if ename == b"." || ename == b".." {
                continue;
            }
            let kind = self.kind_of(ino, ft)?;
            out.push((String::from_utf8_lossy(&ename).into_owned(), kind));
        }
        Ok(out)
    }

    fn create_child(
        &self,
        name: &str,
        kind: NodeKind,
        uid: u32,
        gid: u32,
        mode: u32,
    ) -> Result<VnodeRef, FsError> {
        if name.is_empty() || name.len() > 255 {
            return Err(FsError::Invalid);
        }
        if name.as_bytes() == b"." || name.as_bytes() == b".." {
            return Err(FsError::Exists);
        }
        // A duplicate name must fail, never overwrite: create-or-clobber is
        // exactly how hard links get severed out from under their owners.
        if self.lookup(name).is_ok() {
            return Err(FsError::Exists);
        }
        match kind {
            NodeKind::File => self.create_file_child(name, uid, gid, mode),
            NodeKind::Dir => self.create_dir_child(name, uid, gid, mode),
            _ => Err(FsError::NotSupported),
        }
    }

    fn remove_child(&self, name: &str) -> Result<(), FsError> {
        // Find the child by name first; the kind decides the semantics.
        let mut child_ino: u32 = 0;
        for (ino, _ft, ename) in self.sb.read_dir_entries(self.ino)? {
            if ename == name.as_bytes() {
                child_ino = ino;
                break;
            }
        }
        if child_ino == 0 {
            return Err(FsError::NotFound);
        }
        let inode = self.sb.read_inode(child_ino)?;
        let child_kind = if inode.is_dir() {
            NodeKind::Dir
        } else {
            NodeKind::File
        };

        if child_kind == NodeKind::Dir {
            if !self.sb.dir_is_empty(child_ino)? {
                // Linux-compatible ENOTEMPTY: the name was fine and the
                // object exists, so neither EINVAL nor EEXIST can explain
                // why a directory that looks removable will not go.
                return Err(FsError::DirectoryNotEmpty);
            }
        }

        self.sb.remove_dir_entry(self.ino, name.as_bytes())?;
        if let Err(e) = self.sb.unlink_inode(child_ino) {
            // The entry is gone but the inode could not be released. The
            // name-space change already happened; report the follow-up error.
            return Err(e);
        }
        if child_kind == NodeKind::Dir {
            // The child's `..` was pointing here and is now gone.
            self.sb.drop_dir_link(self.ino)?;
        }
        Ok(())
    }

    fn create_symlink(
        &self,
        name: &str,
        target: &str,
        uid: u32,
        gid: u32,
        _mode: u32,
    ) -> Result<VnodeRef, FsError> {
        if name.is_empty() || name.len() > 255 {
            return Err(FsError::Invalid);
        }
        if self.lookup(name).is_ok() {
            return Err(FsError::Exists);
        }
        if target.is_empty() {
            return Err(FsError::Invalid);
        }

        let result: Result<u32, FsError> = if target.len() <= 60 {
            self.sb.create_fast_symlink_inode(target.as_bytes(), uid, gid).map(|(ino, _)| ino)
        } else {
            // Slow symlink: target lives in one data block, length in i_size.
            if target.len() > self.sb.block_size {
                return Err(FsError::Invalid);
            }
            let (ino, mut inode) = self.sb.create_inode(S_IFLNK, 0o777, uid, gid, 1)?;
            let grew = self.sb.grow_inode_locked(ino, &mut inode, 0);
            match grew {
                Ok(block) => {
                    let mut buf = alloc::vec![0u8; self.sb.block_size];
                    buf[..target.len()].copy_from_slice(target.as_bytes());
                    match self.sb.write_fs_block(block, &buf) {
                        Ok(()) => {
                            inode.i_size = target.len() as u32;
                            match self.sb.write_inode_full(ino, &inode) {
                                Ok(()) => Ok(ino),
                                Err(e) => Err(e),
                            }
                        }
                        Err(e) => Err(e),
                    }
                }
                Err(e) => Err(e),
            }
        };

        match result {
            Ok(ino) => match self.sb.add_dir_entry(self.ino, ino, EXT2_FT_SYMLINK, name.as_bytes())
            {
                Ok(()) => crate::fs::node_for(&self.sb, ino),
                Err(e) => {
                    let _ = self.sb.unlink_inode(ino);
                    Err(e)
                }
            },
            Err(e) => Err(e),
        }
    }

    // Directory metadata rides on the trait: the resolver's search-permission
    // check and every mkdir/unlink grant read these off the vnode, and a
    // directory falling back to the trait's "no metadata" zeros would fail
    // both for root, whose search still needs some x-bit set, and for anyone
    // else, whose class bits are all zero.
    fn mode(&self) -> u32 {
        self.sb
            .read_inode(self.ino)
            .map(|i| (i.i_mode & 0o7777) as u32)
            .unwrap_or(0)
    }

    fn uid(&self) -> u32 {
        self.sb.read_inode(self.ino).map(|i| i.uid()).unwrap_or(0)
    }

    fn gid(&self) -> u32 {
        self.sb.read_inode(self.ino).map(|i| i.gid()).unwrap_or(0)
    }

    /// A hard link: bump the child's link count, then add the entry. Only a
    /// node that identifies itself as belonging to *this* filesystem is
    /// accepted -- the identity carries the superblock's address, so an
    /// `attach_child` of a foreign (or ramfs-seeded) vnode is refused rather
    /// than written down as a number that names some other file on this
    /// storage.
    fn attach_child(&self, name: &str, node: VnodeRef) -> Result<(), FsError> {
        let (tag, ino, ft) = match node.disk_identity() {
            Some(id) => id,
            None => return Err(FsError::NotSupported),
        };
        if tag != fs_tag(&self.sb) {
            return Err(FsError::NotSupported);
        }
        let ino = ino as u32;
        self.sb.link_inode(ino)?;
        match self
            .sb
            .add_dir_entry(self.ino, ino, ft as u8, name.as_bytes())
        {
            Ok(()) => Ok(()),
            Err(e) => {
                // The count was raised but the entry did not land; put the
                // count back so the inode is not pinned by a link that does
                // not exist. `unlink_inode` only decrements above one link,
                // which is exactly the band this rollback lives in.
                let _ = self.sb.unlink_inode(ino);
                Err(e)
            }
        }
    }

    fn disk_identity(&self) -> Option<(u64, u64, u32)> {
        Some((fs_tag(&self.sb), self.ino as u64, EXT2_FT_DIR as u32))
    }
}

// ---------------------------------------------------------------------------
// regular file
// ---------------------------------------------------------------------------

pub struct FileVnode {
    sb: Arc<Ext2Super>,
    ino: u32,
}

impl FileVnode {
    fn raw(&self) -> Result<Ext2Inode, FsError> {
        self.sb.read_inode(self.ino)
    }
}

impl Vnode for FileVnode {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn mode(&self) -> u32 {
        self.raw().map(|i| (i.i_mode & 0o7777) as u32).unwrap_or(0)
    }

    fn uid(&self) -> u32 {
        self.raw().map(|i| i.uid()).unwrap_or(0)
    }

    fn gid(&self) -> u32 {
        self.raw().map(|i| i.gid()).unwrap_or(0)
    }

    fn size_hint(&self) -> u64 {
        self.raw().map(|i| i.size()).unwrap_or(0)
    }

    /// A regular file relocates freely: stdio asks this to choose its
    /// buffering, and a file that answers unseekable quietly turns every
    /// `fseek` into `ESPIPE`.
    fn is_seekable(&self) -> bool {
        true
    }

    fn file_size(&self) -> u64 {
        self.raw().map(|i| i.size() as u64).unwrap_or(0)
    }

    fn disk_identity(&self) -> Option<(u64, u64, u32)> {
        Some((fs_tag(&self.sb), self.ino as u64, EXT2_FT_REG_FILE as u32))
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let inode = self.raw()?;
        let file_size = inode.size();
        if offset >= file_size || buf.is_empty() {
            return Ok(0);
        }
        let want = (file_size - offset).min(buf.len() as u64) as usize;

        // TEMP: step-trace for the boot-thread read wedge; remove with the fix.
        driver_common::kdebug!(
            "ext2: rdbg enter ino {} off {} want {} size {}",
            self.ino,
            offset,
            want,
            file_size
        );
        // Fetching one fs block per transfer made megabyte reads I/O-latency
        // bound: resolve_block already knows which on-disk blocks are
        // consecutive, so accumulate that proof and read the whole run in a
        // single transfer.
        const RUN_BLOCKS: usize = 128;
        let bs = self.sb.block_size;
        let mut done = 0;
        while done < want {
            let abs = offset + done as u64;
            let logical = abs / bs as u64;
            let within = ((abs % bs as u64) as usize);
            // Bytes available in fs-block-carry: the inode's own end cap.
            let chunk = (want - done)
                .min(bs - within)
                .min((file_size - abs) as usize);
            let disk0 = self.sb.resolve_block(&inode, logical)?;
            if disk0 == 0 {
                buf[done..done + chunk].fill(0);
                done += chunk;
                continue;
            }
            // A chunk that starts a whole block can extend across block
            // boundaries; earlier chunks (buffer/carry split) read singly.
            if within == 0 {
                let cap = RUN_BLOCKS
                    .min((want - done) / bs)
                    .min(((file_size - abs) / bs as u64) as usize);
                let mut run = 1usize;
                while run < cap {
                    match self.sb.resolve_block(&inode, logical + run as u64)? {
                        0 => break,
                        d if d == disk0 + run as u64 => run += 1,
                        _ => break,
                    }
                }
                if run > 1 {
                    let bytes = run * bs;
                    let mut all = alloc::vec![0u8; bytes];
                    self.sb.read_block_run(disk0, run, &mut all)?;
                    // TEMP: one line per completed run; the last printed
                    // logical block pins where the read stops.
                    driver_common::kdebug!(
                        "ext2: rdbg ino {} done {} logical {} disk {} run {}",
                        self.ino,
                        done,
                        logical,
                        disk0,
                        run
                    );
                    buf[done..done + bytes].copy_from_slice(&all);
                    done += bytes;
                    continue;
                }
            }
            let mut scratch = alloc::vec![0u8; bs];
            self.sb.read_block(disk0, &mut scratch)?;
            buf[done..done + chunk].copy_from_slice(&scratch[within..within + chunk]);
            // TEMP: one line per completed fs block; the last printed
            // logical block pins where the read stops.
            driver_common::kdebug!("ext2: rdbg ino {} done {} logical {} disk {}", self.ino, done, logical, disk0);
            done += chunk;
        }
        Ok(done)
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        if buf.is_empty() {
            return Ok(0);
        }
        // TEMP: step-trace for the write EINVAL chase; remove with the fix.
        fn step<T>(label: &str, ino: u32, r: Result<T, FsError>) -> Result<T, FsError> {
            match r {
                Ok(v) => Ok(v),
                Err(e) => {
                    driver_common::kdebug!("ext2: write_dbg ino {} step {} err {:?}", ino, label, e);
                    Err(e)
                }
            }
        }
        // End offset arithmetic with an explicit ceiling: a u64 wrap here
        // would otherwise pretend a write past infinity must succeed.
        let end = offset
            .checked_add(buf.len() as u64)
            .ok_or(FsError::Invalid)?;

        let bs = self.sb.block_size;
        let mut done = 0;
        while done < buf.len() {
            let logical = (offset + done as u64) / bs as u64;
            let within = ((offset + done as u64) % bs as u64) as usize;
            let chunk = (buf.len() - done).min(bs - within);
            driver_common::kdebug!(
                "ext2: write_dbg ino {} logical {} within {} chunk {}",
                self.ino,
                logical,
                within,
                chunk
            );

            // Per-block re-read: an allocation in an earlier iteration moved
            // the on-disk tree, and a stale copy would clobber it.
            let mut inode = step("read_inode", self.ino, self.sb.read_inode(self.ino))?;
            let disk = step("resolve", self.ino, self.sb.resolve_block(&inode, logical))?;
            let disk = if disk == 0 {
                let (_updated, blk) =
                    step("alloc", self.ino, self.sb.alloc_block_for_inode(self.ino, logical))?;
                blk
            } else {
                disk
            };

            if chunk == bs && within == 0 {
                if let Err(e) = self.sb.write_fs_block(disk, &buf[done..done + chunk]) {
                    driver_common::kdebug!(
                        "ext2: write_full ino {} disk {} lba {} len {} err {:?}",
                        self.ino,
                        disk,
                        disk * self.sb.block_size as u64 / 512,
                        chunk,
                        e
                    );
                    return Err(e);
                }
            } else {
                // Write straddling a block edge: read-modify-write. A single
                // short write through to the media would slash whatever the
                // rest of that block holds.
                let mut scratch = alloc::vec![0u8; bs];
                step("rmw_read", self.ino, self.sb.read_block(disk, &mut scratch))?;
                scratch[within..within + chunk].copy_from_slice(&buf[done..done + chunk]);
                step(
                    "rmw_write",
                    self.ino,
                    self.sb.write_fs_block(disk, &scratch),
                )?;
            }
            done += chunk;
        }

        // Grown writes must be advertised by the inode, or a later reader
        // stops at the old size and sees nothing.
        let inode = step("grow_read_inode", self.ino, self.sb.read_inode(self.ino))?;
        if end > inode.size() {
            let mut inode = inode;
            inode.i_size = end as u32;
            if inode.i_mode & S_IFMT == S_IFREG {
                inode.i_dir_acl = (end >> 32) as u32;
            }
            step(
                "grow_write_inode",
                self.ino,
                self.sb.write_inode_full(self.ino, &inode),
            )?;
        }
        Ok(buf.len())
    }

    fn truncate(&self) -> Result<(), FsError> {
        // Zero length: free the whole tree, keep the inode and its links.
        self.sb.truncate_to_zero(self.ino)
    }

    fn set_mode(&self, mode: u32) -> Result<(), FsError> {
        self.sb.write_inode_metadata(self.ino, Some(mode), None, None)
    }

    fn set_owner(&self, uid: u32, gid: u32) -> Result<(), FsError> {
        self.sb.write_inode_metadata(self.ino, None, Some(uid), Some(gid))
    }
}

// ---------------------------------------------------------------------------
// symlink
// ---------------------------------------------------------------------------

pub struct SymlinkVnode {
    sb: Arc<Ext2Super>,
    ino: u32,
}

impl Vnode for SymlinkVnode {
    fn kind(&self) -> NodeKind {
        NodeKind::Symlink
    }

    fn disk_identity(&self) -> Option<(u64, u64, u32)> {
        Some((fs_tag(&self.sb), self.ino as u64, EXT2_FT_SYMLINK as u32))
    }

    fn symlink_target(&self) -> Option<String> {
        let inode = self.sb.read_inode(self.ino).ok()?;
        if inode.is_fast_symlink() {
            return Some(String::from_utf8_lossy(inode.fast_symlink_target()).into_owned());
        }
        // Slow: the target sits in block 0, length i_size, null-free. A
        // missing block is a broken link, not a readable empty one.
        let size = (inode.size() as usize).min(self.sb.block_size);
        if size == 0 {
            return Some(String::new());
        }
        let disk = self.sb.resolve_block(&inode, 0).ok()?;
        if disk == 0 {
            return None;
        }
        let mut buf = alloc::vec![0u8; self.sb.block_size];
        self.sb.read_block(disk, &mut buf).ok()?;
        Some(String::from_utf8_lossy(&buf[..size]).into_owned())
    }

    fn mode(&self) -> u32 {
        self.sb
            .read_inode(self.ino)
            .map(|i| (i.i_mode & 0o7777) as u32)
            .unwrap_or(0)
    }

    fn uid(&self) -> u32 {
        self.sb.read_inode(self.ino).map(|i| i.uid()).unwrap_or(0)
    }

    fn gid(&self) -> u32 {
        self.sb.read_inode(self.ino).map(|i| i.gid()).unwrap_or(0)
    }
}
