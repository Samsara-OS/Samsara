// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! AF_NETLINK `NETLINK_KOBJECT_UEVENT` sockets.

use crate::socket::SockAddr;
use crate::sync::Spinlock;
use crate::task::TaskId;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use driver_common::{FsError, NodeKind, Vnode, VnodeRef, POLLIN, POLLOUT};

/// `AF_NETLINK`.
pub const AF_NETLINK: u64 = 16;
/// `NETLINK_KOBJECT_UEVENT`.
pub const NETLINK_KOBJECT_UEVENT: u64 = 15;
/// `SOCK_RAW`.
pub const SOCK_RAW: u64 = 3;

/// `SOL_SOCKET`.
const SOL_SOCKET: u32 = 1;
/// `SOL_NETLINK`.
const SOL_NETLINK: u32 = 270;

/// `sockaddr_nl` is 12 bytes on x86_64.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetlinkAddr {
    pub family: u16,
    pub pad: u16,
    pub pid: u32,
    pub groups: u32,
}
const _: () = assert!(core::mem::size_of::<NetlinkAddr>() == 12);

/// One queued netlink datagram and the sender identity Linux attaches to it.
pub struct NetlinkMessage {
    pub data: Vec<u8>,
    /// Sender `sockaddr_nl`.
    pub from_pid: u32,
    pub from_groups: u32,
    /// `SCM_CREDENTIALS` reported for the sender.
    pub cred_pid: i32,
    pub cred_uid: u32,
    pub cred_gid: u32,
}

struct Options {
    /// `SO_PASSCRED`.
    passcred: bool,
    /// `SO_RCVBUF`, in bytes.
    rcvbuf: u32,
    /// `SO_SNDBUF`, in bytes.
    sndbuf: u32,
    /// Bound multicast groups.
    groups: u32,
    /// Default destination installed by `connect(2)`.
    destination: Option<(u32, u32)>,
    /// Number of instructions in the attached BPF program; zero when no filter is attached.
    filter_len: u16,
    /// `NETLINK_NO_ENOBUFS`.
    no_enobufs: bool,
}

struct Inner {
    options: Options,
    bound: bool,
    queue: VecDeque<NetlinkMessage>,
    read_waiters: VecDeque<TaskId>,
    read_pollers: VecDeque<TaskId>,
}

struct NetlinkNode {
    id: u64,
    /// The netlink port id Linux assigns this socket.
    pid: u32,
    inner: Spinlock<Inner>,
}

/// signalfd ids start at 1<<48, timerfd at 2<<48
static NEXT_ID: AtomicU64 = AtomicU64::new(3 << 48);
static NEXT_PID: AtomicU32 = AtomicU32::new(1);
static STATES: Spinlock<BTreeMap<u64, Weak<NetlinkNode>>> = Spinlock::new(BTreeMap::new());

/// Create an unbound kobject-uevent netlink socket.
pub fn create() -> VnodeRef {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let pid = NEXT_PID.fetch_add(1, Ordering::Relaxed);
    let node = Arc::new(NetlinkNode {
        id,
        pid,
        inner: Spinlock::new(Inner {
            options: Options {
                passcred: false,
                rcvbuf: 212992,
                sndbuf: 212992,
                groups: 0,
                destination: None,
                filter_len: 0,
                no_enobufs: false,
            },
            bound: false,
            queue: VecDeque::new(),
            read_waiters: VecDeque::new(),
            read_pollers: VecDeque::new(),
        }),
    });
    STATES.lock().insert(id, Arc::downgrade(&node));
    node
}

fn is_netlink_id(id: Option<u64>) -> bool {
    matches!(id, Some(id) if id >> 48 == 3)
}

/// Whether `node` is one of these netlink sockets.
pub fn is_netlink(node: &VnodeRef) -> bool {
    is_netlink_id(node.special_id())
}

impl Vnode for NetlinkNode {
    fn kind(&self) -> NodeKind {
        NodeKind::Socket
    }

    fn pollable(&self) -> bool {
        true
    }

    fn special_id(&self) -> Option<u64> {
        Some(self.id)
    }

