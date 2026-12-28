// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! common infrastructure for samsara device drivers.

#![no_std]
#![warn(missing_docs)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use bitflags::bitflags;

pub type DriverResult<T> = Result<T, DriverError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DriverError {
    NotSupported = 1,
    NotFound = 2,
    InvalidArgument = 3,
    IoError = 4,
    Busy = 5,
    OutOfMemory = 6,
    NotReady = 7,
    PermissionDenied = 8,
    InvalidState = 9,
    Timeout = 10,
    InterruptNotHandled = 11,
    DmaError = 12,
    InvalidDmaAddress = 13,
    BufferTooSmall = 14,
    AlignmentError = 15,
    AlreadyClaimed = 16,
    NotClaimed = 17,
    /// hardware fault
    HardwareFault = 18,
    UnsupportedFeature = 19,
    Cancelled = 20,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum DeviceClass {
    Unknown = 0,
    Block = 1,
    Char = 2,
    Network = 3,
    Display = 4,
    Input = 5,
    Audio = 6,
    Usb = 7,
    Pci = 8,
    Nvme = 9,
    Ahci = 10,
    Serial = 11,
    Gpio = 12,
    InterruptController = 13,
    Timer = 14,
    Rtc = 15,
    Power = 16,
    Sensor = 17,
    Virtual = 18,
}

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct DeviceCapabilities: u64 {
        const READ = 1 << 0;
        const WRITE = 1 << 1;
        const SEEK = 1 << 2;
        const MAP = 1 << 3;
        const IOCTL = 1 << 4;
        const POLL = 1 << 29;
        const MMAP = 1 << 5;
        /// lock capability
        const LOCK = 1 << 6;
        const EXCLUSIVE = 1 << 7;
        const BLOCKING = 1 << 8;
        const NONBLOCKING = 1 << 9;
        const ASYNC = 1 << 10;
        const DMA = 1 << 11;
        const PIO = 1 << 12;
        /// mmio capability
        const MMIO = 1 << 13;
        const INTERRUPT = 1 << 14;
        const MSI = 1 << 15;
        const MSI_X = 1 << 16;
        const HOTPLUG = 1 << 17;
        const POWER_MANAGEMENT = 1 << 18;
        const HOT_UNPLUG = 1 << 19;
        const PARTITIONS = 1 << 20;
        const ENCRYPTION = 1 << 21;
        const COMPRESSION = 1 << 22;
        const TRIM = 1 << 23;
        const FLUSH = 1 << 24;
        const BARRIER = 1 << 25;
        const FUA = 1 << 26;
        const ZONED = 1 << 27;
        const NAMESPACE = 1 << 28;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DeviceId {
    pub bus: u32,
    pub device: u32,
    pub function: u8,
}

impl DeviceId {
    pub const fn new(bus: u32, device: u32, function: u8) -> Self {
        Self { bus, device, function }
    }
}

#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub class: DeviceClass,
    pub vendor_id: u16,
    pub device_id: u16,
    pub revision: u8,
    pub capabilities: DeviceCapabilities,
    pub name: String,
    pub driver_name: Option<String>,
}

pub struct DriverRegistration {
    pub name: &'static str,
    pub version: &'static str,
    pub classes: &'static [DeviceClass],
    pub capabilities: DeviceCapabilities,
}

pub trait DriverEntry: Send + Sync {
    fn probe(&mut self) -> DriverResult<Vec<DeviceInfo>>;
    fn attach(&mut self, device: DeviceInfo) -> DriverResult<()>;
    fn detach(&mut self, device_id: DeviceId) -> DriverResult<()>;
}

extern "Rust" {
    pub fn alloc_dma_pages(pages: usize) -> Option<u64>;

    pub fn free_dma_pages(phys: u64, pages: usize);

    pub fn phys_to_virt(phys: u64) -> u64;

    pub fn virt_to_phys(virt: u64) -> u64;

    /// map an mmio window uncached; returns the virtual address.
    pub fn map_device_mmio(phys: u64, size: u64) -> Option<u64>;
}

pub trait BlockDevice: Send + Sync {
    fn read_blocks(&self, lba: u64, blocks: &mut [u8]) -> DriverResult<usize>;

    fn write_blocks(&self, lba: u64, blocks: &[u8]) -> DriverResult<usize>;

    fn flush(&self) -> DriverResult<()>;

    fn block_size(&self) -> u32;

    fn num_blocks(&self) -> u64;

    /// Whether this device is a partition of a larger disk.
    fn is_partition(&self) -> bool {
        false
    }

    fn device_info(&self) -> DeviceInfo;
}

pub trait CharDevice: Send + Sync {
    fn read(&self, buf: &mut [u8]) -> usize;
    fn write(&self, buf: &[u8]) -> usize;
    fn has_data(&self) -> bool {
        false
    }
    /// Whether this device supports readiness notification.
    fn pollable(&self) -> bool {
        true
    }
    /// readiness mask for poll/epoll
    fn poll_events(&self, interest: u16) -> u16 {
        let mut ready = POLLOUT;
        if interest & POLLIN != 0 && self.has_data() {
            ready |= POLLIN;
        }
        ready
    }
    fn park(&self, _task: usize, _interest: u16) -> bool {
        false
    }
    fn unpark(&self, _task: usize) {}
    fn ioctl(&self, _cmd: u32, _data: &mut [u8]) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }
    fn is_terminal(&self) -> bool {
        false
    }
    fn acquire_session(&self, _sid: u32) {}
    fn mmap_phys(&self) -> Option<(u64, u64)> {
        None
    }
    /// A new descriptor was opened on this device.
    fn on_open(&self) {}
    /// The last reference to this device was closed.
    fn on_close(&self) {}
    fn name(&self) -> &'static str;
}

