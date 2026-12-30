// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Samsara virtual filesystem.

pub mod devfs;
pub mod fdtab;
pub mod locks;
pub mod memfd;
pub mod nic;
pub mod procfs;
pub mod ramfs;
pub mod sysfs;
pub mod tmpfs;

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use crate::sync::Spinlock;

// Node type, error space, and the vnode abstraction live in `driver_common`
pub use driver_common::{FsError, NodeKind, Vnode, VnodeRef};
use driver_common::S_ISVTX;

/// Open access-mode: read-only (low two flag bits, `O_ACCMODE`).
pub const O_RDONLY: u32 = 0;
/// Open access-mode: write-only.
pub const O_WRONLY: u32 = 1;
/// Open access-mode: read/write.
pub const O_RDWR: u32 = 2;
/// Mask over the low two access-mode bits.
pub const O_ACCMODE: u32 = 3;
/// Do not follow a symbolic link in the final path component.
pub const O_NOFOLLOW: u32 = 0o400000;
/// Open a path descriptor for the node itself without granting I/O access.
pub const O_PATH: u32 = 0o10000000;
/// Create the file if it does not exist.
pub const O_CREAT: u32 = 0o100;
/// Fail with `EEXIST` if the file already exists (implies create).
pub const O_EXCL: u32 = 0o200;
/// Truncate an existing regular file to zero length.
pub const O_TRUNC: u32 = 0o1000;
/// Do not block: a `read` with no data available returns `EAGAIN` instead of
pub const O_NONBLOCK: u32 = 0o4000;
/// `O_CLOEXEC`: close this descriptor at the next `execve`.
pub const O_CLOEXEC: u32 = 0o2000000;
/// Require the opened path to be a directory.
pub const O_DIRECTORY: u32 = 0o200000;
/// The private `O_TMPFILE` bit (Linux's public flag also includes `O_DIRECTORY`).
pub const O_TMPFILE: u32 = 0o20000000;
/// Mask over the status flags `fcntl(F_SETFL)` is allowed to change.
pub const F_SETFL_MASK: u32 = O_NONBLOCK;

struct MountTable {
    root: Option<VnodeRef>,
    /// Mount points keyed by normalized absolute path ("/dev", "/proc", ...).
    mounts: Vec<(String, VnodeRef)>,
    /// (mountpoint, source device, filesystem type) for /proc/mounts.
    sources: Vec<(String, String, String)>,
}

static MOUNTS: Spinlock<MountTable> = Spinlock::new(MountTable {
    root: None,
    mounts: Vec::new(),
    sources: Vec::new(),
});

/// Install the root filesystem. Must be called before any path resolution.
pub fn init(root: VnodeRef) {
    let mut m = MOUNTS.lock();
    m.root = Some(root);
}

/// Mount a filesystem root at an absolute path (single-component depth is typical: "/dev", "/proc").
pub fn mount(path: &str, fs_root: VnodeRef) -> Result<(), FsError> {
    let norm = normalize(path);
    let mut m = MOUNTS.lock();
    if m.root.is_none() {
        return Err(FsError::NotFound);
    }
    if m.mounts.iter().any(|(p, _)| *p == norm) {
        return Err(FsError::Exists);
    }
    m.mounts.push((norm, fs_root));
    Ok(())
}

/// Attach a source device and filesystem type to a mountpoint.
pub fn set_mount_source(path: &str, source: &str, fstype: &str) {
    let norm = normalize(path);
    let mut m = MOUNTS.lock();
    m.sources.retain(|(existing, _, _)| *existing != norm);
    m.sources.push((norm, String::from(source), String::from(fstype)));
}

/// Every recorded (mountpoint, source, fstype), for `/proc/mounts`.
pub fn mount_sources() -> Vec<(String, String, String)> {
    MOUNTS.lock().sources.clone()
}

/// Remove the mount at `path`. The base root is not removable.
pub fn umount(path: &str) -> Result<(), FsError> {
    let norm = normalize(path);
    if norm == "/" {
        return Err(FsError::Busy);
    }
    let mut m = MOUNTS.lock();
    let before = m.mounts.len();
    m.mounts.retain(|(existing, _)| *existing != norm);
    m.sources.retain(|(existing, _, _)| *existing != norm);
    if m.mounts.len() == before {
        return Err(FsError::NotFound);
    }
    Ok(())
}

