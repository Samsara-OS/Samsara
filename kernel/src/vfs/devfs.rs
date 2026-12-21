// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! devfs: device nodes exposed under `/dev`.

use super::{FsError, Vnode, VnodeRef};
use crate::sync::Spinlock;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use driver_common::{BlockDevice, CharDevice, DriverResult, NetDevice, NodeKind};

/// `DEVTMPFS_MAGIC` reported by `statfs("/dev")`.
pub const DEVTMPFS_MAGIC: u64 = 0x1373;

struct DevDir {
    devices: Spinlock<BTreeMap<String, VnodeRef>>,
    /// block devices, separate registry: fs drivers mount from here.
    blocks: Spinlock<BTreeMap<String, Arc<dyn BlockDevice>>>,
    /// nics, kept out of the block registry so fs probes never mistake a nic for a mount target.
    nics: Spinlock<BTreeMap<String, Arc<dyn NetDevice>>>,
}

pub struct CharDeviceNode {
    dev: Arc<dyn CharDevice>,
    /// linux `dev_t` reported in `fstat().st_rdev`; 0 for anonymous nodes.
    rdev: u32,
    mode: AtomicU32,
    uid: AtomicU32,
    gid: AtomicU32,
}

impl CharDeviceNode {
    fn new(dev: Arc<dyn CharDevice>, rdev: u32) -> Self {
        CharDeviceNode {
            dev,
            rdev,
            mode: AtomicU32::new(0o666),
            uid: AtomicU32::new(0),
            gid: AtomicU32::new(0),
        }
    }
}

impl Vnode for CharDeviceNode {
    fn kind(&self) -> NodeKind {
        NodeKind::CharDevice
    }

    fn fs_type(&self) -> u64 {
        DEVTMPFS_MAGIC
    }

    fn device(&self) -> u32 {
        self.rdev
    }

    fn fs_dev(&self) -> u32 {
        0
    }

    fn rdev(&self) -> u32 {
        self.rdev
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        debug_assert_eq!(offset, 0, "char devices ignore offsets");
        if buf.is_empty() {
            return Ok(0);
        }
        Ok(self.dev.read(buf))
    }

    fn write_at(&self, _offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        Ok(self.dev.write(buf))
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        self.dev.ioctl(cmd, data)
    }

    fn is_terminal(&self) -> bool {
        self.dev.is_terminal()
    }

    fn pollable(&self) -> bool {
        self.dev.pollable()
    }

    fn acquire_session(&self, sid: u32) {
        self.dev.acquire_session(sid)
    }

    fn mode(&self) -> u32 {
        self.mode.load(Ordering::Relaxed)
    }

    fn uid(&self) -> u32 {
        self.uid.load(Ordering::Relaxed)
    }

    fn gid(&self) -> u32 {
        self.gid.load(Ordering::Relaxed)
    }

    fn set_mode(&self, mode: u32) -> Result<(), FsError> {
        self.mode.store(mode & driver_common::S_PERM_MASK, Ordering::Relaxed);
        Ok(())
    }

    fn set_owner(&self, uid: u32, gid: u32) -> Result<(), FsError> {
        if uid != u32::MAX {
            self.uid.store(uid, Ordering::Relaxed);
        }
        if gid != u32::MAX {
            self.gid.store(gid, Ordering::Relaxed);
        }
        Ok(())
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        Err(FsError::NotADirectory)
    }

    fn readable_now(&self) -> bool {
        self.dev.has_data()
    }

    /// writes always accepted; input readiness follows the device's data.
    fn poll_events(&self, interest: u16) -> u16 {
        self.dev.poll_events(interest)
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        // delegate straight to the driver and let it decide.
        self.dev.park(task, interest)
    }

    fn poll_cancel(&self, task: usize) {
        self.dev.unpark(task);
    }

    fn size_hint(&self) -> u64 {
        0
    }

    fn mmap_phys(&self) -> Option<(u64, u64)> {
        self.dev.mmap_phys()
    }

    fn on_open(&self) {
        self.dev.on_open();
    }

    fn on_close(&self) {
        self.dev.on_close();
    }
}

/// A device node created by `mknod(2)` under devtmpfs without a live driver.
pub struct DevDeviceNode {
    is_block: bool,
    rdev: u32,
    mode: AtomicU32,
    uid: AtomicU32,
    gid: AtomicU32,
}

impl Vnode for DevDeviceNode {
    fn kind(&self) -> NodeKind {
        if self.is_block {
            NodeKind::File
        } else {
            NodeKind::CharDevice
        }
    }

    fn fs_type(&self) -> u64 {
        DEVTMPFS_MAGIC
    }

    fn is_block(&self) -> bool {
        self.is_block
    }

    fn rdev(&self) -> u32 {
        self.rdev
    }

    fn fs_dev(&self) -> u32 {
        0
    }

    fn mode(&self) -> u32 {
        self.mode.load(Ordering::Relaxed)
    }

    fn uid(&self) -> u32 {
        self.uid.load(Ordering::Relaxed)
    }

    fn gid(&self) -> u32 {
        self.gid.load(Ordering::Relaxed)
    }

    fn set_mode(&self, mode: u32) -> Result<(), FsError> {
        self.mode.store(mode & driver_common::S_PERM_MASK, Ordering::Relaxed);
        Ok(())
    }

    fn set_owner(&self, uid: u32, gid: u32) -> Result<(), FsError> {
        if uid != u32::MAX {
            self.uid.store(uid, Ordering::Relaxed);
        }
        if gid != u32::MAX {
            self.gid.store(gid, Ordering::Relaxed);
        }
        Ok(())
    }
}

