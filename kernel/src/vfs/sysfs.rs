// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! sysfs: the `/sys` hierarchy udev enumerates.

use super::{FsError, NodeKind, Vnode, VnodeRef};

/// `SYSFS_MAGIC`: the filesystem magic `fstatfs` reports for `/sys`.
pub const SYSFS_MAGIC: u64 = 0x6265_6572;
/// Filesystem device number reported in `st_dev` for sysfs nodes.
const SYSFS_DEV: u32 = 0x5359;
use crate::sync::Spinlock;
use crate::task::TaskId;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// `SEQNUM` for kernel uevents. Linux increments it for every emitted event.
static UEVENT_SEQNUM: AtomicU64 = AtomicU64::new(1);

/// Unique, nonzero inode numbers for sysfs nodes.
static NEXT_INO: AtomicU64 = AtomicU64::new(0x1000);
fn next_ino() -> u64 {
    NEXT_INO.fetch_add(1, Ordering::Relaxed)
}

/// A writable sysfs `uevent` attribute.
///
/// Reading returns the device properties. Writing an action such as `add` or
/// `change` emits a kobject uevent to the kernel netlink group, exactly as the
/// sysfs attribute does on Linux.
struct UeventFile {
    ino: u64,
    devpath: String,
    subsystem: String,
    properties: String,
}

impl Vnode for UeventFile {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn mode(&self) -> u32 {
        0o644
    }

    fn fs_type(&self) -> u64 {
        SYSFS_MAGIC
    }
    fn inode(&self) -> u64 {
        self.ino
    }

    fn device(&self) -> u32 {
        SYSFS_DEV
    }


    fn pollable(&self) -> bool {
        true
    }

    fn is_seekable(&self) -> bool {
        true
    }

    fn file_size(&self) -> u64 {
        self.properties.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let content = self.properties.as_bytes();
        let start = (offset as usize).min(content.len());
        let end = (start + buf.len()).min(content.len());
        let n = end - start;
        buf[..n].copy_from_slice(&content[start..end]);
        Ok(n)
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        if offset != 0 {
            return Ok(0);
        }
        let action = core::str::from_utf8(buf)
            .map_err(|_| FsError::Invalid)?
            .trim();
        if action.is_empty() {
            return Err(FsError::Invalid);
        }
        // The kernel rejects an action that would break the uevent framing.
        if action.bytes().any(|b| b == b'/' || b == b'\0' || b.is_ascii_whitespace()) {
            return Err(FsError::Invalid);
        }
        let seq = UEVENT_SEQNUM.fetch_add(1, Ordering::Relaxed);
        let mut data = Vec::new();
        // The netlink payload starts with `action@devpath\0`; libudev uses it
        // to reject messages that did not come from the kernel.
        data.extend_from_slice(action.as_bytes());
        data.push(b'@');
        data.extend_from_slice(self.devpath.as_bytes());
        data.push(0);
        for (key, value) in [
            ("ACTION", action),
            ("DEVPATH", self.devpath.as_str()),
            ("SUBSYSTEM", self.subsystem.as_str()),
        ] {
            data.extend_from_slice(key.as_bytes());
            data.push(b'=');
            data.extend_from_slice(value.as_bytes());
            data.push(0);
        }
        data.extend_from_slice(alloc::format!("SEQNUM={}", seq).as_bytes());
        data.push(0);
        for line in self.properties.split('\n') {
            if line.is_empty() {
                continue;
            }
            data.extend_from_slice(line.as_bytes());
            data.push(0);
        }
        crate::netlink::broadcast_kernel_uevent(&data);
        Ok(buf.len())
    }

    fn size_hint(&self) -> u64 {
        self.properties.len() as u64
    }
}

fn uevent_file(devpath: &str, subsystem: &str, properties: &str) -> VnodeRef {
    Arc::new(UeventFile {
        ino: next_ino(),
        devpath: String::from(devpath),
        subsystem: String::from(subsystem),
        properties: String::from(properties),
    })
}

/// A static sysfs file. `size_hint` is its exact length, and reads after eof return zero
struct SysFile {
    ino: u64,
    content: &'static [u8],
}

impl Vnode for SysFile {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn mode(&self) -> u32 {
        0o444
    }

    fn fs_type(&self) -> u64 {
        SYSFS_MAGIC
    }
    fn inode(&self) -> u64 {
        self.ino
    }

