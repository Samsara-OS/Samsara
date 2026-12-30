// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! procfs: dynamically generated kernel information files under `/proc`.

use super::{FsError, NodeKind, Vnode, VnodeRef};
use crate::sync::Spinlock;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

/// Content generator invoked whenever a proc file is read.
pub type Generator = Box<dyn Fn() -> Vec<u8> + Send + Sync>;

struct ProcFile {
    generate: Generator,
}

struct ProcDir {
    files: Spinlock<BTreeMap<String, Arc<ProcFile>>>,
    dirs: BTreeMap<String, VnodeRef>,
}

struct ProcTaskDir {
    task: usize,
}

/// `/proc/<pid>/fd`: one symlink per open descriptor.
struct ProcFdDir {
    task: usize,
}

struct ProcFdDirLink {
    task: usize,
    fd: usize,
}

/// `/proc/<pid>/exe`: the path the task's current image was executed from.
struct ProcExeLink {
    task: usize,
}

/// `/proc/<pid>/fdinfo`: one generated file per open descriptor.
struct ProcFdInfoDir {
    task: usize,
}

impl Vnode for ProcFdDir {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn mode(&self) -> u32 {
        0o555
    }

    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_digit()) {
            return Err(FsError::NotFound);
        }
        let fd: usize = name.parse().map_err(|_| FsError::NotFound)?;
        if !crate::vfs::fdtab::open_fds(self.task).contains(&fd) {
            return Err(FsError::NotFound);
        }
        Ok(Arc::new(ProcFdDirLink { task: self.task, fd }))
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        Ok(crate::vfs::fdtab::open_fds(self.task)
            .into_iter()
            .map(|fd| (alloc::format!("{}", fd), NodeKind::Symlink))
            .collect())
    }
}

impl Vnode for ProcFdDirLink {
    fn kind(&self) -> NodeKind {
        NodeKind::Symlink
    }

    fn mode(&self) -> u32 {
        0o777
    }

    fn symlink_target(&self) -> Option<String> {
        crate::vfs::fdtab::path_of(self.task, self.fd).ok()
    }

    fn symlink_target_node(&self) -> Option<VnodeRef> {
        // An `O_TMPFILE` descriptor has no path yet; following its magic link
        // must resolve to the anonymous inode so linkat can publish it.
        if crate::vfs::fdtab::path_of(self.task, self.fd).is_ok() {
            return None;
        }
        crate::vfs::fdtab::node_of(self.task, self.fd).ok()
    }
}

impl Vnode for ProcExeLink {
    fn kind(&self) -> NodeKind {
        NodeKind::Symlink
    }

    fn mode(&self) -> u32 {
        0o777
    }

    fn symlink_target(&self) -> Option<String> {
        let exe = crate::task::sched::task_exe(self.task)?;
        let root = crate::task::sched::task_root(self.task);
        Some(crate::abi::visible_path(&root, &exe))
    }
}

impl Vnode for ProcFdInfoDir {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn mode(&self) -> u32 {
        0o555
    }

    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_digit()) {
            return Err(FsError::NotFound);
        }
        let fd: usize = name.parse().map_err(|_| FsError::NotFound)?;
        let task = self.task;
        if crate::vfs::fdtab::fdinfo_text(task, fd).is_err() {
            return Err(FsError::NotFound);
        }
        Ok(Arc::new(ProcFile {
            generate: Box::new(move || {
                crate::vfs::fdtab::fdinfo_text(task, fd)
                    .unwrap_or_default()
                    .into_bytes()
            }),
        }))
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        Ok(crate::vfs::fdtab::open_fds(self.task)
            .into_iter()
            .map(|fd| (alloc::format!("{}", fd), NodeKind::File))
            .collect())
    }
}

/// `/proc/net`: the per-network-namespace socket tables.
struct ProcNetDir;

impl Vnode for ProcNetDir {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn mode(&self) -> u32 {
        0o555
    }

    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        if name != "unix" {
            return Err(FsError::NotFound);
        }
        Ok(Arc::new(ProcFile {
            generate: Box::new(|| {
                b"Num       RefCount Protocol Flags    Type St Inode Path\n".to_vec()
            }),
        }))
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        Ok(alloc::vec![(String::from("unix"), NodeKind::File)])
    }
}

static RUN_MOUNTED: AtomicBool = AtomicBool::new(false);

impl Vnode for ProcFile {
    fn kind(&self) -> NodeKind {
        NodeKind::File
    }