/// A symbolic link inside a writable devtmpfs directory.
pub struct DevSymlink {
    target: Spinlock<String>,
    mode: AtomicU32,
    uid: AtomicU32,
    gid: AtomicU32,
}

impl Vnode for DevSymlink {
    fn kind(&self) -> NodeKind {
        NodeKind::Symlink
    }

    fn fs_type(&self) -> u64 {
        DEVTMPFS_MAGIC
    }

    fn mode(&self) -> u32 {
        self.mode.load(Ordering::Relaxed)
    }

    fn uid(&self) -> u32 {
        self.uid.load(Ordering::Relaxed)
    }

    fn gid(&self) -> u32 {
        self.gid.load(Ordering::Relaxed)
    }

    fn set_mode(&self, mode: u32) -> Result<(), FsError> {
        self.mode.store(mode & driver_common::S_PERM_MASK, Ordering::Relaxed);
        Ok(())
    }

    fn set_owner(&self, uid: u32, gid: u32) -> Result<(), FsError> {
        if uid != u32::MAX {
            self.uid.store(uid, Ordering::Relaxed);
        }
        if gid != u32::MAX {
            self.gid.store(gid, Ordering::Relaxed);
        }
        Ok(())
    }

    fn symlink_target(&self) -> Option<String> {
        Some(self.target.lock().clone())
    }

    fn size_hint(&self) -> u64 {
        self.target.lock().len() as u64
    }
}

/// a directory node inside devfs, so paths can nest.
pub struct DevSubdir {
    /// the name this directory is published under, owned.
    name: String,
    children: Spinlock<BTreeMap<String, VnodeRef>>,
    mode: AtomicU32,
    uid: AtomicU32,
    gid: AtomicU32,
}

impl DevSubdir {
    /// Create an empty subdirectory.
    pub fn new(name: &str) -> Self {
        DevSubdir {
            name: String::from(name),
            children: Spinlock::new(BTreeMap::new()),
            mode: AtomicU32::new(0o755),
            uid: AtomicU32::new(0),
            gid: AtomicU32::new(0),
        }
    }

    pub fn insert(&self, name: &str, dev: VnodeRef) {
        self.children.lock().insert(String::from(name), dev);
    }

    /// the directory's own name, for diagnostics.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Vnode for DevSubdir {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn fs_type(&self) -> u64 {
        DEVTMPFS_MAGIC
    }

    fn mode(&self) -> u32 {
        self.mode.load(Ordering::Relaxed)
    }

    fn uid(&self) -> u32 {
        self.uid.load(Ordering::Relaxed)
    }

    fn gid(&self) -> u32 {
        self.gid.load(Ordering::Relaxed)
    }

    fn set_mode(&self, mode: u32) -> Result<(), FsError> {
        self.mode.store(mode & driver_common::S_PERM_MASK, Ordering::Relaxed);
        Ok(())
    }

    fn set_owner(&self, uid: u32, gid: u32) -> Result<(), FsError> {
        if uid != u32::MAX {
            self.uid.store(uid, Ordering::Relaxed);
        }
        if gid != u32::MAX {
            self.gid.store(gid, Ordering::Relaxed);
        }
        Ok(())
    }

    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        self.children
            .lock()
            .get(name)
            .cloned()
            .ok_or(FsError::NotFound)
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        let mut out: Vec<(String, NodeKind)> = self
            .children
            .lock()
            .iter()
            .map(|(k, v)| (k.clone(), v.kind()))
            .collect();
        out.sort();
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
        if kind != NodeKind::Dir {
            return Err(FsError::NotSupported);
        }
        let mut kids = self.children.lock();
        if kids.contains_key(name) {
            return Err(FsError::Exists);
        }
        let node: VnodeRef = Arc::new(DevSubdir {
            name: String::from(name),
            children: Spinlock::new(BTreeMap::new()),
            mode: AtomicU32::new(mode),
            uid: AtomicU32::new(uid),
            gid: AtomicU32::new(gid),
        });
        kids.insert(String::from(name), node.clone());
        Ok(node)
    }

    fn create_device_child(
        &self,
        name: &str,
        is_block: bool,
        rdev: u32,
        uid: u32,
        gid: u32,
        mode: u32,
    ) -> Result<VnodeRef, FsError> {
        let mut kids = self.children.lock();
        if kids.contains_key(name) {
            return Err(FsError::Exists);
        }
        let node: VnodeRef = Arc::new(DevDeviceNode {
            is_block,
            rdev,
            mode: AtomicU32::new(mode),
            uid: AtomicU32::new(uid),
            gid: AtomicU32::new(gid),
        });
        kids.insert(String::from(name), node.clone());
        Ok(node)
    }

    fn create_symlink(
        &self,
        name: &str,
        target: &str,
        uid: u32,
        gid: u32,
        mode: u32,
    ) -> Result<VnodeRef, FsError> {
        let mut kids = self.children.lock();
        if kids.contains_key(name) {
            return Err(FsError::Exists);
        }
        let node: VnodeRef = Arc::new(DevSymlink {
            target: Spinlock::new(String::from(target)),
            mode: AtomicU32::new(mode),
            uid: AtomicU32::new(uid),
            gid: AtomicU32::new(gid),
        });
        kids.insert(String::from(name), node.clone());
        Ok(node)
    }

    fn remove_child(&self, name: &str) -> Result<(), FsError> {
        self.children
            .lock()
            .remove(name)
            .map(|_| ())
            .ok_or(FsError::NotFound)
    }

    fn attach_child(&self, name: &str, node: VnodeRef) -> Result<(), FsError> {
        let mut kids = self.children.lock();
        if kids.contains_key(name) {
            return Err(FsError::Exists);
        }
        kids.insert(String::from(name), node);
        Ok(())
    }
}