    fn mode(&self) -> u32 {
        0o666
    }

    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let (n, _) = recv_state(self, buf, false)?;
        Ok(n)
    }

    fn readable_now(&self) -> bool {
        !self.inner.lock().queue.is_empty()
    }

    fn waits_in_io(&self) -> bool {
        false
    }

    fn poll_events(&self, interest: u16) -> u16 {
        let mut events = interest & POLLOUT;
        if interest & POLLIN != 0 && !self.inner.lock().queue.is_empty() {
            events |= POLLIN;
        }
        events
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        let cur = TaskId(task);
        let mut g = self.inner.lock();
        if interest & POLLIN != 0 && !g.queue.is_empty() {
            return true;
        }
        if interest & POLLIN != 0 && !g.read_pollers.contains(&cur) {
            g.read_pollers.push_back(cur);
        }
        false
    }

    fn poll_cancel(&self, task: usize) {
        let cur = TaskId(task);
        let mut g = self.inner.lock();
        g.read_pollers.retain(|t| *t != cur);
        g.read_waiters.retain(|t| *t != cur);
    }

    fn ioctl(&self, _cmd: u32, _data: &mut [u8]) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }
}

fn state(id: u64) -> Option<Arc<NetlinkNode>> {
    STATES.lock().get(&id).and_then(|weak| weak.upgrade())
}

fn node_of(node: &VnodeRef) -> Result<Arc<NetlinkNode>, FsError> {
    let id = node.special_id().ok_or(FsError::Invalid)?;
    if !is_netlink_id(Some(id)) {
        return Err(FsError::Invalid);
    }
    state(id).ok_or(FsError::Invalid)
}

fn wake_node(node: &Arc<NetlinkNode>) {
    let woke: Vec<TaskId> = {
        let mut g = node.inner.lock();
        let mut out: Vec<TaskId> = g.read_waiters.drain(..).collect();
        out.extend(g.read_pollers.drain(..));
        out
    };
    for t in woke {
        crate::task::sched::wake(t);
    }
}

fn deliver(node: &Arc<NetlinkNode>, msg: NetlinkMessage) {
    {
        let mut g = node.inner.lock();
        let limit = (g.options.rcvbuf as usize).max(4096);
        let bytes: usize = g.queue.iter().map(|m| m.data.len()).sum();
        if bytes + msg.data.len() > limit && !g.queue.is_empty() {
            return;
        }
        g.queue.push_back(msg);
    }
    wake_node(node);
}

fn snapshot_nodes() -> Vec<Arc<NetlinkNode>> {
    let mut states = STATES.lock();
    let ids: Vec<u64> = states.keys().copied().collect();
    let mut out = Vec::new();
    states.retain(|_, weak| {
        if let Some(node) = weak.upgrade() {
            out.push(node);
            true
        } else {
            false
        }
    });
    let _ = ids;
    out
}

/// Enqueue a message on every bound socket subscribed to any bit of `groups`.
fn multicast(
    groups: u32,
    data: &[u8],
    from_pid: u32,
    from_groups: u32,
    cred: (i32, u32, u32),
) -> usize {
    let mut delivered = 0;
    for node in snapshot_nodes() {
        let subscribed = {
            let g = node.inner.lock();
            g.bound && (g.options.groups & groups) != 0
        };
        if subscribed {
            deliver(
                &node,
                NetlinkMessage {
                    data: data.to_vec(),
                    from_pid,
                    from_groups,
                    cred_pid: cred.0,
                    cred_uid: cred.1,
                    cred_gid: cred.2,
                },
            );
            delivered += 1;
        }
    }
    delivered
}

/// Deliver a kernel kobject uevent to multicast group 1.
pub fn broadcast_kernel_uevent(data: &[u8]) {
    multicast(1, data, 0, 1, (0, 0, 0));
}

/// Multicast an already formatted message to group 2 on behalf of userspace.
pub fn multicast_userspace(data: &[u8], sender_pid: u32) -> usize {
    let cred = current_cred();
    multicast(2, data, sender_pid, 0, cred)
}

fn current_cred() -> (i32, u32, u32) {
    match crate::task::sched::current_task_id() {
        Some(t) => {
            let c = crate::cred::get(t.0);
            (t.0 as i32, c.euid, c.egid)
        }
        None => (0, 0, 0),
    }
}