/// Mount id for an absolute path, matching the longest prefix in the mount table.
pub fn mount_id(path: &str) -> u64 {
    let norm = normalize(path);
    let m = MOUNTS.lock();
    let mut best_len = 0usize;
    let mut id = 1u64;
    for (index, (mp, _)) in m.mounts.iter().enumerate() {
        let matches = if mp == "/" {
            true
        } else {
            norm == mp.as_str() || norm.starts_with(&alloc::format!("{}/", mp))
        };
        if matches && mp.len() >= best_len {
            best_len = mp.len();
            id = index as u64 + 2;
        }
    }
    id
}

/// Whether a filesystem is already mounted at the absolute path `path`.
pub fn is_mounted(path: &str) -> bool {
    let norm = normalize(path);
    MOUNTS.lock().mounts.iter().any(|(p, _)| *p == norm)
}

fn normalize(path: &str) -> String {
    let mut comps: Vec<&str> = Vec::new();
    for comp in path.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                comps.pop();
            }
            c => comps.push(c),
        }
    }
    let mut out = String::from("/");
    out.push_str(&comps.join("/"));
    out
}

/// Public wrapper around [`normalize`]: collapse `.`/`..` and duplicate
pub fn normalize_abs(path: &str) -> String {
    normalize(path)
}

/// How many symbolic links a single path resolution may follow.
pub const SYMLOOP_MAX: usize = 8;

/// How many components a single path resolution may examine, counting
const MAX_RESOLVE_STEPS: usize = 256;

/// Resolve an absolute path to a vnode, crossing mount points and following
pub fn resolve(path: &str) -> Result<VnodeRef, FsError> {
    resolve_inner(path, true, None)
}

/// Resolve an absolute path to a vnode *without* following a final symbolic
pub fn resolve_nofollow(path: &str) -> Result<VnodeRef, FsError> {
    resolve_inner(path, false, None)
}

/// Resolve a path, optionally checking search permission on every directory
pub fn resolve_with(
    path: &str,
    follow_final: bool,
    cred: Option<&crate::cred::Credentials>,
) -> Result<VnodeRef, FsError> {
    resolve_inner(path, follow_final, cred)
}

fn resolve_inner(
    path: &str,
    follow_final: bool,
    cred: Option<&crate::cred::Credentials>,
) -> Result<VnodeRef, FsError> {
    resolve_inner_path(path, follow_final, cred).map(|(node, _)| node)
}

/// Resolve a path and return both the vnode and the canonical path it was
/// reached through, with symbolic links expanded.
fn resolve_inner_path(
    path: &str,
    follow_final: bool,
    cred: Option<&crate::cred::Credentials>,
) -> Result<(VnodeRef, String), FsError> {
    let start = normalize(path);

    // `queue` holds the components still to be examined, in order.
    let mut queue: Vec<String> = Vec::new();
    let (mut cur, rest, mount_prefix) = resolve_mount_root(&start)?;
    let mut dir = String::from(mount_prefix);
    for comp in pending_components(rest) {
        queue.push(comp);
    }

    let mut links = 0usize;
    let mut steps = 0usize;

    while !queue.is_empty() {
        steps += 1;
        if steps > MAX_RESOLVE_STEPS {
            return Err(FsError::TooManyLinks);
        }
        let comp = queue.remove(0);

        match comp.as_str() {
            "." => continue,
            // A parent walk pops the directory prefix, which is what makes `..`
            ".." => {
                dir = parent_of(&dir);
                queue.clear();
                if dir != "/" {
                    cur = resolve(&dir)?;
                }
                continue;
            }
            _ => {}
        }

        if let Some(c) = cred {
            if !search_ok(cur.as_ref(), c) {
                return Err(FsError::AccessDenied);
            }
        }

        // `dir` is the directory this component is looked up *in*, and that is
        let next = cur.lookup(&comp)?;
        let is_last = queue.is_empty();
        if next.kind() == NodeKind::Symlink && !(is_last && !follow_final) {
            links += 1;
            if links > SYMLOOP_MAX {
                return Err(FsError::TooManyLinks);
            }
            if let Some(node) = next.symlink_target_node() {
                cur = node;
                continue;
            }
            let target = next.symlink_target().ok_or(FsError::Invalid)?;
            // An absolute target replaces the path outright.
            let resolved = if target.starts_with('/') {
                normalize(&target)
            } else {
                let mut joined = String::from(&dir);
                if joined != "/" {
                    joined.push('/');
                }
                joined.push_str(&target);
                normalize(&joined)
            };
            let (root, rest, mount_prefix) = resolve_mount_root(&resolved)?;
            cur = root;
            dir = String::from(mount_prefix);
            // The target's components go in *front* of what is left of the old
            splice_front(&mut queue, pending_components(rest));
            continue;
        }

        dir = if dir == "/" {
            alloc::format!("/{}", comp)
        } else {
            alloc::format!("{}/{}", dir, comp)
        };
        cur = next;
    }
    Ok((cur, dir))
}