/// the /dev/fb0 node, backed by the active framebuffer.
pub struct FbDevice;

/// copy a caller-supplied mode out of an ioctl argument buffer.
fn read_var(data: &[u8]) -> crate::abi::framebuffer_ioctl::FbVarScreeninfo {
    use crate::abi::framebuffer_ioctl::FbVarScreeninfo;
    let n = core::mem::size_of::<FbVarScreeninfo>();
    let mut v = FbVarScreeninfo::default();
    // safety: v is a local, so it is aligned, and data is checked below to be at least n long.
    unsafe {
        core::ptr::copy_nonoverlapping(
            data.as_ptr(),
            &mut v as *mut FbVarScreeninfo as *mut u8,
            n,
        );
    }
    v
}

/// whether a requested mode is the mode already running.
fn var_is_current(
    req: &crate::abi::framebuffer_ioctl::FbVarScreeninfo,
    g: &crate::framebuffer::FbGeometry,
) -> bool {
    let cur = crate::abi::framebuffer_ioctl::FbVarScreeninfo::from_geometry(g);
    // the transparent channel is reported as an empty bitfield.
    let transp_empty = |b: &crate::abi::framebuffer_ioctl::FbBitfield| {
        b.offset == 0 && b.length == 0 && b.msb_right == 0
    };
    req.xres == cur.xres
        && req.yres == cur.yres
        && req.xres_virtual == cur.xres_virtual
        && req.yres_virtual == cur.yres_virtual
        && req.bits_per_pixel == cur.bits_per_pixel
        && req.grayscale == cur.grayscale
        && req.red.offset == cur.red.offset
        && req.red.length == cur.red.length
        && req.red.msb_right == cur.red.msb_right
        && req.green.offset == cur.green.offset
        && req.green.length == cur.green.length
        && req.green.msb_right == cur.green.msb_right
        && req.blue.offset == cur.blue.offset
        && req.blue.length == cur.blue.length
        && req.blue.msb_right == cur.blue.msb_right
        && req.transp.offset == cur.transp.offset
        && req.transp.length == cur.transp.length
        && req.nonstd == cur.nonstd
        // a pannable or rotatable-looking mode is not this mode.
        && req.xoffset == 0
        && req.yoffset == 0
        && req.rotate == cur.rotate
        && req.vmode == cur.vmode
        && req.transp.length == 0
        && transp_empty(&req.transp)
}

impl CharDevice for FbDevice {
    fn read(&self, buf: &mut [u8]) -> usize {
        let Some(fb) = crate::framebuffer::get() else {
            return 0;
        };
        // geometry in the same fixed layout the kernel already hands out.
        let g = fb.geometry();
        let mut info = [0u8; 40];
        info[0..4].copy_from_slice(&(g.width as u32).to_ne_bytes());
        info[4..8].copy_from_slice(&(g.height as u32).to_ne_bytes());
        info[8..12].copy_from_slice(&(g.pitch as u32).to_ne_bytes());
        info[12..16].copy_from_slice(&(g.bpp as u32).to_ne_bytes());
        info[16..20].copy_from_slice(&(g.red_pos as u32).to_ne_bytes());
        info[20..24].copy_from_slice(&(g.red_size as u32).to_ne_bytes());
        info[24..28].copy_from_slice(&(g.green_pos as u32).to_ne_bytes());
        info[28..32].copy_from_slice(&(g.green_size as u32).to_ne_bytes());
        info[32..36].copy_from_slice(&(g.blue_pos as u32).to_ne_bytes());
        info[36..40].copy_from_slice(&(g.blue_size as u32).to_ne_bytes());
        let n = buf.len().min(info.len());
        buf[..n].copy_from_slice(&info[..n]);
        n
    }

    fn write(&self, _buf: &[u8]) -> usize {
        // pixel data must go through mmap(2).
        0
    }

    fn mmap_phys(&self) -> Option<(u64, u64)> {
        let fb = crate::framebuffer::get()?;
        let g = fb.geometry();
        if g.map_len == 0 {
            return None;
        }
        // the visible window starts at the base of the mapped range.
        Some((g.phys as u64, g.map_len as u64))
    }

    /// answer the linux framebuffer ioctl queries.
    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        use crate::abi::framebuffer_ioctl::{
            FbFixScreeninfo, FbVarScreeninfo, FBIOGET_FBTAKER, FBIOGET_FSCREENINFO,
            FBIOGET_VSCREENINFO, FBIOPAN_DISPLAY, FBIOPUT_VSCREENINFO,
        };

        let Some(fb) = crate::framebuffer::get() else {
            // the node exists but there is no display behind it.
            return Err(FsError::IoError);
        };
        let g = fb.geometry();
        let var_len = core::mem::size_of::<FbVarScreeninfo>();

