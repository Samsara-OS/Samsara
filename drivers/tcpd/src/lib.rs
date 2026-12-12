// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! a posix-shaped ipv4 stack for samsara.
//!
//! the crate is a pure engine: every call is non-blocking and the kernel side
//! (`kernel/src/inet.rs`) supplies the waiting. `poll` moves the wire forward
//! (receive, retransmit, dhcp, arp expiry) and is called from the timer tick
//! and before any blocking socket wait.

#![no_std]
#![allow(missing_docs)]

extern crate alloc;

pub mod dhcp;
pub mod ip;
pub mod tcp;
pub mod udp;

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

use driver_common::NetDevice;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ipv4Addr(pub [u8; 4]);

pub use ip::{IPV4_HEADER_LEN};
pub use tcp::TcpConn;

/// the posix error numbers this stack reports (positive values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetError {
    BadDescriptor,
    NotFound,
    WouldBlock,
    NotConnected,
    AlreadyConnected,
    ConnectionRefused,
    ConnectionReset,
    InProgress,
    Invalid,
    AddrInUse,
    AddrNotAvailable,
    NotSupported,
    MsgTooLong,
    NetworkUnreachable,
    TimedOut,
    BrokenPipe,
}

impl NetError {
    pub fn errno(self) -> i32 {
        match self {
            NetError::BadDescriptor => 9,
            NetError::NotFound => 2,
            NetError::WouldBlock => 11,
            NetError::NotConnected => 107,
            NetError::AlreadyConnected => 106,
            NetError::ConnectionRefused => 111,
            NetError::ConnectionReset => 104,
            NetError::InProgress => 115,
            NetError::Invalid => 22,
            NetError::AddrInUse => 98,
            NetError::AddrNotAvailable => 99,
            NetError::NotSupported => 95,
            NetError::MsgTooLong => 90,
            NetError::NetworkUnreachable => 101,
            NetError::TimedOut => 110,
            NetError::BrokenPipe => 32,
        }
    }
}

pub type NetResult<T> = core::result::Result<T, NetError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SockType {
    Stream,
    Dgram,
    /// a raw ipv4/icmp endpoint, as `ping` opens it.
    Icmp,
}

/// a layer-4 endpoint address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Addr {
    pub ip: Ipv4Addr,
    pub port: u16,
}

impl Addr {
    pub fn new(ip: Ipv4Addr, port: u16) -> Self {
        Self { ip, port }
    }
}

/// readiness bits, the same values `poll(2)` uses.
pub const POLLIN: u16 = 0x001;
pub const POLLOUT: u16 = 0x004;
pub const POLLERR: u16 = 0x008;
pub const POLLHUP: u16 = 0x010;

pub const SOL_SOCKET: i32 = 1;
pub const SO_REUSEADDR: i32 = 2;
pub const SO_ERROR: i32 = 4;
pub const SO_SNDBUF: i32 = 7;
pub const SO_RCVBUF: i32 = 8;

const MAX_SOCKETS: usize = 256;
const RECV_CAP: usize = 256 * 1024;
const SEND_CAP: usize = 256 * 1024;
const EPHEMERAL_FIRST: u16 = 49152;
const EPHEMERAL_LAST: u16 = 65535;

/// one endpoint in the socket table.
pub struct Socket {
    pub id: u32,
    pub kind: SockType,
    pub local: Option<Addr>,
    pub peer: Option<Addr>,
    /// tcp state, meaningful for `Stream`.
    pub tcp: TcpConn,
    /// datagrams waiting for `recv`.
    pub dgram: VecDeque<(Vec<u8>, Addr)>,
    /// `listen` backlog; `None` when not listening.
    pub backlog: Option<usize>,
    /// connections a listener has accepted from the wire but nobody took yet.
    pub pending: VecDeque<u32>,
    pub error: i32,
    pub reuse: bool,
    pub sndbuf: usize,
    pub rcvbuf: usize,
    pub closed: bool,
    /// time the entry was closed, so a time-wait entry can be reaped.
    pub closed_at: u64,
}

impl Socket {
    fn new(id: u32, kind: SockType) -> Self {
        Socket {
            id,
            kind,
            local: None,
            peer: None,
            tcp: TcpConn::new(),
            dgram: VecDeque::new(),
            backlog: None,
            pending: VecDeque::new(),
            error: 0,
            reuse: false,
            sndbuf: SEND_CAP,
            rcvbuf: RECV_CAP,
            closed: false,
            closed_at: 0,
        }
    }
}

/// arp entries live this many ticks without a refresh.
fn arp_lifetime_ticks() -> u64 {
    driver_common::timer_hz().max(1) * 60
}

struct ArpEntry {
    ip: Ipv4Addr,
    mac: [u8; 6],
    expires: u64,
}

struct Interface {
    dev: Arc<dyn NetDevice>,
    mac: [u8; 6],
    mtu: u16,
}

/// a fully built ip datagram waiting for a next-hop mac.
struct PendingIp {
    dst: Ipv4Addr,
    proto: u8,
    payload: Vec<u8>,
}

pub struct Stack {
    dev: Option<Interface>,
    ip: Ipv4Addr,
    netmask: Ipv4Addr,
    gateway: Ipv4Addr,
    dns: Option<Ipv4Addr>,
    configured: bool,
    /// dhcp completed (or the static fallback ran); `dns_config_seen` is what
    /// the kernel uses to write /etc/resolv.conf once.
    dns_config_seen: bool,
    arp: Vec<ArpEntry>,
    /// datagrams waiting on arp resolution, in send order.
    arp_queue: Vec<PendingIp>,
    pending: Vec<PendingIp>,
    sockets: Vec<Socket>,
    next_id: u32,
    next_port: u16,
    ip_id: u16,
    rng: u64,
    pub dhcp: dhcp::Client,
}