#[derive(Debug, Clone, Copy)]
pub struct PciAddress {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl PciAddress {
    pub const fn new(bus: u8, device: u8, function: u8) -> Self {
        Self { bus, device, function }
    }

    pub fn config_addr(self, offset: u8) -> u32 {
        0x8000_0000
            | ((self.bus as u32) << 16)
            | ((self.device as u32) << 11)
            | ((self.function as u32) << 8)
            | ((offset as u32) & 0xFC)
    }
}

#[derive(Debug, Clone)]
pub struct PciDeviceInfo {
    pub addr: (u8, u8, u8),
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u16,
    pub subclass: u8,
    pub prog_if: u8,
    pub revision: u8,
    pub bar: Vec<u64>,
    pub bar_size: Vec<u64>,
    pub irq_line: u8,
    pub irq_pin: u8,
    pub msi_cap_offset: Option<u8>,
    pub msix_cap_offset: Option<u8>,
    pub pcie_cap_offset: Option<u8>,
}

extern "Rust" {
    pub fn pci_read_config32(bus: u8, device: u8, function: u8, offset: u8) -> u32;
    pub fn pci_write_config32(bus: u8, device: u8, function: u8, offset: u8, value: u32);
    pub fn pci_find_class(class_code: u16) -> Vec<PciDeviceInfo>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LogLevel {
    Debug = 0,
    Info = 1,
    Warn = 2,
    Error = 3,
    Critical = 4,
}

extern "Rust" {
    pub fn log_debug(msg: &str);
    pub fn log_info(msg: &str);
    pub fn log_warn(msg: &str);
    pub fn log_error(msg: &str);
    pub fn log_critical(msg: &str);
}

#[macro_export]
macro_rules! kdebug {
    ($($arg:tt)*) => { unsafe { $crate::log_debug(&alloc::format!($($arg)*)) } };
}

#[macro_export]
macro_rules! kinfo {
    ($($arg:tt)*) => { unsafe { $crate::log_info(&alloc::format!($($arg)*)) } };
}

#[macro_export]
macro_rules! kwarn {
    ($($arg:tt)*) => { unsafe { $crate::log_warn(&alloc::format!($($arg)*)) } };
}

#[macro_export]
macro_rules! kerror {
    ($($arg:tt)*) => { unsafe { $crate::log_error(&alloc::format!($($arg)*)) } };
}

#[macro_export]
macro_rules! kcritical {
    ($($arg:tt)*) => { unsafe { $crate::log_critical(&alloc::format!($($arg)*)) } };
}

pub fn ticks() -> u64 {
    unsafe { time_ticks() }
}

pub fn timer_hz() -> u64 {
    unsafe { time_timer_hz() }
}

pub fn millis() -> u64 {
    unsafe { time_millis() }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum NodeKind {
    File = 0,
    Dir = 1,
    CharDevice = 2,
    Pipe = 3,
    Symlink = 4,
    Socket = 5,
}

impl NodeKind {
    pub const fn s_ifmt(self) -> u32 {
        match self {
            NodeKind::File => 0o100000,   // S_IFREG
            NodeKind::Dir => 0o040000,    // S_IFDIR
            NodeKind::CharDevice => 0o020000, // S_IFCHR
            NodeKind::Pipe => 0o010000,   // S_IFIFO
            NodeKind::Symlink => 0o120000, // S_IFLNK
            NodeKind::Socket => 0o140000, // S_IFSOCK
        }
    }
}

impl core::fmt::Display for NodeKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            NodeKind::File => write!(f, "file"),
            NodeKind::Dir => write!(f, "dir"),
            NodeKind::CharDevice => write!(f, "char"),
            NodeKind::Pipe => write!(f, "pipe"),
            NodeKind::Symlink => write!(f, "symlink"),
            NodeKind::Socket => write!(f, "socket"),
        }
    }
}

