// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! AF_INET sockets, adapted from the `tcpd` stack to the vfs vnode model.
//!
//! `tcpd` never blocks: this module parks the calling task until the stack
//! reports readiness, and pumps the wire (receive, timers) around every wait.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use crate::sync::Spinlock;
use crate::task::TaskId;
use crate::vfs::{FsError, NodeKind, Vnode, VnodeRef};
use driver_common::{POLLIN, POLLOUT};
use tcpd::{Addr, NetError, SockType};

const EINTR: i64 = -4;

/// one AF_INET endpoint as a vnode.
pub struct InetSocket {
    id: u32,
}

/// every inet node and the stack endpoint behind it.
static NODES: Spinlock<Vec<(Weak<dyn Vnode>, u32)>> = Spinlock::new(Vec::new());

/// tasks waiting for one endpoint's readiness.
static WAITERS: Spinlock<Vec<(usize, u32, u16)>> = Spinlock::new(Vec::new());

fn wake_ready(irq: bool) {
    let ids = {
        let mut w = WAITERS.lock();
        let mut ready = Vec::new();
        let mut keep: Vec<(usize, u32, u16)> = Vec::new();
        for (task, id, interest) in w.drain(..) {
            // in interrupt context the stack may be busy in the interrupted
            // task; leave the waiter for the next tick rather than spinning.
            let events = if irq {
                match tcpd::poll_events_try(id, interest) {
                    Some(v) => v,
                    None => {
                        keep.push((task, id, interest));
                        continue;
                    }
                }
            } else {
                tcpd::poll_events(id, interest)
            };
            if events & interest != 0 {
                ready.push(task);
            } else {
                keep.push((task, id, interest));
            }
        }
        *w = keep;
        ready
    };
    for task in ids {
        crate::task::sched::wake(TaskId(task));
    }
}

/// run the stack and deliver the wakes it produced.
pub fn pump() {
    crate::drivers::tcpd::poll();
    wake_ready(false);
}

/// pump from the timer interrupt.  every stack call here is try-only: the
/// timer can arrive while a task is inside tcpd, and blocking on that lock
/// from a handler freezes the machine.
pub fn pump_irq() {
    crate::drivers::tcpd::poll_try();
    wake_ready(true);
}

/// pump from task context, where installing /etc/resolv.conf is allowed.
pub fn pump_task() {
    pump();
    install_resolver_once();
}

/// install the resolver once dhcp (or the static fallback) has produced one.
/// the timer tick learns the address, but only a task may write the file.
pub fn service_resolver() {
    install_resolver_once();
}

/// wrap an existing stack endpoint as a vnode.
pub fn wrap(id: u32) -> VnodeRef {
    let node: VnodeRef = Arc::new(InetSocket { id });
    NODES.lock().push((Arc::downgrade(&node), id));
    node
}

/// `AF_INET`: create an endpoint and wrap it as a vnode.
pub fn create(kind: SockType) -> Result<(VnodeRef, u32), FsError> {
    let id = tcpd::socket(kind).map_err(|_| FsError::IoError)?;
    Ok((wrap(id), id))
}

/// the stack endpoint behind a vnode, if it is an inet socket.
pub fn id_of(node: &VnodeRef) -> Option<u32> {
    let mut nodes = NODES.lock();
    let mut swept = false;
    let mut found = None;
    for (weak, id) in nodes.iter() {
        match weak.upgrade() {
            Some(alive) => {
                if Arc::ptr_eq(&alive, node) {
                    found = Some(*id);
                    break;
                }
            }
            None => swept = true,
        }
    }
    if swept {
        nodes.retain(|(weak, _)| weak.strong_count() > 0);
    }
    found
}

fn errno(e: NetError) -> i64 {
    -(e.errno() as i64)
}

/// wait until `f` makes progress. `f` returns `None` to mean "not yet".
fn block_on<T>(mut f: impl FnMut() -> Result<Option<T>, NetError>) -> Result<T, i64> {
    loop {
        pump_task();
        match f() {
            Ok(Some(v)) => return Ok(v),
            Ok(None) => {
                if crate::sig::deliverable_now() {
                    if crate::sig::should_restart() {
                        crate::sig::defer_pending();
                        continue;
                    }
                    return Err(EINTR);
                }
                crate::task::sched::sleep_ticks(1);
            }
            Err(e) => return Err(errno(e)),
        }
    }
}

pub fn connect(id: u32, addr: Addr, nonblock: bool) -> Result<(), i64> {
    if nonblock {
        pump_task();
        return match tcpd::connect(id, addr) {
            Ok(_) => Ok(()),
            Err(NetError::InProgress) => Err(-115),
            Err(e) => Err(errno(e)),
        };
    }
    block_on(|| match tcpd::connect(id, addr) {
        Ok(true) => Ok(Some(())),
        Ok(false) => Ok(None),
        Err(e) => Err(e),
    })
}