        match cmd {
            FBIOGET_FBTAKER => {
                // two u32s in one answer; no separate "is the terminal taken" query.
                if data.len() < 8 {
                    return Err(FsError::Invalid);
                }
                let taker = crate::framebuffer::fb_taker_task();
                let terminal: u32 = if taker != 0
                    && crate::framebuffer::is_console_terminal(taker as usize)
                {
                    1
                } else {
                    0
                };
                data[..4].copy_from_slice(&(taker as u32).to_le_bytes());
                data[4..8].copy_from_slice(&(terminal).to_le_bytes());
                Ok(())
            }
            FBIOGET_VSCREENINFO => {
                // length-checked against the kernel's own struct.
                let v = FbVarScreeninfo::from_geometry(&g);
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        &v as *const FbVarScreeninfo as *const u8,
                        var_len,
                    )
                };
                if data.len() < bytes.len() {
                    return Err(FsError::Invalid);
                }
                data[..bytes.len()].copy_from_slice(bytes);
                Ok(())
            }
            FBIOGET_FSCREENINFO => {
                let f = FbFixScreeninfo::from_geometry(&g);
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        &f as *const FbFixScreeninfo as *const u8,
                        core::mem::size_of::<FbFixScreeninfo>(),
                    )
                };
                if data.len() < bytes.len() {
                    return Err(FsError::Invalid);
                }
                data[..bytes.len()].copy_from_slice(bytes);
                Ok(())
            }
            FBIOPUT_VSCREENINFO => {
                if data.len() < var_len {
                    return Err(FsError::Invalid);
                }
                let req = read_var(data);
                if !var_is_current(&req, &g) {
                    return Err(FsError::Invalid);
                }
                // the request is echoed back, not replaced with the canonical struct.
                let out = unsafe {
                    core::slice::from_raw_parts(
                        &req as *const FbVarScreeninfo as *const u8,
                        var_len,
                    )
                };
                data[..var_len].copy_from_slice(out);
                Ok(())
            }
            FBIOPAN_DISPLAY => {
                if data.len() < var_len {
                    return Err(FsError::Invalid);
                }
                let req = read_var(data);
                // the only pan this geometry admits is none: no virtual screen.
                if req.xoffset != 0 || req.yoffset != 0 {
                    return Err(FsError::Invalid);
                }
                if req.xres > req.xres_virtual || req.yres > req.yres_virtual {
                    return Err(FsError::Invalid);
                }
                let out = unsafe {
                    core::slice::from_raw_parts(
                        &req as *const FbVarScreeninfo as *const u8,
                        var_len,
                    )
                };
                data[..var_len].copy_from_slice(out);
                Ok(())
            }
            // not a request this device implements.
            _ => Err(FsError::NotSupported),
        }
    }

    fn name(&self) -> &'static str {
        "linear-framebuffer"
    }
}

/// A view of one MBR partition inside a whole disk.
pub struct PartitionBlock {
    parent: Arc<dyn BlockDevice>,
    start: u64,
    blocks: u64,
}

impl PartitionBlock {
    fn check(&self, lba: u64, len: usize) -> DriverResult<u64> {
        let count = len / self.block_size() as usize;
        if count == 0 {
            return Err(driver_common::DriverError::InvalidArgument);
        }
        let end = lba
            .checked_add(count as u64)
            .ok_or(driver_common::DriverError::InvalidArgument)?;
        if end > self.blocks {
            return Err(driver_common::DriverError::InvalidArgument);
        }
        Ok(self.start + lba)
    }
}

impl BlockDevice for PartitionBlock {
    fn read_blocks(&self, lba: u64, buf: &mut [u8]) -> DriverResult<usize> {
        let parent_lba = self.check(lba, buf.len())?;
        self.parent.read_blocks(parent_lba, buf)
    }

    fn write_blocks(&self, lba: u64, buf: &[u8]) -> DriverResult<usize> {
        let parent_lba = self.check(lba, buf.len())?;
        self.parent.write_blocks(parent_lba, buf)
    }

    fn flush(&self) -> DriverResult<()> {
        self.parent.flush()
    }

    fn block_size(&self) -> u32 {
        self.parent.block_size()
    }

    fn num_blocks(&self) -> u64 {
        self.blocks
    }

    fn is_partition(&self) -> bool {
        true
    }

    fn device_info(&self) -> driver_common::DeviceInfo {
        let mut info = self.parent.device_info();
        info.name = alloc::format!("{} (partition)", info.name);
        info
    }
}

pub struct BlockDeviceNode {
    dev: Arc<dyn BlockDevice>,
    name: String,
}

impl BlockDeviceNode {
    fn block_size(&self) -> usize {
        self.dev.block_size().max(1) as usize
    }

    /// Whole-device I/O is sector based
    fn io_at(&self, offset: u64, buf: &mut [u8], write: bool) -> Result<usize, FsError> {
        if buf.is_empty() {
            return Ok(0);
        }
        let bs = self.block_size();
        let start = offset as usize / bs;
        let within = offset as usize % bs;
        let blocks = within.saturating_add(buf.len()).div_ceil(bs);
        if within == 0 && buf.len() % bs == 0 {
            let done = if write {
                self.dev.write_blocks(start as u64, buf)
            } else {
                self.dev.read_blocks(start as u64, buf)
            }
            .map_err(|_| FsError::IoError)?;
            return Ok(done.min(buf.len()));
        }
        let mut bounce = alloc::vec![0u8; blocks * bs];
        if !write {
            let done = self.dev.read_blocks(start as u64, &mut bounce)
                .map_err(|_| FsError::IoError)?;
            let avail = done.saturating_sub(within).min(buf.len());
            buf[..avail].copy_from_slice(&bounce[within..within + avail]);
            return Ok(avail);
        }
        // A partial write must preserve the bytes outside the requested range
        self.dev.read_blocks(start as u64, &mut bounce)
            .map_err(|_| FsError::IoError)?;
        bounce[within..within + buf.len()].copy_from_slice(buf);
        self.dev.write_blocks(start as u64, &bounce)
            .map_err(|_| FsError::IoError)?;
        Ok(buf.len())
    }
}

impl Vnode for BlockDeviceNode {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn is_block(&self) -> bool {
        true
    }