/// filesystem errors; the values are ABI errnos (negative).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum FsError {
    NotFound = -2,
    /// posix ENXIO: opening a FIFO for writing with no reader, nonblocking.
    NoDevice = -6,
    Busy = -16,
    Exists = -17,
    NotSupported = -38,
    NotADirectory = -20,
    IsADirectory = -21,
    BadDescriptor = -9,
    Permission = -1,
    AccessDenied = -13,
    Invalid = -22,
    WouldBlock = -11,
    OutOfSpace = -28,
    IoError = -5,
    IllegalSeek = -29,
    BrokenPipe = -32,
    Interrupted = -4,
    TooManyLinks = -40,
    DirectoryNotEmpty = -39,

    // socket errors, named for the posix error a caller branches on.

    NotASocket = -88,
    DestAddressRequired = -89,
    MessageTooLong = -90,
    /// posix EPROTOTYPE: protocol doesn't match the socket type.
    ProtocolType = -91,
    AddressFamilyNotSupported = -97,
    AddressInUse = -98,
    AddressNotAvailable = -99,
    OperationNotSupported = -95,
    AlreadyConnected = -106,
    NotConnected = -107,
    ConnectionReset = -104,
    ConnectionRefused = -111,
    Already = -114,
    InProgress = -115,
}

impl FsError {
    pub fn is_interrupted(self) -> bool {
        self == FsError::Interrupted
    }
}

impl From<FsError> for i64 {
    fn from(e: FsError) -> i64 {
        e as i64
    }
}

impl From<FsError> for i32 {
    fn from(e: FsError) -> i32 {
        e as i32
    }
}

pub const S_ISUID: u32 = 0o4000;
pub const S_ISGID: u32 = 0o2000;
pub const S_ISVTX: u32 = 0o1000;
pub const S_IRUSR: u32 = 0o400;
pub const S_IWUSR: u32 = 0o200;
pub const S_IXUSR: u32 = 0o100;
pub const S_IRGRP: u32 = 0o040;
pub const S_IWGRP: u32 = 0o020;
pub const S_IXGRP: u32 = 0o010;
pub const S_IROTH: u32 = 0o004;
pub const S_IWOTH: u32 = 0o002;
pub const S_IXOTH: u32 = 0o001;
pub const S_IRWXU: u32 = S_IRUSR | S_IWUSR | S_IXUSR;
pub const S_IRWXG: u32 = S_IRGRP | S_IWGRP | S_IXGRP;
pub const S_IRWXO: u32 = S_IROTH | S_IWOTH | S_IXOTH;
pub const S_PERM_MASK: u32 = 0o7777;
pub const S_ACC_MASK: u32 = 0o777;

