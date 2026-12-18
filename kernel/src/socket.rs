// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! sockets: named endpoints that peers connect to.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec;
use alloc::vec::Vec;

use crate::abi::uapi_ioctl::FIONREAD;
use core::sync::atomic::{AtomicU32, Ordering};
use crate::sync::Spinlock;
use crate::task::TaskId;
use driver_common::{FsError, NodeKind, Vnode, VnodeRef};

/// default `SO_SNDBUF`: the buffered level at which `send` blocks.
pub const DEFAULT_BUF: usize = 64 * 1024;

/// smallest buffered level a stream can be told to use.  A zero high-water
/// mark would make every `send` block forever.
const MIN_BUF: usize = 4096;

/// size of one direction's ring. independent of the high-water mark, so that
/// `SO_SNDBUF` can change on a live connection without reallocating.
const RING_ALLOC: usize = 256 * 1024;

/// largest single `SOCK_SEQPACKET` message the ring can hold.
pub const MAX_SEQPACKET_MESSAGE: usize = RING_ALLOC;

/// mask for the ring-index arithmetic. `RING_ALLOC` is a power of two, so the
/// wrap is an `&` rather than a divide.
const RING_MASK: usize = RING_ALLOC - 1;

/// largest `backlog` honoured. a larger request is clamped rather than
/// refused, which is what the argument means: how many unaccepted
/// connections to hold.
const BACKLOG_MAX: i32 = 4096;

/// longest address accepted, equal to the space `sun_path` occupies in `sockaddr_un`.
pub const MAX_NAME: usize = 108;

// addresses and flags

/// an address as the socket layer represents it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SockAddr {
    /// `AF_UNIX` in the filesystem.
    UnixPath(String),
    /// `AF_UNIX` in the abstract namespace: a leading nul, then a name.
    UnixAbstract(Vec<u8>),
    /// `AF_NETLINK`: a port id and a multicast group mask.
    Netlink { pid: u32, groups: u32 },
}

impl SockAddr {
    /// the filesystem path, for the address family that has one.
    pub fn path(&self) -> Option<&str> {
        match self {
            SockAddr::UnixPath(p) => Some(p),
            SockAddr::UnixAbstract(_) | SockAddr::Netlink { .. } => None,
        }
    }

    /// the address of a peer that named itself, used where a real name is
    /// required but none exists.
    pub fn unnamed() -> SockAddr {
        SockAddr::UnixAbstract(Vec::new())
    }

    /// whether this address names nothing.
    pub fn is_unnamed(&self) -> bool {
        match self {
            SockAddr::UnixPath(p) => p.is_empty(),
            SockAddr::UnixAbstract(n) => n.is_empty(),
            SockAddr::Netlink { pid, groups } => *pid == 0 && *groups == 0,
        }
    }
}

/// flag values for `recv`/`send`, as `struct msghdr` defines them.
pub mod msg {
    /// `MSG_PEEK`: read without consuming, so the bytes are still there next.
    pub const PEEK: u32 = 0x0002;
    /// `MSG_DONTWAIT`: do not block for this call, even on a descriptor opened
    /// blocking. the per-call form of `O_NONBLOCK`.
    pub const DONTWAIT: u32 = 0x0040;
    /// `MSG_NOSIGNAL`: report a dead peer as `EPIPE` instead of raising
    /// `SIGPIPE`.
    pub const NOSIGNAL: u32 = 0x4000;
}

/// `how` values for `shutdown`.
pub mod shut {
    /// `SHUT_RD`.
    pub const RD: u32 = 0;
    /// `SHUT_WR`: buffered data is still delivered, then the peer sees eof.
    pub const WR: u32 = 1;
    /// `SHUT_RDWR`.
    pub const RDWR: u32 = 2;
}

// stream

/// a set of descriptors the sender attached to one point in the stream, as
/// `SCM_RIGHTS` does. they travel with the byte at `at`, so a read that
/// covers it hands the descriptors to the reader and nothing else does.
struct Ancillary {
    /// stream offset of the byte the descriptors ride on.
    at: u64,
    /// the descriptors, held until the reader takes them.
    fds: Vec<VnodeRef>,
}

impl Drop for Ancillary {
    fn drop(&mut self) {
        // a set that never reaches a reader (the socket died, a plain recv
        // discarded it, or the control buffer had no room) still has to
        // release the reference `attach` took for each descriptor.
        for node in &self.fds {
            node.on_close();
        }
    }
}

/// one queued `SOCK_SEQPACKET` message, with the descriptor set attached to
/// it.  Keeping the descriptors on the message preserves both the record
/// boundary and which recv receives which `SCM_RIGHTS` set.
struct Packet {
    len: usize,
    fds: Vec<VnodeRef>,
}

impl Drop for Packet {
    fn drop(&mut self) {
        for node in &self.fds {
            node.on_close();
        }
    }
}

/// bytes travelling one way between two connected endpoints.
struct Direction {
    /// ring storage; only `[head, head + len)` holds live bytes.
    buf: Vec<u8>,
    /// index of the next byte to read.
    head: usize,
    /// bytes currently buffered.
    len: usize,
    /// bytes this direction has handed to its reader, so a descriptor set
    /// can name the point it was attached to across ring wrap.
    read_offset: u64,
    /// descriptor sets waiting for the reader, oldest first.
    ancillary: VecDeque<Ancillary>,
    /// the writing end is finished; a reader sees end-of-file.
    source_gone: bool,
    /// the reading end is finished; a writer gets `EPIPE`.
    sink_gone: bool,
    /// tasks blocked in `recv`, waiting for bytes or end-of-file.
    read_waiters: VecDeque<TaskId>,
    /// tasks blocked in `send`, waiting for room or for `EPIPE`.
    write_waiters: VecDeque<TaskId>,
    /// tasks in `poll` waiting on `POLLIN`.
    read_pollers: VecDeque<TaskId>,
    /// tasks in `poll` waiting on `POLLOUT`.
    write_pollers: VecDeque<TaskId>,
    /// `SOCK_SEQPACKET`: preserve message boundaries in the ring.
    seqpacket: bool,
    /// queued messages in the ring (front is next to read).
    packets: VecDeque<Packet>,
    /// descriptors attached before the next `push_packet`.
    pending_fds: Vec<VnodeRef>,
}

impl Direction {
    fn new(seqpacket: bool) -> Self {
        Direction {
            buf: vec![0; RING_ALLOC],
            head: 0,
            len: 0,
            read_offset: 0,
            ancillary: VecDeque::new(),
            source_gone: false,
            sink_gone: false,
            read_waiters: VecDeque::new(),
            write_waiters: VecDeque::new(),
            read_pollers: VecDeque::new(),
            write_pollers: VecDeque::new(),
            seqpacket,
            packets: VecDeque::new(),
            pending_fds: Vec::new(),
        }
    }