/// Push `items` onto the front of `queue`, preserving their order.
fn splice_front(queue: &mut Vec<String>, items: Vec<String>) {
    if items.is_empty() {
        return;
    }
    let mut merged = items;
    merged.append(queue);
    *queue = merged;
}

/// The parent of an absolute normalized path.
fn parent_of(path: &str) -> String {
    match path.rfind('/') {
        None | Some(0) => String::from("/"),
        Some(pos) => String::from(&path[..pos]),
    }
}

fn search_ok(node: &dyn Vnode, cred: &crate::cred::Credentials) -> bool {
    crate::cred::may_access(
        cred,
        node.uid(),
        node.gid(),
        node.mode(),
        crate::cred::Access::Exec,
    )
}

fn pending_components(rest: &str) -> Vec<String> {
    rest.split('/')
        .filter(|c| !c.is_empty())
        .map(|c| String::from(c))
        .collect()
}

/// Cross the mount table for `norm`, returning the mount root, the path
/// components inside it, and the mount point's visible prefix.
fn resolve_mount_root(norm: &str) -> Result<(VnodeRef, &str, &str), FsError> {
    let m = MOUNTS.lock();
    let root = m.root.clone().ok_or(FsError::NotFound)?;

    let mut node = root;
    let mut best_len = 0usize;
    for (mp, mvnode) in m.mounts.iter() {
        // A mount at "/" replaces the base filesystem itself, so its match
        let matches = if mp == "/" {
            true
        } else {
            norm == mp.as_str() || norm.starts_with(&alloc::format!("{}/", mp))
        };
        if matches && mp.len() > best_len {
            best_len = mp.len();
            node = mvnode.clone();
        }
    }
    let prefix = if best_len > 0 { &norm[..best_len] } else { "/" };
    let rest = if best_len > 0 {
        // The part of the path inside the winning mount.
        match norm[best_len..].strip_prefix('/') {
            Some(stripped) => stripped,
            None => &norm[best_len..],
        }
    } else {
        norm.strip_prefix('/').unwrap_or("")
    };
    Ok((node, rest, prefix))
}

/// Resolve an absolute path to a vnode, like [`resolve`], checking search
pub fn resolve_checked(path: &str, cred: &crate::cred::Credentials) -> Result<VnodeRef, FsError> {
    resolve_with(path, true, Some(cred))
}

/// As [`resolve_checked`], returning the canonical path alongside the node.
pub fn resolve_checked_path(
    path: &str,
    cred: &crate::cred::Credentials,
) -> Result<(VnodeRef, String), FsError> {
    resolve_inner_path(path, true, Some(cred))
}

/// As [`resolve_checked`], but a final symbolic link is not followed.
pub fn resolve_checked_nofollow(
    path: &str,
    cred: &crate::cred::Credentials,
) -> Result<VnodeRef, FsError> {
    resolve_with(path, false, Some(cred))
}