static STACK: Mutex<Option<Stack>> = Mutex::new(None);
static INITIALIZED: AtomicBool = AtomicBool::new(false);

pub const QEMU_DEFAULT_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
pub const QEMU_DEFAULT_MASK: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);
pub const QEMU_DEFAULT_GW: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
pub const QEMU_DEFAULT_DNS: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 3);

pub fn init(dev: Arc<dyn NetDevice>) -> NetResult<()> {
    let mac = dev.mac_address();
    let mtu = dev.mtu().min(1500);
    let mut stack = Stack {
        dev: Some(Interface { dev, mac, mtu }),
        ip: Ipv4Addr::UNSPECIFIED,
        netmask: Ipv4Addr::UNSPECIFIED,
        gateway: Ipv4Addr::UNSPECIFIED,
        dns: None,
        configured: false,
        dns_config_seen: false,
        arp: Vec::new(),
        arp_queue: Vec::new(),
        pending: Vec::new(),
        sockets: Vec::new(),
        next_id: 1,
        next_port: 30000,
        ip_id: 1,
        rng: seed(),
        dhcp: dhcp::Client::new(mac),
    };
    stack.dhcp.start(&mut stack.rng, driver_common::ticks());
    *STACK.lock() = Some(stack);
    INITIALIZED.store(true, Ordering::Release);
    Ok(())
}

fn seed() -> u64 {
    let t = driver_common::ticks();
    let hz = driver_common::timer_hz().max(1);
    let mut x = t ^ (hz << 32) ^ 0x9e37_79b9_7f4a_7c15;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    x | 1
}

fn lock() -> spin::MutexGuard<'static, Option<Stack>> {
    STACK.lock()
}

/// run the stack once: receive what the nic has, expire timers, emit replies.
pub fn poll() {
    if !INITIALIZED.load(Ordering::Acquire) {
        return;
    }
    let mut g = lock();
    let Some(stack) = g.as_mut() else {
        return;
    };
    stack.poll();
}

/// run the stack only when no task is already inside it.  the timer
/// interrupt calls this: the stack lock is a plain spinlock, so blocking on
/// it from a handler would deadlock against the very task it interrupted and
/// freeze the whole machine.
pub fn poll_try() {
    if !INITIALIZED.load(Ordering::Acquire) {
        return;
    }
    let Some(mut g) = STACK.try_lock() else {
        return;
    };
    let Some(stack) = g.as_mut() else {
        return;
    };
    stack.poll();
}

/// configure the interface without dhcp.
pub fn configure_static(ip: Ipv4Addr, mask: Ipv4Addr, gw: Ipv4Addr, dns: Option<Ipv4Addr>) {
    let mut g = lock();
    if let Some(stack) = g.as_mut() {
        stack.ip = ip;
        stack.netmask = mask;
        stack.gateway = gw;
        stack.dns = dns;
        stack.configured = true;
        stack.dns_config_seen = false;
    }
}

/// the resolver a caller should use, once one is known.
pub fn dns_server() -> Option<Ipv4Addr> {
    lock().as_ref().and_then(|s| s.dns)
}

/// take the resolver once, for the kernel to install in /etc/resolv.conf.
pub fn take_dns_config() -> Option<Ipv4Addr> {
    let mut g = lock();
    let stack = g.as_mut()?;
    if stack.dns_config_seen {
        return None;
    }
    let dns = stack.dns?;
    stack.dns_config_seen = true;
    Some(dns)
}

pub fn is_configured() -> bool {
    lock().as_ref().map(|s| s.configured).unwrap_or(false)
}

impl Stack {
    // ---- socket table ---------------------------------------------------

    fn next_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    fn find(&mut self, id: u32) -> NetResult<&mut Socket> {
        self.sockets
            .iter_mut()
            .find(|s| s.id == id && !s.closed)
            .ok_or(NetError::BadDescriptor)
    }

    fn find_any(&mut self, id: u32) -> NetResult<&mut Socket> {
        self.sockets
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(NetError::BadDescriptor)
    }

    fn ephemeral_port(&mut self) -> u16 {
        for _ in 0..2048 {
            let p = self.next_port;
            self.next_port = if self.next_port >= EPHEMERAL_LAST {
                EPHEMERAL_FIRST
            } else {
                self.next_port + 1
            };
            if !self
                .sockets
                .iter()
                .any(|s| s.local.map(|a| a.port) == Some(p))
            {
                return p;
            }
        }
        self.next_port
    }

    fn rand(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        (x >> 16) as u32
    }

    // ---- wire -----------------------------------------------------------

    pub(crate) fn emit(&mut self, dst: Ipv4Addr, proto: u8, payload: Vec<u8>) {
        self.pending.push(PendingIp { dst, proto, payload });
    }

    pub(crate) fn emit_icmp(&mut self, dst: Ipv4Addr, payload: Vec<u8>) {
        self.emit(dst, 1, payload);
    }

    /// build and queue an ip datagram on this stack.
    pub(crate) fn send_ip(&mut self, dst: Ipv4Addr, proto: u8, payload: Vec<u8>) {
        self.emit(dst, proto, payload);
        self.flush_pending();
    }

    fn local_ip_or_unspecified(&self) -> Ipv4Addr {
        if self.configured {
            self.ip
        } else {
            Ipv4Addr::UNSPECIFIED
        }
    }

    fn same_subnet(&self, dst: Ipv4Addr) -> bool {
        (dst.to_u32() & self.netmask.to_u32()) == (self.ip.to_u32() & self.netmask.to_u32())
    }

