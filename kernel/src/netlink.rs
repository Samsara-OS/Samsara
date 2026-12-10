// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! AF_NETLINK `NETLINK_KOBJECT_UEVENT` sockets.
//!
//! Kernel uevents are broadcast by the kernel's device core to netlink
//! sockets in the `NETLINK_KOBJECT_UEVENT` family.  A monitor opens one,
//! binds it to group 1, installs a BPF filter, and polls it; this module
//! supplies that socket ABI.  The kernel currently has no in-kernel udevd,
//! so no multicast messages are generated: a monitor is still a real socket
//! with the right family, type, addressing, and readiness behaviour, and
//! libudev's startup succeeds without a shim.

use crate::socket::SockAddr;
use crate::sync::Spinlock;
use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use driver_common::{FsError, NodeKind, Vnode, VnodeRef, POLLOUT};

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

struct Options {
    /// `SO_PASSCRED`.
    passcred: bool,
    /// `SO_RCVBUF`, in bytes.
    rcvbuf: u32,
    /// `SO_SNDBUF`, in bytes.
    sndbuf: u32,
    /// Requested multicast groups, from `bind` or `NETLINK_ADD_MEMBERSHIP`.
    groups: u32,
    /// Number of instructions in the attached BPF program; zero when no
    /// filter is attached.
    filter_len: u16,
    /// `NETLINK_NO_ENOBUFS`.
    no_enobufs: bool,
}

struct NetlinkNode {
    id: u64,
    /// The netlink port id Linux would assign this socket.
    pid: u32,
    options: Spinlock<Options>,
}

/// signalfd ids start at 1<<48, timerfd at 2<<48; netlink takes the next
/// namespace so the three can never collide.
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
        options: Spinlock::new(Options {
            passcred: false,
            rcvbuf: 212992,
            sndbuf: 212992,
            groups: 0,
            filter_len: 0,
            no_enobufs: false,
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

    fn read_at(&self, _offset: u64, _buf: &mut [u8]) -> Result<usize, FsError> {
        // No uevent has been multicast to this socket.  A nonblocking read
        // reports EAGAIN; a blocking read would wait, and the generic fd
        // layer parks until readable_now() turns true.
        Err(FsError::WouldBlock)
    }

    fn readable_now(&self) -> bool {
        false
    }

    fn waits_in_io(&self) -> bool {
        false
    }

    fn poll_events(&self, interest: u16) -> u16 {
        // A netlink socket is always writable; it is never readable until
        // the kernel queues a uevent, and this kernel has none to queue.
        interest & POLLOUT
    }

    fn ioctl(&self, _cmd: u32, _data: &mut [u8]) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }
}

/// `bind(2)` for a netlink socket: record the group subscription and the
/// requested local port id.
pub fn bind(node: &VnodeRef, addr: &SockAddr) -> Result<(), FsError> {
    let SockAddr::Netlink { pid, groups } = addr else {
        return Err(FsError::Invalid);
    };
    if *pid != 0 {
        // A specific port id can only be bound once; this kernel never
        // hands out a second socket with the same id.
        return Err(FsError::Invalid);
    }
    let id = node.special_id().ok_or(FsError::Invalid)?;
    if !is_netlink_id(Some(id)) {
        return Err(FsError::Invalid);
    }
    let state = state(id).ok_or(FsError::Invalid)?;
    state.options.lock().groups = *groups;
    Ok(())
}

/// `connect(2)` on a netlink socket just records the default destination.
/// The monitor socket never connects, so there is nothing to send to.
pub fn connect(_node: &VnodeRef, addr: &SockAddr) -> Result<(), FsError> {
    match addr {
        SockAddr::Netlink { .. } => Ok(()),
        _ => Err(FsError::Invalid),
    }
}

/// `getsockname(2)`: the family and this socket's kernel-assigned port id.
pub fn sockname(node: &VnodeRef) -> Result<SockAddr, FsError> {
    let id = node.special_id().ok_or(FsError::Invalid)?;
    let state = state(id).ok_or(FsError::Invalid)?;
    let groups = state.options.lock().groups;
    Ok(SockAddr::Netlink {
        pid: state.pid,
        groups,
    })
}

/// `getpeername(2)`: an unconnected monitor has no peer.
pub fn peername(_node: &VnodeRef) -> Result<SockAddr, FsError> {
    Err(FsError::NotConnected)
}

/// `setsockopt(2)` for the socket options libudev's monitor uses.
pub fn setopt(node: &VnodeRef, level: u32, name: u32, value: &[u8]) -> Result<(), FsError> {
    let id = node.special_id().ok_or(FsError::Invalid)?;
    let state = state(id).ok_or(FsError::Invalid)?;
    let mut options = state.options.lock();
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
                options.passcred = int()? != 0;
                Ok(())
            }
            // SO_RCVBUF/SO_SNDBUF: Linux clamps below SOCK_MIN_RCVBUF.
            8 => {
                options.rcvbuf = int()?.max(2304);
                Ok(())
            }
            7 => {
                options.sndbuf = int()?.max(4608);
                Ok(())
            }
            // SO_ATTACH_FILTER: the monitor installs a filter that lets
            // through only its subsystems.  It is validated and stored; the
            // socket has no incoming messages, so there is nothing to run
            // it over until the kernel gains a uevent source.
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
                // Linux caps filters at BPF_MAXINSNS and requires every
                // instruction to be in the caller's address space.
                if fprog.len == 0 || fprog.len > 4096 || fprog.filter == 0 {
                    return Err(FsError::Invalid);
                }
                options.filter_len = fprog.len;
                Ok(())
            }
            // SO_DETACH_FILTER.
            27 => {
                options.filter_len = 0;
                Ok(())
            }
            // SO_ERROR.
            4 => Ok(()),
            _ => Err(FsError::NotSupported),
        },
        SOL_NETLINK => match name {
            // NETLINK_ADD_MEMBERSHIP/NETLINK_DROP_MEMBERSHIP.
            1 => {
                options.groups |= int()?;
                Ok(())
            }
            2 => {
                options.groups &= !int()?;
                Ok(())
            }
            // NETLINK_NO_ENOBUFS.
            5 => {
                options.no_enobufs = int()? != 0;
                Ok(())
            }
            // NETLINK_CAP_ACK/NETLINK_EXT_ACK: accepted flags, no
            // message is ever truncated here.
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
    let id = node.special_id().ok_or(FsError::Invalid)?;
    let state = state(id).ok_or(FsError::Invalid)?;
    let options = state.options.lock();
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
            16 => write_int(u32::from(options.passcred)),
            8 => write_int(options.rcvbuf),
            7 => write_int(options.sndbuf),
            _ => Err(FsError::NotSupported),
        },
        SOL_NETLINK => match name {
            1 | 2 => write_int(options.groups),
            5 => write_int(u32::from(options.no_enobufs)),
            10 | 11 => write_int(0),
            _ => Err(FsError::NotSupported),
        },
        _ => Err(FsError::NotSupported),
    }
}

fn state(id: u64) -> Option<Arc<NetlinkNode>> {
    STATES.lock().get(&id).and_then(|weak| weak.upgrade())
}

impl Drop for NetlinkNode {
    fn drop(&mut self) {
        STATES.lock().remove(&self.id);
    }
}