    fn device(&self) -> u32 {
        SYSFS_DEV
    }


    fn pollable(&self) -> bool {
        true
    }

    fn is_seekable(&self) -> bool {
        true
    }

    fn file_size(&self) -> u64 {
        self.content.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let start = (offset as usize).min(self.content.len());
        let end = (start + buf.len()).min(self.content.len());
        let n = end - start;
        buf[..n].copy_from_slice(&self.content[start..end]);
        Ok(n)
    }

    fn size_hint(&self) -> u64 {
        self.content.len() as u64
    }
}

/// A generated sysfs file, for values that change while the system runs.
struct SysAttr {
    ino: u64,
    generate: Box<dyn Fn() -> Vec<u8> + Send + Sync>,
}

impl Vnode for SysAttr {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn mode(&self) -> u32 {
        0o444
    }

    fn fs_type(&self) -> u64 {
        SYSFS_MAGIC
    }
    fn inode(&self) -> u64 {
        self.ino
    }

    fn device(&self) -> u32 {
        SYSFS_DEV
    }


    fn pollable(&self) -> bool {
        true
    }

    fn is_seekable(&self) -> bool {
        true
    }

    fn file_size(&self) -> u64 {
        (self.generate)().len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let content = (self.generate)();
        let start = (offset as usize).min(content.len());
        let end = (start + buf.len()).min(content.len());
        let n = end - start;
        buf[..n].copy_from_slice(&content[start..end]);
        Ok(n)
    }

    fn size_hint(&self) -> u64 {
        (self.generate)().len() as u64
    }
}

/// A sysfs symlink. The target is stored verbatim and returned by `symlink_target`
struct SysLink {
    ino: u64,
    target: String,
}

impl Vnode for SysLink {
    fn kind(&self) -> NodeKind {
        NodeKind::Symlink
    }

    fn mode(&self) -> u32 {
        0o777
    }

    fn fs_type(&self) -> u64 {
        SYSFS_MAGIC
    }
    fn inode(&self) -> u64 {
        self.ino
    }

    fn device(&self) -> u32 {
        SYSFS_DEV
    }


    fn symlink_target(&self) -> Option<String> {
        Some(self.target.clone())
    }
}

/// A sysfs directory.
struct SysDir {
    ino: u64,
    entries: BTreeMap<String, VnodeRef>,
}

impl Vnode for SysDir {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn mode(&self) -> u32 {
        0o555
    }

    fn fs_type(&self) -> u64 {
        SYSFS_MAGIC
    }
    fn inode(&self) -> u64 {
        self.ino
    }

    fn device(&self) -> u32 {
        SYSFS_DEV
    }


    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        self.entries.get(name).cloned().ok_or(FsError::NotFound)
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        Ok(self
            .entries
            .iter()
            .map(|(name, node)| (name.clone(), node.kind()))
            .collect())
    }
}

/// `CGROUP2_SUPER_MAGIC`: what `statfs("/sys/fs/cgroup")` must report.
pub const CGROUP2_MAGIC: u64 = 0x6367_7270;

struct CgroupFile {
    ino: u64,
    data: Spinlock<String>,
}

impl CgroupFile {
    fn new(initial: &str) -> VnodeRef {
        Arc::new(CgroupFile {
            ino: next_ino(),
            data: Spinlock::new(String::from(initial)),
        })
    }
}

impl Vnode for CgroupFile {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn mode(&self) -> u32 {
        0o666
    }

    fn fs_type(&self) -> u64 {
        CGROUP2_MAGIC
    }
    fn inode(&self) -> u64 {
        self.ino
    }

    fn device(&self) -> u32 {
        SYSFS_DEV
    }


    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let data = self.data.lock();
        let content = data.as_bytes();
        let start = (offset as usize).min(content.len());
        let end = (start + buf.len()).min(content.len());
        let n = end - start;
        buf[..n].copy_from_slice(&content[start..end]);
        Ok(n)
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        if offset != 0 {
            return Ok(0);
        }
        let text = core::str::from_utf8(buf).map_err(|_| FsError::Invalid)?;
        let mut data = self.data.lock();
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            *data = String::from(trimmed);
        }
        Ok(buf.len())
    }

    fn truncate(&self) -> Result<(), FsError> {
        self.data.lock().clear();
        Ok(())
    }

    fn size_hint(&self) -> u64 {
        self.data.lock().len() as u64
    }
}