    fn next_hop(&self, dst: Ipv4Addr) -> Ipv4Addr {
        if self.same_subnet(dst) || self.gateway.is_unspecified() {
            dst
        } else {
            self.gateway
        }
    }

    fn arp_lookup(&self, ip: Ipv4Addr) -> Option<[u8; 6]> {
        let now = driver_common::ticks();
        self.arp
            .iter()
            .find(|e| e.ip == ip && e.expires > now)
            .map(|e| e.mac)
    }

    fn arp_learn(&mut self, ip: Ipv4Addr, mac: [u8; 6]) {
        let expires = driver_common::ticks() + arp_lifetime_ticks();
        if let Some(e) = self.arp.iter_mut().find(|e| e.ip == ip) {
            e.mac = mac;
            e.expires = expires;
        } else if self.arp.len() < 64 {
            self.arp.push(ArpEntry { ip, mac, expires });
        }
    }

    fn flush_pending(&mut self) {
        let batch = core::mem::take(&mut self.pending);
        let mac = match self.dev.as_ref() {
            Some(d) => d.mac,
            None => return,
        };
        for p in batch {
            let hop = self.next_hop(p.dst);
            match self.arp_lookup(hop) {
                Some(dst_mac) => {
                    let mut frame = Vec::with_capacity(14 + IPV4_HEADER_LEN + p.payload.len());
                    frame.extend_from_slice(&dst_mac);
                    frame.extend_from_slice(&mac);
                    frame.extend_from_slice(&[0x08, 0x00]);
                    self.write_ipv4(&mut frame, p.dst, p.proto, &p.payload);
                    self.transmit(&frame);
                }
                None => {
                    // queue in order, then ask; the reply flushes the queue.
                    if self.arp_queue.len() < 32 {
                        self.arp_queue.push(p);
                    }
                    self.send_arp_request(hop);
                }
            }
        }
    }

    fn write_ipv4(&mut self, frame: &mut Vec<u8>, dst: Ipv4Addr, proto: u8, payload: &[u8]) {
        let total = IPV4_HEADER_LEN + payload.len();
        let start = frame.len();
        frame.push(0x45);
        frame.push(0);
        frame.extend_from_slice(&(total as u16).to_be_bytes());
        frame.extend_from_slice(&self.ip_id.to_be_bytes());
        self.ip_id = self.ip_id.wrapping_add(1);
        frame.extend_from_slice(&[0x40, 0x00]); // DF
        frame.push(64); // ttl
        frame.push(proto);
        frame.extend_from_slice(&[0, 0]); // checksum placeholder
        let src = self.local_ip_or_unspecified();
        frame.extend_from_slice(&src.octets());
        frame.extend_from_slice(&dst.octets());
        let sum = ip::checksum(&frame[start..start + IPV4_HEADER_LEN]);
        frame[start + 10..start + 12].copy_from_slice(&sum.to_be_bytes());
        frame.extend_from_slice(payload);
    }

    fn transmit(&mut self, frame: &[u8]) {
        if let Some(iface) = self.dev.as_ref() {
            if iface.dev.transmit(frame).is_err() {
                // a full ring is not fatal: tcp retransmits and udp is lossy.
            }
        }
    }

    fn send_arp_request(&mut self, ip: Ipv4Addr) {
        let mac = match self.dev.as_ref() {
            Some(d) => d.mac,
            None => return,
        };
        let mut frame = Vec::with_capacity(42);
        frame.extend_from_slice(&[0xff; 6]);
        frame.extend_from_slice(&mac);
        frame.extend_from_slice(&[0x08, 0x06]);
        frame.extend_from_slice(&[0x00, 0x01, 0x08, 0x00, 0x06, 0x04]);
        frame.extend_from_slice(&[0x00, 0x01]); // request
        frame.extend_from_slice(&mac);
        frame.extend_from_slice(&self.local_ip_or_unspecified().octets());
        frame.extend_from_slice(&[0u8; 6]);
        frame.extend_from_slice(&ip.octets());
        self.transmit(&frame);
    }

    fn send_arp_reply(&mut self, dst_mac: [u8; 6], dst_ip: Ipv4Addr) {
        let mac = match self.dev.as_ref() {
            Some(d) => d.mac,
            None => return,
        };
        let mut frame = Vec::with_capacity(42);
        frame.extend_from_slice(&dst_mac);
        frame.extend_from_slice(&mac);
        frame.extend_from_slice(&[0x08, 0x06]);
        frame.extend_from_slice(&[0x00, 0x01, 0x08, 0x00, 0x06, 0x04]);
        frame.extend_from_slice(&[0x00, 0x02]); // reply
        frame.extend_from_slice(&mac);
        frame.extend_from_slice(&self.ip.octets());
        frame.extend_from_slice(&dst_mac);
        frame.extend_from_slice(&dst_ip.octets());
        self.transmit(&frame);
    }

    // ---- receive path ---------------------------------------------------