pub const POLLIN: u16 = 0x001;
/// `poll` event: exceptional condition (e.g. a sysfs notification).
pub const POLLPRI: u16 = 0x002;
pub const POLLOUT: u16 = 0x004;
/// `poll` event: exceptional condition (e.g. a pipe write with no reader).
pub const POLLERR: u16 = 0x008;
pub const POLLHUP: u16 = 0x010;
/// `poll` event: fd not open; only ever a result, never an interest.
pub const POLLNVAL: u16 = 0x020;

pub type VnodeRef = Arc<dyn Vnode>;

pub trait Vnode: Send + Sync {
    fn kind(&self) -> NodeKind;
    fn read_at(&self, _offset: u64, _buf: &mut [u8]) -> Result<usize, FsError> {
        Err(FsError::NotSupported)
    }
    fn write_at(&self, _offset: u64, _buf: &[u8]) -> Result<usize, FsError> {
        Err(FsError::NotSupported)
    }
    /// device ioctl; `data` is a kernel-owned copy of the user buffer.
    fn ioctl(&self, _cmd: u32, _data: &mut [u8]) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }
    /// ioctl with the caller's task id, for devices whose answers depend on which fd asked.
    fn ioctl_as(&self, task: usize, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        let _ = task;
        self.ioctl(cmd, data)
    }
    /// the node's mappable physical range. defaults to [`Vnode::mmap_phys`].
    fn mmap_phys_for(&self, task: usize, _offset: u64) -> Option<(u64, u64)> {
        let _ = task;
        self.mmap_phys()
    }
    fn is_terminal(&self) -> bool {
        false
    }
    /// Whether this node has a real readiness implementation, i.e. Linux's `file_can_poll()`.
    fn pollable(&self) -> bool {
        false
    }
    fn acquire_session(&self, _sid: u32) {}
    fn lookup(&self, _name: &str) -> Result<VnodeRef, FsError> {
        Err(FsError::NotSupported)
    }
    fn create_child(
        &self,
        _name: &str,
        _kind: NodeKind,
        _uid: u32,
        _gid: u32,
        _mode: u32,
    ) -> Result<VnodeRef, FsError> {
        Err(FsError::NotSupported)
    }
    /// Create an unnamed regular file in this directory, for `O_TMPFILE`.
    fn create_anonymous_file(
        &self,
        _uid: u32,
        _gid: u32,
        _mode: u32,
    ) -> Result<VnodeRef, FsError> {
        Err(FsError::OperationNotSupported)
    }
    /// Create a character or block device node under this directory, as `mknod(2)` does.
    fn create_device_child(
        &self,
        _name: &str,
        _is_block: bool,
        _rdev: u32,
        _uid: u32,
        _gid: u32,
        _mode: u32,
    ) -> Result<VnodeRef, FsError> {
        Err(FsError::NotSupported)
    }
    fn remove_child(&self, _name: &str) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }
    fn attach_child(&self, _name: &str, _node: VnodeRef) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }
    fn disk_identity(&self) -> Option<(u64, u64, u32)> {
        None
    }
    fn mode(&self) -> u32 {
        0
    }
    /// Block devices are files for read/write purposes, but `stat` must report S_IFBLK so mkfs
    fn is_block(&self) -> bool {
        false
    }
    fn uid(&self) -> u32 {
        0
    }
    fn gid(&self) -> u32 {
        0
    }
    fn set_mode(&self, _mode: u32) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }
    /// replace owner uid/gid; `u32::MAX` leaves that side unchanged.
    fn set_owner(&self, _uid: u32, _gid: u32) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }
    fn truncate(&self) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }
    /// Resize a regular file to exactly `size` bytes, for `ftruncate(2)` and `fallocate(2)`.
    fn set_size(&self, _size: u64) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }
    fn mmap_phys(&self) -> Option<(u64, u64)> {
        None
    }
    /// Optional mmap hook for devices whose offsets are not linear windows:
    /// returns `(physical_start, max_len)` for a whole mapping starting at `offset`.
    fn mmap_phys_at(&self, _task: usize, _offset: u64, _len: u64) -> Option<(u64, u64)> {
        None
    }
    /// If this node is a DRM PRIME buffer, the backing resource id in the GPU driver.
    fn prime_resource(&self) -> Option<u32> {
        None
    }
    /// If this node is a kernel shared-memory object, the handle that owns its physical pages
    fn shared_handle(&self) -> Option<u64> {
        None
    }
    /// memfd sealing state, if this node supports `F_ADD_SEALS`.
    fn seals(&self) -> Option<u32> {
        None
    }
    /// Add memfd seals. Only nodes created with `MFD_ALLOW_SEALING` accept them.
    fn add_seals(&self, _seals: u32) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }
    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        Err(FsError::NotSupported)
    }
    fn symlink_target(&self) -> Option<String> {
        None
    }
    /// For magic links such as `/proc/<pid>/fd/<n>`, the inode the link resolves
    /// to when it has no path representation (for example an `O_TMPFILE` file).
    fn symlink_target_node(&self) -> Option<VnodeRef> {
        None
    }
    fn create_symlink(
        &self,
        _name: &str,
        _target: &str,
        _uid: u32,
        _gid: u32,
        _mode: u32,
    ) -> Result<VnodeRef, FsError> {
        Err(FsError::NotSupported)
    }
    fn readable_now(&self) -> bool {
        true
    }
    fn writable_now(&self) -> bool {
        true
    }

    /// Whether a write of exactly `buf` can succeed right now.
    fn writable_for(&self, _buf: &[u8]) -> bool {
        self.writable_now()
    }
    fn poll_events(&self, _interest: u16) -> u16 {
        let mut r = 0;
        if self.readable_now() {
            r |= POLLIN;
        }
        if self.writable_now() {
            r |= POLLOUT;
        }
        r
    }
    /// register `task` for a readiness wakeup, under this node's lock.
    fn poll_park(&self, _task: usize, interest: u16) -> bool {
        // only report ready for a direction the caller asked about.
        let mut ready = 0u16;
        if interest & POLLIN != 0 && self.readable_now() {
            ready |= POLLIN;
        }
        if interest & POLLOUT != 0 && self.writable_now() {
            ready |= POLLOUT;
        }
        ready & interest != 0
    }
    fn poll_cancel(&self, _task: usize) {}
    /// whether this node's own `read_at`/`write_at` block until io is possible.
    fn waits_in_io(&self) -> bool {
        true
    }
    /// Open a named FIFO node as a stream endpoint sharing its pipe state.
    ///
    /// `inode` is the filesystem node itself, kept for stat/chmod metadata.
    fn open_fifo(
        &self,
        _access: u32,
        _nonblock: bool,
        _inode: VnodeRef,
    ) -> Result<VnodeRef, FsError> {
        Err(FsError::NotSupported)
    }
    /// Park a write waiter that needs room for this particular buffer.
    fn poll_park_write(&self, task: usize, _buf: &[u8]) -> bool {
        self.poll_park(task, POLLOUT)
    }
    fn on_open(&self) {}
    fn on_close(&self) {}
    fn size_hint(&self) -> u64 {
        0
    }
    fn is_seekable(&self) -> bool {
        false
    }
    /// current length in bytes; what `lseek(fd, 0, SEEK_END)` must report.
    fn file_size(&self) -> u64 {
        0
    }
    fn inode(&self) -> u64 {
        0
    }
    /// A kernel-unique identifier for nodes that syscalls reach indirectly rather than through path lookup
    fn special_id(&self) -> Option<u64> {
        None
    }
    fn device(&self) -> u32 {
        0
    }
    /// Filesystem magic reported by `fstatfs`, such as `SYSFS_MAGIC` for `/sys`.
    fn fs_type(&self) -> u64 {
        0
    }
    /// Filesystem device number reported in `st_dev`.
    fn fs_dev(&self) -> u32 {
        self.device()
    }
    /// Device-node number reported in `st_rdev`; zero for non-device nodes.
    fn rdev(&self) -> u32 {
        0
    }
    fn mtime(&self) -> Option<(i64, u32)> {
        None
    }
    /// Set access and/or modification times.
    fn set_times(
        &self,
        _atime: Option<(i64, u32)>,
        _mtime: Option<(i64, u32)>,
    ) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }
}