    fn mode(&self) -> u32 {
        0o660
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        self.io_at(offset, buf, false)
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        // The shared helper needs a mutable slice because reads fill it.
        let mut owned = alloc::vec![0u8; buf.len()];
        owned.copy_from_slice(buf);
        self.io_at(offset, &mut owned, true)
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        const BLKGETSIZE: u32 = 0x1260;
        const BLKFLSBUF: u32 = 0x1261;
        const BLKSSZGET: u32 = 0x1268;
        const BLKBSZGET: u32 = 0x8008_1270;
        const BLKGETSIZE64: u32 = 0x8008_1272;
        const BLKRRPART: u32 = 0x125f;
        match cmd {
            BLKGETSIZE64 => {
                if data.len() < 8 {
                    return Err(FsError::Invalid);
                }
                let bytes = self.dev.num_blocks() * self.dev.block_size() as u64;
                data[..8].copy_from_slice(&bytes.to_le_bytes());
                Ok(())
            }
            BLKGETSIZE => {
                if data.len() < 8 {
                    return Err(FsError::Invalid);
                }
                let sectors = self.dev.num_blocks() * (self.dev.block_size() as u64 / 512);
                data[..8].copy_from_slice(&sectors.to_le_bytes());
                Ok(())
            }
            BLKSSZGET | BLKBSZGET => {
                if data.len() < 4 {
                    return Err(FsError::Invalid);
                }
                data[..4].copy_from_slice(&self.dev.block_size().to_le_bytes());
                Ok(())
            }
            BLKFLSBUF => {
                self.dev.flush().map_err(|_| FsError::IoError)?;
                Ok(())
            }
            BLKRRPART => rescan_partitions(&self.name),
            _ => Err(FsError::NotSupported),
        }
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        Err(FsError::NotADirectory)
    }

    fn size_hint(&self) -> u64 {
        self.dev.num_blocks() * self.dev.block_size() as u64
    }

    fn is_seekable(&self) -> bool {
        // addressed by absolute offset, so repositioning is always fine.
        true
    }

    fn file_size(&self) -> u64 {
        self.size_hint()
    }
}

impl Vnode for DevDir {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn fs_type(&self) -> u64 {
        DEVTMPFS_MAGIC
    }

    fn mode(&self) -> u32 {
        0o755
    }

    fn set_owner(&self, _uid: u32, _gid: u32) -> Result<(), FsError> {
        Ok(())
    }

    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        self.devices
            .lock()
            .get(name)
            .cloned()
            .ok_or(FsError::NotFound)
    }

    fn create_child(
        &self,
        name: &str,
        kind: NodeKind,
        uid: u32,
        gid: u32,
        mode: u32,
    ) -> Result<VnodeRef, FsError> {
        if kind != NodeKind::Dir {
            return Err(FsError::NotSupported);
        }
        let mut devs = self.devices.lock();
        if devs.contains_key(name) {
            return Err(FsError::Exists);
        }
        let node: VnodeRef = Arc::new(DevSubdir {
            name: String::from(name),
            children: Spinlock::new(BTreeMap::new()),
            mode: AtomicU32::new(mode),
            uid: AtomicU32::new(uid),
            gid: AtomicU32::new(gid),
        });
        devs.insert(String::from(name), node.clone());
        Ok(node)
    }

    fn create_device_child(
        &self,
        name: &str,
        is_block: bool,
        rdev: u32,
        uid: u32,
        gid: u32,
        mode: u32,
    ) -> Result<VnodeRef, FsError> {
        let mut devs = self.devices.lock();
        if devs.contains_key(name) {
            return Err(FsError::Exists);
        }
        let node: VnodeRef = Arc::new(DevDeviceNode {
            is_block,
            rdev,
            mode: AtomicU32::new(mode),
            uid: AtomicU32::new(uid),
            gid: AtomicU32::new(gid),
        });
        devs.insert(String::from(name), node.clone());
        Ok(node)
    }

    fn create_symlink(
        &self,
        name: &str,
        target: &str,
        uid: u32,
        gid: u32,
        mode: u32,
    ) -> Result<VnodeRef, FsError> {
        let mut devs = self.devices.lock();
        if devs.contains_key(name) {
            return Err(FsError::Exists);
        }
        let node: VnodeRef = Arc::new(DevSymlink {
            target: Spinlock::new(String::from(target)),
            mode: AtomicU32::new(mode),
            uid: AtomicU32::new(uid),
            gid: AtomicU32::new(gid),
        });
        devs.insert(String::from(name), node.clone());
        Ok(node)
    }

    fn remove_child(&self, name: &str) -> Result<(), FsError> {
        self.devices
            .lock()
            .remove(name)
            .map(|_| ())
            .ok_or(FsError::NotFound)
    }

    fn attach_child(&self, name: &str, node: VnodeRef) -> Result<(), FsError> {
        let mut devs = self.devices.lock();
        if devs.contains_key(name) {
            return Err(FsError::Exists);
        }
        devs.insert(String::from(name), node);
        Ok(())
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        let mut out: Vec<(String, NodeKind)> = self
            .devices
            .lock()
            .iter()
            .map(|(k, v)| (k.clone(), v.kind()))
            .collect();
        out.sort();
        Ok(out)
    }
}

static DEV_DIR: Spinlock<Option<Arc<DevDir>>> = Spinlock::new(None);

/// bring up devfs and return its root vnode.
pub fn new_root() -> VnodeRef {
    let dir = Arc::new(DevDir {
        devices: Spinlock::new(BTreeMap::new()),
        blocks: Spinlock::new(BTreeMap::new()),
        nics: Spinlock::new(BTreeMap::new()),
    });
    *DEV_DIR.lock() = Some(dir.clone());
    dir
}

/// the system console, exposed as /dev/console.
pub struct ConsoleDevice;