    fn poll(&mut self) {
        let now = driver_common::ticks();
        let mut buf = vec![0u8; 2048];
        for _ in 0..64 {
            let n = match self.dev.as_ref() {
                Some(iface) if iface.dev.has_rx() => match iface.dev.receive(&mut buf) {
                    Ok(n) => n,
                    Err(_) => break,
                },
                _ => break,
            };
            if n > 14 {
                self.handle_frame(&buf[..n]);
            }
        }

        // timers
        self.expire_arp(now);
        self.dhcp_tick(now);
        let ids: Vec<u32> = self.sockets.iter().map(|s| s.id).collect();
        for id in ids {
            let mut out: Vec<(Ipv4Addr, u8, Vec<u8>)> = Vec::new();
            let mut dropped = false;
            if let Some(idx) = self.sockets.iter().position(|s| s.id == id) {
                let iface_ip = self.ip;
                let iface_mac = self.dev.as_ref().map(|d| d.mac).unwrap_or([0; 6]);
                let iface_mtu = self.dev.as_ref().map(|d| d.mtu).unwrap_or(1500);
                let s = &mut self.sockets[idx];
                if s.kind == SockType::Stream {
                    if let (Some(local), Some(peer)) = (s.local, s.peer) {
                        tcp::tick(
                            &mut s.tcp,
                            now,
                            local,
                            peer,
                            iface_ip,
                            iface_mac,
                            iface_mtu,
                            &mut out,
                        );
                    }
                    if s.tcp.dead {
                        dropped = true;
                    }
                }
                if s.closed && s.pending.is_empty() {
                    let linger = driver_common::timer_hz().max(1);
                    if now.saturating_sub(s.closed_at) > linger {
                        dropped = true;
                    }
                }
            }
            for (dst, proto, payload) in out {
                self.emit(dst, proto, payload);
            }
            if dropped {
                self.sockets.retain(|s| s.id != id);
            }
        }
        self.flush_pending();
    }

    fn expire_arp(&mut self, now: u64) {
        self.arp.retain(|e| e.expires > now);
    }

    fn handle_frame(&mut self, frame: &[u8]) {
        let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
        match ethertype {
            0x0806 => self.handle_arp(&frame[14..]),
            0x0800 => self.handle_ipv4(&frame[14..]),
            _ => {}
        }
    }

    fn handle_arp(&mut self, data: &[u8]) {
        if data.len() < 28 {
            return;
        }
        let oper = u16::from_be_bytes([data[6], data[7]]);
        let sha: [u8; 6] = data[8..14].try_into().unwrap();
        let spa = Ipv4Addr::new(data[14], data[15], data[16], data[17]);
        let tpa = Ipv4Addr::new(data[24], data[25], data[26], data[27]);
        if oper != 1 && oper != 2 {
            return;
        }
        // learn from every arp we see, as the reference stack does.
        if !spa.is_unspecified() {
            self.arp_learn(spa, sha);
        }
        if oper == 1 && (tpa == self.ip || (self.ip.is_unspecified() && self.configured)) {
            self.send_arp_reply(sha, spa);
        } else if oper == 2 {
            // a reply may unblock queued datagrams for this host.
            let ready: Vec<PendingIp> = {
                let mut ready = Vec::new();
                let mut keep = Vec::new();
                for p in core::mem::take(&mut self.arp_queue) {
                    if self.next_hop(p.dst) == spa {
                        ready.push(p);
                    } else {
                        keep.push(p);
                    }
                }
                self.arp_queue = keep;
                ready
            };
            self.pending.extend(ready);
        }
    }

    fn handle_ipv4(&mut self, data: &[u8]) {
        if data.len() < IPV4_HEADER_LEN || data[0] >> 4 != 4 {
            return;
        }
        let ihl = ((data[0] & 0x0f) as usize) * 4;
        if ihl < IPV4_HEADER_LEN || data.len() < ihl {
            return;
        }
        let total = u16::from_be_bytes([data[2], data[3]]) as usize;
        if total < ihl || total > data.len() {
            return;
        }
        if ip::checksum(&data[..ihl]) != 0 {
            return;
        }
        // fragmented datagrams are dropped rather than mis-parsed.
        let frag = u16::from_be_bytes([data[6], data[7]]);
        if frag & 0x3fff != 0 {
            return;
        }
        let src = Ipv4Addr::new(data[12], data[13], data[14], data[15]);
        let dst = Ipv4Addr::new(data[16], data[17], data[18], data[19]);
        let proto = data[9];
        let iface_ip = self.ip;
        let broadcast = dst == Ipv4Addr::BROADCAST
            || (self.configured && dst == iface_ip && src == iface_ip)
            || (self.configured && dst == self.broadcast_addr());
        if self.configured && !broadcast && dst != iface_ip {
            return;
        }
        let payload = &data[ihl..total];
        if proto == 1 {
            // a raw icmp socket sees the ip header, as linux hands it over.
            self.deliver_raw(src, &data[..total]);
        }
        match proto {
            1 => ip::handle_icmp(self, src, dst, payload),
            6 => self.handle_tcp(src, dst, payload),
            17 => self.handle_udp(src, dst, payload),
            _ => {}
        }
    }

    fn broadcast_addr(&self) -> Ipv4Addr {
        Ipv4Addr::from_u32(self.ip.to_u32() | !self.netmask.to_u32())
    }

    fn handle_udp(&mut self, src: Ipv4Addr, dst: Ipv4Addr, data: &[u8]) {
        if data.len() < 8 {
            return;
        }
        let sport = u16::from_be_bytes([data[0], data[1]]);
        let dport = u16::from_be_bytes([data[2], data[3]]);
        let len = u16::from_be_bytes([data[4], data[5]]) as usize;
        if len < 8 || len > data.len() {
            return;
        }
        let payload = &data[8..len];
        if dport == dhcp::CLIENT_PORT && dhcp::is_reply(payload) {
            if let Some(reply) = dhcp::parse_reply(payload) {
                let yiaddr = reply.yiaddr;
                let mask = reply.mask;
                let router = reply.router;
                let dns = reply.dns;
                self.dhcp.apply(reply);
                if self.dhcp.bound() {
                    if !yiaddr.is_unspecified() {
                        self.ip = yiaddr;
                    }
                    self.netmask = mask.unwrap_or(QEMU_DEFAULT_MASK);
                    if let Some(r) = router {
                        self.gateway = r;
                    }
                    if let Some(d) = dns {
                        self.dns = Some(d);
                    }
                    self.configured = true;
                    self.dns_config_seen = false;
                }
            }
            return;
        }
        // the destination address we report to the application.
        let local_ip = if dst.is_unspecified() || dst == Ipv4Addr::BROADCAST {
            self.ip
        } else {
            dst
        };
        if let Some(sock) = self.sockets.iter_mut().find(|s| {
            s.kind == SockType::Dgram
                && !s.closed
                && s.local.map(|a| a.port) == Some(dport)
                && s.peer
                    .map(|p| p.ip == src && p.port == sport)
                    .unwrap_or(true)
        }) {
            if sock.dgram.len() < 64 && payload.len() <= 65535 {
                sock.dgram.push_back((payload.to_vec(), Addr::new(src, sport)));
            }
            if sock.local.map(|a| a.ip.is_unspecified()).unwrap_or(false) {
                if let Some(local) = sock.local.as_mut() {
                    local.ip = local_ip;
                }
            }
        }
    }