    /// copy `bytes` in at the tail. the caller has already checked the room.
    fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.buf[(self.head + self.len) & RING_MASK] = b;
            self.len += 1;
        }
    }

    /// queue one complete `SOCK_SEQPACKET` message.
    fn push_packet(&mut self, bytes: &[u8]) {
        self.push(bytes);
        self.packets.push_back(Packet {
            len: bytes.len(),
            fds: core::mem::take(&mut self.pending_fds),
        });
    }

    /// whether a complete message or stream byte is ready to read.
    fn has_data(&self) -> bool {
        if self.seqpacket {
            !self.packets.is_empty()
        } else {
            self.len > 0
        }
    }

    /// copy up to `out.len()` bytes out in fifo order, advancing the read
    /// cursor unless `peek` is set. returns the byte count and the descriptor
    /// sets the consumed bytes carried; `want_control` false discards them, as
    /// a plain `recv(2)` cannot report them and linux closes them instead.
    fn pop_into(
        &mut self,
        out: &mut [u8],
        peek: bool,
        want_control: bool,
        max_fds: usize,
    ) -> (usize, Vec<VnodeRef>) {
        if self.seqpacket {
            let Some(total) = self.packets.front().map(|p| p.len) else {
                return (0, Vec::new());
            };
            if out.is_empty() {
                return (0, Vec::new());
            }
            let n = total.min(out.len());
            for i in 0..n {
                out[i] = self.buf[(self.head + i) & RING_MASK];
            }
            if peek {
                return (n, Vec::new());
            }
            // A short receive truncates and consumes the rest of the message,
            // preserving the boundary for the next recv, as Linux does.
            let discard = total;
            self.head = (self.head + discard) & RING_MASK;
            self.len -= discard;
            self.read_offset += discard as u64;
            let mut packet = self.packets.pop_front().expect("front checked above");
            let fds = if want_control {
                let take = max_fds.min(packet.fds.len());
                packet.fds.drain(..take).collect()
            } else {
                Vec::new()
            };
            // `packet` drops any fds not delivered, releasing their refs.
            return (n, fds);
        }
        let n = self.len.min(out.len());
        for i in 0..n {
            out[i] = self.buf[(self.head + i) & RING_MASK];
        }
        if peek {
            return (n, Vec::new());
        }
        self.head = (self.head + n) & RING_MASK;
        self.len -= n;
        self.read_offset += n as u64;
        (n, self.take_control(want_control, max_fds))
    }

    /// attach `fds` to the next byte this direction sends.
    fn attach(&mut self, fds: Vec<VnodeRef>) {
        // A descriptor queued on a socket is still open: it must keep its
        // vnode's backing resources alive even after the sender closes its
        // own descriptor.  Without this, a memfd whose region is freed on
        // `close` reaches the reader as an empty file (the Wayland keymap
        // handoff is exactly this shape).
        for node in &fds {
            node.on_open();
        }
        if self.seqpacket {
            self.pending_fds.extend(fds);
            return;
        }
        self.ancillary.push_back(Ancillary {
            at: self.read_offset + self.len as u64,
            fds,
        });
    }

    /// a descriptor set is waiting at the read cursor with no data ahead of it.
    fn control_ready(&self) -> bool {
        self.ancillary
            .front()
            .is_some_and(|a| a.at <= self.read_offset)
    }

    /// take every descriptor set the consumed bytes covered, up to `max_fds`.
    fn take_control(&mut self, want_control: bool, max_fds: usize) -> Vec<VnodeRef> {
        let mut out = Vec::new();
        while let Some(front) = self.ancillary.front() {
            // a set rides with the byte at `at`, so it is ready once that
            // byte has been consumed.  A descriptor-only message has no byte
            // to wait for, so it is ready as soon as nothing is buffered
            // ahead of it.
            let ready = front.at < self.read_offset
                || (front.at == self.read_offset && self.len == 0);
            if !ready {
                break;
            }
            let mut a = match self.ancillary.pop_front() {
                Some(a) => a,
                None => break,
            };
            if !want_control {
                // a plain recv cannot report them, so linux closes the set;
                // dropping `a` releases the reference `attach` took.
                continue;
            }
            let room = max_fds.saturating_sub(out.len());
            let take = room.min(a.fds.len());
            // Hand the first `take` descriptors to the reader; anything left
            // over stays in `a` and is released by its Drop.
            out.extend(a.fds.drain(..take));
        }
        out
    }

    /// room before the high-water mark `limit` is reached.
    fn space_for(&self, limit: usize) -> usize {
        let cap = if self.seqpacket { RING_ALLOC } else { limit };
        cap.saturating_sub(self.len)
    }

    /// can `recv` return without blocking?
    fn readable(&self) -> bool {
        self.has_data() || self.source_gone || self.control_ready()
    }

    /// can `send` write something now?
    fn writable(&self, limit: usize) -> bool {
        self.sink_gone || self.space_for(limit) > 0
    }
}

struct StreamInner {
    /// a writing, b reading.
    ab: Direction,
    /// b writing, a reading.
    ba: Direction,
}

struct Stream {
    state: Spinlock<StreamInner>,
    seqpacket: bool,
}

impl Stream {
    fn new(seqpacket: bool) -> Arc<Stream> {
        Arc::new(Stream {
            state: Spinlock::new(StreamInner {
                ab: Direction::new(seqpacket),
                ba: Direction::new(seqpacket),
            }),
            seqpacket,
        })
    }

    fn is_seqpacket(&self) -> bool {
        self.seqpacket
    }
}

/// which half of a connection an endpoint occupies.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    /// writes `ab`, reads `ba`.
    A,
    /// writes `ba`, reads `ab`.
    B,
}

/// wake the tasks one state transition must wake: one blocked task for the
/// i/o condition, then every poller.
fn wake_batch(one: &mut VecDeque<TaskId>, all: &mut VecDeque<TaskId>) -> Vec<TaskId> {
    let mut batch = Vec::new();
    if let Some(w) = one.pop_front() {
        batch.push(w);
    }
    batch.extend(all.drain(..));
    batch
}

/// wake everything parked in either list, for a teardown that fails them all
/// at once rather than one per transition.
fn drain_pair(a: &mut VecDeque<TaskId>, b: &mut VecDeque<TaskId>) -> Vec<TaskId> {
    let mut out: Vec<TaskId> = a.drain(..).collect();
    out.extend(b.drain(..));
    out
}

/// outcome of one turn of a `recv`/`send` loop.
enum Step {
    /// finished; carries the byte count.
    Done(usize),
    /// a `recvmsg` finished; carries the byte count and the descriptor sets
    /// the read delivered.
    DoneFds(usize, Vec<VnodeRef>),
    /// registered as a waiter. the caller checks for a signal and then parks.
    Parked,
}

// endpoint

/// what an endpoint is doing. operations are legal in only some of these
/// states; the rest are reported rather than approximated.
#[derive(Clone)]
enum Phase {
    /// created; no name, no peer.
    Unbound,
    /// named and resolvable, not yet accepting.
    Bound { addr: SockAddr },
    /// named and accepting, holding up to `backlog` queued connections.
    Listening { addr: SockAddr, backlog: i32 },
    /// paired with a peer over a shared `Stream`.
    Connected {
        stream: Arc<Stream>,
        side: Side,
        /// the name this endpoint is reachable by.
        bound: Option<SockAddr>,
        /// the peer's name, unnamed where the peer bound nothing.
        peer: SockAddr,
    },
    /// no descriptor refers to this endpoint.
    Closed,
}

/// the options this layer carries.
#[derive(Clone, Copy)]
struct Options {
    /// Linux `SOCK_STREAM` (1) or `SOCK_SEQPACKET` (5).
    sock_type: u32,
    /// `SO_REUSEADDR`.
    reuse: bool,
    /// `SO_SNDBUF`: the level at which `send` blocks.
    sndbuf: usize,
    /// `SO_RCVBUF`, reported back unchanged.
    rcvbuf: usize,
    /// `SO_PASSCRED`: the peer asked for credentials.  This layer reports
    /// them through `SO_PEERCRED` rather than per-message control data, so
    /// the flag is remembered and accepted, not acted on.
    passcred: bool,
    /// `SO_ERROR`, cleared by being read.
    error: i32,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            sock_type: 1,
            reuse: false,
            sndbuf: DEFAULT_BUF,
            rcvbuf: DEFAULT_BUF,
            passcred: false,
            error: 0,
        }
    }
}

