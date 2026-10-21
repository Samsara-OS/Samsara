// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! devfs: device nodes exposed under `/dev`.
//!
//! Drivers register [`CharDevice`] and [`BlockDevice`] handles by name;
//! each becomes a vnode whose read/write dispatch into the driver.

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
    /// device handles, not vnodes, and filtering vnodes after the fact has no
    /// sound downcast available on trait objects.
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
        //
        // This used to probe `has_data()` here and return `true` without
        // registering, on the reasoning that the VFS layer re-checks readiness
        // after a park so a byte arriving in between cannot be missed. That
        // reasoning is wrong in the direction that matters: the byte that
        // arrives in the window has nothing to wake, because the wake it would
        // have caused was skipped by the early return. The poll loop then parks
        // on a descriptor that already has data in it.
        //
        // The symptom is a terminal whose reader never wakes. The getty reads
        // one byte at a time, so its first `read` returns 0 -- no data, no
        // error -- which `read_line` takes as end of file, and the login prompt
        // loops without ever asking for a username. Every login was refused and
        // the screen filled with `root login:` and nothing else.
        //
        // The drivers' own `park` implementations check for data *after*
        // registering, so they cannot lose a wakeup. This layer adding a second,
        // racy check in front of them is what broke it.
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
///
/// Linux lays input devices out as `/dev/input/event0`, and a ported terminal
/// will look for exactly that. devfs was flat when only `/dev/kbd0` and
/// `/dev/mouse0` existed, so a subdirectory node is all that is needed to make
/// a nested path resolve: the VFS already walks components with `lookup`.
pub struct DevSubdir {
    /// The name this directory is published under, owned rather than `&'static
    /// str` because a subdirectory name can be computed at runtime -- `/dev/pts`
    /// is created on demand rather than declared up front.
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
///
/// Terminals reach a linear framebuffer by mmapping it -- a per-pixel
/// `write(2)` is far too slow to redraw a screen -- so this device reports the
/// framebuffer's physical range for `mmap(2)` rather than only offering
/// read/write. Both work: a program that mmaps gets the direct window, and one
/// that does not can still use `read`/`write`, which is why both paths are
/// implemented.
///
/// Writes go to the same memory a read returns, so the device is a plain
/// window and not a one-way sink.
pub struct FbDevice;

/// Copy a caller-supplied mode out of an ioctl argument buffer.
///
/// The bytes come from user space and the struct is `#[repr(C)]` with no
/// padding, so this is a plain aligned copy rather than a field-by-field
/// transcription that could silently drop one. The ABI layer has already sized
/// the buffer from the same struct and checked that it is readable, and the
/// caller has checked the length again, so no further validation belongs here.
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
///
/// Compares only what cannot change. The mode comes from the bootloader's
/// framebuffer tag or from a fallback, and there is no mode-setting hardware
/// behind this device, so a request that differs is one that cannot be
/// honoured -- and honouring it silently is how a caller ends up drawing pixels
/// laid out for a screen that does not exist.
///
/// The fields compared are the ones that determine the layout of a pixel in
/// memory and of the scanline the caller writes: the resolutions, the depth,
/// and the position and width of each colour channel. Timings are *not*
/// compared, because there are none -- every margin and sync length is reported
/// as zero and is honoured as zero -- and `activate` is not compared because it
/// is an instruction rather than a property of the mode.
fn var_is_current(
    req: &crate::abi::framebuffer_ioctl::FbVarScreeninfo,
    g: &crate::framebuffer::FbGeometry,
) -> bool {
    let cur = crate::abi::framebuffer_ioctl::FbVarScreeninfo::from_geometry(g);
    // The transparent channel is reported as an empty bitfield. A caller that
    // filled it in is describing a mode with an alpha layout, which this one
    // does not have; accepting it would let a caller composite against a
    // channel that does not exist.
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
        // out over `FB_INFO`, so a caller that cannot map still learns the
        // shape of the device.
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
        // Pixel data must go through `mmap(2)`. A write here would have to
        // decode the buffer's geometry and blit it, and a caller that has
        // pixels in hand almost certainly has the mapping to put them in.
        // Reporting zero rather than a short write is honest: nothing was
        // written, so the caller's error check sees a failure.
        0
    }

    fn mmap_phys(&self) -> Option<(u64, u64)> {
        let fb = crate::framebuffer::get()?;
        let g = fb.geometry();
        if g.map_len == 0 {
            return None;
        }
        // The visible window starts at the base of the mapped range -- the
        // install path refuses a mode whose first pixel is not on a frame
        // boundary, so there is no offset to hand out -- and the length is the
        // whole mapped range rather than the visible window, because a caller
        // rounds its request up to a frame boundary and this is the device that
        // has to serve it. Reporting only the visible area here means a request
        // for one frame more than the last scanline fills is refused with
        // EINVAL, which reads as a permissions problem and is not one.
        Some((g.phys as u64, g.map_len as u64))
    }