extern "Rust" {
    pub fn vfs_resolve(path: &str) -> Result<VnodeRef, i32>;
    pub fn vfs_mount(path: &str, root: VnodeRef) -> Result<(), i32>;
    pub fn vfs_set_mount_source(path: &str, source: &str, fstype: &str);
    pub fn vfs_create(path: &str, kind: NodeKind) -> Result<VnodeRef, i32>;
    pub fn vfs_devfs_register(name: &str, dev: *mut ()) -> Result<(), i32>;
    pub fn vfs_devfs_register_block(name: &str, dev: *mut ()) -> Result<(), i32>;
    pub fn vfs_devfs_register_net(name: &str, dev: *mut ()) -> Result<(), i32>;
    pub fn vfs_devfs_register_in_dir(dir: &str, name: &str, dev: *mut ()) -> Result<(), i32>;
}

pub fn register_char_device_in_dir(
    dir: &str,
    name: &str,
    dev: Arc<dyn CharDevice>,
) -> DriverResult<()> {
    let raw = Box::into_raw(Box::new(dev)) as *mut ();
    let res = unsafe { vfs_devfs_register_in_dir(dir, name, raw) };
    if res.is_err() {
        // safety: `raw` came from `Box::into_raw` of a `Box<Arc<dyn CharDevice>>`.
        unsafe {
            let _ = *Box::from_raw(raw as *mut Arc<dyn CharDevice>);
        }
        Err(DriverError::IoError)
    } else {
        Ok(())
    }
}