impl CharDevice for ConsoleDevice {
    fn read(&self, _buf: &mut [u8]) -> usize {
        // no input queue: the console is write-only for userspace.
        0
    }

    fn write(&self, buf: &[u8]) -> usize {
        // `console::write` paints the framebuffer while it is ours and always mirrors
        crate::console::write(buf);
        buf.len()
    }

    fn has_data(&self) -> bool {
        false
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        // a terminal, so it has to answer the terminal queries.
        use crate::drivers::pty::Termios;
        match cmd {
            0x5401 => copy_out(data, &Termios::default()), // TCGETS
            0x5413 => {
                // tiocgwinsz: the framebuffer text mode has a fixed geometry.
                let ws = crate::console::winsize();
                copy_out(data, &ws)
            }
            // a handful of terminal queries, nothing else.
            _ => Err(FsError::NotSupported),
        }
    }

    fn is_terminal(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "console"
    }
}

/// What one of the standard streams does with a byte.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamPolicy {
    /// reads return nothing; writes accepted and discarded.
    Null,
    /// reads return a constant byte; writes accepted and discarded.
    Const(u8),
    /// reads return 0xff; every write fails with enospc.
    Full,
    /// reads return entropy and never fail; writes refused.
    Random,
    /// same as random.
    URandom,
}

/// the /dev/null, /dev/zero, /dev/full, /dev/random, /dev/urandom nodes.
pub struct StandardStream {
    policy: StreamPolicy,
}

impl CharDevice for StandardStream {
    fn read(&self, buf: &mut [u8]) -> usize {
        match self.policy {
            // zero bytes, and that is not an error: a shell reading /dev/null expects exactly that.
            StreamPolicy::Null => 0,
            StreamPolicy::Const(byte) => {
                buf.fill(byte);
                buf.len()
            }
            // /dev/full reads as 0xff rather than as nothing.
            StreamPolicy::Full => {
                buf.fill(0xFF);
                buf.len()
            }
            StreamPolicy::Random | StreamPolicy::URandom => {
                for b in buf.iter_mut() {
                    *b = pool_next() as u8;
                }
                buf.len()
            }
        }
    }

    fn write(&self, buf: &[u8]) -> usize {
        match self.policy {
            // enospc on every write, however small.
            StreamPolicy::Full => 0,
            // writes to a source of randomness are refused (enospc).
            StreamPolicy::Random | StreamPolicy::URandom => 0,
            // accepted and discarded; report the full count back.
            StreamPolicy::Null | StreamPolicy::Const(_) => buf.len(),
        }
    }

    fn has_data(&self) -> bool {
        // only the entropy devices ever have anything to say.
        matches!(self.policy, StreamPolicy::Random | StreamPolicy::URandom)
    }

    fn pollable(&self) -> bool {
        // null/zero/full have no poll method on Linux; the entropy devices do.
        matches!(self.policy, StreamPolicy::Random | StreamPolicy::URandom)
    }

    fn is_terminal(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        match self.policy {
            StreamPolicy::Null => "null",
            StreamPolicy::Const(_) => "zero",
            StreamPolicy::Full => "full",
            StreamPolicy::Random => "random",
            StreamPolicy::URandom => "urandom",
        }
    }
}

/// the entropy pool, seeded once from the clock and then advanced.
static POOL: Spinlock<u64> = Spinlock::new(0x9E37_79B9_7F4A_7C15);
static POOL_SEEDED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// a hint that differs between boots, mixed into the seed.
fn pool_entropy_hint() -> u64 {
    let secs = crate::rtc::epoch_secs() as u64;
    let ticks = crate::time::ticks();
    secs.wrapping_mul(0x9E37_79B9) ^ ticks
}

fn pool_seed() -> u64 {
    use core::sync::atomic::Ordering;
    if POOL_SEEDED.swap(true, Ordering::AcqRel) {
        return *POOL.lock();
    }
    let mut p = *POOL.lock();
    p ^= pool_entropy_hint().wrapping_mul(0x2545_F491_4F6C_DD1D);
    // one step of the generator before anything is handed out
    p = p.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    *POOL.lock() = p;
    p
}

fn pool_next() -> u64 {
    let mut p = pool_seed();
    // xorshift64: three shifts, three xors.
    p ^= p << 13;
    p ^= p >> 7;
    p ^= p << 17;
    *POOL.lock() = p;
    p
}

/// register the five standard streams.
pub fn register_standard_streams() {
    for policy in [
        StreamPolicy::Null,
        StreamPolicy::Const(0),
        StreamPolicy::Full,
        StreamPolicy::Random,
        StreamPolicy::URandom,
    ] {
        let name = match policy {
            StreamPolicy::Null => "null",
            StreamPolicy::Const(_) => "zero",
            StreamPolicy::Full => "full",
            StreamPolicy::Random => "random",
            StreamPolicy::URandom => "urandom",
        };
        let _ = register(name, Arc::new(StandardStream { policy }) as Arc<dyn CharDevice>);
    }
}

/// the /dev/console node, if the console device has been registered.
pub fn console_node() -> Result<VnodeRef, FsError> {
    let guard = DEV_DIR.lock();
    let dir = guard.as_ref().ok_or(FsError::NotFound)?;
    let node = dir.devices.lock().get("console").cloned();
    node.ok_or(FsError::NotFound)
}

/// wrap dev in a vnode without publishing it under a name.
pub fn char_node(dev: Arc<dyn CharDevice>) -> VnodeRef {
    anonymous(dev)
}

/// published /dev paths, paired with the node each resolves to.
static NAMES: Spinlock<Vec<(String, VnodeRef)>> = Spinlock::new(Vec::new());