    fn deliver_raw(&mut self, src: Ipv4Addr, packet: &[u8]) {
        for s in self.sockets.iter_mut() {
            if s.kind != SockType::Icmp || s.closed || s.dgram.len() >= 64 {
                continue;
            }
            if s.peer.map(|p| p.ip != src).unwrap_or(false) {
                continue;
            }
            s.dgram.push_back((packet.to_vec(), Addr::new(src, 0)));
        }
    }

    fn handle_tcp(&mut self, src: Ipv4Addr, dst: Ipv4Addr, data: &[u8]) {
        let Some(seg) = tcp::Segment::parse(src, dst, data) else {
            return;
        };
        let iface_ip = if self.ip.is_unspecified() { dst } else { self.ip };
        let iface_mac = match self.dev.as_ref() {
            Some(d) => d.mac,
            None => return,
        };
        let mtu = self.dev.as_ref().map(|d| d.mtu).unwrap_or(1500);

        // an established/syn-received connection matches on both ends.
        let mut idx = self.sockets.iter().position(|s| {
            s.kind == SockType::Stream
                && !s.closed
                && s.local.map(|a| a.port) == Some(seg.dport)
                && s.peer
                    .map(|p| p.ip == src && p.port == seg.sport)
                    .unwrap_or(false)
        });

        // otherwise a listener on that port may take the connection.
        if idx.is_none() {
            let listener = self.sockets.iter().position(|s| {
                s.kind == SockType::Stream
                    && s.backlog.is_some()
                    && !s.closed
                    && s.local.map(|a| a.port) == Some(seg.dport)
            });
            if let Some(li) = listener {
                if seg.syn && !seg.ack_flag {
                    if self.sockets[li].pending.len() >= self.sockets[li].backlog.unwrap_or(1) {
                        return;
                    }
                    let id = self.next_id();
                    let local_ip = self.sockets[li]
                        .local
                        .map(|a| a.ip)
                        .filter(|ip| !ip.is_unspecified())
                        .unwrap_or(iface_ip);
                    let mut child = Socket::new(id, SockType::Stream);
                    child.local = Some(Addr::new(local_ip, seg.dport));
                    child.peer = Some(Addr::new(src, seg.sport));
                    let mut out = Vec::new();
                    tcp::accept_syn(
                        &mut child.tcp,
                        &seg,
                        self.rand(),
                        local_ip,
                        iface_ip,
                        iface_mac,
                        mtu,
                        &mut out,
                    );
                    self.sockets.push(child);
                    self.sockets[li].pending.push_back(id);
                    for (dst, proto, payload) in out {
                        self.emit(dst, proto, payload);
                    }
                    return;
                }
                return;
            }
        }
        let Some(i) = idx.take() else {
            // nothing owns the port: a reset tells the peer the truth.
            if !seg.rst {
                let mut out = Vec::new();
                tcp::send_reset(&seg, iface_ip, iface_mac, mtu, &mut out);
                for (dst, proto, payload) in out {
                    self.emit(dst, proto, payload);
                }
            }
            return;
        };

        let mut out: Vec<(Ipv4Addr, u8, Vec<u8>)> = Vec::new();
        let s = &mut self.sockets[i];
        if s.kind != SockType::Stream {
            return;
        }
        tcp::on_segment(
            &mut s.tcp,
            &seg,
            s.local.map(|a| a.ip).unwrap_or(iface_ip),
            iface_ip,
            iface_mac,
            mtu,
            &mut out,
        );
        for (dst, proto, payload) in out {
            self.emit(dst, proto, payload);
        }
    }

    // ---- dhcp -----------------------------------------------------------

    fn dhcp_tick(&mut self, now: u64) {
        if self.configured {
            return;
        }
        if self.dhcp.tick(&mut self.rng, now) {
            // no server answered: fall back to the slirp defaults so a
            // local qemu session still reaches the network.
            if now > driver_common::timer_hz().max(1) * 5 {
                self.ip = QEMU_DEFAULT_IP;
                self.netmask = QEMU_DEFAULT_MASK;
                self.gateway = QEMU_DEFAULT_GW;
                self.dns = Some(QEMU_DEFAULT_DNS);
                self.configured = true;
                self.dns_config_seen = false;
            }
        }
        if self.dhcp.wants_send(now) {
            let mut frame = Vec::new();
            let src = self.local_ip_or_unspecified();
            let mac = self.dev.as_ref().map(|d| d.mac).unwrap_or([0; 6]);
            let pkt = self.dhcp.build_request(mac);
            let mut udp = Vec::with_capacity(8 + pkt.len());
            udp.extend_from_slice(&dhcp::CLIENT_PORT.to_be_bytes());
            udp.extend_from_slice(&dhcp::SERVER_PORT.to_be_bytes());
            udp.extend_from_slice(&((8 + pkt.len()) as u16).to_be_bytes());
            udp.extend_from_slice(&[0, 0]);
            udp.extend_from_slice(&pkt);
            let csum = ip::udp_checksum(src, Ipv4Addr::BROADCAST, &udp);
            if csum != 0 {
                udp[6..8].copy_from_slice(&csum.to_be_bytes());
            }
            self.dhcp.mark_sent(now);
            let mut frame_ok = true;
            frame.extend_from_slice(&[0xff; 6]);
            frame.extend_from_slice(&mac);
            frame.extend_from_slice(&[0x08, 0x00]);
            if self.dev.is_none() {
                frame_ok = false;
            }
            if frame_ok {
                self.write_ipv4(&mut frame, Ipv4Addr::BROADCAST, 17, &udp);
                self.transmit(&frame);
            }
        }
    }
}