pub fn accept(id: u32, nonblock: bool) -> Result<Option<(u32, Addr)>, i64> {
    pump_task();
    match tcpd::accept(id) {
        Ok(Some(v)) => return Ok(Some(v)),
        Ok(None) if nonblock => return Err(-11),
        Ok(None) => {}
        Err(e) => return Err(errno(e)),
    }
    block_on(|| match tcpd::accept(id) {
        Ok(Some(v)) => Ok(Some(v)),
        Ok(None) => Ok(None),
        Err(e) => Err(e),
    })
    .map(Some)
}

/// datagram receive that also reports the sender.
pub fn recvfrom(id: u32, buf: &mut [u8], nonblock: bool) -> Result<Option<(usize, Addr)>, i64> {
    pump_task();
    match tcpd::recvfrom(id, buf) {
        Ok(v) => return Ok(Some(v)),
        Err(NetError::WouldBlock) if nonblock => return Err(-11),
        Err(NetError::WouldBlock) => {}
        Err(e) => return Err(errno(e)),
    }
    block_on(|| match tcpd::recvfrom(id, buf) {
        Ok(v) => Ok(Some(Some(v))),
        Err(NetError::WouldBlock) => Ok(None),
        Err(e) => Err(e),
    })
}

/// send a datagram with an explicit destination (or the connected peer).
pub fn sendto(id: u32, buf: &[u8], addr: Option<Addr>, nonblock: bool) -> Result<usize, i64> {
    pump_task();
    let attempt = |data: &[u8]| match addr {
        Some(a) => tcpd::sendto(id, data, a),
        None => tcpd::send(id, data),
    };
    match attempt(buf) {
        Ok(n) => return Ok(n),
        Err(NetError::WouldBlock) if nonblock => return Err(-11),
        Err(NetError::WouldBlock) => {}
        Err(e) => return Err(errno(e)),
    }
    block_on(|| match attempt(buf) {
        Ok(n) => Ok(Some(n)),
        Err(NetError::WouldBlock) => Ok(None),
        Err(e) => Err(e),
    })
}

/// scatter/gather send for sendmsg.
pub fn send_iov(id: u32, iov: &[(u64, u64)], addr: Option<Addr>, nonblock: bool) -> Result<usize, i64> {
    let mut total = 0usize;
    for &(base, len) in iov {
        let mut left = len;
        let mut at = base;
        while left > 0 {
            let chunk = left.min(1 << 20);
            let Some(bytes) = (unsafe { crate::abi::user_bytes(at, chunk) }) else {
                return Err(-14);
            };
            let n = match sendto(id, bytes, addr, nonblock) {
                Ok(n) => n,
                Err(e) => return if total > 0 { Ok(total) } else { Err(e) },
            };
            total += n;
            at += n as u64;
            left -= n as u64;
            if (n as u64) < chunk {
                return Ok(total);
            }
        }
    }
    Ok(total)
}

/// scatter/gather receive for recvmsg.
pub fn recv_iov(id: u32, iov: &[(u64, u64)], nonblock: bool) -> Result<usize, i64> {
    let mut total = 0usize;
    for (i, &(base, len)) in iov.iter().enumerate() {
        let mut left = len;
        let mut at = base;
        while left > 0 {
            let chunk = left.min(1 << 20);
            let Some(bytes) = (unsafe { crate::abi::user_bytes(at, chunk) }) else {
                return if total > 0 { Ok(total) } else { Err(-14) };
            };
            // only the first segment may wait for data.
            let may_block = total == 0 && i == 0;
            let n = if may_block && !nonblock {
                match block_on(|| match tcpd::recv(id, bytes) {
                    Ok(n) => Ok(Some(n)),
                    Err(NetError::WouldBlock) => Ok(None),
                    Err(e) => Err(e),
                }) {
                    Ok(n) => n,
                    Err(e) => return if total > 0 { Ok(total) } else { Err(e) },
                }
            } else {
                pump();
                match tcpd::recv(id, bytes) {
                    Ok(n) => n,
                    Err(NetError::WouldBlock) => {
                        return if total > 0 { Ok(total) } else { Err(-11) }
                    }
                    Err(e) => return if total > 0 { Ok(total) } else { Err(errno(e)) },
                }
            };
            total += n;
            at += n as u64;
            left -= n as u64;
            if n == 0 || (n as u64) < chunk {
                return Ok(total);
            }
        }
    }
    Ok(total)
}

/// scatter/gather receive for recvmsg that also reports the sender.
///
/// a datagram's source is per-message, not the connected peer: musl's resolver
/// opens an unconnected UDP socket, binds it, and rejects replies whose
/// `msg_name` does not match a configured nameserver.  returning the peer
/// address here left `msg_name` untouched and made every DNS answer look
/// spoofed.
pub fn recv_iov_from(
    id: u32,
    iov: &[(u64, u64)],
    nonblock: bool,
) -> Result<(usize, Option<Addr>), i64> {
    let kind = tcpd::kind(id).map_err(errno)?;
    if kind == SockType::Stream {
        let n = recv_iov(id, iov, nonblock)?;
        return Ok((n, tcpd::peer_addr(id).ok()));
    }
    let total = iov.iter().fold(0usize, |acc, &(_, len)| {
        acc.saturating_add(usize::try_from(len).unwrap_or(usize::MAX))
    });
    if total == 0 {
        return Ok((0, None));
    }
    let mut buf = alloc::vec![0u8; total.min(65535)];
    let Some((n, from)) = recvfrom(id, &mut buf, nonblock)? else {
        return Ok((0, None));
    };
    let mut done = 0usize;
    for &(base, len) in iov {
        if done == n {
            break;
        }
        let take = (n - done).min(usize::try_from(len).unwrap_or(usize::MAX));
        let Some(dst) = (unsafe { crate::abi::user_bytes(base, take as u64) }) else {
            return if done > 0 {
                Ok((done, Some(from)))
            } else {
                Err(-14)
            };
        };
        dst[..take].copy_from_slice(&buf[done..done + take]);
        done += take;
    }
    Ok((done, Some(from)))
}