/// what `SO_PEERCRED` reports about the process at the other end.
///
/// D-Bus' `EXTERNAL` authentication checks the uid sent by the client against
/// this credential, so these must come from the task's credentials rather
/// than a hard-coded root identity.
#[derive(Clone, Copy)]
struct PeerCred {
    pid: i32,
    uid: u32,
    gid: u32,
}

impl PeerCred {
    /// the credentials of the calling task. A peer this layer cannot name is
    /// reported as pid `0`, which is Linux' "unknown".
    fn current() -> PeerCred {
        let task = crate::task::sched::current_task_id();
        let cred = task.map(|t| crate::cred::get(t.0));
        PeerCred {
            pid: task.map(|t| t.0 as i32).unwrap_or(0),
            uid: cred.as_ref().map(|c| c.euid).unwrap_or(crate::cred::DEFAULT_UID),
            gid: cred.as_ref().map(|c| c.egid).unwrap_or(crate::cred::DEFAULT_GID),
        }
    }

    /// the calling task's pid, wrapped as credentials for the far end of a
    /// connection it is about to make.
    fn of(pid: Option<TaskId>) -> PeerCred {
        let cred = pid.map(|t| crate::cred::get(t.0));
        PeerCred {
            pid: pid.map(|t| t.0 as i32).unwrap_or(0),
            uid: cred.as_ref().map(|c| c.euid).unwrap_or(crate::cred::DEFAULT_UID),
            gid: cred.as_ref().map(|c| c.egid).unwrap_or(crate::cred::DEFAULT_GID),
        }
    }
}

struct Inner {
    phase: Phase,
    options: Options,
    /// the process at the other end, once there is one. `pid == 0` means the
    /// kernel could not name it.
    peer_cred: PeerCred,
    /// the task that created this endpoint. It names the server's side of a
    /// connection, which is otherwise not observable from the connecting end.
    owner: Option<TaskId>,
    /// connections taken by neither side yet.
    pending: VecDeque<SocketHandle>,
    /// tasks blocked in `accept`.
    accept_waiters: VecDeque<TaskId>,
    /// tasks in `poll` waiting for `accept` to be ready.
    accept_pollers: VecDeque<TaskId>,
    /// tasks blocked in `connect` to a socket that is bound but not listening.
    connect_waiters: VecDeque<TaskId>,
    /// open file descriptions on this endpoint. the descriptor that created it
    /// is counted by `on_open`, so this starts at zero.
    refs: usize,
}

/// state shared by every descriptor on one socket endpoint.
pub struct SocketCore {
    inner: Spinlock<Inner>,
}

/// a socket endpoint as a vnode.
struct SocketVnode {
    core: Arc<SocketCore>,
    mode: AtomicU32,
    uid: AtomicU32,
    gid: AtomicU32,
}

/// a shareable reference to one endpoint, as the descriptor table stores it.
pub type SocketHandle = Arc<SocketCore>;

// node index

/// every socket endpoint, keyed by node identity.
static NODES: Spinlock<Vec<(Weak<dyn Vnode>, SocketHandle)>> = Spinlock::new(Vec::new());

/// abstract-namespace names, and the endpoint each is bound to.
static ABSTRACT: Spinlock<Vec<(Vec<u8>, SocketHandle)>> = Spinlock::new(Vec::new());

fn register(node: &VnodeRef, core: &SocketHandle) {
    NODES.lock().push((Arc::downgrade(node), core.clone()));
}

/// the endpoint behind `node`, or [`FsError::NotASocket`].
pub fn handle_of(node: &VnodeRef) -> Result<SocketHandle, FsError> {
    let mut nodes = NODES.lock();
    let mut swept = false;
    let mut found = None;
    for (weak, core) in nodes.iter() {
        match weak.upgrade() {
            Some(alive) => {
                if Arc::ptr_eq(&alive, node) {
                    found = Some(core.clone());
                    break;
                }
            }
            None => {
                // the node is gone, so its entry describes nothing.
                swept = true;
            }
        }
    }
    if swept {
        nodes.retain(|(weak, _)| weak.strong_count() > 0);
    }
    found.ok_or(FsError::NotASocket)
}

// construction

impl SocketCore {
    fn new() -> SocketHandle {
        Arc::new(SocketCore {
            inner: Spinlock::new(Inner {
                phase: Phase::Unbound,
                options: Options::default(),
                peer_cred: PeerCred::current(),
                owner: crate::task::sched::current_task_id(),
                pending: VecDeque::new(),
                accept_waiters: VecDeque::new(),
                accept_pollers: VecDeque::new(),
                connect_waiters: VecDeque::new(),
                refs: 0,
            }),
        })
    }

    /// wrap `core` in a vnode and index the pair, so a node and its endpoint
    /// find each other.
    fn vnode(core: &SocketHandle) -> (VnodeRef, SocketHandle) {
        let node: VnodeRef = Arc::new(SocketVnode {
            core: core.clone(),
            // a bound unix socket is reachable; the bind caller's umask
            // narrows this through the ordinary create path.
            mode: AtomicU32::new(0o777),
            uid: AtomicU32::new(0),
            gid: AtomicU32::new(0),
        });
        register(&node, core);
        (node, core.clone())
    }
}

/// `socket(2)`: a new, unbound endpoint of the given Linux socket type.
pub fn create_type(sock_type: u32) -> (VnodeRef, SocketHandle) {
    let core = SocketCore::new();
    core.inner.lock().options.sock_type = sock_type;
    SocketCore::vnode(&core)
}

/// `socket(2)`: a new, unbound, stream endpoint.
pub fn create() -> (VnodeRef, SocketHandle) {
    create_type(1)
}

/// `socketpair(2)`: two endpoints connected to each other, with no name on
/// either side. `sock_type` is `SOCK_STREAM` or `SOCK_SEQPACKET`.
pub fn create_pair_type(sock_type: u32) -> ((VnodeRef, SocketHandle), (VnodeRef, SocketHandle)) {
    let stream = Stream::new(sock_type == 5);
    let listener = SocketCore::new();
    let caller = SocketCore::new();

    {
        let mut g = listener.inner.lock();
        g.options.sock_type = sock_type;
        g.phase = Phase::Connected {
            stream: stream.clone(),
            side: Side::A,
            bound: None,
            peer: SockAddr::unnamed(),
        };
    }
    {
        let mut g = caller.inner.lock();
        g.options.sock_type = sock_type;
        g.phase = Phase::Connected {
            stream,
            side: Side::B,
            bound: None,
            peer: SockAddr::unnamed(),
        };
    }
    (SocketCore::vnode(&listener), SocketCore::vnode(&caller))
}

/// `socketpair(2)` over a stream.
pub fn create_pair() -> ((VnodeRef, SocketHandle), (VnodeRef, SocketHandle)) {
    create_pair_type(1)
}
// naming

/// the name an endpoint is reachable by, if any.
fn bound_addr(phase: &Phase) -> Option<SockAddr> {
    match phase {
        Phase::Bound { addr } | Phase::Listening { addr, .. } => Some(addr.clone()),
        Phase::Connected { bound, .. } => bound.clone(),
        _ => None,
    }
}