// ---- public socket api --------------------------------------------------

pub fn socket(kind: SockType) -> NetResult<u32> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    if stack.sockets.len() >= MAX_SOCKETS {
        return Err(NetError::Invalid);
    }
    let id = stack.next_id();
    stack.sockets.push(Socket::new(id, kind));
    Ok(id)
}

pub fn bind(id: u32, addr: Addr) -> NetResult<()> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    let local_ip = if addr.ip.is_unspecified() {
        stack.local_ip_or_unspecified()
    } else {
        addr.ip
    };
    // raw icmp has no ports; a bind only narrows the accepted source.
    if stack.find(id)?.kind == SockType::Icmp {
        let s = stack.find(id)?;
        s.local = Some(Addr::new(local_ip, addr.port));
        return Ok(());
    }
    let port = if addr.port == 0 {
        stack.ephemeral_port()
    } else {
        addr.port
    };
    // a second endpoint on a live port is a conflict unless SO_REUSEADDR.
    if stack.sockets.iter().any(|s| {
        s.local.map(|a| a.port) == Some(port) && !s.closed && !s.reuse
    }) {
        return Err(NetError::AddrInUse);
    }
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    let s = stack.find(id)?;
    s.local = Some(Addr::new(local_ip, port));
    Ok(())
}

pub fn listen(id: u32, backlog: usize) -> NetResult<()> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    if stack.find(id)?.local.is_none() {
        return Err(NetError::Invalid);
    }
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    let s = stack.find(id)?;
    if s.kind != SockType::Stream {
        return Err(NetError::NotSupported);
    }
    s.backlog = Some(backlog.max(1));
    Ok(())
}

/// start (or advance) an active connect. `Ok(true)` means established.
pub fn connect(id: u32, addr: Addr) -> NetResult<bool> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    if !stack.configured {
        return Err(NetError::NetworkUnreachable);
    }
    {
        let s = stack.find(id)?;
        if s.error != 0 {
            return Err(NetError::ConnectionReset);
        }
        match s.kind {
            SockType::Dgram => {
                if s.local.is_none() {
                    let port = stack.ephemeral_port();
                    let ip = stack.local_ip_or_unspecified();
                    let s = stack.find(id)?;
                    s.local = Some(Addr::new(ip, port));
                }
                let s = stack.find(id)?;
                s.peer = Some(addr);
                return Ok(true);
            }
            SockType::Icmp => {
                if s.local.is_none() {
                    let ip = stack.local_ip_or_unspecified();
                    let s = stack.find(id)?;
                    s.local = Some(Addr::new(ip, 0));
                }
                let s = stack.find(id)?;
                s.peer = Some(addr);
                return Ok(true);
            }
            SockType::Stream => {}
        }
        if s.peer.is_some() && s.tcp.established() {
            return Ok(true);
        }
        if s.peer.is_some() && s.tcp.state == tcp::State::SynSent {
            return Ok(false);
        }
        if s.local.is_none() {
            let port = stack.ephemeral_port();
            let ip = stack.local_ip_or_unspecified();
            let s = stack.find(id)?;
            s.local = Some(Addr::new(ip, port));
        }
    }
    let local = stack.find(id)?.local.unwrap();
    let iface_ip = stack.ip;
    let mac = match stack.dev.as_ref() {
        Some(d) => d.mac,
        None => return Err(NetError::NetworkUnreachable),
    };
    let mtu = stack.dev.as_ref().map(|d| d.mtu).unwrap_or(1500);
    let iss = stack.rand();
    let s = stack.find(id)?;
    s.peer = Some(addr);
    s.error = 0;
    let mut out = Vec::new();
    tcp::start_connect(&mut s.tcp, local, addr, iss, iface_ip, mac, mtu, &mut out);
    let established = s.tcp.established();
    for (dst, proto, payload) in out {
        stack.emit(dst, proto, payload);
    }
    stack.flush_pending();
    Ok(established)
}

pub fn accept(id: u32) -> NetResult<Option<(u32, Addr)>> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    let s = stack.find(id)?;
    if s.backlog.is_none() {
        return Err(NetError::Invalid);
    }
    if let Some(child) = s.pending.pop_front() {
        let addr = stack.find_any(child)?.peer.unwrap_or(Addr::new(Ipv4Addr::UNSPECIFIED, 0));
        return Ok(Some((child, addr)));
    }
    Ok(None)
}

