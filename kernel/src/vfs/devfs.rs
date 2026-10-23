// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! devfs: device nodes exposed under `/dev`.

use super::{FsError, NodeKind, Vnode, VnodeRef};
use crate::sync::Spinlock;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use driver_common::{BlockDevice, CharDevice, NetDevice};

struct DevDir {
    devices: Spinlock<BTreeMap<String, VnodeRef>>,
    /// Block devices, kept in a separate registry: a filesystem driver needs
    blocks: Spinlock<BTreeMap<String, Arc<dyn BlockDevice>>>,
    /// Network interfaces, kept out of the block registry so filesystem
    /// probes never mistake a NIC for a mount target.
    nics: Spinlock<BTreeMap<String, Arc<dyn NetDevice>>>,
}

/// A vnode wrapping one registered character device.
pub struct CharDeviceNode {
    dev: Arc<dyn CharDevice>,
}

impl Vnode for CharDeviceNode {
    fn kind(&self) -> NodeKind {
        NodeKind::CharDevice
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

    fn acquire_session(&self, sid: u32) {
        self.dev.acquire_session(sid)
    }

    fn mode(&self) -> u32 {
        0o666
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        Err(FsError::NotADirectory)
    }

    fn readable_now(&self) -> bool {
        self.dev.has_data()
    }

    /// Char devices accept output unconditionally; input readiness follows the
    /// device's data availability.
    fn poll_events(&self, _interest: u16) -> u16 {
        let mut r = driver_common::POLLOUT;
        if self.dev.has_data() {
            r |= driver_common::POLLIN;
        }
        r
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        // Delegate straight to the driver, and let it decide.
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
}

/// A directory node inside devfs, so paths can nest.
pub struct DevSubdir {
    /// The name this directory is published under, owned rather than `&'static
    name: String,
    children: Spinlock<BTreeMap<String, VnodeRef>>,
}

impl DevSubdir {
    /// Create an empty subdirectory.
    pub fn new(name: &str) -> Self {
        DevSubdir {
            name: String::from(name),
            children: Spinlock::new(BTreeMap::new()),
        }
    }

    /// Publish `dev` inside this directory under `name`.
    pub fn insert(&self, name: &str, dev: VnodeRef) {
        self.children.lock().insert(String::from(name), dev);
    }

    /// The directory's own name, for diagnostics.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Vnode for DevSubdir {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn mode(&self) -> u32 {
        0o555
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
}

/// The `/dev/fb0` node, backed by the active framebuffer.
pub struct FbDevice;

/// Copy a caller-supplied mode out of an ioctl argument buffer.
fn read_var(data: &[u8]) -> crate::abi::framebuffer_ioctl::FbVarScreeninfo {
    use crate::abi::framebuffer_ioctl::FbVarScreeninfo;
    let n = core::mem::size_of::<FbVarScreeninfo>();
    let mut v = FbVarScreeninfo::default();
    // Safety: `v` is a local `FbVarScreeninfo`, so it is aligned for one, and
    // `data` is at least `n` long -- checked by the caller and again here.
    unsafe {
        core::ptr::copy_nonoverlapping(
            data.as_ptr(),
            &mut v as *mut FbVarScreeninfo as *mut u8,
            n,
        );
    }
    v
}

/// Whether a requested mode is the mode already running.
fn var_is_current(
    req: &crate::abi::framebuffer_ioctl::FbVarScreeninfo,
    g: &crate::framebuffer::FbGeometry,
) -> bool {
    let cur = crate::abi::framebuffer_ioctl::FbVarScreeninfo::from_geometry(g);
    // The transparent channel is reported as an empty bitfield.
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
        // A mode the caller believes it can panned is not this mode, and one it
        // believes it can rotated is not this mode either.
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
        // Report the geometry in the same fixed layout the kernel already hands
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
        // Pixel data must go through `mmap(2)`.
        0
    }

    fn mmap_phys(&self) -> Option<(u64, u64)> {
        let fb = crate::framebuffer::get()?;
        let g = fb.geometry();
        if g.map_len == 0 {
            return None;
        }
        // The visible window starts at the base of the mapped range -- the
        Some((g.phys as u64, g.map_len as u64))
    }

    /// Answer the Linux framebuffer queries.
    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        use crate::abi::framebuffer_ioctl::{
            FbFixScreeninfo, FbVarScreeninfo, FBIOGET_FBTAKER, FBIOGET_FSCREENINFO,
            FBIOGET_VSCREENINFO, FBIOPAN_DISPLAY, FBIOPUT_VSCREENINFO,
        };

        let Some(fb) = crate::framebuffer::get() else {
            // The node exists but there is no display behind it.
            return Err(FsError::IoError);
        };
        let g = fb.geometry();
        let var_len = core::mem::size_of::<FbVarScreeninfo>();

        match cmd {
            FBIOGET_FBTAKER => {
                // Two u32s, in one answer, and no separate "query whether the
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
                // Length-checked against the kernel's own struct, so a mismatch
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
                // The request is echoed back rather than replaced with the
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
                // The only pan the reported geometry admits is none: the virtual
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
            // Not a request this device implements.
            _ => Err(FsError::NotSupported),
        }
    }

    fn name(&self) -> &'static str {
        "linear-framebuffer"
    }
}

