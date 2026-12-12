// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! vfs vnodes over ext2.

#![allow(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use driver_common::{FsError, NodeKind, Vnode, VnodeRef};

use crate::superblock::Ext2Super;
use crate::structs::*;

pub fn node_for(sb: &Arc<Ext2Super>, ino: u32) -> Result<VnodeRef, FsError> {
    let inode = sb.read_inode(ino)?;
    match inode.i_mode & S_IFMT {
        S_IFDIR => Ok(Arc::new(DirVnode { sb: Arc::clone(sb), ino }) as VnodeRef),
        S_IFREG => Ok(Arc::new(FileVnode { sb: Arc::clone(sb), ino }) as VnodeRef),
        S_IFLNK => Ok(Arc::new(SymlinkVnode { sb: Arc::clone(sb), ino }) as VnodeRef),
        _ => Err(FsError::NotSupported),
    }
}

// directory

pub struct DirVnode {
    sb: Arc<Ext2Super>,
    ino: u32,
}

impl DirVnode {
    fn kind_of(&self, ino: u32, file_type: u8) -> Result<NodeKind, FsError> {
        // dirent carries the type only with the filetype feature; fall back to the inode.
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
                // the entry never landed; free the inode instead of leaking it.
                let _ = self.sb.unlink_inode(ino);
                Err(e)
            }
        }
    }

    fn create_dir_child(
        &self,
        name: &str,
        uid: u32,
        gid: u32,
        mode: u32,
    ) -> Result<VnodeRef, FsError> {
        let (ino, mut inode) = self.sb.create_inode(S_IFDIR, mode, uid, gid, 2)?;
        let result = (|| -> Result<(), FsError> {
            // dot and dotdot fill the fresh block: dot takes the minimum
            // 12 bytes, dotdot the rest.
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
            // the child's `..` points here; the parent's link count must match.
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

// every `disk_identity` calls this for the filesystem half of the tuple.
fn fs_tag(sb: &Arc<Ext2Super>) -> u64 {
    core::ptr::from_ref(sb.as_ref()) as u64
}

fn node_mtime(sb: &Arc<Ext2Super>, ino: u32) -> Option<(i64, u32)> {
    sb.read_inode(ino)
        .ok()
        .map(|inode| (inode.i_mtime as i64, 0))
}

fn set_node_times(
    sb: &Arc<Ext2Super>,
    ino: u32,
    atime: Option<(i64, u32)>,
    mtime: Option<(i64, u32)>,
) -> Result<(), FsError> {
    sb.write_inode_times(ino, atime, mtime)
}

impl Vnode for DirVnode {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        // attached children win: a socket bound over a name has no disk entry to shadow.
        if let Some(node) = self.sb.linked_lookup(self.ino, name) {
            return Ok(node);
        }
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
            // dot and dotdot are structural; listing them again shows everything twice.
            if ename == b"." || ename == b".." {
                continue;
            }
            let kind = self.kind_of(ino, ft)?;
            out.push((String::from_utf8_lossy(&ename).into_owned(), kind));
        }
        for (name, node) in self.sb.linked_list(self.ino) {
            // attach_child refuses names the disk holds, so these can't collide.
            out.push((name, node.kind()));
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
        // a duplicate must fail, not clobber -- that severs hard links.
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
        // an attached child has no inode; removing the name is the whole job.
        if self.sb.linked_remove(self.ino, name) {
            return Ok(());
        }
        // find the child by name first; the kind decides the semantics.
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
            // enotempty, matching linux: the name was fine, the dir just isn't empty.
            if self.sb.linked_any(child_ino)
                || !self.sb.dir_is_empty(child_ino)?
            {
                return Err(FsError::DirectoryNotEmpty);
            }
        }

        self.sb.remove_dir_entry(self.ino, name.as_bytes())?;
        if let Err(e) = self.sb.unlink_inode(child_ino) {
            // the entry is gone; report the unlink failure that followed.
            return Err(e);
        }
        if child_kind == NodeKind::Dir {
            // the child's `..` pointed here and is now gone.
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
            // slow symlink: target in one data block, length in i_size.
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

    // directory metadata rides on the trait (resolver checks search perms).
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

    fn mtime(&self) -> Option<(i64, u32)> {
        node_mtime(&self.sb, self.ino)
    }

    fn set_times(
        &self,
        atime: Option<(i64, u32)>,
        mtime: Option<(i64, u32)>,
    ) -> Result<(), FsError> {
        set_node_times(&self.sb, self.ino, atime, mtime)
    }

    fn attach_child(&self, name: &str, node: VnodeRef) -> Result<(), FsError> {
        let (tag, ino, ft) = match node.disk_identity() {
            Some(id) => id,
            None => {
                // no disk identity: same path as a bind over a disk-held name.
                return self.sb.linked_attach(self.ino, name, node);
            }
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
                // link count was bumped but the entry didn't land; undo it.
                let _ = self.sb.unlink_inode(ino);
                Err(e)
            }
        }
    }

    fn disk_identity(&self) -> Option<(u64, u64, u32)> {
        Some((fs_tag(&self.sb), self.ino as u64, EXT2_FT_DIR as u32))
    }
}

// regular file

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

        // one fs block per transfer made big reads io-bound; batch runs of 128.
        const RUN_BLOCKS: usize = 128;
        let bs = self.sb.block_size;
        let mut done = 0;
        while done < want {
            let abs = offset + done as u64;
            let logical = abs / bs as u64;
            let within = ((abs % bs as u64) as usize);
            // bytes available: fs-block carry, capped by the inode's end.
            let chunk = (want - done)
                .min(bs - within)
                .min((file_size - abs) as usize);
            let disk0 = self.sb.resolve_block(&inode, logical)?;
            if disk0 == 0 {
                buf[done..done + chunk].fill(0);
                done += chunk;
                continue;
            }
            // whole-block chunks may extend across a run of blocks; partial
            // chunks (buffer/carry split) read one block at a time.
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
                    buf[done..done + bytes].copy_from_slice(&all);
                    done += bytes;
                    continue;
                }
            }
            let mut scratch = alloc::vec![0u8; bs];
            self.sb.read_block(disk0, &mut scratch)?;
            buf[done..done + chunk].copy_from_slice(&scratch[within..within + chunk]);
            done += chunk;
        }
        Ok(done)
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        if buf.is_empty() {
            return Ok(0);
        }
        // checked add: a u64 wrap would claim a write past infinity succeeded.
        let end = offset
            .checked_add(buf.len() as u64)
            .ok_or(FsError::Invalid)?;

        let bs = self.sb.block_size;
        let mut done = 0;
        while done < buf.len() {
            let logical = (offset + done as u64) / bs as u64;
            let within = ((offset + done as u64) % bs as u64) as usize;
            let chunk = (buf.len() - done).min(bs - within);

            // re-read the inode each iteration: an earlier alloc may have
            // moved the block tree, and a stale copy would clobber it.
            let mut inode = self.sb.read_inode(self.ino)?;
            let disk = self.sb.resolve_block(&inode, logical)?;
            let disk = if disk == 0 {
                let (_updated, blk) = self.sb.alloc_block_for_inode(self.ino, logical)?;
                blk
            } else {
                disk
            };

            if chunk == bs && within == 0 {
                self.sb.write_fs_block(disk, &buf[done..done + chunk])?;
            } else {
                // write straddling a block edge: read-modify-write.
                let mut scratch = alloc::vec![0u8; bs];
                self.sb.read_block(disk, &mut scratch)?;
                scratch[within..within + chunk].copy_from_slice(&buf[done..done + chunk]);
                self.sb.write_fs_block(disk, &scratch)?;
            }
            done += chunk;
        }

        // publish the grown size, or later readers stop at the old one.
        let inode = self.sb.read_inode(self.ino)?;
        if end > inode.size() {
            let mut inode = inode;
            inode.i_size = end as u32;
            if inode.i_mode & S_IFMT == S_IFREG {
                inode.i_dir_acl = (end >> 32) as u32;
            }
            self.sb.write_inode_full(self.ino, &inode)?;
        }
        Ok(buf.len())
    }

    fn truncate(&self) -> Result<(), FsError> {
        // zero length: free the whole tree, keep the inode and its links.
        self.sb.truncate_to_zero(self.ino)
    }

    fn set_mode(&self, mode: u32) -> Result<(), FsError> {
        self.sb.write_inode_metadata(self.ino, Some(mode), None, None)
    }

    fn set_owner(&self, uid: u32, gid: u32) -> Result<(), FsError> {
        self.sb.write_inode_metadata(self.ino, None, Some(uid), Some(gid))
    }

    fn mtime(&self) -> Option<(i64, u32)> {
        node_mtime(&self.sb, self.ino)
    }

    fn set_times(
        &self,
        atime: Option<(i64, u32)>,
        mtime: Option<(i64, u32)>,
    ) -> Result<(), FsError> {
        set_node_times(&self.sb, self.ino, atime, mtime)
    }
}

// symlink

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
        // slow: target in block 0, length i_size. a missing block is a
        // broken link, not a readable empty one.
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

    fn mtime(&self) -> Option<(i64, u32)> {
        node_mtime(&self.sb, self.ino)
    }

    fn set_times(
        &self,
        atime: Option<(i64, u32)>,
        mtime: Option<(i64, u32)>,
    ) -> Result<(), FsError> {
        set_node_times(&self.sb, self.ino, atime, mtime)
    }
}