pub fn send(id: u32, data: &[u8]) -> NetResult<usize> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    let s = stack.find(id)?;
    match s.kind {
        SockType::Dgram => {
            let peer = s.peer.ok_or(NetError::NotConnected)?;
            drop(g);
            sendto(id, data, peer)
        }
        SockType::Icmp => {
            let peer = s.peer.ok_or(NetError::NotConnected)?;
            drop(g);
            sendto(id, data, peer)
        }
        SockType::Stream => {
            if s.tcp.state == tcp::State::Closed {
                return Err(NetError::NotConnected);
            }
            if s.error != 0 {
                return Err(NetError::ConnectionReset);
            }
            if s.tcp.state == tcp::State::SynSent {
                return Err(NetError::WouldBlock);
            }
            if s.tcp.send_buffered() >= s.sndbuf {
                return Err(NetError::WouldBlock);
            }
            let n = data.len().min(s.sndbuf - s.tcp.send_buffered());
            if n == 0 {
                return Err(NetError::WouldBlock);
            }
            let local = s.local.ok_or(NetError::Invalid)?;
            let peer = s.peer.ok_or(NetError::NotConnected)?;
            let iface_ip = stack.ip;
            let mac = match stack.dev.as_ref() {
                Some(d) => d.mac,
                None => return Err(NetError::NetworkUnreachable),
            };
            let mtu = stack.dev.as_ref().map(|d| d.mtu).unwrap_or(1500);
            let s = stack.find(id)?;
            s.tcp.push_send(&data[..n]);
            let mut out = Vec::new();
            tcp::flush_send(&mut s.tcp, local, peer, iface_ip, mac, mtu, &mut out);
            for (dst, proto, payload) in out {
                stack.emit(dst, proto, payload);
            }
            stack.flush_pending();
            Ok(n)
        }
    }
}

pub fn sendto(id: u32, data: &[u8], addr: Addr) -> NetResult<usize> {
    if data.len() > 65507 {
        return Err(NetError::MsgTooLong);
    }
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    if !stack.configured {
        return Err(NetError::NetworkUnreachable);
    }
    let s = stack.find(id)?;
    if s.kind == SockType::Icmp {
        if data.len() > 65515 {
            return Err(NetError::MsgTooLong);
        }
        if addr.ip.is_unspecified() {
            return Err(NetError::NetworkUnreachable);
        }
        // the caller supplies the whole icmp message, checksum included.
        stack.emit(addr.ip, 1, data.to_vec());
        stack.flush_pending();
        return Ok(data.len());
    }
    if s.kind != SockType::Dgram {
        return Err(NetError::NotSupported);
    }
    let (sport, src_ip) = match s.local {
        Some(a) => (a.port, if a.ip.is_unspecified() { stack.ip } else { a.ip }),
        None => {
            let port = stack.ephemeral_port();
            let ip = stack.local_ip_or_unspecified();
            let s = stack.find(id)?;
            s.local = Some(Addr::new(ip, port));
            (port, ip)
        }
    };
    let datagram = udp::build(src_ip, addr.ip, sport, addr.port, data);
    stack.emit(addr.ip, 17, datagram);
    stack.flush_pending();
    Ok(data.len())
}

pub fn recv(id: u32, out: &mut [u8]) -> NetResult<usize> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    let s = stack.find(id)?;
    match s.kind {
        SockType::Dgram | SockType::Icmp => {
            let Some((data, _)) = s.dgram.pop_front() else {
                return Err(NetError::WouldBlock);
            };
            let n = data.len().min(out.len());
            out[..n].copy_from_slice(&data[..n]);
            Ok(n)
        }
        SockType::Stream => {
            if !s.tcp.recvq.is_empty() {
                let n = s.tcp.recvq.len().min(out.len());
                let drained: Vec<u8> = s.tcp.recvq.drain(..n).collect();
                out[..n].copy_from_slice(&drained);
                return Ok(n);
            }
            if s.error != 0 {
                return Err(NetError::ConnectionReset);
            }
            if s.tcp.peer_fin {
                return Ok(0);
            }
            if s.tcp.state == tcp::State::Closed {
                return Ok(0);
            }
            Err(NetError::WouldBlock)
        }
    }
}

pub fn recvfrom(id: u32, out: &mut [u8]) -> NetResult<(usize, Addr)> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    let s = stack.find(id)?;
    match s.kind {
        SockType::Dgram | SockType::Icmp => {
            let Some((data, from)) = s.dgram.pop_front() else {
                return Err(NetError::WouldBlock);
            };
            let n = data.len().min(out.len());
            out[..n].copy_from_slice(&data[..n]);
            Ok((n, from))
        }
        SockType::Stream => {
            drop(g);
            let n = recv(id, out)?;
            Ok((n, Addr::new(Ipv4Addr::UNSPECIFIED, 0)))
        }
    }
}

pub fn close(id: u32) {
    let mut g = lock();
    let Some(stack) = g.as_mut() else {
        return;
    };
    let now = driver_common::ticks();
    let iface_ip = stack.ip;
    let mac = match stack.dev.as_ref() {
        Some(d) => d.mac,
        None => return,
    };
    let mtu = stack.dev.as_ref().map(|d| d.mtu).unwrap_or(1500);
    let Some(s) = stack.sockets.iter_mut().find(|s| s.id == id) else {
        return;
    };
    let mut out = Vec::new();
    if s.kind == SockType::Stream && s.tcp.established() && s.peer.is_some() {
        let local = s.local.unwrap();
        let peer = s.peer.unwrap();
        tcp::start_close(&mut s.tcp, local, peer, iface_ip, mac, mtu, &mut out);
    }
    s.closed = true;
    s.closed_at = now;
    // a closed listener's unreaped children go with it.
    let children: Vec<u32> = s.pending.drain(..).collect();
    for c in children {
        if let Some(child) = stack.sockets.iter_mut().find(|x| x.id == c) {
            child.closed = true;
            child.closed_at = now;
        }
    }
    for (dst, proto, payload) in out {
        stack.emit(dst, proto, payload);
    }
    stack.flush_pending();
}