/// A vnode wrapping one registered block device.
pub struct BlockDeviceNode {
    dev: Arc<dyn BlockDevice>,
}

impl Vnode for BlockDeviceNode {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let lba = offset / self.dev.block_size() as u64;
        self.dev.read_blocks(lba, buf).map_err(|_| FsError::IoError)
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        let lba = offset / self.dev.block_size() as u64;
        self.dev.write_blocks(lba, buf).map_err(|_| FsError::IoError)
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        Err(FsError::NotADirectory)
    }

    fn size_hint(&self) -> u64 {
        self.dev.num_blocks() * self.dev.block_size() as u64
    }

    fn is_seekable(&self) -> bool {
        // A block device is addressed by absolute offset, so repositioning is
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

    fn mode(&self) -> u32 {
        0o555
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
        _uid: u32,
        _gid: u32,
        _mode: u32,
    ) -> Result<VnodeRef, FsError> {
        let _ = name;
        let _ = kind;
        Err(FsError::Permission)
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

/// Bring up devfs and return its root vnode.
pub fn new_root() -> VnodeRef {
    let dir = Arc::new(DevDir {
        devices: Spinlock::new(BTreeMap::new()),
        blocks: Spinlock::new(BTreeMap::new()),
        nics: Spinlock::new(BTreeMap::new()),
    });
    *DEV_DIR.lock() = Some(dir.clone());
    dir
}

/// The system console, exposed as `/dev/console`.
pub struct ConsoleDevice;

impl CharDevice for ConsoleDevice {
    fn read(&self, _buf: &mut [u8]) -> usize {
        // No input queue: the console is write-only for userspace.
        0
    }

    fn write(&self, buf: &[u8]) -> usize {
        // Both halves of the console, which is what makes it *the* console: the
        crate::console::write(buf);
        for &b in buf {
            crate::io::uart::send(b);
        }
        buf.len()
    }

    fn has_data(&self) -> bool {
        false
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        // The console is a terminal, so it has to answer the terminal queries.
        use crate::drivers::pty::Termios;
        match cmd {
            0x5401 => copy_out(data, &Termios::default()), // TCGETS
            0x5413 => {
                // TIOCGWINSZ: the framebuffer text mode has a fixed geometry.
                let ws = crate::console::winsize();
                copy_out(data, &ws)
            }
            // The console implements a handful of terminal queries and nothing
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
    /// Reads return nothing; writes are accepted and discarded.
    Null,
    /// Reads return a constant byte; writes are accepted and discarded.
    Const(u8),
    /// Reads return `0xFF`; every write fails with `ENOSPC`.
    Full,
    /// Reads return entropy and never fail; writes are refused.
    Random,
    /// Reads return entropy and never fail; writes are refused.
    URandom,
}

/// `/dev/null`, `/dev/zero`, `/dev/full`, `/dev/random`, `/dev/urandom`.
pub struct StandardStream {
    policy: StreamPolicy,
}

impl CharDevice for StandardStream {
    fn read(&self, buf: &mut [u8]) -> usize {
        match self.policy {
            // No bytes, and that is not an error: a shell asking `/dev/null`
            StreamPolicy::Null => 0,
            StreamPolicy::Const(byte) => {
                buf.fill(byte);
                buf.len()
            }
            // `/dev/full` reads as 0xFF rather than as nothing.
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
            // `ENOSPC` on every write, however small.
            StreamPolicy::Full => 0,
            // A write to a source of randomness is refused, and refused by
            StreamPolicy::Random | StreamPolicy::URandom => 0,
            // Accepted and discarded, and the count reported back is the count
            StreamPolicy::Null | StreamPolicy::Const(_) => buf.len(),
        }
    }

    fn has_data(&self) -> bool {
        // Only the entropy devices can have anything to say, and both of them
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

/// The entropy pool, seeded once from the clock and then advanced.
static POOL: Spinlock<u64> = Spinlock::new(0x9E37_79B9_7F4A_7C15);
static POOL_SEEDED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// A hint that differs between boots, mixed into the seed.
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
    // One step of the generator before anything is handed out, so the first byte
    // is not a function of the seed alone.
    p = p.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    *POOL.lock() = p;
    p
}

fn pool_next() -> u64 {
    let mut p = pool_seed();
    // xorshift64: three shifts and three exclusive-ors.
    p ^= p << 13;
    p ^= p >> 7;
    p ^= p << 17;
    *POOL.lock() = p;
    p
}

/// Register `/dev/null`, `/dev/zero`, `/dev/full`, `/dev/random` and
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

/// The `/dev/console` node, if the console device has been registered.
pub fn console_node() -> Result<VnodeRef, FsError> {
    let guard = DEV_DIR.lock();
    let dir = guard.as_ref().ok_or(FsError::NotFound)?;
    let node = dir.devices.lock().get("console").cloned();
    node.ok_or(FsError::NotFound)
}

/// Wrap `dev` in a vnode without publishing it under a name.
pub fn char_node(dev: Arc<dyn CharDevice>) -> VnodeRef {
    anonymous(dev)
}

/// Every published `/dev/...` path, paired with the node it resolves to.
static NAMES: Spinlock<Vec<(String, VnodeRef)>> = Spinlock::new(Vec::new());

/// Record that `node` is reachable at `path`.
fn record(path: String, node: VnodeRef) {
    NAMES.lock().push((path, node));
}

/// The `/dev/...` path at which `target` is published, if it is.
pub fn path_of(target: &VnodeRef) -> Option<String> {
    NAMES
        .lock()
        .iter()
        .find(|(_, node)| Arc::ptr_eq(node, target))
        .map(|(path, _)| path.clone())
}

/// Register `node` inside `/dev/<dir>/<name>`, creating `dir` if needed.
pub fn register_in_dir(dir: &str, name: &str, node: VnodeRef) -> Result<(), FsError> {
    let sub = subdir(dir);
    sub.insert(name, node.clone());
    // The reverse index too, or `ttyname` cannot find the device.
    record(alloc::format!("/dev/{}/{}", dir, name), node);
    Ok(())
}

/// Every devfs subdirectory, by the name it is published under.
static SUBDIRS: Spinlock<BTreeMap<String, alloc::sync::Arc<DevSubdir>>> =
    Spinlock::new(BTreeMap::new());

/// The named devfs subdirectory, created on first use and reused after.
fn subdir(dir: &str) -> alloc::sync::Arc<DevSubdir> {
    if let Some(existing) = SUBDIRS.lock().get(dir) {
        return existing.clone();
    }
    let fresh = alloc::sync::Arc::new(DevSubdir::new(dir));
    // Publish the path entry as well, so `/dev/<dir>` resolves for a program
    // that lists the directory rather than one that already knows the name.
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

/// Publish an already-populated subdirectory at `/dev/<name>`.
pub fn register_subdir(name: &str, dir: Arc<DevSubdir>) -> Result<(), FsError> {
    let guard = DEV_DIR.lock();
    let root = guard.as_ref().ok_or(FsError::NotFound)?;
    let base = alloc::format!("/dev/{}", name);
    let node: VnodeRef = dir.clone();
    root.devices.lock().insert(String::from(name), node.clone());
    drop(guard);
    // The directory itself is addressable by path, and so is every child
    SUBDIRS
        .lock()
        .insert(String::from(name), dir.clone());
    record(base.clone(), node);
    for (child_name, child) in dir.children.lock().iter() {
        record(alloc::format!("{}/{}", base, child_name), child.clone());
    }
    Ok(())
}

/// Wrap `dev` in a vnode without publishing it under a name.
pub fn anonymous(dev: Arc<dyn CharDevice>) -> VnodeRef {
    Arc::new(CharDeviceNode { dev })
}

/// Copy `value` into an ioctl argument buffer.
fn copy_out<T: Copy>(data: &mut [u8], value: &T) -> Result<(), FsError> {
    let n = core::mem::size_of::<T>();
    // The caller's buffer is the wrong size for this structure.
    if data.len() < n {
        return Err(FsError::Invalid);
    }
    // SAFETY: the caller validated the length, and `T` is `Copy` with no
    // padding requirements beyond its own size.
    unsafe { core::ptr::copy_nonoverlapping(value as *const T as *const u8, data.as_mut_ptr(), n) };
    Ok(())
}

/// Register a character device instance under `name`.
pub fn register(name: &str, dev: Arc<dyn CharDevice>) -> Result<(), FsError> {
    let guard = DEV_DIR.lock();
    let dir = guard.as_ref().ok_or(FsError::NotFound)?;
    let mut devs = dir.devices.lock();
    if devs.contains_key(name) {
        return Err(FsError::Exists);
    }
    crate::log::kdebug!("devfs: registered /dev/{} ({})", name, dev.name());
    let node: VnodeRef = Arc::new(CharDeviceNode { dev });
    devs.insert(String::from(name), node.clone());
    // Record after the insert succeeded, so the reverse index never names a
    // path that resolve() would refuse.
    drop(devs);
    record(alloc::format!("/dev/{}", name), node);
    Ok(())
}

/// Register a block device instance under `name`.
pub fn register_block(name: &str, dev: Arc<dyn BlockDevice>) -> Result<(), FsError> {
    let guard = DEV_DIR.lock();
    let dir = guard.as_ref().ok_or(FsError::NotFound)?;
    let mut devs = dir.devices.lock();
    if devs.contains_key(name) {
        return Err(FsError::Exists);
    }
    crate::log::kdebug!("devfs: registered /dev/{} (block)", name);
    devs.insert(String::from(name), Arc::new(BlockDeviceNode { dev: Arc::clone(&dev) }));
    dir.blocks.lock().insert(String::from(name), dev);
    Ok(())
}

/// Register a network interface instance under `name`.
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

/// Every registered network interface, with its `/dev` name.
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

/// Every registered block device, with its `/dev` name.
pub fn block_devices() -> Vec<(String, Arc<dyn BlockDevice>)> {
    let guard = DEV_DIR.lock();
    let dir = match guard.as_ref() {
        Some(d) => d,
        None => return Vec::new(),
    };
    // A locked map guard must not dangle into the tail-expression position
    let blocks = dir.blocks.lock();
    blocks
        .iter()
        .map(|(name, dev)| (name.clone(), Arc::clone(dev)))
        .collect()
}