pub fn register_char_device(name: &str, dev: Arc<dyn CharDevice>) -> DriverResult<()> {
    let raw = Box::into_raw(Box::new(dev)) as *mut ();
    let res = unsafe { vfs_devfs_register(name, raw) };
    if res.is_err() {
        // safety: `raw` came from `Box::into_raw` of a `Box<Arc<dyn CharDevice>>`.
        unsafe {
            let _ = *Box::from_raw(raw as *mut Arc<dyn CharDevice>);
        }
        Err(DriverError::IoError)
    } else {
        Ok(())
    }
}

/// Report the backing device and filesystem type of a mount
pub fn set_mount_source(path: &str, source: &str, fstype: &str) {
    unsafe { vfs_set_mount_source(path, source, fstype) }
}

pub fn register_block_device(name: &str, dev: Arc<dyn BlockDevice>) -> DriverResult<()> {
    let raw = Box::into_raw(Box::new(dev)) as *mut ();
    let res = unsafe { vfs_devfs_register_block(name, raw) };
    if res.is_err() {
        // safety: `raw` came from `Box::into_raw` of a `Box<Arc<dyn BlockDevice>>`.
        unsafe {
            let _ = *Box::from_raw(raw as *mut Arc<dyn BlockDevice>);
        }
        Err(DriverError::IoError)
    } else {
        Ok(())
    }
}

pub trait NetDevice: Send + Sync {
    fn transmit(&self, frame: &[u8]) -> DriverResult<usize>;

    fn receive(&self, buf: &mut [u8]) -> DriverResult<usize>;

    fn has_rx(&self) -> bool {
        false
    }

    fn mac_address(&self) -> [u8; 6];

    fn mtu(&self) -> u16;

    fn device_info(&self) -> DeviceInfo;
}

pub fn register_net_device(name: &str, dev: Arc<dyn NetDevice>) -> DriverResult<()> {
    let raw = Box::into_raw(Box::new(dev)) as *mut ();
    let res = unsafe { vfs_devfs_register_net(name, raw) };
    if res.is_err() {
        // safety: `raw` came from `Box::into_raw` of a `Box<Arc<dyn NetDevice>>`.
        unsafe {
            let _ = *Box::from_raw(raw as *mut Arc<dyn NetDevice>);
        }
        Err(DriverError::IoError)
    } else {
        Ok(())
    }
}

extern "Rust" {
    pub fn time_ticks() -> u64;
    pub fn time_timer_hz() -> u64;
    pub fn time_millis() -> u64;
}