/// whether another socket may take this endpoint's name, as `SO_REUSEADDR`
/// allows.
pub fn claimable(core: &SocketHandle) -> bool {
    let g = core.inner.lock();
    match &g.phase {
        Phase::Bound { .. } => true,
        Phase::Listening { .. } => g.pending.is_empty(),
        _ => false,
    }
}

/// whether `SO_REUSEADDR` is currently set on the endpoint.
pub fn reuse_requested(core: &SocketHandle) -> bool {
    core.inner.lock().options.reuse
}

/// `bind(2)` on a filesystem address. the directory entry is already made
/// by the caller; this records the name on the endpoint and refuses a
/// second bind.
pub fn bind_path(core: &SocketHandle, addr: SockAddr) -> Result<(), FsError> {
    let SockAddr::UnixPath(path) = &addr else {
        return Err(FsError::Invalid);
    };
    if path.is_empty() {
        return Err(FsError::DestAddressRequired);
    }
    if path.len() > MAX_NAME {
        return Err(FsError::Invalid);
    }
    name_it(core, addr)
}

/// `bind(2)` into the abstract namespace, where no filesystem entry exists.
pub fn bind_abstract(core: &SocketHandle, addr: SockAddr) -> Result<(), FsError> {
    let SockAddr::UnixAbstract(name) = addr.clone() else {
        return Err(FsError::Invalid);
    };
    let name = &name;
    if name.is_empty() {
        return Err(FsError::DestAddressRequired);
    }
    if name.len() > MAX_NAME {
        return Err(FsError::Invalid);
    }

    let reuse = {
        let g = core.inner.lock();
        match &g.phase {
            Phase::Unbound => g.options.reuse,
            _ => return Err(FsError::Invalid),
        }
    };

    // the name is claimed before the endpoint is renamed, so a failure below
    // is reversible.
    {
        let mut names = ABSTRACT.lock();
        if let Some(i) = names.iter().position(|(n, _)| n == name) {
            // only an endpoint with nothing to lose may be taken over, so a
            // live connection is never silently replaced.
            if !(reuse && claimable(&names[i].1)) {
                return Err(FsError::AddressInUse);
            }
            names.remove(i);
        }
        names.push((name.clone(), core.clone()));
    }
    match name_it(core, addr) {
        Ok(()) => Ok(()),
        Err(e) => {
            // the claim was taken and the rename refused, which would leave a
            // name pointing at a socket that did not accept it.
            ABSTRACT.lock().retain(|(n, _)| n.as_slice() != name.as_slice());
            Err(e)
        }
    }
}

/// put the endpoint back to `Unbound`, for a `bind` whose filesystem half
/// failed.
pub fn unbind(core: &SocketHandle) {
    let mut g = core.inner.lock();
    if matches!(g.phase, Phase::Bound { .. }) {
        g.phase = Phase::Unbound;
    }
}

/// put the endpoint into the bound state under `addr`, releasing any
/// `connect` that was waiting for the name to start being served.
fn name_it(core: &SocketHandle, addr: SockAddr) -> Result<(), FsError> {
    let to_wake = {
        let mut g = core.inner.lock();
        match &g.phase {
            // posix makes a second bind an error, and this is the useful one:
            // the socket already has a name and cannot have another.
            Phase::Unbound => {}
            _ => return Err(FsError::Invalid),
        }
        g.phase = Phase::Bound { addr };
        drain_pair(&mut g.connect_waiters, &mut VecDeque::new())
    };
    for t in to_wake {
        crate::task::sched::wake(t);
    }
    Ok(())
}

/// the endpoint bound to an abstract name.
pub fn abstract_lookup(name: &[u8]) -> Option<SocketHandle> {
    ABSTRACT
        .lock()
        .iter()
        .find(|(n, _)| n.as_slice() == name)
        .map(|(_, core)| core.clone())
}

/// `listen(2)`.
pub fn listen(core: &SocketHandle, backlog: i32) -> Result<(), FsError> {
    let backlog = backlog.clamp(0, BACKLOG_MAX);
    let to_wake = {
        let mut g = core.inner.lock();
        let addr = match &g.phase {
            Phase::Bound { addr } => addr.clone(),
            // re-tuning the backlog of a socket already listening is allowed
            // and changes nothing else.
            Phase::Listening { addr, .. } => {
                g.phase = Phase::Listening {
                    addr: addr.clone(),
                    backlog,
                };
                return Ok(());
            }
            // posix makes this an error, and it is a real one: the socket has
            // no name for a peer to find.
            Phase::Unbound => return Err(FsError::Invalid),
            Phase::Connected { .. } => return Err(FsError::OperationNotSupported),
            Phase::Closed => return Err(FsError::BadDescriptor),
        };
        g.phase = Phase::Listening { addr, backlog };
        // everyone parked on this socket can now proceed.
        let mut ready: Vec<TaskId> = g.accept_waiters.drain(..).collect();
        ready.extend(g.connect_waiters.drain(..));
        ready.extend(g.accept_pollers.drain(..));
        ready
    };
    for t in to_wake {
        crate::task::sched::wake(t);
    }
    Ok(())
}

// connecting and accepting

/// `connect(2)`.
pub fn connect(caller: &SocketHandle, server: &SocketHandle) -> Result<(), FsError> {
    let server_addr = {
        let g = server.inner.lock();
        match &g.phase {
            Phase::Listening { addr, backlog } => {
                // refuse the new connection rather than dropping an older one.
                if g.pending.len() >= (*backlog as usize).max(1) {
                    return Err(FsError::ConnectionRefused);
                }
                addr.clone()
            }
            // not listening yet. park until it is, or until the name goes away.
            Phase::Bound { .. } => {
                if !wait_for_listen(server) {
                    return Err(FsError::Interrupted);
                }
                // re-checked: the socket may have closed or become connected
                // while this task was parked.
                let g = server.inner.lock();
                match &g.phase {
                    Phase::Listening { addr, .. } => addr.clone(),
                    Phase::Closed => return Err(FsError::ConnectionRefused),
                    Phase::Connected { .. } => return Err(FsError::AlreadyConnected),
                    _ => return Err(FsError::ConnectionRefused),
                }
            }
            // a socket with no name cannot be found by anyone, so connecting
            // to one is the peer's absence rather than a protocol error.
            Phase::Unbound | Phase::Closed => return Err(FsError::ConnectionRefused),
            // already the far end of a connection.
            Phase::Connected { .. } => return Err(FsError::AlreadyConnected),
        }
    };
    let caller_addr = bound_addr(&caller.inner.lock().phase);
    link(server, &server_addr, caller, caller_addr);
    Ok(())
}

/// park until `server` starts listening. returns `false` if a signal ended
/// the wait, in which case the caller reports `EINTR`.
fn wait_for_listen(server: &SocketHandle) -> bool {
    loop {
        let parked = {
            let mut g = server.inner.lock();
            match &g.phase {
                // ready, or gone. either way there is nothing to wait for.
                Phase::Listening { .. } | Phase::Connected { .. } | Phase::Closed => return true,
                Phase::Bound { .. } => {
                    if let Some(cur) = crate::task::sched::current_task_id() {
                        g.connect_waiters.push_back(cur);
                    }
                    true
                }
                Phase::Unbound => return true,
            }
        };
        debug_assert!(parked);
        if crate::sig::deliverable_now() {
            let mut g = server.inner.lock();
            if let Some(cur) = crate::task::sched::current_task_id() {
                g.connect_waiters.retain(|t| *t != cur);
            }
            return false;
        }
        crate::task::sched::block_current();
    }
}