    fn mode(&self) -> u32 {
        0o444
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

impl Vnode for ProcDir {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn mode(&self) -> u32 {
        0o555
    }

    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        if name == "self" {
            let task = crate::task::sched::current_task_id()
                .map(|task| task.0)
                .ok_or(FsError::NotFound)?;
            return Ok(Arc::new(ProcTaskDir { task }));
        }
        if name.bytes().all(|b| b.is_ascii_digit()) && !name.is_empty() {
            let pid: usize = name.parse().map_err(|_| FsError::NotFound)?;
            if pid == 1 || crate::task::sched::proc_task_info(pid).is_some() {
                return Ok(Arc::new(ProcTaskDir { task: pid }));
            }
            return Err(FsError::NotFound);
        }
        if name == "net" {
            return Ok(Arc::new(ProcNetDir));
        }
        if let Some(f) = self.files.lock().get(name) {
            return Ok(f.clone());
        }
        if let Some(d) = self.dirs.get(name) {
            return Ok(d.clone());
        }
        Err(FsError::NotFound)
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        let mut out: Vec<(String, NodeKind)> = Vec::new();
        for k in self.files.lock().keys() {
            out.push((k.clone(), NodeKind::File));
        }
        for k in self.dirs.keys() {
            out.push((k.clone(), NodeKind::Dir));
        }
        out.push((String::from("net"), NodeKind::Dir));
        for pid in crate::task::sched::proc_task_pids() {
            out.push((alloc::format!("{}", pid), NodeKind::Dir));
        }
        out.push((String::from("self"), NodeKind::Dir));
        out.sort();
        Ok(out)
    }
}

/// `/proc/mounts`, the table `mount(8)` reads back.
fn mounts_text() -> Vec<u8> {
    let sources = crate::vfs::mount_sources();
    let mut out = String::new();
    for (path, source, fstype) in &sources {
        if path == "/" {
            out.push_str(&alloc::format!("{} / {} rw 0 0\n", source, fstype));
        }
    }
    if !out.starts_with("rootfs / ") && !out.starts_with("/") {
        out.push_str("rootfs / rootfs rw 0 0\n");
    }
    out.push_str("devtmpfs /dev devtmpfs rw,nosuid 0 0\n");
    out.push_str("proc /proc proc rw,nosuid,nodev 0 0\n");
    out.push_str("sysfs /sys sysfs rw,nosuid,nodev 0 0\n");
    if RUN_MOUNTED.load(Ordering::Relaxed) {
        out.push_str("tmpfs /run tmpfs rw,nosuid,nodev 0 0\n");
    }
    for (path, source, fstype) in &sources {
        if path != "/" {
            out.push_str(&alloc::format!("{} {} {} rw 0 0\n", source, path, fstype));
        }
    }
    out.into_bytes()
}

fn mountinfo_text() -> Vec<u8> {
    let sources = crate::vfs::mount_sources();
    let mut out = String::new();
    let root = sources.iter().find(|(path, _, _)| path == "/");
    match root {
        Some((_, source, fstype)) => {
            out.push_str(&alloc::format!("1 0 0:1 / / rw - {} {} rw\n", fstype, source));
        }
        None => out.push_str("1 0 0:1 / / rw - ramfs rootfs rw\n"),
    }
    out.push_str("2 1 0:2 / /dev rw,nosuid - devtmpfs devtmpfs rw\n");
    out.push_str("3 1 0:3 / /proc rw,nosuid,nodev - proc proc rw\n");
    out.push_str("4 1 0:4 / /sys rw,nosuid,nodev - sysfs sysfs rw\n");
    let mut id = 5;
    if RUN_MOUNTED.load(Ordering::Relaxed) {
        out.push_str("5 1 0:5 / /run rw,nosuid,nodev - tmpfs tmpfs rw\n");
        id = 6;
    }
    for (path, source, fstype) in &sources {
        if path == "/" {
            continue;
        }
        out.push_str(&alloc::format!(
            "{} 1 0:{} / {} rw - {} {} rw\n", id, id, path, fstype, source
        ));
        id += 1;
    }
    out.into_bytes()
}

impl Vnode for ProcTaskDir {
    fn kind(&self) -> NodeKind {
        NodeKind::Dir
    }

    fn mode(&self) -> u32 {
        0o555
    }