/// record that node is reachable at path.
fn record(path: String, node: VnodeRef) {
    NAMES.lock().push((path, node));
}

/// the /dev path target is published under, if any.
pub fn path_of(target: &VnodeRef) -> Option<String> {
    NAMES
        .lock()
        .iter()
        .find(|(_, node)| Arc::ptr_eq(node, target))
        .map(|(path, _)| path.clone())
}

/// register node at /dev/<dir>/<name>, creating dir if needed.
pub fn register_in_dir(dir: &str, name: &str, node: VnodeRef) -> Result<(), FsError> {
    let sub = subdir(dir);
    sub.insert(name, node.clone());
    // the reverse index too, or ttyname cannot find the device.
    record(alloc::format!("/dev/{}/{}", dir, name), node);
    Ok(())
}

/// every devfs subdirectory, by the name it is published under.
static SUBDIRS: Spinlock<BTreeMap<String, alloc::sync::Arc<DevSubdir>>> =
    Spinlock::new(BTreeMap::new());

/// the named devfs subdirectory, created on first use and reused after.
fn subdir(dir: &str) -> alloc::sync::Arc<DevSubdir> {
    if let Some(existing) = SUBDIRS.lock().get(dir) {
        return existing.clone();
    }
    let fresh = alloc::sync::Arc::new(DevSubdir::new(dir));
    // publish the path entry as well
    if let Some(root) = DEV_DIR.lock().as_ref() {
        root.devices
            .lock()
            .insert(String::from(dir), fresh.clone() as VnodeRef);
    }
    SUBDIRS
        .lock()
        .insert(String::from(dir), fresh.clone());
    fresh
}

/// publish an already-populated subdirectory at /dev/<name>.
pub fn register_subdir(name: &str, dir: Arc<DevSubdir>) -> Result<(), FsError> {
    let guard = DEV_DIR.lock();
    let root = guard.as_ref().ok_or(FsError::NotFound)?;
    let base = alloc::format!("/dev/{}", name);
    let node: VnodeRef = dir.clone();
    root.devices.lock().insert(String::from(name), node.clone());
    drop(guard);
    // the directory itself is addressable by path, and so is every child.
    SUBDIRS
        .lock()
        .insert(String::from(name), dir.clone());
    record(base.clone(), node);
    for (child_name, child) in dir.children.lock().iter() {
        record(alloc::format!("{}/{}", base, child_name), child.clone());
    }
    Ok(())
}

/// wrap dev in an unpublished vnode.
pub fn anonymous(dev: Arc<dyn CharDevice>) -> VnodeRef {
    Arc::new(CharDeviceNode::new(dev, 0))
}

/// wrap dev in a vnode that reports a real linux `dev_t` in `st_rdev`.
pub fn char_node_numbered(dev: Arc<dyn CharDevice>, major: u32, minor: u32) -> VnodeRef {
    // linux's `new_encode_dev`: 12 major bits, 20 minor bits.
    let rdev = (minor & 0xff) | ((major & 0xfff) << 8) | ((minor & !0xff) << 12);
    Arc::new(CharDeviceNode::new(dev, rdev))
}

/// copy value into an ioctl argument buffer.
fn copy_out<T: Copy>(data: &mut [u8], value: &T) -> Result<(), FsError> {
    let n = core::mem::size_of::<T>();
    // the caller's buffer is the wrong size for this structure.
    if data.len() < n {
        return Err(FsError::Invalid);
    }
    // safety: the length is checked, and t is copy with no padding quirks beyond its own size.
    unsafe { core::ptr::copy_nonoverlapping(value as *const T as *const u8, data.as_mut_ptr(), n) };
    Ok(())
}

/// register a character device instance under name.
pub fn register(name: &str, dev: Arc<dyn CharDevice>) -> Result<(), FsError> {
    let guard = DEV_DIR.lock();
    let dir = guard.as_ref().ok_or(FsError::NotFound)?;
    let mut devs = dir.devices.lock();
    if devs.contains_key(name) {
        return Err(FsError::Exists);
    }
    crate::log::kdebug!("devfs: registered /dev/{} ({})", name, dev.name());
    let node: VnodeRef = Arc::new(CharDeviceNode::new(dev, 0));
    devs.insert(String::from(name), node.clone());
    // record only after the insert succeeded
    drop(devs);
    record(alloc::format!("/dev/{}", name), node);
    Ok(())
}

/// register a character device and report a real linux `dev_t` in `st_rdev`.
pub fn register_numbered(
    name: &str,
    dev: Arc<dyn CharDevice>,
    major: u32,
    minor: u32,
) -> Result<(), FsError> {
    let guard = DEV_DIR.lock();
    let dir = guard.as_ref().ok_or(FsError::NotFound)?;
    let mut devs = dir.devices.lock();
    if devs.contains_key(name) {
        return Err(FsError::Exists);
    }
    let node = char_node_numbered(dev, major, minor);
    devs.insert(String::from(name), node.clone());
    drop(devs);
    record(alloc::format!("/dev/{}", name), node);
    Ok(())
}

/// register a block device instance under name.
pub fn register_block(name: &str, dev: Arc<dyn BlockDevice>) -> Result<(), FsError> {
    let guard = DEV_DIR.lock();
    let dir = guard.as_ref().ok_or(FsError::NotFound)?;
    let mut devs = dir.devices.lock();
    if devs.contains_key(name) {
        return Err(FsError::Exists);
    }
    crate::log::kdebug!("devfs: registered /dev/{} (block)", name);
    devs.insert(
        String::from(name),
        Arc::new(BlockDeviceNode { dev: Arc::clone(&dev), name: String::from(name) }),
    );
    dir.blocks.lock().insert(String::from(name), dev);
    Ok(())
}