/// Create a symbolic link at `path` pointing at `target`.
pub fn symlink_as(
    path: &str,
    target: &str,
    uid: u32,
    gid: u32,
    mode: u32,
    cred: &crate::cred::Credentials,
) -> Result<(), FsError> {
    if target.is_empty() {
        // A link to nowhere is a mistake, and a silent one: every later
        return Err(FsError::Invalid);
    }
    let norm = normalize(path);
    let (parent, name) = match norm.rfind('/') {
        Some(0) => ("/", &norm[1..]),
        Some(pos) => (&norm[..pos], &norm[pos + 1..]),
        None => return Err(FsError::NotFound),
    };
    if name.is_empty() {
        return Err(FsError::NotFound);
    }
    let dir = resolve_checked(parent, cred)?;
    if dir.kind() != NodeKind::Dir {
        return Err(FsError::NotADirectory);
    }
    if !crate::cred::may_access(
        cred,
        dir.uid(),
        dir.gid(),
        dir.mode(),
        crate::cred::Access::Write,
    ) {
        return Err(FsError::AccessDenied);
    }
    // A symlink whose own name already exists is EEXIST even if it points
    if dir.lookup(name).is_ok() {
        return Err(FsError::Exists);
    }
    let node = dir.create_symlink(name, target, uid, gid, mode)?;
    crate::inotify::notify(parent, name, false, crate::inotify::IN_CREATE);
    let _ = node;
    Ok(())
}

/// An open file description held by a task's descriptor table.
#[derive(Clone)]
pub struct FileHandle {
    /// Backing vnode.
    pub node: VnodeRef,
    /// Read/write cursor.
    pub offset: Arc<AtomicU64>,
    /// Access mode granted by `open` (`O_RDONLY`/`O_WRONLY`/`O_RDWR`).
    pub access: u32,
    /// Status flags currently in effect, as set by `open` and changed by
    pub status: u32,
    /// Socket state, when this descriptor is a socket.
    pub socket: Option<crate::socket::SocketHandle>,
    /// `FD_CLOEXEC`: close this descriptor when the task execs.
    pub cloexec: bool,
    /// Absolute path this node was opened through, when known.
    pub path: Option<String>,
    /// `O_PATH`: a path-only descriptor that must not be used for I/O.
    pub path_only: bool,
}

impl FileHandle {
    /// Read at the current cursor and advance it on success.
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize, FsError> {
        if self.path_only || self.access == O_WRONLY {
            return Err(FsError::BadDescriptor);
        }
        let at = self.offset.load(Ordering::Relaxed);
        let n = self.node.read_at(at, buf)?;
        // Advance by however much was read, not by what was asked
        self.offset.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }

    /// Write at the current cursor and advance it on success.
    pub fn write(&mut self, buf: &[u8]) -> Result<usize, FsError> {
        if self.path_only || self.access == O_RDONLY {
            return Err(FsError::BadDescriptor);
        }
        let at = self.offset.load(Ordering::Relaxed);
        let n = self.node.write_at(at, buf)?;
        self.offset.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// Per-task open file descriptor table.
#[derive(Default)]
pub struct FdTable {
    fds: Vec<Option<FileHandle>>,
}

impl FdTable {
    /// Install `node` in the lowest free slot; returns its fd number.
    pub fn install(&mut self, node: VnodeRef) -> usize {
        self.install_with(node, O_RDWR)
    }

    /// Install `node` with an explicit access mode (see `O_*`).
    pub fn install_with(&mut self, node: VnodeRef, access: u32) -> usize {
        self.install_full(node, access, 0)
    }

    /// Install `node` with an access mode and a set of status flags (see `O_*`)
    pub fn install_full(&mut self, node: VnodeRef, access: u32, status: u32) -> usize {
        self.install_socket(node, access, status, None)
    }

    /// Install a socket, recording the endpoint handle alongside the node.
    pub fn install_socket(
        &mut self,
        node: VnodeRef,
        access: u32,
        status: u32,
        socket: Option<crate::socket::SocketHandle>,
    ) -> usize {
        let handle = FileHandle {
            node,
            offset: Arc::new(AtomicU64::new(0)),
            access,
            status,
            socket,
            cloexec: false,
            path: None,
            path_only: false,
        };
        self.insert(handle)
    }

    /// Install `node` with an access mode, status flags, and the absolute path it was opened through
    pub fn install_full_path(
        &mut self,
        node: VnodeRef,
        access: u32,
        status: u32,
        cloexec: bool,
        path: &str,
    ) -> usize {
        let fd = self.install_full_cloexec(node, access, status, cloexec);
        if let Some(handle) = self.get_mut(fd) {
            handle.path = Some(String::from(path));
        }
        fd
    }

    /// Install an `O_PATH` descriptor bound to the path it was resolved through.
    pub fn install_path_only(
        &mut self,
        node: VnodeRef,
        status: u32,
        cloexec: bool,
        path: &str,
    ) -> usize {
        let fd = self.install_full_path(node, O_RDONLY, status, cloexec, path);
        self.get_mut(fd).expect("just installed").path_only = true;
        fd
    }

    /// Install `node` with an access mode, status flags, and `FD_CLOEXEC` set.
    pub fn install_full_cloexec(
        &mut self,
        node: VnodeRef,
        access: u32,
        status: u32,
        cloexec: bool,
    ) -> usize {
        let fd = self.install_full(node, access, status);
        self.get_mut(fd).expect("just installed").cloexec = cloexec;
        fd
    }

    /// Install a socket with `FD_CLOEXEC` set on the new descriptor.
    pub fn install_socket_cloexec(
        &mut self,
        node: VnodeRef,
        access: u32,
        status: u32,
        socket: Option<crate::socket::SocketHandle>,
        cloexec: bool,
    ) -> usize {
        let fd = self.install_socket(node, access, status, socket);
        self.get_mut(fd).expect("just installed").cloexec = cloexec;
        fd
    }

    /// Fetch a clone of the open-file description behind `fd`.
    pub fn description(&self, fd: usize) -> Result<FileHandle, FsError> {
        self.fds
            .get(fd)
            .and_then(|s| s.as_ref())
            .cloned()
            .ok_or(FsError::BadDescriptor)
    }

    /// Install an existing open-file description, keeping its shared offset.
    pub fn install_description(&mut self, handle: FileHandle) -> usize {
        self.insert(handle)
    }

    fn insert(&mut self, handle: FileHandle) -> usize {
        for (i, slot) in self.fds.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(handle);
                return i;
            }
        }
        self.fds.push(Some(handle));
        self.fds.len() - 1
    }