    fn lookup(&self, name: &str) -> Result<VnodeRef, FsError> {
        let task = self.task;
        if name == "fd" {
            return Ok(Arc::new(ProcFdDir { task }));
        }
        if name == "fdinfo" {
            return Ok(Arc::new(ProcFdInfoDir { task }));
        }
        if name == "exe" {
            return Ok(Arc::new(ProcExeLink { task }));
        }
        let generate: Generator = match name {
            "cgroup" => Box::new(move || {
                let cg = if task == 1 {
                    "/"
                } else if let Ok(path) = crate::vfs::resolve("/sys/fs/cgroup/elogind") {
                    let _ = path;
                    "/elogind"
                } else {
                    "/"
                };
                alloc::format!("0::{}\n", cg).into_bytes()
            }),
            "stat" => Box::new(move || {
                let info = crate::task::sched::proc_task_info(task);
                let name = info
                    .as_ref()
                    .map(|i| i.name.clone())
                    .unwrap_or_else(|| String::from("init"));
                let state = info.as_ref().map_or("S", |i| i.state);
                let ppid = info.as_ref().map_or(0, |i| i.ppid);
                let pgid = info.as_ref().map_or(task as u32, |i| i.pgid);
                let sid = info.as_ref().map_or(task as u32, |i| i.sid);
                let flags: u64 = if info.as_ref().is_some_and(|i| i.kthread) {
                    0x20_0000
                } else {
                    0
                };
                let mut fields: Vec<String> = alloc::vec![String::from("0"); 50];
                fields[0] = String::from(state);
                fields[1] = alloc::format!("{}", ppid);
                fields[2] = alloc::format!("{}", pgid);
                fields[3] = alloc::format!("{}", sid);
                fields[4] = String::from("0");
                fields[5] = String::from("-1");
                fields[6] = alloc::format!("{}", flags);
                fields[19] = String::from("1");
                alloc::format!("{} ({}) {}\n", task, name, fields.join(" ")).into_bytes()
            }),
            "comm" => Box::new(move || {
                let name = crate::task::sched::proc_task_info(task)
                    .map(|i| i.name)
                    .unwrap_or_else(|| String::from("init"));
                alloc::format!("{}\n", name).into_bytes()
            }),
            "environ" => Box::new(move || {
                let mut out = Vec::new();
                for entry in crate::task::sched::task_env(task) {
                    out.extend_from_slice(entry.as_bytes());
                    out.push(0);
                }
                out
            }),
            "maps" => Box::new(move || {
                crate::task::sched::as_root_of(task)
                    .map(crate::memory::user_map::maps_text)
                    .unwrap_or_default()
                    .into_bytes()
            }),
            "mountinfo" => Box::new(mountinfo_text),
            "mounts" => Box::new(mounts_text),
            _ => return Err(FsError::NotFound),
        };
        Ok(Arc::new(ProcFile { generate }))
    }