pub fn shutdown(id: u32, how: u32) -> Result<(), i64> {
    tcpd::shutdown(id, how).map_err(errno)
}

pub fn setopt(id: u32, level: i32, name: i32, value: &[u8]) -> Result<(), i64> {
    tcpd::set_opt(id, level, name, value).map_err(errno)
}

pub fn getopt(id: u32, level: i32, name: i32, out: &mut [u8]) -> Result<usize, i64> {
    tcpd::get_opt(id, level, name, out).map_err(errno)
}

/// write `/etc/resolv.conf` the first time dhcp hands us a resolver.
fn install_resolver_once() {
    let Some(dns) = tcpd::take_dns_config() else {
        return;
    };
    let text = alloc::format!(
        "nameserver {}.{}.{}.{}\n",
        dns.octets()[0],
        dns.octets()[1],
        dns.octets()[2],
        dns.octets()[3]
    );
    let Ok(dir) = crate::vfs::resolve("/etc") else {
        return;
    };
    let node = match crate::vfs::create("/etc/resolv.conf", NodeKind::File) {
        Ok(n) => n,
        Err(_) => match crate::vfs::resolve("/etc/resolv.conf") {
            Ok(n) => {
                let _ = n.truncate();
                n
            }
            Err(_) => return,
        },
    };
    let _ = dir;
    let _ = node.write_at(0, text.as_bytes());
}

impl Vnode for InetSocket {
    fn kind(&self) -> NodeKind {
        NodeKind::CharDevice
    }

    fn pollable(&self) -> bool {
        true
    }

    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        if buf.is_empty() {
            return Ok(0);
        }
        pump();
        match tcpd::recv(self.id, buf) {
            Ok(n) => Ok(n),
            Err(NetError::WouldBlock) => Err(FsError::WouldBlock),
            Err(_) => Err(FsError::IoError),
        }
    }

    fn write_at(&self, _offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        pump();
        match tcpd::send(self.id, buf) {
            Ok(n) => Ok(n),
            Err(NetError::WouldBlock) => Err(FsError::WouldBlock),
            Err(NetError::NotConnected) => Err(FsError::DestAddressRequired),
            Err(NetError::BrokenPipe) => Err(FsError::BrokenPipe),
            Err(_) => Err(FsError::IoError),
        }
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        // FIONREAD: bytes a read can return without blocking.
        if cmd == 0x541B {
            if data.len() < 4 {
                return Err(FsError::Invalid);
            }
            let n = tcpd::bytes_readable(self.id);
            data[..4].copy_from_slice(&(n as i32).to_ne_bytes());
            return Ok(());
        }
        Err(FsError::NotSupported)
    }

    fn is_seekable(&self) -> bool {
        false
    }

    fn size_hint(&self) -> u64 {
        0
    }

    fn mode(&self) -> u32 {
        0o666
    }

    /// readiness and blocking are fd facts; `fdtab` owns the wait.
    fn waits_in_io(&self) -> bool {
        false
    }

    fn readable_now(&self) -> bool {
        tcpd::poll_events(self.id, POLLIN) & POLLIN != 0
    }

    fn writable_now(&self) -> bool {
        tcpd::poll_events(self.id, POLLOUT) & POLLOUT != 0
    }

    fn poll_events(&self, interest: u16) -> u16 {
        pump();
        let mut r = tcpd::poll_events(self.id, interest);
        if interest & POLLIN != 0 && self.readable_now() {
            r |= POLLIN;
        }
        if interest & POLLOUT != 0 && self.writable_now() {
            r |= POLLOUT;
        }
        r
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        pump();
        if tcpd::poll_events(self.id, interest) & interest != 0 {
            return true;
        }
        {
            let mut w = WAITERS.lock();
            if !w.iter().any(|(t, id, _)| *t == task && *id == self.id) {
                w.push((task, self.id, interest));
            }
        }
        tcpd::poll_events(self.id, interest) & interest != 0
    }

    fn poll_cancel(&self, task: usize) {
        WAITERS.lock().retain(|(t, _, _)| *t != task);
    }

    fn special_id(&self) -> Option<u64> {
        None
    }

    fn file_size(&self) -> u64 {
        0
    }

    fn inode(&self) -> u64 {
        self.id as u64 + 0x1000_0000
    }
}