    /// Whether `fd` currently holds an open description.
    pub fn is_open(&self, fd: usize) -> bool {
        self.fds.get(fd).and_then(|s| s.as_ref()).is_some()
    }

    /// Place `handle` at exactly `fd`, which must be free, and return it.
    pub fn install_at(&mut self, fd: usize, handle: FileHandle) -> Result<usize, FsError> {
        while self.fds.len() <= fd {
            self.fds.push(None);
        }
        if self.fds[fd].is_some() {
            return Err(FsError::Exists);
        }
        self.fds[fd] = Some(handle);
        Ok(fd)
    }

    /// Place `handle` at exactly `fd`, displacing and returning whatever was there.
    pub fn replace_at(&mut self, fd: usize, handle: FileHandle) -> Option<FileHandle> {
        while self.fds.len() <= fd {
            self.fds.push(None);
        }
        self.fds[fd].replace(handle)
    }

    /// Fetch a mutable open-file description behind `fd`.
    pub fn get_mut(&mut self, fd: usize) -> Option<&mut FileHandle> {
        self.fds.get_mut(fd).and_then(|s| s.as_mut())
    }

    /// Fetch a clone of the vnode behind `fd`.
    pub fn get(&self, fd: usize) -> Result<VnodeRef, FsError> {
        self.fds
            .get(fd)
            .and_then(|s| s.as_ref())
            .map(|h| h.node.clone())
            .ok_or(FsError::BadDescriptor)
    }

    /// Fetch the vnode and the access mode granted when the descriptor was
    pub fn get_with_access(&self, fd: usize) -> Result<(VnodeRef, u32), FsError> {
        self.fds
            .get(fd)
            .and_then(|s| s.as_ref())
            .map(|h| (h.node.clone(), h.access))
            .ok_or(FsError::BadDescriptor)
    }

    /// Close `fd`, returning its vnode.
    pub fn close(&mut self, fd: usize) -> Result<VnodeRef, FsError> {
        self.take(fd).map(|h| h.node)
    }

    /// Take the open file description behind `fd` out of the table.
    pub fn take(&mut self, fd: usize) -> Result<FileHandle, FsError> {
        match self.fds.get_mut(fd) {
            Some(slot) if slot.is_some() => Ok(slot.take().unwrap()),
            _ => Err(FsError::BadDescriptor),
        }
    }

    /// Deep-enough copy for `fork`
    pub fn fork(&self) -> FdTable {
        FdTable {
            fds: self.fds.clone(),
        }
    }
}

/// Allocate an fd-table owned by the kernel bootstrap context.
pub fn new_fd_table() -> Box<FdTable> {
    Box::new(FdTable::default())
}