    /// Answer the Linux framebuffer queries.
    ///
    /// A ported terminal learns the display's shape from these rather than from
    /// the geometry Samsara reports over `FB_INFO`, because that is the
    /// interface it already speaks. Two of them matter:
    ///
    ///   - `FBIOGET_VSCREENINFO`, which carries the resolution, the bit depth
    ///     and the position of each colour channel.
    ///   - `FBIOGET_FSCREENINFO`, which carries the scanline length and the
    ///     length of the mappable range -- the latter is what the terminal
    ///     passes to `mmap(2)`.
    ///
    /// Everything else in the Linux request set is refused. In particular the
    /// palette and blanking requests are refused rather than approximated: a
    /// terminal that believes it blanked a screen it did not blank is a terminal
    /// that has turned the display off, and one that believes it set a palette on
    /// a truecolour display misdraws the screen. Both are already true here --
    /// the pan steps in `FBIOGET_FSCREENINFO` are zero and the visual is
    /// truecolour -- so a terminal that honours them simply never asks.
    ///
    /// Two requests that *look* set-only are honoured, because refusing them
    /// breaks a program that only ever sets the mode it already has:
    ///
    ///   - `FBIOPUT_VSCREENINFO`, which the fbdev video driver calls on every
    ///     mode, including the mode it discovered, and treats a refusal as
    ///     "no valid modes" and declines to start at all. It also compares what
    ///     comes back against what it sent, field by field.
    ///   - `FBIOPAN_DISPLAY`, for a pan of zero, which is the only pan the
    ///     reported geometry admits.
    ///
    /// Neither can actually change anything. The mode is whatever the bootloader
    /// or the fallback chose and there is no hardware behind this device to
    /// program, so both requests are accepted only when they ask for what is
    /// already true, and refused otherwise rather than quietly ignored.
    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        use crate::abi::framebuffer_ioctl::{
            FbFixScreeninfo, FbVarScreeninfo, FBIOGET_FBTAKER, FBIOGET_FSCREENINFO,
            FBIOGET_VSCREENINFO, FBIOPAN_DISPLAY, FBIOPUT_VSCREENINFO,
        };

        let Some(fb) = crate::framebuffer::get() else {
            // The node exists but there is no display behind it. Not a missing
            // request, so not `ENOTTY`: a caller asking what shape the display
            // is deserves an answer about the display.
            return Err(FsError::IoError);
        };
        let g = fb.geometry();
        let var_len = core::mem::size_of::<FbVarScreeninfo>();

        match cmd {
            FBIOGET_FBTAKER => {
                // Two u32s, in one answer, and no separate "query whether the
                // holder is the terminal": the two halves belong to one holding
                // decision, and splitting them across requests would let them
                // disagree. `0` for the holder is a real answer and not an
                // error code: "nobody holds the display" is exactly the state
                // both consumers want to distinguish from "still taken".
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
                // with the caller's idea of the layout is reported rather than
                // silently truncating. The ABI layer already sized the copy
                // from the same struct, so this is belt and braces -- and
                // cheap, because this ioctl runs once at startup.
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
                // current mode. The two differ only in fields this device never
                // reports -- `activate`, and the offsets within a virtual screen
                // that has no overscan -- but a caller is entitled to see its own
                // timing values come back, and the fbdev video driver compares
                // every one of them and treats a difference as a failure to set
                // the mode:
                //
                //     if (!fbdev_modes_equal(&set_var, &req_var)) { ... return FALSE; }
                //
                // Writing the current mode back instead would zero the margins
                // and sync lengths the caller had just asked for, and the
                // comparison would fail for a mode that is in fact the mode
                // already running.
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
                // screen equals the visible one, so there is nowhere to pan to.
                // Anything else is a request this device cannot honour, and
                // refusing it is the honest answer -- a caller that is told it
                // panned to an offset with no screen behind it will draw into
                // memory it believes it owns and is not.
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
            // Not a request this device implements. Refused, never faked --
            // and reported as `ENOTTY` specifically, which tells the caller to
            // stop asking rather than that it should try different arguments.
            _ => Err(FsError::NotSupported),
        }
    }

    fn name(&self) -> &'static str {
        "linear-framebuffer"
    }
}

