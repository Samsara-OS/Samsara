// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! sysfs: the `/sys` hierarchy udev enumerates.

use super::{FsError, NodeKind, Vnode, VnodeRef};

/// `SYSFS_MAGIC`: the filesystem magic `fstatfs` reports for `/sys`.
pub const SYSFS_MAGIC: u64 = 0x6265_6572;
use crate::sync::Spinlock;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// A static sysfs file. `size_hint` is its exact length, and reads after eof return zero
struct SysFile {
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

    fn symlink_target(&self) -> Option<String> {
        Some(self.target.clone())
    }
}

/// A sysfs directory.
struct SysDir {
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
    data: Spinlock<String>,
}

impl CgroupFile {
    fn new(initial: &str) -> VnodeRef {
        Arc::new(CgroupFile {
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
    Arc::new(SysDir { entries: map })
}

fn file(content: &'static [u8]) -> VnodeRef {
    Arc::new(SysFile { content })
}

#[allow(dead_code)]
fn attr(generate: impl Fn() -> Vec<u8> + Send + Sync + 'static) -> VnodeRef {
    Arc::new(SysAttr {
        generate: Box::new(generate),
    })
}

fn link(target: &str) -> VnodeRef {
    Arc::new(SysLink {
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

fn uevent(major: u32, minor: u32, devname: &str, devtype: Option<&str>) -> Vec<u8> {
    let mut out = alloc::format!("MAJOR={}\nMINOR={}\nDEVNAME={}\n", major, minor, devname);
    if let Some(devtype) = devtype {
        out.push_str(&alloc::format!("DEVTYPE={}\n", devtype));
    }
    out.into_bytes()
}

/// Build `/sys` from the devices this kernel has.
pub fn new_root() -> VnodeRef {
    // PCI function, DRM card and framebuffer
    let mut pci_entries: Vec<(&str, VnodeRef)> = alloc::vec![
        (
            "uevent",
            file(b"DRIVER=bochs-drm\nPCI_CLASS=30000\nPCI_ID=1234:1111\nPCI_SLOT_NAME=0000:00:02.0\n"),
        ),
        ("subsystem", link("../../../bus/pci")),
        ("boot_vga", file(b"1\n")),
    ];

    let card = dir(alloc::vec![
        (
            "uevent",
            file(b"MAJOR=226\nMINOR=0\nDEVNAME=dri/card0\nDEVTYPE=drm_minor\n"),
        ),
        ("dev", file(b"226:0\n")),
        ("subsystem", link("../../../../../class/drm")),
        ("device", link("../..")),
    ]);
    let fb = dir(alloc::vec![
        (
            "uevent",
            file(b"MAJOR=29\nMINOR=0\nDEVNAME=fb0\nDEVTYPE=graphics\n"),
        ),
        ("dev", file(b"29:0\n")),
        ("subsystem", link("../../../../../class/graphics")),
        ("device", link("../..")),
    ]);
    pci_entries.push(("drm", dir(alloc::vec![("card0", card)])));
    pci_entries.push(("graphics", dir(alloc::vec![("fb0", fb)])));
    let pci = dir(pci_entries);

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
    let root_bus = dir(alloc::vec![
        ("uevent", file(b"SUBSYSTEM=pci\n")),
        ("subsystem", link("../../bus/pci")),
        (device_name.as_str(), pci),
    ]);

    // i8042 PS/2 controller, serio ports, input devices, evdev
    let keyboard = input_node(
        "event1",
        "AT Translated Set 2 keyboard",
        b"11/1/1/ab41",
        INPUT_MAJOR,
        65,
        b"120013",
    );
    let mouse = input_node(
        "event0",
        "PS/2 Generic Mouse",
        b"11/2/2/ab41",
        INPUT_MAJOR,
        64,
        b"17",
    );
    let serio0 = dir(alloc::vec![
        (
            "uevent",
            file(b"DRIVER=atkbd\nSERIO_PROTO=0x00\nSERIO_TYPE=0x06\n"),
        ),
        ("subsystem", link("../../../../bus/serio")),
        ("input", dir(alloc::vec![("input0", keyboard)])),
    ]);
    let serio1 = dir(alloc::vec![
        (
            "uevent",
            file(b"DRIVER=psmouse\nSERIO_PROTO=0x02\nSERIO_TYPE=0x00\n"),
        ),
        ("subsystem", link("../../../../bus/serio")),
        ("input", dir(alloc::vec![("input1", mouse)])),
    ]);
    let i8042 = dir(alloc::vec![
        ("uevent", file(b"SUBSYSTEM=platform\n")),
        ("subsystem", link("../../../bus/platform")),
        ("serio0", serio0),
        ("serio1", serio1),
    ]);
    let platform = dir(alloc::vec![
        // The bus directory is a kobject in the parent chain but not a device itself
        ("i8042", i8042),
    ]);

    // /sys/class, the symlinks the enumerator scans
    let class = dir(alloc::vec![
        (
            "drm",
            dir(alloc::vec![
                (
                    "card0",
                    link(&alloc::format!(
                        "../../devices/{}/{}/drm/card0",
                        root_bus_name, device_name
                    )),
                ),
            ]),
        ),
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
                    "event0",
                    link("../../devices/platform/i8042/serio1/input/input1/event0"),
                ),
                (
                    "event1",
                    link("../../devices/platform/i8042/serio0/input/input0/event1"),
                ),
            ]),
        ),
    ]);
    // /sys/bus and /sys/devices
    let bus = dir(alloc::vec![
        ("pci", dir(Vec::new())),
        ("platform", dir(Vec::new())),
        ("serio", dir(Vec::new())),
        ("input", dir(Vec::new())),
        ("drm", dir(Vec::new())),
        ("graphics", dir(Vec::new())),
    ]);
    let devices = dir(alloc::vec![
        (root_bus_name.as_str(), root_bus),
        ("platform", platform),
    ]);

    // `/sys/dev/{char,block}` index the same devices by dev_t.
    let dev = dir(alloc::vec![
        (
            "char",
            dir(alloc::vec![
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
            ]),
        ),
        ("block", dir(Vec::new())),
    ]);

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

/// One input parent plus its evdev child.
fn input_node(
    event_name: &str,
    name: &str,
    product: &[u8],
    major: u32,
    event_minor: u32,
    ev: &[u8],
) -> VnodeRef {
    let event = dir(alloc::vec![
        (
            "uevent",
            {
                let text = uevent(major, event_minor, &alloc::format!("input/{}", event_name), None);
                // The generated bytes are 'static for the lifetime of the tree
                let text: &'static [u8] = Box::leak(text.into_boxed_slice());
                file(text)
            },
        ),
        ("dev", {
            let text = alloc::format!("{}:{}", major, event_minor).into_bytes();
            let text: &'static [u8] = Box::leak(text.into_boxed_slice());
            file(text)
        }),
        ("subsystem", link("/sys/class/input")),
        ("device", link("../..")),
    ]);
    let mut entries: Vec<(&str, VnodeRef)> = alloc::vec![
        (
            "uevent",
            {
                let text = alloc::format!(
                    "PRODUCT={}\nNAME=\"{}\"\nPROP=0\nEV={}\n",
                    core::str::from_utf8(product).unwrap_or("11/1/1/ab41"),
                    name,
                    core::str::from_utf8(ev).unwrap_or("0")
                )
                .into_bytes();
                let text: &'static [u8] = Box::leak(text.into_boxed_slice());
                file(text)
            },
        ),
        ("subsystem", link("/sys/class/input")),
        ("name", {
            let text = alloc::format!("{}\n", name).into_bytes();
            let text: &'static [u8] = Box::leak(text.into_boxed_slice());
            file(text)
        }),
    ];
    entries.push((event_name, event));
    dir(entries)
}