struct CgroupDir {
    ino: u64,
    files: BTreeMap<String, VnodeRef>,
    children: Spinlock<BTreeMap<String, VnodeRef>>,
}

fn cgroup_dir() -> Arc<CgroupDir> {
    let mut files = BTreeMap::new();
    for (name, value) in [
        ("cgroup.controllers", "cpuset cpu io memory pids\n"),
        ("cgroup.subtree_control", ""),
        ("cgroup.procs", ""),
        ("cgroup.threads", ""),
        ("cgroup.events", "populated 0\n"),
        ("cgroup.type", "domain\n"),
    ] {
        files.insert(String::from(name), CgroupFile::new(value));
    }
    Arc::new(CgroupDir {
        ino: next_ino(),
        files,
        children: Spinlock::new(BTreeMap::new()),
    })
}

impl Vnode for CgroupDir {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn mode(&self) -> u32 {
        0o755
    }

    fn fs_type(&self) -> u64 {
        CGROUP2_MAGIC
    }
    fn inode(&self) -> u64 {
        self.ino
    }

    fn device(&self) -> u32 {
        SYSFS_DEV
    }


    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        if let Some(node) = self.children.lock().get(name) {
            return Ok(node.clone());
        }
        self.files.get(name).cloned().ok_or(FsError::NotFound)
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        let mut out: Vec<(String, NodeKind)> = self
            .files
            .iter()
            .map(|(name, node)| (name.clone(), node.kind()))
            .collect();
        for (name, node) in self.children.lock().iter() {
            out.push((name.clone(), node.kind()));
        }
        out.sort();
        Ok(out)
    }

    fn create_child(
        &self,
        name: &str,
        kind: NodeKind,
        _uid: u32,
        _gid: u32,
        _mode: u32,
    ) -> Result<VnodeRef, FsError> {
        let mut children = self.children.lock();
        if children.contains_key(name) || self.files.contains_key(name) {
            return Err(FsError::Exists);
        }
        let node: VnodeRef = match kind {
            NodeKind::Dir => cgroup_dir(),
            _ => CgroupFile::new(""),
        };
        children.insert(String::from(name), node.clone());
        Ok(node)
    }

    fn remove_child(&self, name: &str) -> Result<(), FsError> {
        self.children
            .lock()
            .remove(name)
            .map(|_| ())
            .ok_or(FsError::NotFound)
    }
}

fn dir(entries: Vec<(&str, VnodeRef)>) -> VnodeRef {
    let mut map = BTreeMap::new();
    for (name, node) in entries {
        map.insert(String::from(name), node);
    }
    Arc::new(SysDir { ino: next_ino(), entries: map })
}

fn file(content: &'static [u8]) -> VnodeRef {
    Arc::new(SysFile { ino: next_ino(), content })
}

#[allow(dead_code)]
fn attr(generate: impl Fn() -> Vec<u8> + Send + Sync + 'static) -> VnodeRef {
    Arc::new(SysAttr {
        ino: next_ino(),
        generate: Box::new(generate),
    })
}

/// `/sys/class/tty/tty0/active`, the VT elogind watches for console switches.
///
/// Like Linux sysfs, normal read/write readiness is always true, while
/// `POLLPRI`/`EPOLLPRI` fires only after the active VT changes. The pending
/// notification is acknowledged when the file is read.
static ACTIVE_VT_PENDING: AtomicBool = AtomicBool::new(false);
static ACTIVE_VT_WAITERS: Spinlock<Vec<TaskId>> = Spinlock::new(Vec::new());

/// Wake pollers of `/sys/class/tty/tty0/active` after a VT switch.
pub fn notify_active_vt() {
    ACTIVE_VT_PENDING.store(true, Ordering::Release);
    let wake = core::mem::take(&mut *ACTIVE_VT_WAITERS.lock());
    for task in wake {
        crate::task::sched::wake(task);
    }
}

struct ActiveVtFile {
    ino: u64,
}

impl ActiveVtFile {
    fn content() -> String {
        alloc::format!("tty{}\n", crate::vt::active())
    }
}

impl Vnode for ActiveVtFile {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn mode(&self) -> u32 {
        0o444
    }

    fn fs_type(&self) -> u64 {
        SYSFS_MAGIC
    }
    fn inode(&self) -> u64 {
        self.ino
    }