/// pair `caller` with a new endpoint queued on `server`, both over one stream.
fn link(
    server: &SocketHandle,
    server_addr: &SockAddr,
    caller: &SocketHandle,
    caller_addr: Option<SockAddr>,
) {
    // the accepted endpoint's peer is whoever connected, which is unnamed
    // unless the caller bound a name of its own.
    let from = caller_addr.clone().unwrap_or_else(SockAddr::unnamed);

    let server_type = server.inner.lock().options.sock_type;
    let stream = Stream::new(server_type == 5);
    let accepted = SocketCore::new();
    // read before taking another endpoint's lock: the lock order here is one
    // endpoint at a time, and holding two invites a cycle with `accept`.
    let server_owner = server.inner.lock().owner;
    {
        let mut g = accepted.inner.lock();
        // the accepted endpoint's peer is the process that connected. this is
        // the side `SO_PEERCRED` is normally read from: a server asks who the
        // client is, not the other way around.
        g.peer_cred = PeerCred::current();
        g.options.sock_type = server_type;
        g.phase = Phase::Connected {
            stream: stream.clone(),
            side: Side::A,
            // retained so `getsockname` on the accepted socket reports the name
            // its peer connected to, which is the only name it has.
            bound: Some(server_addr.clone()),
            peer: from,
        };
    }
    {
        let mut g = caller.inner.lock();
        // the far end of a connecting socket is whichever task created and
        // listened on the server endpoint.
        g.peer_cred = PeerCred::of(server_owner);
        g.phase = Phase::Connected {
            stream,
            side: Side::B,
            bound: caller_addr,
            peer: server_addr.clone(),
        };
    }

    let to_wake = {
        let mut g = server.inner.lock();
        g.pending.push_back(accepted.clone());
        let mut ready: Vec<TaskId> = g.accept_waiters.drain(..).collect();
        ready.extend(g.accept_pollers.drain(..));
        ready
    };
    for t in to_wake {
        crate::task::sched::wake(t);
    }
}

/// `accept(2)`: the oldest connection the peer has neither taken nor handed over.
pub fn accept(listener: &SocketHandle) -> Result<(VnodeRef, SocketHandle), FsError> {
    loop {
        let (accepted, woke) = {
            let mut g = listener.inner.lock();
            if let Some(handle) = g.pending.pop_front() {
                // room in the queue, so a blocked `connect` may proceed.
                let woke = drain_pair(&mut g.connect_waiters, &mut VecDeque::new());
                (Some(handle), woke)
            } else {
                match &g.phase {
                    // a listener that has closed has no more connections coming.
                    Phase::Closed => return Err(FsError::BadDescriptor),
                    // anything else means there is nothing queued.
                    _ => {
                        if let Some(cur) = crate::task::sched::current_task_id() {
                            g.accept_waiters.push_back(cur);
                        }
                        (None, Vec::new())
                    }
                }
            }
        };
        for t in woke {
            crate::task::sched::wake(t);
        }
        if let Some(handle) = accepted {
            return Ok(SocketCore::vnode(&handle));
        }
        if crate::sig::deliverable_now() {
            {
                let mut g = listener.inner.lock();
                if let Some(cur) = crate::task::sched::current_task_id() {
                    g.accept_waiters.retain(|t| *t != cur);
                }
            }
            return Err(FsError::Interrupted);
        }
        crate::task::sched::block_current();
    }
}

// transfer

/// whether this endpoint was created as `SOCK_SEQPACKET`.
pub fn is_seqpacket(core: &SocketHandle) -> bool {
    core.inner.lock().options.sock_type == 5
}

/// `recv(2)`.
pub fn recv(core: &SocketHandle, buf: &mut [u8], flags: u32, nonblock: bool) -> Result<usize, FsError> {
    recv_inner(core, buf, flags, nonblock, None).map(|(n, _)| n)
}

/// `recvmsg(2)` with room for `max_fds` descriptors: returns the byte count
/// and the descriptor sets the read delivered.
pub fn recv_with_fds(
    core: &SocketHandle,
    buf: &mut [u8],
    flags: u32,
    nonblock: bool,
    max_fds: usize,
) -> Result<(usize, Vec<VnodeRef>), FsError> {
    recv_inner(core, buf, flags, nonblock, Some(max_fds))
}

fn recv_inner(
    core: &SocketHandle,
    buf: &mut [u8],
    flags: u32,
    nonblock: bool,
    control: Option<usize>,
) -> Result<(usize, Vec<VnodeRef>), FsError> {
    let peek = flags & msg::PEEK != 0;
    let wait = !nonblock && flags & msg::DONTWAIT == 0;

    loop {
        // (endpoint lock, then stream lock) -- see the lock-order note.
        let (step, woke) = {
            let g = core.inner.lock();
            let (stream, side) = match &g.phase {
                Phase::Connected { stream, side, .. } => (stream.clone(), *side),
                Phase::Closed => return Err(FsError::BadDescriptor),
                // a socket with no peer has nothing to receive from, and the
                // error names that rather than reporting an empty read.
                _ => return Err(FsError::NotConnected),
            };
            let mut s = stream.state.lock();
            let d = match side {
                Side::A => &mut s.ba,
                Side::B => &mut s.ab,
            };
            if d.has_data() {
                let (n, fds) = d.pop_into(buf, peek, control.is_some(), control.unwrap_or(0));
                // space freed, so a blocked sender may proceed.
                let woke = wake_batch(&mut d.write_waiters, &mut d.write_pollers);
                (Step::DoneFds(n, fds), woke)
            } else if control.is_some() && d.control_ready() {
                // a descriptor set queued with no payload: recvmsg returns
                // zero bytes and the descriptors, as linux does.
                let fds = d.take_control(true, control.unwrap_or(0));
                (Step::DoneFds(0, fds), Vec::new())
            } else if d.source_gone {
                // the peer will send nothing more. eof is a successful read
                // of zero bytes, not an error.
                return Ok((0, Vec::new()));
            } else if !wait {
                return Err(FsError::WouldBlock);
            } else {
                if let Some(cur) = crate::task::sched::current_task_id() {
                    d.read_waiters.push_back(cur);
                }
                (Step::Parked, Vec::new())
            }
        };
        for t in woke {
            crate::task::sched::wake(t);
        }
        match step {
            Step::Done(_) => return Ok((0, Vec::new())),
            Step::DoneFds(n, fds) => return Ok((n, fds)),
            Step::Parked => {
                if crate::sig::deliverable_now() {
                    remove_read_waiter(core, side_of(core));
                    return Err(FsError::Interrupted);
                }
                crate::task::sched::block_current();
            }
        }
    }
}

/// `send(2)`.
pub fn send(core: &SocketHandle, buf: &[u8], flags: u32, nonblock: bool) -> Result<usize, FsError> {
    send_inner(core, buf, flags, nonblock, Vec::new())
}

/// `sendmsg(2)` carrying the descriptor set `fds`, as `SCM_RIGHTS` does.
pub fn send_with_fds(
    core: &SocketHandle,
    buf: &[u8],
    flags: u32,
    nonblock: bool,
    fds: Vec<VnodeRef>,
) -> Result<usize, FsError> {
    send_inner(core, buf, flags, nonblock, fds)
}