pub fn shutdown(id: u32, how: u32) -> NetResult<()> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    let iface_ip = stack.ip;
    let mac = match stack.dev.as_ref() {
        Some(d) => d.mac,
        None => return Err(NetError::NetworkUnreachable),
    };
    let mtu = stack.dev.as_ref().map(|d| d.mtu).unwrap_or(1500);
    let s = stack.find(id)?;
    if s.kind != SockType::Stream {
        return Ok(());
    }
    if s.tcp.state == tcp::State::Closed {
        return Err(NetError::NotConnected);
    }
    if how == 0 || how == 2 {
        s.tcp.recv_shut = true;
    }
    if how == 1 || how == 2 {
        let local = s.local.ok_or(NetError::Invalid)?;
        let peer = s.peer.ok_or(NetError::NotConnected)?;
        let mut out = Vec::new();
        tcp::start_close(&mut s.tcp, local, peer, iface_ip, mac, mtu, &mut out);
        for (dst, proto, payload) in out {
            stack.emit(dst, proto, payload);
        }
    }
    stack.flush_pending();
    Ok(())
}

fn events(s: &Socket, interest: u16) -> u16 {
    let mut r = 0u16;
    match s.kind {
        SockType::Dgram | SockType::Icmp => {
            if !s.dgram.is_empty() {
                r |= POLLIN;
            }
            r |= POLLOUT;
        }
        SockType::Stream => {
            if s.backlog.is_some() {
                if !s.pending.is_empty() {
                    r |= POLLIN;
                }
                r |= POLLOUT;
            } else {
                if !s.tcp.recvq.is_empty() || s.tcp.peer_fin || s.error != 0 || s.tcp.state == tcp::State::Closed {
                    r |= POLLIN;
                }
                let writable = s.tcp.established() && s.error == 0
                    && s.tcp.send_buffered() < s.sndbuf;
                if writable {
                    r |= POLLOUT;
                }
                if s.tcp.peer_fin {
                    r |= POLLHUP;
                }
            }
            if s.error != 0 {
                r |= POLLERR;
            }
        }
    }
    if interest == 0 {
        r
    } else {
        r & (interest | POLLERR | POLLHUP)
    }
}

pub fn poll_events(id: u32, interest: u16) -> u16 {
    let mut g = lock();
    let Some(stack) = g.as_mut() else {
        return POLLERR;
    };
    let Ok(s) = stack.find(id) else {
        return POLLERR;
    };
    events(s, interest)
}

/// like `poll_events`, but returns `None` instead of waiting for the stack
/// lock.  the timer interrupt uses this so it can never wedge the machine.
pub fn poll_events_try(id: u32, interest: u16) -> Option<u16> {
    let mut g = STACK.try_lock()?;
    let stack = g.as_mut()?;
    let s = stack.find(id).ok()?;
    Some(events(s, interest))
}

/// the endpoint's socket kind, for callers that need to pick a receive path.
pub fn kind(id: u32) -> NetResult<SockType> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    Ok(stack.find(id)?.kind)
}

pub fn local_addr(id: u32) -> NetResult<Addr> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    stack.find(id)?.local.ok_or(NetError::Invalid)
}

pub fn peer_addr(id: u32) -> NetResult<Addr> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    stack.find(id)?.peer.ok_or(NetError::NotConnected)
}

pub fn sock_error(id: u32) -> NetResult<i32> {
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    let s = stack.find(id)?;
    let e = s.error;
    s.error = 0;
    Ok(e)
}

pub fn set_opt(id: u32, level: i32, name: i32, value: &[u8]) -> NetResult<()> {
    if level != SOL_SOCKET {
        return Err(NetError::NotSupported);
    }
    if value.len() < 4 {
        return Err(NetError::Invalid);
    }
    let v = i32::from_ne_bytes([value[0], value[1], value[2], value[3]]);
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    let s = stack.find(id)?;
    match name {
        SO_REUSEADDR => s.reuse = v != 0,
        SO_SNDBUF => s.sndbuf = (v.max(2048) as usize).min(SEND_CAP),
        SO_RCVBUF => s.rcvbuf = (v.max(2048) as usize).min(RECV_CAP),
        SO_ERROR => return Err(NetError::NotSupported),
        _ => return Err(NetError::NotSupported),
    }
    Ok(())
}

pub fn get_opt(id: u32, level: i32, name: i32, out: &mut [u8]) -> NetResult<usize> {
    if level != SOL_SOCKET {
        return Err(NetError::NotSupported);
    }
    if out.len() < 4 {
        return Err(NetError::Invalid);
    }
    let mut g = lock();
    let stack = g.as_mut().ok_or(NetError::NetworkUnreachable)?;
    let s = stack.find(id)?;
    let v: i32 = match name {
        SO_ERROR => {
            let e = s.error;
            s.error = 0;
            e
        }
        SO_SNDBUF => s.sndbuf as i32,
        SO_RCVBUF => s.rcvbuf as i32,
        SO_REUSEADDR => i32::from(s.reuse),
        _ => return Err(NetError::NotSupported),
    };
    out[..4].copy_from_slice(&v.to_ne_bytes());
    Ok(4)
}

/// how many bytes a read could return immediately.
pub fn bytes_readable(id: u32) -> usize {
    let mut g = lock();
    let Some(stack) = g.as_mut() else {
        return 0;
    };
    let Ok(s) = stack.find(id) else {
        return 0;
    };
    match s.kind {
        SockType::Dgram | SockType::Icmp => s.dgram.iter().map(|(d, _)| d.len()).sum(),
        SockType::Stream => s.tcp.recvq.len(),
    }
}

/// whether a port already has a listener, for the kernel's bind checks.
pub fn port_in_use(port: u16) -> bool {
    lock()
        .as_ref()
        .map(|s| s.sockets.iter().any(|x| x.local.map(|a| a.port) == Some(port) && !x.closed))
        .unwrap_or(false)
}