    fn list(&self) -> Result<Vec<(String, NodeKind)>, FsError> {
        Ok(alloc::vec![
            (String::from("cgroup"), NodeKind::File),
            (String::from("comm"), NodeKind::File),
            (String::from("environ"), NodeKind::File),
            (String::from("exe"), NodeKind::Symlink),
            (String::from("fd"), NodeKind::Dir),
            (String::from("fdinfo"), NodeKind::Dir),
            (String::from("maps"), NodeKind::File),
            (String::from("mountinfo"), NodeKind::File),
            (String::from("mounts"), NodeKind::File),
            (String::from("stat"), NodeKind::File),
        ])
    }
}

static PROC_DIR: Spinlock<Option<Arc<ProcDir>>> = Spinlock::new(None);

/// Bring up procfs and return its root vnode.
pub fn new_root() -> VnodeRef {
    let dir = Arc::new(ProcDir {
        files: Spinlock::new(BTreeMap::new()),
        dirs: BTreeMap::new(),
    });
    *PROC_DIR.lock() = Some(dir.clone());
    dir
}

/// Add a generated file to the procfs root.
pub fn add_file(name: &str, gen: Generator) {
    let guard = PROC_DIR.lock();
    match guard.as_ref() {
        Some(d) => {
            d.files
                .lock()
                .insert(String::from(name), Arc::new(ProcFile { generate: gen }));
        }
        None => crate::log::kwarn!("procfs: not mounted"),
    }
}

fn cpuinfo_text() -> Vec<u8> {
    use core::arch::x86_64::__cpuid;
    let text = |registers: &[u32]| {
        let bytes: Vec<u8> = registers.iter().flat_map(|r| r.to_le_bytes()).collect();
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        String::from(core::str::from_utf8(&bytes[..end]).unwrap_or("").trim())
    };
    // SAFETY: cpuid is unprivileged and every x86_64 cpu has it
    #[allow(unused_unsafe)]
    let (id, extended) = unsafe { (__cpuid(0), __cpuid(0x8000_0000).eax) };
    let vendor = text(&[id.ebx, id.edx, id.ecx]);
    let mut brand = [0u32; 12];
    if extended >= 0x8000_0004 {
        for leaf in 0..3u32 {
            // SAFETY: the leaf was just reported as supported
            #[allow(unused_unsafe)]
            let r = unsafe { __cpuid(0x8000_0002 + leaf) };
            brand[leaf as usize * 4..][..4].copy_from_slice(&[r.eax, r.ebx, r.ecx, r.edx]);
        }
    }
    let model = text(&brand);
    let cpus = crate::smp::cpu_count();
    let mut out = String::new();
    for cpu in 0..cpus {
        out.push_str(&alloc::format!(
            "processor\t: {cpu}\nvendor_id\t: {vendor}\nmodel name\t: {model}\n\
             physical id\t: 0\nsiblings\t: {cpus}\ncpu cores\t: {cpus}\nflags\t\t: fpu sse sse2\n\n"
        ));
    }
    out.into_bytes()
}

// Standard kernel-provided files

/// Register the default set of informational files.
pub fn register_defaults() {
    add_file("version", Box::new(|| {
        crate::abi::KERNEL_VERSION_STRING.to_vec()
    }));

    add_file(
        "filesystems",
        Box::new(|| {
            b"nodev sysfs\nnodev ramfs\nnodev devtmpfs\nnodev proc\nnodev cgroup2\next2\n".to_vec()
        }),
    );

    add_file("block-devices", Box::new(|| {
        let mut out = String::new();
        for (name, device) in crate::vfs::devfs::block_devices() {
            if !device.is_partition() {
                out.push_str(&name);
                out.push('\n');
            }
        }
        out.into_bytes()
    }));

    // `/proc/mounts` is what mount(8) and OpenRC's mountinfo read.
    add_file("mounts", Box::new(mounts_text));
    add_file("mountinfo", Box::new(mountinfo_text));
    // `/proc/cmdline` is the bootloader's line verbatim
    add_file("cmdline", Box::new(crate::bootargs::cmdline));

    // `/proc/uptime`, in the format that path is specified to have: the uptime
    add_file("uptime", Box::new(|| {
        alloc::format!("{}.00 0.00\n", crate::time::millis() / 1000).into_bytes()
    }));


    // `/proc/meminfo`, in the format that path is specified to have.
    add_file("meminfo", Box::new(|| {
        let (total, used) = crate::memory::pmm::stats();
        let free = total - used;
        alloc::format!(
            "MemTotal:       {total_kib} kB\n\
             MemFree:        {free_kib} kB\n\
             MemAvailable:   {free_kib} kB\n\
             Buffers:             0 kB\n\
             Cached:              0 kB\n\
             SwapTotal:           0 kB\n\
             SwapFree:            0 kB\n\
             HeapTotal:      {heap_kib} kB\n",
            total_kib = total * 4,
            free_kib = free * 4,
            heap_kib = crate::memory::HEAP_SIZE >> 10,
        )
        .into_bytes()
    }));

    // libgtop (xfce4-about, task managers) aborts without cpuinfo
    add_file("cpuinfo", Box::new(cpuinfo_text));
    add_file("loadavg", Box::new(|| b"0.00 0.00 0.00 1/1 1\n".to_vec()));
    add_file("stat", Box::new(|| {
        // per-cpu times are not accounted yet, so everything reads as idle
        let ticks = crate::time::millis() / 10;
        let cpus = crate::smp::cpu_count() as u64;
        let mut out = alloc::format!("cpu  0 0 0 {} 0 0 0 0 0 0\n", ticks * cpus);
        for cpu in 0..cpus {
            out.push_str(&alloc::format!("cpu{cpu} 0 0 0 {ticks} 0 0 0 0 0 0\n"));
        }
        out.push_str("btime 0\nprocesses 1\nprocs_running 1\nprocs_blocked 0\n");
        out.into_bytes()
    }));

    add_file("tasks", Box::new(|| {
        let mut out = alloc::string::String::from("id name state level\n");
        for (id, name, state, level) in crate::task::sched::snapshot() {
            out.push_str(&alloc::format!("{id} {name} {state} {level}\n"));
        }
        out.into_bytes()
    }));

    add_file("cgroups", Box::new(|| {
        b"#subsys_name\thierarchy\tnum_cgroups\tenabled\n          cpuset\t0\t1\t1\n          cpu\t0\t1\t1\n          io\t0\t1\t1\n          memory\t0\t1\t1\n          pids\t0\t1\t1\n"
            .to_vec()
    }));

    add_file("devices", Box::new(|| {
        // Served through the devfs listing.
        match crate::vfs::resolve("/dev").and_then(|d| d.list()) {
            Ok(entries) => {
                let mut out = alloc::string::String::from("path type driver\n");
                for (name, kind) in entries {
                    out.push_str(&alloc::format!("/dev/{name} {kind} -\n"));
                }
                out.into_bytes()
            }
            Err(_) => b"devfs unavailable\n".to_vec(),
        }
    }));
}

/// Record the mountpoint OpenRC uses for volatile runtime state.
pub fn record_tmpfs_mount(path: &str) {
    if path == "/run" {
        RUN_MOUNTED.store(true, Ordering::Relaxed);
    }
}