fn send_inner(
    core: &SocketHandle,
    buf: &[u8],
    flags: u32,
    nonblock: bool,
    fds: Vec<VnodeRef>,
) -> Result<usize, FsError> {
    let wait = !nonblock && flags & msg::DONTWAIT == 0;
    // an empty send transfers nothing and must not block or report a dead
    // peer for stream sockets.  SOCK_SEQPACKET still queues the empty record.
    if buf.is_empty() && fds.is_empty() {
        let seqpacket = match &core.inner.lock().phase {
            Phase::Connected { stream, .. } => stream.is_seqpacket(),
            _ => false,
        };
        if !seqpacket {
            return Ok(0);
        }
    }
    // the descriptor set rides with the first bytes actually queued; waiting
    // for room must not lose it.
    let mut pending_fds = Some(fds);

    loop {
        // set when the peer will never read again, and acted on after the
        // locks are dropped. `raise_sigpipe` below is why.
        let mut dead_peer = false;

        let (step, woke) = {
            let g = core.inner.lock();
            let (stream, side) = match &g.phase {
                Phase::Connected { stream, side, .. } => (stream.clone(), *side),
                Phase::Closed => return Err(FsError::BadDescriptor),
                _ => return Err(FsError::NotConnected),
            };
            let limit = g.options.sndbuf;
            let mut s = stream.state.lock();
            let StreamInner { ab, ba } = &mut *s;
            let d = match side {
                Side::A => ab,
                Side::B => ba,
            };
            if d.sink_gone {
                dead_peer = true;
                (Step::Done(0), Vec::new())
            } else if buf.is_empty() {
                // a descriptor-only message needs no room: it queues at the
                // stream cursor and wakes a reader parked for data.
                if let Some(carry) = pending_fds.take() {
                    if !carry.is_empty() {
                        d.attach(carry);
                    }
                }
                if d.seqpacket {
                    d.push_packet(&[]);
                }
                let woke = wake_batch(&mut d.read_waiters, &mut d.read_pollers);
                (Step::Done(0), woke)
            } else if d.seqpacket {
                if buf.len() > RING_ALLOC {
                    return Err(FsError::MessageTooLong);
                }
                let space = d.space_for(limit);
                if space < buf.len() {
                    if !wait {
                        return Err(FsError::WouldBlock);
                    }
                    if let Some(cur) = crate::task::sched::current_task_id() {
                        d.write_waiters.push_back(cur);
                    }
                    (Step::Parked, Vec::new())
                } else {
                    if let Some(carry) = pending_fds.take() {
                        if !carry.is_empty() {
                            d.attach(carry);
                        }
                    }
                    d.push_packet(buf);
                    let woke = wake_batch(&mut d.read_waiters, &mut d.read_pollers);
                    (Step::Done(buf.len()), woke)
                }
            } else {
                let space = d.space_for(limit);
                if space == 0 {
                    if !wait {
                        return Err(FsError::WouldBlock);
                    }
                    if let Some(cur) = crate::task::sched::current_task_id() {
                        d.write_waiters.push_back(cur);
                    }
                    (Step::Parked, Vec::new())
                } else {
                    let n = space.min(buf.len());
                    // Linux delivers the control data with the first byte of
                    // the message even when the write is short.  Holding the
                    // descriptors back until the whole buffer fits drops them
                    // whenever only part of it does, and the peer then sees a
                    // request whose fd never arrived.
                    if let Some(carry) = pending_fds.take() {
                        if !carry.is_empty() {
                            d.attach(carry);
                        }
                    }
                    d.push(&buf[..n]);
                    // bytes arrived, so a blocked receiver may proceed.
                    let woke = wake_batch(&mut d.read_waiters, &mut d.read_pollers);
                    (Step::Done(n), woke)
                }
            }
        };
        for t in woke {
            crate::task::sched::wake(t);
        }
        if dead_peer {
            // the peer is gone and will never read these bytes.
            if flags & msg::NOSIGNAL == 0 {
                raise_sigpipe();
            }
            return Err(FsError::BrokenPipe);
        }
        match step {
            Step::Done(n) | Step::DoneFds(n, _) => return Ok(n),
            Step::Parked => {
                if crate::sig::deliverable_now() {
                    remove_write_waiter(core, side_of(core));
                    return Err(FsError::Interrupted);
                }
                crate::task::sched::block_current();
            }
        }
    }
}

/// raise `SIGPIPE` in the calling process, for a send to a peer that is gone.
fn raise_sigpipe() {
    if let Some(pid) = crate::task::sched::current_task_id() {
        crate::sig::kill(pid.0 as u64, crate::sig::SIGPIPE);
    }
}

/// the half an endpoint occupies, for the `EINTR` path which has to find its
/// own waiter slot.
fn side_of(core: &SocketHandle) -> Option<Side> {
    let g = core.inner.lock();
    match &g.phase {
        Phase::Connected { side, .. } => Some(*side),
        _ => None,
    }
}

/// drop this task's `recv` waiter slot, so a later `send` does not wake a
/// queue entry for a task that has already left.
fn remove_read_waiter(core: &SocketHandle, side: Option<Side>) {
    let side = match side_stream(core, side) {
        Some(s) => s,
        None => return,
    };
    let mut s = side.0.state.lock();
    let StreamInner { ab, ba } = &mut *s;
    let d = match side.1 {
        Side::A => ba,
        Side::B => ab,
    };
    if let Some(cur) = crate::task::sched::current_task_id() {
        d.read_waiters.retain(|t| *t != cur);
    }
}

/// drop this task's `send` waiter slot.
fn remove_write_waiter(core: &SocketHandle, side: Option<Side>) {
    let side = match side_stream(core, side) {
        Some(s) => s,
        None => return,
    };
    let mut s = side.0.state.lock();
    let StreamInner { ab, ba } = &mut *s;
    let d = match side.1 {
        Side::A => ab,
        Side::B => ba,
    };
    if let Some(cur) = crate::task::sched::current_task_id() {
        d.write_waiters.retain(|t| *t != cur);
    }
}

/// the stream an endpoint is connected over, if it still is.
fn side_stream(core: &SocketHandle, side: Option<Side>) -> Option<(Arc<Stream>, Side)> {
    let g = core.inner.lock();
    match &g.phase {
        Phase::Connected { stream, side: live, .. } => {
            Some((stream.clone(), side.unwrap_or(*live)))
        }
        _ => None,
    }
}

// shutdown

/// `shutdown(2)`.
pub fn shutdown(core: &SocketHandle, how: u32) -> Result<(), FsError> {
    if how > shut::RDWR {
        return Err(FsError::Invalid);
    }
    // (endpoint lock, then stream lock)
    let to_wake = {
        let g = core.inner.lock();
        let (stream, side) = match &g.phase {
            Phase::Connected { stream, side, .. } => (stream.clone(), *side),
            Phase::Closed => return Err(FsError::BadDescriptor),
            _ => return Err(FsError::NotConnected),
        };
        let mut s = stream.state.lock();
        // destructured rather than indexed in a tuple, so the two directions
        // are disjoint borrows of the guard.
        let StreamInner { ab, ba } = &mut *s;
        let (out, into) = match side {
            Side::A => (ab, ba),
            Side::B => (ba, ab),
        };
        let mut wake = Vec::new();
        if how == shut::RD || how == shut::RDWR {
            // nothing more will be read here, so the peer observes `EPIPE` on
            // its next send rather than filling a ring nobody drains.
            into.sink_gone = true;
            wake.extend(drain_pair(&mut into.write_waiters, &mut into.write_pollers));
        }
        if how == shut::WR || how == shut::RDWR {
            // buffered bytes stay queued; only the arrival of more stops.
            out.source_gone = true;
            wake.extend(wake_batch(&mut out.read_waiters, &mut out.read_pollers));
        }
        wake
    };
    for t in to_wake {
        crate::task::sched::wake(t);
    }
    Ok(())
}