/// Create a file (or directory) at `path`, creating missing parents.
pub fn create(path: &str, kind: NodeKind) -> Result<VnodeRef, FsError> {
    let (uid, gid, mode) = match kind {
        NodeKind::Dir => (0, 0, 0o755),
        _ => (0, 0, 0o666),
    };
    create_as(path, kind, uid, gid, mode)
}

/// Create a file (or directory) at `path` with explicit owner and mode bits.
pub fn create_as(
    path: &str,
    kind: NodeKind,
    uid: u32,
    gid: u32,
    mode: u32,
) -> Result<VnodeRef, FsError> {
    let norm = normalize(path);
    let (parent, name) = match norm.rfind('/') {
        Some(0) => ("/", &norm[1..]),
        Some(pos) => (&norm[..pos], &norm[pos + 1..]),
        None => return Err(FsError::NotFound),
    };
    if name.is_empty() {
        return Err(FsError::NotFound);
    }
    let dir = resolve(parent)?;
    if dir.kind() != NodeKind::Dir {
        return Err(FsError::NotADirectory);
    }
    // Existing file? Return it instead of failing (open-or-create).
    if let Ok(existing) = dir.lookup(name) {
        return Ok(existing);
    }
    dir.create_child(name, kind, uid, gid, mode)
}

/// Create a leaf under `path` after checking search permission on the parent
pub fn create_checked(
    path: &str,
    kind: NodeKind,
    uid: u32,
    gid: u32,
    mode: u32,
    cred: &crate::cred::Credentials,
) -> Result<VnodeRef, FsError> {
    let norm = normalize(path);
    let (parent, name) = match norm.rfind('/') {
        Some(0) => ("/", &norm[1..]),
        Some(pos) => (&norm[..pos], &norm[pos + 1..]),
        None => return Err(FsError::NotFound),
    };
    if name.is_empty() {
        return Err(FsError::NotFound);
    }
    let dir = resolve_checked(parent, cred)?;
    if dir.kind() != NodeKind::Dir {
        return Err(FsError::NotADirectory);
    }
    if !crate::cred::may_access(
        cred,
        dir.uid(),
        dir.gid(),
        dir.mode(),
        crate::cred::Access::Write,
    ) {
        return Err(FsError::AccessDenied);
    }
    let node = dir.create_child(name, kind, uid, gid, mode)?;
    crate::inotify::notify(
        parent,
        name,
        kind == NodeKind::Dir,
        crate::inotify::IN_CREATE,
    );
    Ok(node)
}

/// Create a character or block device node, as `mknod(2)` does on devtmpfs.
pub fn mknod_checked(
    path: &str,
    is_block: bool,
    rdev: u32,
    uid: u32,
    gid: u32,
    mode: u32,
    cred: &crate::cred::Credentials,
) -> Result<VnodeRef, FsError> {
    let norm = normalize(path);
    let (parent, name) = match norm.rfind('/') {
        Some(0) => ("/", &norm[1..]),
        Some(pos) => (&norm[..pos], &norm[pos + 1..]),
        None => return Err(FsError::NotFound),
    };
    if name.is_empty() {
        return Err(FsError::NotFound);
    }
    let dir = resolve_checked(parent, cred)?;
    if dir.kind() != NodeKind::Dir {
        return Err(FsError::NotADirectory);
    }
    if !crate::cred::may_access(
        cred,
        dir.uid(),
        dir.gid(),
        dir.mode(),
        crate::cred::Access::Write,
    ) {
        return Err(FsError::AccessDenied);
    }
    if dir.lookup(name).is_ok() {
        return Err(FsError::Exists);
    }
    let node = dir.create_device_child(name, is_block, rdev, uid, gid, mode)?;
    crate::inotify::notify(parent, name, false, crate::inotify::IN_CREATE);
    Ok(node)
}