    fn device(&self) -> u32 {
        SYSFS_DEV
    }


    fn pollable(&self) -> bool {
        true
    }

    fn is_seekable(&self) -> bool {
        true
    }

    fn file_size(&self) -> u64 {
        Self::content().len() as u64
    }

    fn size_hint(&self) -> u64 {
        self.file_size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let content = Self::content();
        let bytes = content.as_bytes();
        let start = (offset as usize).min(bytes.len());
        let end = (start + buf.len()).min(bytes.len());
        let n = end - start;
        buf[..n].copy_from_slice(&bytes[start..end]);
        if offset == 0 {
            ACTIVE_VT_PENDING.store(false, Ordering::Release);
        }
        Ok(n)
    }

    fn poll_events(&self, _interest: u16) -> u16 {
        let mut ready = driver_common::POLLIN | driver_common::POLLOUT;
        if ACTIVE_VT_PENDING.load(Ordering::Acquire) {
            ready |= driver_common::POLLPRI;
        }
        ready
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        if interest & driver_common::POLLPRI == 0 {
            return true;
        }
        let cur = TaskId(task);
        let mut waiters = ACTIVE_VT_WAITERS.lock();
        if ACTIVE_VT_PENDING.load(Ordering::Acquire) {
            return true;
        }
        if !waiters.contains(&cur) {
            waiters.push(cur);
        }
        false
    }

    fn poll_cancel(&self, task: usize) {
        let cur = TaskId(task);
        ACTIVE_VT_WAITERS.lock().retain(|t| *t != cur);
    }
}

fn active_vt_file() -> VnodeRef {
    Arc::new(ActiveVtFile { ino: next_ino() })
}

fn link(target: &str) -> VnodeRef {
    Arc::new(SysLink {
        ino: next_ino(),
        target: String::from(target),
    })
}

/// The path a PCI device has in `/sys/devices`.
fn pci_path() -> Option<String> {
    let dev = crate::io::pci::find_device(0x1234, 0x1111)?;
    let a = dev.addr;
    Some(alloc::format!(
        "pci0000:{:02x}/0000:{:02x}:{:02x}.{}",
        a.bus,
        a.bus,
        a.device,
        a.function
    ))
}

/// `DRM` major and the minor of `card0`, and the framebuffer major/minor
const DRM_MAJOR: u32 = 226;
const FB_MAJOR: u32 = 29;
const INPUT_MAJOR: u32 = 13;