// names and options

/// `getsockname(2)`.
pub fn sockname(core: &SocketHandle) -> Result<SockAddr, FsError> {
    let g = core.inner.lock();
    match &g.phase {
        Phase::Closed => Err(FsError::BadDescriptor),
        Phase::Unbound => Ok(SockAddr::UnixPath(String::new())),
        _ => Ok(bound_addr(&g.phase).unwrap_or_else(|| SockAddr::UnixPath(String::new()))),
    }
}

/// `getpeername(2)`.
pub fn peername(core: &SocketHandle) -> Result<SockAddr, FsError> {
    let g = core.inner.lock();
    match &g.phase {
        Phase::Connected { peer, .. } => Ok(peer.clone()),
        Phase::Closed => Err(FsError::BadDescriptor),
        _ => Err(FsError::NotConnected),
    }
}

/// the peer's name, or an unnamed address when there is no peer to name.
pub fn peername_of(core: &SocketHandle) -> SockAddr {
    peername(core).unwrap_or_else(|_| SockAddr::unnamed())
}

/// `FIONREAD`: how many bytes `recv` could return right now without blocking.
pub fn bytes_readable(core: &SocketHandle) -> usize {
    let g = core.inner.lock();
    let Phase::Connected { stream, side, .. } = &g.phase else {
        // a socket that is not connected has nothing buffered for a reader.
        return 0;
    };
    let s = stream.state.lock();
    let StreamInner { ab, ba } = &*s;
    let rd = match side {
        Side::A => ba,
        Side::B => ab,
    };
    rd.len
}

/// `setsockopt(2)`, for the options this layer carries.
pub fn setopt(core: &SocketHandle, level: u32, name: u32, value: &[u8]) -> Result<(), FsError> {
    // `SOL_SOCKET` is 1 on linux and mlibc's headers; only that level has
    // options here, so anything else is refused rather than half-interpreted.
    const SOL_SOCKET: u32 = 1;
    const SO_REUSEADDR: u32 = 2;
    const SO_SNDBUF: u32 = 7;
    const SO_RCVBUF: u32 = 8;
    const SO_PASSCRED: u32 = 16;
    const SO_ERROR: u32 = 4;

    if level != SOL_SOCKET {
        return Err(FsError::OperationNotSupported);
    }
    // every option here takes an `int`, and reading fewer bytes than that
    // would take whatever the caller left in the register as the value.
    if value.len() < 4 {
        return Err(FsError::Invalid);
    }
    let v = i32::from_ne_bytes([value[0], value[1], value[2], value[3]]);

    let mut g = core.inner.lock();
    match name {
        SO_REUSEADDR => g.options.reuse = v != 0,
        // The ring is a fixed allocation, so a high-water mark above it would
        // let `push` wrap past unread bytes and corrupt the stream.  Linux
        // clamps these options too, and a zero mark would stall every sender.
        SO_SNDBUF => g.options.sndbuf = (v.max(0) as usize).clamp(MIN_BUF, RING_ALLOC),
        SO_RCVBUF => g.options.rcvbuf = (v.max(0) as usize).clamp(MIN_BUF, RING_ALLOC),
        // Servers such as plymouthd enable this before `listen`; refusing it
        // makes the listen fail and the daemon exit as if another instance
        // were already running.
        SO_PASSCRED => g.options.passcred = v != 0,
        // setting `SO_ERROR` to clear it is not a thing; only reading clears
        // it, and a write here is refused rather than quietly ignored.
        SO_ERROR => return Err(FsError::OperationNotSupported),
        _ => return Err(FsError::OperationNotSupported),
    }
    Ok(())
}

/// `getsockopt(2)`, for the options this layer carries. returns the length
/// written into `out`.
pub fn getopt(core: &SocketHandle, level: u32, name: u32, out: &mut [u8]) -> Result<usize, FsError> {
    const SOL_SOCKET: u32 = 1;
    const SO_TYPE: u32 = 3;
    const SO_ERROR: u32 = 4;
    const SO_SNDBUF: u32 = 7;
    const SO_RCVBUF: u32 = 8;
    const SO_PASSCRED: u32 = 16;
    const SO_PEERCRED: u32 = 17;
    const SO_ACCEPTCONN: u32 = 30;
    const SO_DOMAIN: u32 = 39;

    if level != SOL_SOCKET {
        return Err(FsError::OperationNotSupported);
    }

    // `SO_PEERCRED` answers with `struct ucred`, three four-byte fields, not
    // the single `int` the other options here use.
    if name == SO_PEERCRED {
        let cred = {
            let g = core.inner.lock();
            match &g.phase {
                Phase::Connected { .. } => g.peer_cred,
                // nothing is connected, so there is no peer to describe.
                Phase::Closed => return Err(FsError::BadDescriptor),
                _ => return Err(FsError::NotConnected),
            }
        };
        if out.len() < 12 {
            // the caller cannot hold a `struct ucred`. refused rather than
            // truncated, because a half-written credential is a wrong uid.
            return Err(FsError::Invalid);
        }
        out[..4].copy_from_slice(&cred.pid.to_ne_bytes());
        out[4..8].copy_from_slice(&cred.uid.to_ne_bytes());
        out[8..12].copy_from_slice(&cred.gid.to_ne_bytes());
        return Ok(12);
    }

    if out.len() < 4 {
        // the caller cannot hold the answer. reported rather than truncated,
        // because a truncated `SO_ERROR` is indistinguishable from a real zero.
        return Err(FsError::Invalid);
    }

    let (v, listening) = {
        let mut g = core.inner.lock();
        let listening = matches!(g.phase, Phase::Listening { .. });
        let v = match name {
            SO_TYPE => g.options.sock_type as i32,
            // reading clears it, which is the whole contract of `SO_ERROR`
            // and the reason a caller checks it exactly once after connecting.
            SO_ERROR => {
                let e = g.options.error;
                g.options.error = 0;
                e
            }
            SO_SNDBUF => g.options.sndbuf as i32,
            // reported as given. the receive ring is not sized from this
            // value, so a caller that reads it back gets what it set.
            SO_RCVBUF => g.options.rcvbuf as i32,
            SO_PASSCRED => i32::from(g.options.passcred),
            SO_ACCEPTCONN => i32::from(listening),
            SO_DOMAIN => 1,
            _ => return Err(FsError::OperationNotSupported),
        };
        (v, listening)
    };
    let _ = listening;

    out[..4].copy_from_slice(&v.to_ne_bytes());
    Ok(4)
}

// readiness

/// readiness snapshot for `poll`.
fn readiness(core: &SocketHandle, interest: u16) -> u16 {
    let want_read = interest & driver_common::POLLIN != 0;
    let want_write = interest & driver_common::POLLOUT != 0;
    let g = core.inner.lock();

    let mut events = 0u16;
    match &g.phase {
        Phase::Connected { stream, side, .. } => {
            let limit = g.options.sndbuf;
            let s = stream.state.lock();
            let StreamInner { ab, ba } = &*s;
            let (rd, wr) = match side {
                Side::A => (ba, ab),
                Side::B => (ab, ba),
            };
            // only the directions the caller asked about are reported, so a
            // poller waiting to write is not woken by incoming data.
            if want_read && rd.readable() {
                events |= driver_common::POLLIN;
                if !rd.has_data() && rd.source_gone {
                    // end-of-file: a read returns zero at once, so the caller
                    // needs the hangup as well as the readability.
                    events |= driver_common::POLLHUP;
                }
            }
            if want_write {
                if wr.sink_gone {
                    // a send fails with epipe at once.
                    events |= driver_common::POLLERR;
                } else if wr.space_for(limit) > 0 {
                    events |= driver_common::POLLOUT;
                }
            }
        }
        Phase::Listening { .. } | Phase::Bound { .. } => {
            if want_read && !g.pending.is_empty() {
                events |= driver_common::POLLIN;
            }
        }
        // an unbound socket has no peer and no queue: nothing is ever ready,
        // and reporting otherwise would spin a poller.
        Phase::Unbound => {}
        Phase::Closed => {
            events |= driver_common::POLLHUP;
        }
    }
    events
}