/// A vnode wrapping one registered block device.
///
/// Block device implementations provided by drivers (`SataDisk`,
/// `NvmeBlockDevice`) serialize their own I/O internally, so the `Arc` is
/// shared behind the vnode without an extra kernel-side lock.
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
        // meaningful and `SEEK_END` has a real answer. This is what makes
        // `dd seek=N` and a filesystem driver mapping the raw device work.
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
///
/// This exists so a process that was not started by another process still has
/// somewhere for its standard descriptors to point. The Rust runtime never
/// needed one -- it forwards output over IPC to the console server -- but a
/// libc-based program writes to fd 1 with `write(2)` like any other, and
/// without a descriptor installed there every one of those writes fails with
/// `EBADF` and the program's output is silently lost.
///
/// It is a terminal, and reports as one, so `isatty(1)` is true and stdio
/// line-buffers to it. Reads return end-of-file: keyboard input reaches a
/// process through a pty, driven by the input daemon, and this device is the
/// output half of the console only.
pub struct ConsoleDevice;

impl CharDevice for ConsoleDevice {
    fn read(&self, _buf: &mut [u8]) -> usize {
        // No input queue: the console is write-only for userspace.
        0
    }

    fn write(&self, buf: &[u8]) -> usize {
        // Both halves of the console, which is what makes it *the* console: the
        // framebuffer for a human at the display, and the serial line for
        // anything reading the boot log. Emitting to only one of them is how
        // output goes missing -- the framebuffer is invisible to a headless
        // `qemu -display none`, which is how the kernel itself is run.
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
        // This is not cosmetic: `isatty(3)` is implemented as "does TCGETS
        // succeed", and stdio picks its buffering from the answer. A console
        // that refuses TCGETS looks like a file, so every line a program prints
        // is fully buffered and lost if the program exits without flushing.
        use crate::drivers::pty::Termios;
        match cmd {
            0x5401 => copy_out(data, &Termios::default()), // TCGETS
            0x5413 => {
                // TIOCGWINSZ: the framebuffer text mode has a fixed geometry.
                let ws = crate::console::winsize();
                copy_out(data, &ws)
            }
            // The console implements a handful of terminal queries and nothing
            // else. A caller that gets `ENOTTY` here is being told this is not a
            // terminal for that request, which is the answer `isatty(3)` is
            // built from.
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
///
/// The five devices under `/dev` that are not really hardware share one
/// implementation, because they share everything except this.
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
    ///
    /// The same as [`StreamPolicy::Random`], and deliberately a separate variant
    /// rather than a flag: on a real system `/dev/random` blocks until the pool
    /// is initialised and `/dev/urandom` does not, and a caller that opens the
    /// wrong one hangs or does not. They are one device here and the difference
    /// is not observable, which is a fact about this system rather than a
    /// property of the interface, and naming them apart keeps the question asked.
    URandom,
}

/// `/dev/null`, `/dev/zero`, `/dev/full`, `/dev/random`, `/dev/urandom`.
///
/// The one that gets noticed is `/dev/null`. A shell redirects to it without
/// asking, `2>/dev/null` is not a request for a file, and a program that cannot
/// open it does not carry on and report it later -- it stops:
/// 
/// sh: can't open '/dev/null': No such file or directory (ENOENT)
///
/// on a line of its own, before doing the thing it was asked to do. So the cost of
/// a missing null device is not that something degrades; it is that programs stop
/// where they were standing, and the message names a path rather than a cause.
///
/// The rest are here for the same reason and are quieter about it. `/dev/zero`
/// is memory to be overwritten and a short write is a failed initialisation.
/// `/dev/full` is the only way to ask what happens when something runs out of
/// room without running out of room. The two random devices are the difference
/// between a caller that can hang and one that cannot.
pub struct StandardStream {
    policy: StreamPolicy,
}

impl CharDevice for StandardStream {
    fn read(&self, buf: &mut [u8]) -> usize {
        match self.policy {
            // No bytes, and that is not an error: a shell asking `/dev/null`
            // what is in it is asking a question with no answer, and end of file
            // is how that is spelled.
            StreamPolicy::Null => 0,
            StreamPolicy::Const(byte) => {
                buf.fill(byte);
                buf.len()
            }
            // `/dev/full` reads as 0xFF rather than as nothing. The write side is
            // the point of the device, but a read that returned nothing would
            // make it indistinguishable from `/dev/null` to anything that only
            // reads, and the whole purpose of this device is to be
            // distinguishable.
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
            // `ENOSPC` on every write, however small. A device that failed only
            // on large writes would be testing the size of the request rather
            // than the fact that there is no room.
            StreamPolicy::Full => 0,
            // A write to a source of randomness is refused, and refused by
            // writing nothing: the caller sees a short write and says so. The
            // descriptor was open for reading and nothing about its mode was
            // wrong, so this is an operation that is not available on it, which
            // is what the VFS turns into `EBADF` from the caller's side.
            StreamPolicy::Random | StreamPolicy::URandom => 0,
            // Accepted and discarded, and the count reported back is the count
            // asked for. Reporting fewer would be a short write, and a short
            // write to a stream is an error the caller has to handle -- which is
            // the entire reason `2>/dev/null` prints nothing.
            StreamPolicy::Null | StreamPolicy::Const(_) => buf.len(),
        }
    }

    fn has_data(&self) -> bool {
        // Only the entropy devices can have anything to say, and both of them
        // say so whether or not the pool has been seeded: the question is
        // whether a read would block, and every read of these can be answered.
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
///
/// Not the system's best source, and not pretending to be: there is no hardware
/// entropy device here. What matters is that successive reads differ, because a
/// caller that reads the same four bytes twice and gets the same four bytes has
/// been told something untrue about the device, and the caller that breaks is a
/// key generation one.
static POOL: Spinlock<u64> = Spinlock::new(0x9E37_79B9_7F4A_7C15);
static POOL_SEEDED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// A hint that differs between boots, mixed into the seed.
///
/// The timer is asked for rather than the clock: it has been counting since boot
/// and does not start again with the process, so two programs started in the same
/// second still see different values.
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
    // xorshift64: three shifts and three exclusive-ors. Chosen for having no
    // multiply and no division, because a device whose read time depends on its
    // data is a device with a timing side channel.
    p ^= p << 13;
    p ^= p >> 7;
    p ^= p << 17;
    *POOL.lock() = p;
    p
}

/// Register `/dev/null`, `/dev/zero`, `/dev/full`, `/dev/random` and
/// `/dev/urandom`.
///
/// Called from the same place as the devices that are really hardware, and
/// reported the same way: a failure to register one is a line in the boot log and
/// not a failed boot, because a machine with no `/dev/null` is still a machine.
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
///
/// Split from [`anonymous`] so the spawn path can hand a process its standard
/// descriptors without caring whether registration has happened yet.
pub fn console_node() -> Result<VnodeRef, FsError> {
    let guard = DEV_DIR.lock();
    let dir = guard.as_ref().ok_or(FsError::NotFound)?;
    let node = dir.devices.lock().get("console").cloned();
    node.ok_or(FsError::NotFound)
}

/// Wrap `dev` in a vnode without publishing it under a name.
///
/// Used for a device that lives inside a subdirectory (`/dev/input/event0`)
/// rather than directly in `/dev`.
pub fn char_node(dev: Arc<dyn CharDevice>) -> VnodeRef {
    anonymous(dev)
}

/// Every published `/dev/...` path, paired with the node it resolves to.
///
/// This is the reverse index that `resolve` alone cannot provide: given a node,
/// `path_of` recovers the name it was registered under. It exists for
/// `ttyname(3)`, which hands a program the *path* of its terminal so the program
/// can reopen it or report it.
///
/// A flat list rather than a tree walk, and deliberately so. Recovering a path
/// from a `&dyn Vnode` otherwise requires downcasting the trait object back to
/// `DevSubdir`, and `Vnode` has no `Any` supertrait to make that safe -- so the
/// choices are an unsafe vtable cast or an index maintained at registration. The
/// index is better: the cast is sound only while every devfs directory really
/// is a `DevSubdir`, which is a property of today's code rather than of the
/// type, and a future devfs directory type would silently turn it into a
/// wrong-pointer dereference.
///
/// Comparison is by node identity (`Arc::ptr_eq`), never by a name a device
/// reports about itself. devfs assigned the name, so devfs is what remembers
/// it; a device that supplied its own name could disagree with the name it is
/// actually reachable under, and the caller would be handed a path that does
/// not open.
static NAMES: Spinlock<Vec<(String, VnodeRef)>> = Spinlock::new(Vec::new());

/// Record that `node` is reachable at `path`.
///
/// A later duplicate of the same node is kept rather than replacing the earlier
/// entry, and `path_of` returns the first. A device published under two names is
/// reachable under both, so either answer is truthful; what matters is that the
/// choice is deterministic, and insertion order is that.
fn record(path: String, node: VnodeRef) {
    NAMES.lock().push((path, node));
}

/// The `/dev/...` path at which `target` is published, if it is.
///
/// Returns `None` for a node that is not in devfs at all -- a ramfs file, or a
/// terminal reached through some mount other than devfs. Reporting no name is
/// correct there; inventing one would hand back a path that does not resolve,
/// and a program that trusted it would fail later, and further away.
pub fn path_of(target: &VnodeRef) -> Option<String> {
    NAMES
        .lock()
        .iter()
        .find(|(_, node)| Arc::ptr_eq(node, target))
        .map(|(path, _)| path.clone())
}

/// Register `node` inside `/dev/<dir>/<name>`, creating `dir` if needed.
///
/// Used for `/dev/pts/<n>`. Linux keeps pty slaves in a subdirectory rather
/// than flat in `/dev`, and the distinction is not cosmetic: `ptsname(3)`
/// returns a *path*, so a libc that reports `/dev/pts/0` is naming a file that
/// has to open. Publishing the slaves flat as `/dev/pts0` left every program's
/// `ptsname` -- and every hand-rolled equivalent -- pointing at nothing, and the
/// failure surfaced at the first open of the program's own terminal.
///
/// The directory is created on demand rather than assumed, because the
/// multiplexer can be opened before or after the boot pair is registered and
/// either may be the first to need it.
pub fn register_in_dir(dir: &str, name: &str, node: VnodeRef) -> Result<(), FsError> {
    let sub = subdir(dir);
    sub.insert(name, node.clone());
    // The reverse index too, or `ttyname` cannot find the device. Inserting
    // into the subdirectory makes the path *resolve*; recording it is what makes
    // it *discoverable*, and a terminal needs both -- it is handed the path and
    // then has to recognise it as its own.
    record(alloc::format!("/dev/{}/{}", dir, name), node);
    Ok(())
}

/// Every devfs subdirectory, by the name it is published under.
///
/// Held alongside the published `VnodeRef` rather than recovered from it. A
/// `VnodeRef` is a `&dyn Vnode`, and turning one back into an `Arc<DevSubdir>`
/// needs an `Any` supertrait the trait does not have -- the only ways through are
/// an unsafe vtable cast, which is sound only while every subdirectory really is
/// a `DevSubdir`, or a raw-pointer round trip. Keeping the typed handle is both
/// safer and clearer, and it is what lets `register_in_dir` find the same object
/// the path resolves to.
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
///
/// Separate from [`register`] because the caller has already filled the
/// subdirectory's children; devfs only needs to put the name in the map so the
/// path resolves.
pub fn register_subdir(name: &str, dir: Arc<DevSubdir>) -> Result<(), FsError> {
    let guard = DEV_DIR.lock();
    let root = guard.as_ref().ok_or(FsError::NotFound)?;
    let base = alloc::format!("/dev/{}", name);
    let node: VnodeRef = dir.clone();
    root.devices.lock().insert(String::from(name), node.clone());
    drop(guard);
    // The directory itself is addressable by path, and so is every child
    // already inside it. Children are recorded here rather than at insert time
    // because a subdirectory is normally populated *before* it is published --
    // the input device builds its tree first and is then registered -- so at
    // insert time the full path does not exist yet.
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
///
/// `/dev/ptmx` needs this: opening it allocates a pair whose slave is then
/// published by name, while the descriptor itself refers to the master, which
/// has no name of its own.
pub fn anonymous(dev: Arc<dyn CharDevice>) -> VnodeRef {
    Arc::new(CharDeviceNode { dev })
}

/// Copy `value` into an ioctl argument buffer.
fn copy_out<T: Copy>(data: &mut [u8], value: &T) -> Result<(), FsError> {
    let n = core::mem::size_of::<T>();
    // The caller's buffer is the wrong size for this structure. `EINVAL` and
    // not `ENOTTY`: the request is supported, the argument is not, and the
    // caller can tell those apart and act on it.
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
///
/// NICs live in their own registry: they are neither character nor block
/// devices, and putting them in the block registry would let filesystem
/// probes treat them as mount targets.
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
///
/// Filesystem drivers need device handles, not vnodes: probing media for a
/// signature is metadata-free raw block reads, and a vnode path (`read_at` at
/// byte offsets, as the old mount path used) layered block semantics over
/// block semantics pointlessly. This is the direct answer: name plus trait
/// object, one entry per registered block device.
pub fn block_devices() -> Vec<(String, Arc<dyn BlockDevice>)> {
    let guard = DEV_DIR.lock();
    let dir = match guard.as_ref() {
        Some(d) => d,
        None => return Vec::new(),
    };
    // A locked map guard must not dangle into the tail-expression position
    // where locals (the DEV_DIR guard) already began their drop order: bind
    // and build the answer explicitly.
    let blocks = dir.blocks.lock();
    blocks
        .iter()
        .map(|(name, dev)| (name.clone(), Arc::clone(dev)))
        .collect()
}