/// register a network interface instance under name.
pub fn register_nic(name: &str, dev: Arc<dyn NetDevice>) -> Result<(), FsError> {
    let guard = DEV_DIR.lock();
    let dir = guard.as_ref().ok_or(FsError::NotFound)?;
    let mut nics = dir.nics.lock();
    if nics.contains_key(name) {
        return Err(FsError::Exists);
    }
    let info = dev.device_info();
    crate::log::kdebug!(
        "devfs: registered /dev/{} (net, {})",
        name,
        info.name
    );
    nics.insert(String::from(name), dev);
    Ok(())
}

/// every registered network interface, with its /dev name.
pub fn net_devices() -> Vec<(String, Arc<dyn NetDevice>)> {
    let guard = DEV_DIR.lock();
    let dir = match guard.as_ref() {
        Some(d) => d,
        None => return Vec::new(),
    };
    let nics = dir.nics.lock();
    nics
        .iter()
        .map(|(name, dev)| (name.clone(), Arc::clone(dev)))
        .collect()
}

/// The name a partition gets: `sda1`, `nvme0n1p1`, `vda3`.
fn partition_name(disk: &str, index: usize) -> String {
    if disk.as_bytes().last().is_some_and(|b| b.is_ascii_digit()) {
        alloc::format!("{}p{}", disk, index)
    } else {
        alloc::format!("{}{}", disk, index)
    }
}

fn is_partition_of(disk: &str, name: &str) -> bool {
    let Some(rest) = name.strip_prefix(disk) else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let digits = if disk.as_bytes().last().is_some_and(|b| b.is_ascii_digit()) {
        rest.strip_prefix('p').unwrap_or(rest)
    } else {
        rest
    };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Read a DOS partition table and return (start_lba, sector_count) rows.
fn read_dos_partitions(dev: &Arc<dyn BlockDevice>) -> Vec<(u64, u64)> {
    let bs = dev.block_size() as usize;
    if bs < 512 || bs > 65536 {
        return Vec::new();
    }
    let mut sector = alloc::vec![0u8; bs];
    if dev.read_blocks(0, &mut sector).is_err() {
        return Vec::new();
    }
    if sector[510] != 0x55 || sector[511] != 0xAA {
        return Vec::new();
    }
    let mut parts = Vec::new();
    for index in 0..4 {
        let base = 446 + index * 16;
        let kind = sector[base + 4];
        let start = u32::from_le_bytes([
            sector[base + 8], sector[base + 9], sector[base + 10], sector[base + 11],
        ]) as u64;
        let count = u32::from_le_bytes([
            sector[base + 12], sector[base + 13], sector[base + 14], sector[base + 15],
        ]) as u64;
        if kind == 0 || count == 0 {
            continue;
        }
        if kind == 0xEE {
            return Vec::new();
        }
        parts.push((start, count));
    }
    parts
}

fn partition_devices(
    disk: &str,
    dev: &Arc<dyn BlockDevice>,
) -> Vec<(String, Arc<dyn BlockDevice>)> {
    let mut out = Vec::new();
    for (index, (start, count)) in read_dos_partitions(dev).into_iter().enumerate() {
        // skip entries that run off the end of the disk rather than exposing a block device whose
        if start.checked_add(count).map_or(true, |end| end > dev.num_blocks()) {
            continue;
        }
        let name = partition_name(disk, index + 1);
        out.push((
            name,
            Arc::new(PartitionBlock {
                parent: Arc::clone(dev),
                start,
                blocks: count,
            }) as Arc<dyn BlockDevice>,
        ));
    }
    out
}

/// Register every DOS partition found on the-disk devices.
pub fn scan_partitions() {
    for (name, dev) in block_devices() {
        if dev.is_partition() {
            continue;
        }
        for (part, part_dev) in partition_devices(&name, &dev) {
            if register_block(&part, part_dev).is_ok() {
                crate::log::kinfo!("devfs: registered /dev/{} (partition)", part);
            }
        }
    }
}

/// Re-read one disk's partition table (BLKRRPART)
pub fn rescan_partitions(disk: &str) -> Result<(), FsError> {
    let dev = {
        let guard = DEV_DIR.lock();
        let dir = guard.as_ref().ok_or(FsError::NotFound)?;
        let found = dir.blocks.lock().get(disk).cloned();
        found.ok_or(FsError::NotFound)?
    };
    // drop the old views first; their sizes and offsets are stale.
    {
        let guard = DEV_DIR.lock();
        if let Some(dir) = guard.as_ref() {
            let mut blocks = dir.blocks.lock();
            let mut nodes = dir.devices.lock();
            let stale: Vec<String> = blocks
                .keys()
                .filter(|name| is_partition_of(disk, name))
                .cloned()
                .collect();
            for name in stale {
                blocks.remove(&name);
                nodes.remove(&name);
            }
        }
    }
    for (part, part_dev) in partition_devices(disk, &dev) {
        if register_block(&part, part_dev).is_ok() {
            crate::log::kinfo!("devfs: registered /dev/{} (partition)", part);
        }
    }
    Ok(())
}

/// every registered block device, with its /dev name.
pub fn block_devices() -> Vec<(String, Arc<dyn BlockDevice>)> {
    let guard = DEV_DIR.lock();
    let dir = match guard.as_ref() {
        Some(d) => d,
        None => return Vec::new(),
    };
    // a locked map guard must not dangle in the tail-expression position.
    let blocks = dir.blocks.lock();
    blocks
        .iter()
        .map(|(name, dev)| (name.clone(), Arc::clone(dev)))
        .collect()
}