/// register `task` for a readiness wakeup, atomically with the readiness test.
fn park(core: &SocketHandle, task: usize, interest: u16) -> bool {
    let cur = TaskId(task);
    let want_read = interest & driver_common::POLLIN != 0;
    let want_write = interest & driver_common::POLLOUT != 0;

    let mut g = core.inner.lock();
    match &g.phase {
        Phase::Connected { stream, side, .. } => {
            let limit = g.options.sndbuf;
            let mut s = stream.state.lock();
            let StreamInner { ab, ba } = &mut *s;
            let (rd, wr) = match side {
                Side::A => (ba, ab),
                Side::B => (ab, ba),
            };
            if want_read && rd.readable() {
                return true;
            }
            if want_write && wr.writable(limit) {
                return true;
            }
            // registered only for the direction asked about, for the same
            // reason as readiness.
            if want_read && !rd.read_pollers.contains(&cur) {
                rd.read_pollers.push_back(cur);
            }
            if want_write && !wr.write_pollers.contains(&cur) {
                wr.write_pollers.push_back(cur);
            }
        }
        Phase::Listening { .. } | Phase::Bound { .. } => {
            if want_read && !g.pending.is_empty() {
                return true;
            }
            if want_read && !g.accept_pollers.contains(&cur) {
                g.accept_pollers.push_back(cur);
            }
        }
        // nothing can become ready, so nothing is registered: a task waiting
        // on unbound/closed would spin.
        Phase::Unbound => return true,
        Phase::Closed => return true,
    }
    false
}

/// remove `task` from every poller list. idempotent.
fn cancel(core: &SocketHandle, task: usize) {
    let cur = TaskId(task);
    let mut g = core.inner.lock();
    g.accept_pollers.retain(|t| *t != cur);
    if let Phase::Connected { stream, .. } = &g.phase {
        let mut s = stream.state.lock();
        s.ab.read_pollers.retain(|t| *t != cur);
        s.ab.write_pollers.retain(|t| *t != cur);
        s.ba.read_pollers.retain(|t| *t != cur);
        s.ba.write_pollers.retain(|t| *t != cur);
    }
}

// teardown

/// the last descriptor on an endpoint is gone.
fn teardown(core: &SocketHandle) -> Vec<TaskId> {
    let mut wake;
    let queued: Vec<SocketHandle>;
    let stream: Option<(Arc<Stream>, Side)>;

    {
        // (endpoint lock, then stream lock)
        let mut g = core.inner.lock();
        stream = match &g.phase {
            Phase::Connected { stream, side, .. } => Some((stream.clone(), *side)),
            _ => None,
        };
        g.phase = Phase::Closed;
        queued = g.pending.drain(..).collect();
        // nothing on this endpoint can be served any more, so every waiter
        // parked on it is released to fail rather than left sleeping.
        let Inner {
            accept_waiters,
            accept_pollers,
            connect_waiters,
            ..
        } = &mut *g;
        wake = drain_pair(accept_waiters, connect_waiters);
        wake.extend(accept_pollers.drain(..));
    }

    // the peer of a connection this endpoint was part of.
    if let Some((stream, side)) = stream {
        let mut s = stream.state.lock();
        let StreamInner { ab, ba } = &mut *s;
        let (out, into) = match side {
            Side::A => (ab, ba),
            Side::B => (ba, ab),
        };
        out.source_gone = true;
        into.sink_gone = true;
        wake.extend(drain_pair(&mut out.read_waiters, &mut out.read_pollers));
        wake.extend(drain_pair(&mut into.write_waiters, &mut into.write_pollers));
    }

    // each queued connection.
    for peer in queued {
        wake.extend(report_disconnected(&peer));
    }
    wake
}

/// tell a peer that this endpoint is finished, and wake everyone waiting on it.
fn report_disconnected(core: &SocketHandle) -> Vec<TaskId> {
    let (stream, side) = {
        let g = core.inner.lock();
        match &g.phase {
            Phase::Connected { stream, side, .. } => (stream.clone(), *side),
            _ => return Vec::new(),
        }
    };
    let mut s = stream.state.lock();
    let StreamInner { ab, ba } = &mut *s;
    let (out, into) = match side {
        Side::A => (ab, ba),
        Side::B => (ba, ab),
    };
    out.source_gone = true;
    into.sink_gone = true;
    let mut wake = drain_pair(&mut out.read_waiters, &mut out.read_pollers);
    wake.extend(drain_pair(&mut into.write_waiters, &mut into.write_pollers));
    wake
}

// vnode

impl Vnode for SocketVnode {
    fn kind(&self) -> NodeKind {
        NodeKind::Socket
    }

    fn pollable(&self) -> bool {
        true
    }

    fn mode(&self) -> u32 {
        self.mode.load(Ordering::Acquire)
    }

    fn uid(&self) -> u32 {
        self.uid.load(Ordering::Acquire)
    }

    fn gid(&self) -> u32 {
        self.gid.load(Ordering::Acquire)
    }

    fn set_mode(&self, mode: u32) -> Result<(), FsError> {
        self.mode.store(mode, Ordering::Release);
        Ok(())
    }

    fn set_owner(&self, uid: u32, gid: u32) -> Result<(), FsError> {
        if uid != u32::MAX {
            self.uid.store(uid, Ordering::Release);
        }
        if gid != u32::MAX {
            self.gid.store(gid, Ordering::Release);
        }
        Ok(())
    }

    /// `read(2)` on a socket.
    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        recv(&self.core, buf, 0, false)
    }

    /// `write(2)` on a socket. see [`SocketVnode::read_at`] about the flags.
    fn write_at(&self, _offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        send(&self.core, buf, 0, false)
    }

    fn poll_events(&self, interest: u16) -> u16 {
        readiness(&self.core, interest)
    }

    /// `FIONREAD`, and nothing else.
    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        match cmd {
            FIONREAD => {
                // the caller passes an `int *`.
                let n = bytes_readable(&self.core);
                let n = n.min(i32::MAX as usize) as i32;
                data[..4].copy_from_slice(&n.to_ne_bytes());
                Ok(())
            }
            _ => Err(FsError::NotSupported),
        }
    }

    fn poll_park(&self, task: usize, interest: u16) -> bool {
        park(&self.core, task, interest)
    }

    fn poll_cancel(&self, task: usize) {
        cancel(&self.core, task)
    }

    fn on_open(&self) {
        let mut g = self.core.inner.lock();
        g.refs += 1;
    }

    fn on_close(&self) {
        let mut g = self.core.inner.lock();
        if g.refs > 0 {
            g.refs -= 1;
        }
        if g.refs != 0 {
            return;
        }
        // last descriptor gone: the socket is unusable and the peer is told.
        drop(g);
        for t in teardown(&self.core) {
            crate::task::sched::wake(t);
        }
    }
}