/// Publish `node` at `path` as a socket, after permission checks.
pub fn bind_checked(
    path: &str,
    node: VnodeRef,
    reuse: bool,
    cred: &crate::cred::Credentials,
) -> Result<(), FsError> {
    let norm = normalize(path);
    let (parent, name) = match norm.rfind('/') {
        Some(0) => ("/", &norm[1..]),
        Some(pos) => (&norm[..pos], &norm[pos + 1..]),
        None => return Err(FsError::NotFound),
    };
    if name.is_empty() {
        return Err(FsError::NotFound);
    }
    let dir = resolve_checked(parent, cred)?;
    if dir.kind() != NodeKind::Dir {
        return Err(FsError::NotADirectory);
    }
    if !crate::cred::may_access(
        cred,
        dir.uid(),
        dir.gid(),
        dir.mode(),
        crate::cred::Access::Write,
    ) {
        return Err(FsError::AccessDenied);
    }
    if let Ok(existing) = dir.lookup(&name) {
        if !(reuse && crate::socket::claimable(&crate::socket::handle_of(&existing)?)) {
            return Err(FsError::AddressInUse);
        }
        dir.remove_child(&name)?;
    }
    dir.attach_child(&name, node)?;
    // SDDM waits on this event to learn that the compositor's socket exists.
    crate::inotify::notify(parent, name, false, crate::inotify::IN_CREATE);
    Ok(())
}

/// Remove the entry `path` from its parent directory, after permission checks.
pub fn remove_checked(
    path: &str,
    cred: &crate::cred::Credentials,
) -> Result<(VnodeRef,), FsError> {
    let norm = normalize(path);
    let (parent, name) = match norm.rfind('/') {
        Some(0) => ("/", &norm[1..]),
        Some(pos) => (&norm[..pos], &norm[pos + 1..]),
        // A bare name with no directory component
        None => return Err(FsError::NotFound),
    };
    if name.is_empty() {
        return Err(FsError::NotFound);
    }
    // "/" and "/.." name the root and can never be unlinked.
    if name == "." || name == ".." {
        return Err(FsError::AccessDenied);
    }
    let dir = resolve_checked(parent, cred)?;
    if dir.kind() != NodeKind::Dir {
        return Err(FsError::NotADirectory);
    }
    if !crate::cred::may_access(
        cred,
        dir.uid(),
        dir.gid(),
        dir.mode(),
        crate::cred::Access::Write,
    ) {
        return Err(FsError::AccessDenied);
    }
    // Sticky bit: only the file's owner (or a privileged caller) may take it
    if dir.mode() & S_ISVTX != 0 && !cred.is_privileged() {
        let victim = dir.lookup(name)?;
        if victim.uid() != cred.fsuid {
            return Err(FsError::AccessDenied);
        }
    }
    let removed = dir.lookup(name)?;
    dir.remove_child(name)?;
    crate::inotify::notify(
        parent,
        name,
        removed.kind() == NodeKind::Dir,
        crate::inotify::IN_DELETE,
    );
    Ok((dir,))
}

/// Whether two directory entries name the same underlying file.
fn same_file(a: &VnodeRef, b: &VnodeRef) -> bool {
    match (a.disk_identity(), b.disk_identity()) {
        (Some(x), Some(y)) => x == y,
        _ => a.inode() != 0 && a.inode() == b.inode() && a.device() == b.device(),
    }
}

/// Permission to add or remove an entry in `dir`.
fn may_change_entry(
    dir: &dyn Vnode,
    victim: &dyn Vnode,
    cred: &crate::cred::Credentials,
) -> bool {
    if !crate::cred::may_access(
        cred,
        dir.uid(),
        dir.gid(),
        dir.mode(),
        crate::cred::Access::Write,
    ) {
        return false;
    }
    if dir.mode() & S_ISVTX != 0 && !cred.is_privileged() {
        return victim.uid() == cred.fsuid;
    }
    true
}