/// `bind(2)` for a netlink socket: record the group subscription and local port id.
pub fn bind(node: &VnodeRef, addr: &SockAddr) -> Result<(), FsError> {
    let SockAddr::Netlink { pid, groups } = addr else {
        return Err(FsError::Invalid);
    };
    let state = node_of(node)?;
    if *pid != 0 && *pid != state.pid {
        // A specific port id can only be bound once.
        return Err(FsError::Invalid);
    }
    let mut g = state.inner.lock();
    if g.bound {
        return Err(FsError::Invalid);
    }
    g.bound = true;
    g.options.groups = *groups;
    Ok(())
}

/// `connect(2)` on a netlink socket records the default destination.
pub fn connect(node: &VnodeRef, addr: &SockAddr) -> Result<(), FsError> {
    let SockAddr::Netlink { pid, groups } = addr else {
        return Err(FsError::Invalid);
    };
    let state = node_of(node)?;
    state.inner.lock().options.destination = Some((*pid, *groups));
    Ok(())
}

/// `getsockname(2)`: the family and this socket's kernel-assigned port id.
pub fn sockname(node: &VnodeRef) -> Result<SockAddr, FsError> {
    let state = node_of(node)?;
    let g = state.inner.lock();
    Ok(SockAddr::Netlink {
        pid: state.pid,
        groups: if g.bound { g.options.groups } else { 0 },
    })
}

/// `getpeername(2)`: an unconnected monitor has no peer.
pub fn peername(_node: &VnodeRef) -> Result<SockAddr, FsError> {
    Err(FsError::NotConnected)
}

/// `setsockopt(2)` for the socket options libudev's monitor uses.
pub fn setopt(node: &VnodeRef, level: u32, name: u32, value: &[u8]) -> Result<(), FsError> {
    let state = node_of(node)?;
    let mut g = state.inner.lock();
    let int = || -> Result<u32, FsError> {
        if value.len() != 4 {
            return Err(FsError::Invalid);
        }
        Ok(u32::from_le_bytes([value[0], value[1], value[2], value[3]]))
    };
    match level {
        SOL_SOCKET => match name {
            // SO_PASSCRED: sender credentials on received messages.
            16 => {
                g.options.passcred = int()? != 0;
                Ok(())
            }
            // SO_RCVBUF/SO_RCVBUFFORCE/SNDBUF: Linux clamps below SOCK_MIN_RCVBUF.
            8 | 33 => {
                g.options.rcvbuf = int()?.max(2304);
                Ok(())
            }
            7 => {
                g.options.sndbuf = int()?.max(4608);
                Ok(())
            }
            // SO_ATTACH_FILTER: accept the monitor's filter program.
            26 => {
                #[repr(C)]
                #[derive(Clone, Copy)]
                struct SockFprog {
                    len: u16,
                    _pad: u16,
                    filter: u64,
                }
                if value.len() != core::mem::size_of::<SockFprog>() {
                    return Err(FsError::Invalid);
                }
                let fprog = unsafe { core::ptr::read_unaligned(value.as_ptr() as *const SockFprog) };
                if fprog.len == 0 || fprog.len > 4096 || fprog.filter == 0 {
                    return Err(FsError::Invalid);
                }
                g.options.filter_len = fprog.len;
                Ok(())
            }
            // SO_DETACH_FILTER.
            27 => {
                g.options.filter_len = 0;
                Ok(())
            }
            // SO_ERROR.
            4 => Ok(()),
            _ => Err(FsError::NotSupported),
        },
        SOL_NETLINK => match name {
            // NETLINK_ADD_MEMBERSHIP/NETLINK_DROP_MEMBERSHIP.
            1 => {
                g.options.groups |= int()?;
                Ok(())
            }
            2 => {
                g.options.groups &= !int()?;
                Ok(())
            }
            // NETLINK_NO_ENOBUFS.
            5 => {
                g.options.no_enobufs = int()? != 0;
                Ok(())
            }
            // NETLINK_CAP_ACK/NETLINK_EXT_ACK.
            10 | 11 => {
                int()?;
                Ok(())
            }
            _ => Err(FsError::NotSupported),
        },
        _ => Err(FsError::NotSupported),
    }
}