/// Build `/sys` from the devices this kernel has.
pub fn new_root() -> VnodeRef {
    let (root_bus_name, device_name) = match pci_path() {
        Some(path) => {
            let mut parts = path.splitn(2, '/');
            (
                String::from(parts.next().unwrap_or("pci0000:00")),
                String::from(parts.next().unwrap_or("0000:00:02.0")),
            )
        }
        None => (String::from("pci0000:00"), String::from("0000:00:02.0")),
    };
    let pci_devpath = alloc::format!("/devices/{}/{}", root_bus_name, device_name);
    let card_devpath = alloc::format!("{}/drm/card0", pci_devpath);
    let fb_devpath = alloc::format!("{}/graphics/fb0", pci_devpath);

    // PCI function, DRM card and framebuffer
    let mut pci_entries: Vec<(&str, VnodeRef)> = alloc::vec![
        (
            "uevent",
            uevent_file(
                &pci_devpath,
                "pci",
                "DRIVER=bochs-drm\nPCI_CLASS=30000\nPCI_ID=1234:1111\nPCI_SLOT_NAME=0000:00:02.0\n",
            ),
        ),
        ("subsystem", link("../../../bus/pci")),
        ("boot_vga", file(b"1\n")),
    ];

    let card = dir(alloc::vec![
        (
            "uevent",
            uevent_file(
                &card_devpath,
                "drm",
                "MAJOR=226\nMINOR=0\nDEVNAME=dri/card0\nDEVTYPE=drm_minor\n",
            ),
        ),
        ("dev", file(b"226:0\n")),
        ("subsystem", link("../../../../../class/drm")),
        ("device", link("../..")),
    ]);
    let fb = dir(alloc::vec![
        (
            "uevent",
            uevent_file(
                &fb_devpath,
                "graphics",
                "MAJOR=29\nMINOR=0\nDEVNAME=fb0\nDEVTYPE=graphics\n",
            ),
        ),
        ("dev", file(b"29:0\n")),
        ("subsystem", link("../../../../../class/graphics")),
        ("device", link("../..")),
    ]);
    pci_entries.push(("drm", dir(alloc::vec![("card0", card)])));
    pci_entries.push(("graphics", dir(alloc::vec![("fb0", fb)])));
    let pci = dir(pci_entries);

    // virtio-gpu exposes a VirGL render node on the same DRM class.
    let vgpu = crate::io::pci::find_device(0x1af4, 0x1050).map(|d| {
        let a = d.addr;
        let vbus = alloc::format!("pci0000:{:02x}", a.bus);
        let vslot = alloc::format!("{:04x}:{:02x}:{:02x}.{}", 0u16, a.bus, a.device, a.function);
        (vbus, vslot)
    });
    let vgpu_pci = vgpu.as_ref().map(|(vbus, vslot)| {
        let devpath = alloc::format!("/devices/{}/{}", vbus, vslot);
        let renderpath = alloc::format!("{}/drm/renderD128", devpath);
        let render = dir(alloc::vec![
            (
                "uevent",
                uevent_file(
                    &renderpath,
                    "drm",
                    "MAJOR=226\nMINOR=128\nDEVNAME=dri/renderD128\nDEVTYPE=drm_minor\n",
                ),
            ),
            ("dev", file(b"226:128\n")),
            ("subsystem", link("../../../../../class/drm")),
            ("device", link("../..")),
        ]);
        dir(alloc::vec![
            (
                "uevent",
                uevent_file(
                    &devpath,
                    "pci",
                    &alloc::format!(
                        "DRIVER=virtio_gpu\nPCI_CLASS=38000\nPCI_ID=1AF4:1050\nPCI_SLOT_NAME={}\n",
                        vslot
                    ),
                ),
            ),
            ("subsystem", link("../../../bus/pci")),
            ("drm", dir(alloc::vec![("renderD128", render)])),
        ])
    });

    let root_bus_devpath = alloc::format!("/devices/{}", root_bus_name);
    let mut root_bus_entries: Vec<(&str, VnodeRef)> = alloc::vec![
        (
            "uevent",
            uevent_file(&root_bus_devpath, "pci", "SUBSYSTEM=pci\n"),
        ),
        ("subsystem", link("../../bus/pci")),
        (device_name.as_str(), pci),
    ];
    if let (Some((_, vslot)), Some(node)) = (vgpu.as_ref(), vgpu_pci) {
        root_bus_entries.push((vslot.as_str(), node));
    }
    let root_bus = dir(root_bus_entries);

    // i8042 PS/2 controller, serio ports, input devices, evdev
    let keyboard = input_node(
        crate::devices::input::Source::Keyboard,
        "event1",
        "AT Translated Set 2 keyboard",
        b"11/1/1/ab41",
        INPUT_MAJOR,
        65,
        b"120013",
        "/devices/platform/i8042/serio0/input/input0",
        "/devices/platform/i8042/serio0/input/input0/event1",
    );
    let mouse = input_node(
        crate::devices::input::Source::Mouse,
        "event0",
        "PS/2 Generic Mouse",
        b"11/2/2/ab41",
        INPUT_MAJOR,
        64,
        b"17",
        "/devices/platform/i8042/serio1/input/input1",
        "/devices/platform/i8042/serio1/input/input1/event0",
    );
    let serio0 = dir(alloc::vec![
        (
            "uevent",
            uevent_file(
                "/devices/platform/i8042/serio0",
                "serio",
                "DRIVER=atkbd\nSERIO_PROTO=0x00\nSERIO_TYPE=0x06\n",
            ),
        ),
        ("subsystem", link("../../../../bus/serio")),
        ("input", dir(alloc::vec![("input0", keyboard)])),
    ]);
    let serio1 = dir(alloc::vec![
        (
            "uevent",
            uevent_file(
                "/devices/platform/i8042/serio1",
                "serio",
                "DRIVER=psmouse\nSERIO_PROTO=0x02\nSERIO_TYPE=0x00\n",
            ),
        ),
        ("subsystem", link("../../../../bus/serio")),
        ("input", dir(alloc::vec![("input1", mouse)])),
    ]);
    let i8042 = dir(alloc::vec![
        (
            "uevent",
            uevent_file("/devices/platform/i8042", "platform", "SUBSYSTEM=platform\n"),
        ),
        ("subsystem", link("../../../bus/platform")),
        ("serio0", serio0),
        ("serio1", serio1),
    ]);
    let platform = dir(alloc::vec![
        // The bus directory is a kobject in the parent chain but not a device itself
        ("i8042", i8042),
    ]);

    // /sys/class, the symlinks the enumerator scans
    let mut class_drm: Vec<(&str, VnodeRef)> = alloc::vec![
        (
            "card0",
            link(&alloc::format!(
                "../../devices/{}/{}/drm/card0",
                root_bus_name, device_name
            )),
        ),
    ];
    if let Some((vbus, vslot)) = vgpu.as_ref() {
        class_drm.push((
            "renderD128",
            link(&alloc::format!(
                "../../devices/{}/{}/drm/renderD128",
                vbus, vslot
            )),
        ));
    }
    let class = dir(alloc::vec![
        ("drm", dir(class_drm)),
        (
            "graphics",
            dir(alloc::vec![
                (
                    "fb0",
                    link(&alloc::format!(
                        "../../devices/{}/{}/graphics/fb0",
                        root_bus_name, device_name
                    )),
                ),
            ]),
        ),
        (
            "input",
            dir(alloc::vec![
                (
                    "input0",
                    link("../../devices/platform/i8042/serio0/input/input0"),
                ),
                (
                    "input1",
                    link("../../devices/platform/i8042/serio1/input/input1"),
                ),
                (
                    "event0",
                    link("../../devices/platform/i8042/serio1/input/input1/event0"),
                ),
                (
                    "event1",
                    link("../../devices/platform/i8042/serio0/input/input0/event1"),
                ),
            ]),
        ),
        (
            "tty",
            dir(alloc::vec![
                (
                    "tty0",
                    dir(alloc::vec![("active", active_vt_file())]),
                ),
            ]),
        ),
    ]);
    // /sys/bus and /sys/devices. udev enumerates coldplug devices through
    // /sys/bus/<subsystem>/devices, so every device needs its bus link too.
    let dev_link = |path: &str| -> VnodeRef {
        link(&alloc::format!("../../../devices/{}", path))
    };
    let pci_dev = alloc::format!("{}/{}", root_bus_name, device_name);
    let mut bus_pci_devices: Vec<(&str, VnodeRef)> =
        alloc::vec![(device_name.as_str(), dev_link(&pci_dev))];
    if let Some((vbus, vslot)) = vgpu.as_ref() {
        bus_pci_devices.push((vslot.as_str(), dev_link(&alloc::format!("{}/{}", vbus, vslot))));
    }
    let mut bus_drm_devices: Vec<(&str, VnodeRef)> = alloc::vec![(
        "card0",
        dev_link(&alloc::format!("{}/drm/card0", pci_dev)),
    )];
    if let Some((vbus, vslot)) = vgpu.as_ref() {
        bus_drm_devices.push((
            "renderD128",
            dev_link(&alloc::format!("{}/{}/drm/renderD128", vbus, vslot)),
        ));
    }
    let bus = dir(alloc::vec![
        (
            "pci",
            dir(alloc::vec![("devices", dir(bus_pci_devices))]),
        ),
        (
            "platform",
            dir(alloc::vec![(
                "devices",
                dir(alloc::vec![("i8042", dev_link("platform/i8042"))]),
            )]),
        ),
        (
            "serio",
            dir(alloc::vec![(
                "devices",
                dir(alloc::vec![
                    ("serio0", dev_link("platform/i8042/serio0")),
                    ("serio1", dev_link("platform/i8042/serio1")),
                ]),
            )]),
        ),
        (
            "input",
            dir(alloc::vec![(
                "devices",
                dir(alloc::vec![
                    ("input0", dev_link("platform/i8042/serio0/input/input0")),
                    ("input1", dev_link("platform/i8042/serio1/input/input1")),
                    (
                        "event0",
                        dev_link("platform/i8042/serio1/input/input1/event0"),
                    ),
                    (
                        "event1",
                        dev_link("platform/i8042/serio0/input/input0/event1"),
                    ),
                ]),
            )]),
        ),
        (
            "drm",
            dir(alloc::vec![("devices", dir(bus_drm_devices))]),
        ),
        (
            "graphics",
            dir(alloc::vec![(
                "devices",
                dir(alloc::vec![(
                    "fb0",
                    dev_link(&alloc::format!("{}/graphics/fb0", pci_dev)),
                )]),
            )]),
        ),
    ]);
    let devices = dir(alloc::vec![
        (root_bus_name.as_str(), root_bus),
        ("platform", platform),
    ]);

    // `/sys/dev/{char,block}` index the same devices by dev_t.
    let mut dev_char: Vec<(&str, VnodeRef)> = alloc::vec![
        (
            "13:64",
            link("../../devices/platform/i8042/serio1/input/input1/event0"),
        ),
        (
            "13:65",
            link("../../devices/platform/i8042/serio0/input/input0/event1"),
        ),
        (
            "226:0",
            link(&alloc::format!(
                "../../devices/{}/{}/drm/card0",
                root_bus_name, device_name
            )),
        ),
        (
            "29:0",
            link(&alloc::format!(
                "../../devices/{}/{}/graphics/fb0",
                root_bus_name, device_name
            )),
        ),
    ];
    if let Some((vbus, vslot)) = vgpu.as_ref() {
        dev_char.push((
            "226:128",
            link(&alloc::format!(
                "../../devices/{}/{}/drm/renderD128",
                vbus, vslot
            )),
        ));
    }
    let dev = dir(alloc::vec![("char", dir(dev_char)), ("block", dir(Vec::new()))]);

    dir(alloc::vec![
        ("class", class),
        ("bus", bus),
        ("devices", devices),
        ("dev", dev),
        ("fs", dir(alloc::vec![
            ("cgroup", cgroup_dir() as VnodeRef),
        ])),
    ])
}