/// Move the entry at `old` to `new`, keeping the node it names.
pub fn rename_checked(
    old: &str,
    new: &str,
    cred: &crate::cred::Credentials,
) -> Result<(VnodeRef, VnodeRef), FsError> {
    let (old_parent, old_name) = split_entry(old)?;
    let (new_parent, new_name) = split_entry(new)?;
    let from = resolve_checked(&old_parent, cred)?;
    let to = resolve_checked(&new_parent, cred)?;
    if from.kind() != NodeKind::Dir || to.kind() != NodeKind::Dir {
        return Err(FsError::NotADirectory);
    }
    let node = from.lookup(&old_name)?;
    if !may_change_entry(from.as_ref(), node.as_ref(), cred) {
        return Err(FsError::AccessDenied);
    }

    // Two names for the same file (or the same name twice) are already right.
    let existing = to.lookup(&new_name).ok();
    if let Some(ref victim) = existing {
        if same_file(&node, victim) {
            return Ok((from, to));
        }
        if !may_change_entry(to.as_ref(), victim.as_ref(), cred) {
            return Err(FsError::AccessDenied);
        }
        if node.kind() == NodeKind::Dir {
            if victim.kind() != NodeKind::Dir {
                return Err(FsError::NotADirectory);
            }
            if !victim.list()?.is_empty() {
                return Err(FsError::DirectoryNotEmpty);
            }
        } else if victim.kind() == NodeKind::Dir {
            return Err(FsError::IsADirectory);
        }
    } else if !crate::cred::may_access(
        cred,
        to.uid(),
        to.gid(),
        to.mode(),
        crate::cred::Access::Write,
    ) {
        return Err(FsError::AccessDenied);
    }

    // Take the destination name out first: attach_child refuses to clobber
    if existing.is_some() {
        to.remove_child(&new_name)?;
    }
    if let Err(e) = to.attach_child(&new_name, node.clone()) {
        if let Some(victim) = existing {
            let _ = to.attach_child(&new_name, victim);
        }
        return Err(e);
    }
    match from.remove_child(&old_name) {
        Ok(()) => Ok((from, to)),
        Err(e) => {
            // Undo both steps: drop the new name and restore whatever it replaced
            let _ = to.remove_child(&new_name);
            if let Some(victim) = existing {
                let _ = to.attach_child(&new_name, victim);
            }
            Err(e)
        }
    }
}

/// Give the node at `old` a second name at `new`.
pub fn link_checked(
    old: &str,
    new: &str,
    cred: &crate::cred::Credentials,
) -> Result<(VnodeRef, VnodeRef), FsError> {
    let (new_parent, new_name) = split_entry(new)?;
    let to = resolve_checked(&new_parent, cred)?;
    if to.kind() != NodeKind::Dir {
        return Err(FsError::NotADirectory);
    }
    // `resolve` follows a final symlink, which is right for "the file this name
    let node = resolve_checked(old, cred)?;
    if node.kind() == NodeKind::Dir {
        return Err(FsError::AccessDenied);
    }
    if to.lookup(&new_name).is_ok() {
        return Err(FsError::Exists);
    }
    to.attach_child(&new_name, node.clone())?;
    Ok((node, to))
}

/// Give an already-resolved node a second name at `new`.
pub fn link_node_checked(
    node: VnodeRef,
    new: &str,
    cred: &crate::cred::Credentials,
) -> Result<(VnodeRef, VnodeRef), FsError> {
    let (new_parent, new_name) = split_entry(new)?;
    let to = resolve_checked(&new_parent, cred)?;
    if to.kind() != NodeKind::Dir {
        return Err(FsError::NotADirectory);
    }
    if node.kind() == NodeKind::Dir {
        return Err(FsError::AccessDenied);
    }
    if !crate::cred::may_access(
        cred,
        to.uid(),
        to.gid(),
        to.mode(),
        crate::cred::Access::Write,
    ) {
        return Err(FsError::AccessDenied);
    }
    if to.lookup(&new_name).is_ok() {
        return Err(FsError::Exists);
    }
    to.attach_child(&new_name, node.clone())?;
    Ok((node, to))
}

/// Split an absolute path into the parent directory and the entry name.
fn split_entry(path: &str) -> Result<(String, String), FsError> {
    let norm = normalize_abs(path);
    let (parent, name) = match norm.rfind('/') {
        Some(0) => ("/", &norm[1..]),
        Some(pos) => (&norm[..pos], &norm[pos + 1..]),
        None => return Err(FsError::NotFound),
    };
    if name.is_empty() || name == "." || name == ".." {
        return Err(FsError::NotFound);
    }
    Ok((String::from(parent), String::from(name)))
}

/// Open (or create for files) a path and install it in `task`'s table.
pub fn open_fd(task_id: usize, path: &str, kind: NodeKind) -> Result<usize, FsError> {
    let node = resolve(path).or_else(|e| match e {
        FsError::NotFound if kind == NodeKind::File => create(path, kind),
        other => Err(other),
    })?;
    Ok(fdtab::install(task_id, node))
}

/// Install `node` in `task`'s descriptor table with an explicit access mode.
pub fn install_with(task_id: usize, node: VnodeRef, access: u32) -> usize {
    fdtab::install_with(task_id, node, access)
}