/// `getsockopt(2)`.
pub fn getopt(
    node: &VnodeRef,
    level: u32,
    name: u32,
    value: &mut [u8],
) -> Result<usize, FsError> {
    let state = node_of(node)?;
    let g = state.inner.lock();
    let mut write_int = |v: u32| -> Result<usize, FsError> {
        if value.len() < 4 {
            return Err(FsError::Invalid);
        }
        value[..4].copy_from_slice(&v.to_le_bytes());
        Ok(4)
    };
    match level {
        SOL_SOCKET => match name {
            // SO_TYPE, SO_PROTOCOL, SO_DOMAIN.
            3 => write_int(SOCK_RAW as u32),
            38 => write_int(NETLINK_KOBJECT_UEVENT as u32),
            39 => write_int(AF_NETLINK as u32),
            // SO_ERROR.
            4 => write_int(0),
            16 => write_int(u32::from(g.options.passcred)),
            8 => write_int(g.options.rcvbuf),
            7 => write_int(g.options.sndbuf),
            _ => Err(FsError::NotSupported),
        },
        SOL_NETLINK => match name {
            1 | 2 => write_int(g.options.groups),
            5 => write_int(u32::from(g.options.no_enobufs)),
            10 | 11 => write_int(0),
            _ => Err(FsError::NotSupported),
        },
        _ => Err(FsError::NotSupported),
    }
}

/// Send a netlink message, either to `destination` or to the connected default.
pub fn send(node: &VnodeRef, destination: Option<&SockAddr>, data: &[u8]) -> Result<usize, FsError> {
    let state = node_of(node)?;
    let own_pid = state.pid;
    let dest = match destination {
        Some(SockAddr::Netlink { pid, groups }) => Some((*pid, *groups)),
        Some(_) => return Err(FsError::Invalid),
        None => state.inner.lock().options.destination,
    };
    let Some((dest_pid, dest_groups)) = dest else {
        return Err(FsError::DestAddressRequired);
    };
    let cred = current_cred();
    if dest_pid == 0 {
        if dest_groups == 0 {
            return Err(FsError::DestAddressRequired);
        }
        let delivered = multicast(dest_groups, data, own_pid, dest_groups, cred);
        if delivered == 0 {
            return Err(FsError::ConnectionRefused);
        }
        return Ok(data.len());
    }
    // Unicast delivery to the socket bound with this port id.
    let mut delivered = false;
    for target in snapshot_nodes() {
        if target.pid != dest_pid {
            continue;
        }
        deliver(
            &target,
            NetlinkMessage {
                data: data.to_vec(),
                from_pid: own_pid,
                from_groups: 0,
                cred_pid: cred.0,
                cred_uid: cred.1,
                cred_gid: cred.2,
            },
        );
        delivered = true;
        break;
    }
    if !delivered {
        return Err(FsError::ConnectionRefused);
    }
    Ok(data.len())
}

/// Receive one netlink datagram. Returns the copied byte count and message metadata.
pub fn recv(
    node: &VnodeRef,
    buf: &mut [u8],
    peek: bool,
) -> Result<(usize, NetlinkMessageMeta), FsError> {
    let state = node_of(node)?;
    recv_state(&state, buf, peek)
}

fn recv_state(
    state: &NetlinkNode,
    buf: &mut [u8],
    peek: bool,
) -> Result<(usize, NetlinkMessageMeta), FsError> {
    let mut g = state.inner.lock();
    let Some(front) = g.queue.front() else {
        return Err(FsError::WouldBlock);
    };
    let n = front.data.len().min(buf.len());
    buf[..n].copy_from_slice(&front.data[..n]);
    let meta = NetlinkMessageMeta {
        from_pid: front.from_pid,
        from_groups: front.from_groups,
        cred_pid: front.cred_pid,
        cred_uid: front.cred_uid,
        cred_gid: front.cred_gid,
        truncated: n < front.data.len(),
    };
    if !peek {
        g.queue.pop_front();
    }
    Ok((n, meta))
}

/// Sender identity returned alongside a received netlink datagram.
#[derive(Clone, Copy)]
pub struct NetlinkMessageMeta {
    pub from_pid: u32,
    pub from_groups: u32,
    pub cred_pid: i32,
    pub cred_uid: u32,
    pub cred_gid: u32,
    pub truncated: bool,
}

/// Whether this socket asked for `SO_PASSCRED`.
pub fn passcred(node: &VnodeRef) -> bool {
    node_of(node)
        .map(|state| state.inner.lock().options.passcred)
        .unwrap_or(false)
}

impl Drop for NetlinkNode {
    fn drop(&mut self) {
        STATES.lock().remove(&self.id);
    }
}