/// An evdev capability bitmap in sysfs form: 64-bit hex words, most significant first.
fn capability_file(source: crate::devices::input::Source, ev: u16) -> VnodeRef {
    let bits = crate::devices::input::ev_bits(ev, source);
    let mut words: Vec<u64> = bits
        .chunks_exact(8)
        .map(|c| u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]))
        .collect();
    while words.len() > 1 && words.last() == Some(&0) {
        words.pop();
    }
    let mut text = words
        .iter()
        .rev()
        .map(|w| alloc::format!("{:x}", w))
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() {
        text.push('0');
    }
    text.push('\n');
    file(Box::leak(text.into_bytes().into_boxed_slice()))
}

/// One input parent plus its evdev child.
fn input_node(
    source: crate::devices::input::Source,
    event_name: &str,
    name: &str,
    product: &[u8],
    major: u32,
    event_minor: u32,
    ev: &[u8],
    input_devpath: &str,
    event_devpath: &str,
) -> VnodeRef {
    let event_props = alloc::format!(
        "MAJOR={}\nMINOR={}\nDEVNAME=input/{}\n",
        major,
        event_minor,
        event_name
    );
    let event = dir(alloc::vec![
        ("uevent", uevent_file(event_devpath, "input", &event_props)),
        ("dev", {
            let text = alloc::format!("{}:{}", major, event_minor).into_bytes();
            let text: &'static [u8] = Box::leak(text.into_boxed_slice());
            file(text)
        }),
        ("subsystem", link("/sys/class/input")),
        ("device", link("../..")),
    ]);
    let parent_props = alloc::format!(
        "PRODUCT={}\nNAME=\"{}\"\nPROP=0\nEV={}\n",
        core::str::from_utf8(product).unwrap_or("11/1/1/ab41"),
        name,
        core::str::from_utf8(ev).unwrap_or("0")
    );
    let mut entries: Vec<(&str, VnodeRef)> = alloc::vec![
        ("uevent", uevent_file(input_devpath, "input", &parent_props)),
        ("subsystem", link("/sys/class/input")),
        ("name", {
            let text = alloc::format!("{}\n", name).into_bytes();
            let text: &'static [u8] = Box::leak(text.into_boxed_slice());
            file(text)
        }),
    ];
    // udev's input_id builtin classifies the device from these; libinput ignores
    // anything it has not classified.
    entries.push((
        "capabilities",
        dir(alloc::vec![
            ("ev", capability_file(source, 0x00)),
            ("key", capability_file(source, 0x01)),
            ("rel", capability_file(source, 0x02)),
            ("abs", capability_file(source, 0x03)),
        ]),
    ));
    entries.push(("properties", file(b"0\n")));
    entries.push((event_name, event));
    dir(entries)
}
