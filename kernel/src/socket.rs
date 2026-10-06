// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Sockets: named endpoints that peers connect to.
//!
//! One address family and one socket type are implemented: `AF_UNIX` with
//! `SOCK_STREAM`. A request for anything else is refused with the error naming
//! the part that was not understood -- `EAFNOSUPPORT` for the family,
//! `EPROTOTYPE` for the type -- rather than served with whatever is available.
//!
//! # Structure
//!
//! Two connected endpoints share one [`Stream`], which holds two
//! [`Direction`]s because a stream socket carries bytes both ways: what A writes
//! arrives at B, and the reverse, through the same object.
//!
//! An endpoint is a [`SocketCore`] reachable through a [`SocketVnode`]. The
//! split is what lets `accept` hand a caller a descriptor for a socket the
//! listener only holds a reference to, and what makes two descriptors on one
//! socket share a single lifecycle.
//!
//! # Names are filesystem entries
//!
//! `bind` creates a [`NodeKind::Socket`] in the filesystem and `connect` finds
//! the peer by resolving a path, so `stat` on a bound path describes the socket
//! and `unlink` retires a name.
//!
//! # Lock order
//!
//! The endpoint lock, then the stream lock, never the reverse. `send` and `recv`
//! take both, and a peer closing its descriptor takes both, so the reverse
//! order would be a deadlock.
//!
//! # Blocking
//!
//! `recv`, `send` and `accept` park through [`crate::task::sched::block_current`]
//! and resume with [`crate::task::sched::wake`]. The state decision and the
//! waiter registration happen under the lock; the wake is issued after it is
//! released. No lock is held across a park, so a blocked endpoint cannot jam its
//! peer. A task that finds a deliverable signal removes its own waiter slot
//! before returning `EINTR`.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec;
use alloc::vec::Vec;

use crate::sync::Spinlock;
use crate::task::TaskId;
use driver_common::{FsError, NodeKind, Vnode, VnodeRef};

/// Default `SO_SNDBUF`: the buffered level at which `send` blocks.
pub const DEFAULT_BUF: usize = 64 * 1024;

/// Size of one direction's ring. Independent of the high-water mark, so that
/// `SO_SNDBUF` can change on a live connection without reallocating.
const RING_ALLOC: usize = 256 * 1024;

/// Mask for the ring-index arithmetic. `RING_ALLOC` is a power of two, so the
/// wrap is an `&` rather than a divide.
const RING_MASK: usize = RING_ALLOC - 1;

/// Largest `backlog` honoured. A larger request is clamped rather than refused,
/// which is what the argument means: how many unaccepted connections to hold.
const BACKLOG_MAX: i32 = 4096;

/// Longest address accepted, equal to the space `sun_path` occupies in
/// `struct sockaddr_un`. Bounding the copy here means a caller cannot make the
/// kernel allocate on a claimed length.
pub const MAX_NAME: usize = 108;

// ---------------------------------------------------------------------------
// Addresses and flags
// ---------------------------------------------------------------------------

/// An address as the socket layer represents it.
///
/// The syscall layer parses a `struct sockaddr` into this and renders it back
/// out; nothing below the syscall layer handles a raw address buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SockAddr {
    /// `AF_UNIX` in the filesystem.
    UnixPath(String),
    /// `AF_UNIX` in the abstract namespace: a leading NUL, then a name.
    ///
    /// Present in no filesystem, so it needs no cleanup when the process that
    /// bound it exits and cannot be reached by `stat`.
    UnixAbstract(Vec<u8>),
}

impl SockAddr {
    /// The filesystem path, for the address family that has one.
    pub fn path(&self) -> Option<&str> {
        match self {
            SockAddr::UnixPath(p) => Some(p),
            SockAddr::UnixAbstract(_) => None,
        }
    }

    /// The address of a peer that named itself, used where a real name is
    /// required but none exists.
    pub fn unnamed() -> SockAddr {
        SockAddr::UnixAbstract(Vec::new())
    }

    /// Whether this address names nothing.
    pub fn is_unnamed(&self) -> bool {
        match self {
            SockAddr::UnixPath(p) => p.is_empty(),
            SockAddr::UnixAbstract(n) => n.is_empty(),
        }
    }
}

/// Flag values for `recv`/`send`, as `struct msghdr` defines them.
///
/// Linux's values, because a program computes them from its own
/// `<sys/socket.h>` and has to land on the number the kernel tests.
pub mod msg {
    /// `MSG_PEEK`: read without consuming, so the bytes are still there next
    /// time. What a parser uses to inspect a message header before deciding
    /// whether to take it.
    pub const PEEK: u32 = 0x0002;
    /// `MSG_DONTWAIT`: do not block for this call, even on a descriptor opened
    /// blocking. The per-call form of `O_NONBLOCK`.
    pub const DONTWAIT: u32 = 0x0040;
    /// `MSG_NOSIGNAL`: report a dead peer as `EPIPE` instead of raising
    /// `SIGPIPE`. This is the difference between a program that handles a
    /// disconnect and one that dies of it.
    pub const NOSIGNAL: u32 = 0x4000;
}

/// `how` values for `shutdown`.
pub mod shut {
    /// `SHUT_RD`.
    pub const RD: u32 = 0;
    /// `SHUT_WR`: buffered data is still delivered, then the peer sees EOF.
    pub const WR: u32 = 1;
    /// `SHUT_RDWR`.
    pub const RDWR: u32 = 2;
}

// ---------------------------------------------------------------------------
// Stream
// ---------------------------------------------------------------------------

/// Bytes travelling one way between two connected endpoints.
struct Direction {
    /// Ring storage; only `[head, head + len)` holds live bytes.
    buf: Vec<u8>,
    /// Index of the next byte to read.
    head: usize,
    /// Bytes currently buffered.
    len: usize,
    /// The writing end is finished; a reader sees end-of-file.
    source_gone: bool,
    /// The reading end is finished; a writer gets `EPIPE`.
    sink_gone: bool,
    /// Tasks blocked in `recv`, waiting for bytes or end-of-file.
    read_waiters: VecDeque<TaskId>,
    /// Tasks blocked in `send`, waiting for room or for `EPIPE`.
    write_waiters: VecDeque<TaskId>,
    /// Tasks in `poll` waiting on `POLLIN`.
    read_pollers: VecDeque<TaskId>,
    /// Tasks in `poll` waiting on `POLLOUT`.
    write_pollers: VecDeque<TaskId>,
}

impl Direction {
    fn new() -> Self {
        Direction {
            buf: vec![0; RING_ALLOC],
            head: 0,
            len: 0,
            source_gone: false,
            sink_gone: false,
            read_waiters: VecDeque::new(),
            write_waiters: VecDeque::new(),
            read_pollers: VecDeque::new(),
            write_pollers: VecDeque::new(),
        }
    }

    /// Copy `bytes` in at the tail. The caller has already checked the room.
    fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.buf[(self.head + self.len) & RING_MASK] = b;
            self.len += 1;
        }
    }

    /// Copy up to `out.len()` bytes out in FIFO order, advancing the read cursor
    /// unless `peek` is set.
    fn pop_into(&mut self, out: &mut [u8], peek: bool) -> usize {
        let n = self.len.min(out.len());
        for i in 0..n {
            out[i] = self.buf[(self.head + i) & RING_MASK];
        }
        if !peek {
            self.head = (self.head + n) & RING_MASK;
            self.len -= n;
        }
        n
    }

    /// Room before the high-water mark `limit` is reached.
    fn space_for(&self, limit: usize) -> usize {
        limit.saturating_sub(self.len)
    }

    /// Can `recv` return without blocking?
    fn readable(&self) -> bool {
        self.len > 0 || self.source_gone
    }

    /// Can `send` write something now?
    fn writable(&self, limit: usize) -> bool {
        self.sink_gone || self.space_for(limit) > 0
    }
}

struct StreamInner {
    /// A writing, B reading.
    ab: Direction,
    /// B writing, A reading.
    ba: Direction,
}

struct Stream {
    state: Spinlock<StreamInner>,
}

impl Stream {
    fn new() -> Arc<Stream> {
        Arc::new(Stream {
            state: Spinlock::new(StreamInner {
                ab: Direction::new(),
                ba: Direction::new(),
            }),
        })
    }
}

/// Which half of a connection an endpoint occupies.
///
/// The variant picks both directions at once, so the mapping from endpoint to
/// buffer lives in one place rather than in each of the four call sites.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    /// Writes `ab`, reads `ba`.
    A,
    /// Writes `ba`, reads `ab`.
    B,
}

/// Wake the tasks one state transition must wake: one blocked task for the I/O
/// path, every poller for the readiness path.
///
/// One-and-all rather than one-and-one, because the two answer different
/// questions. A blocked `recv` takes the data and stops waiting; a poller
/// re-probes every descriptor it was given, not just this one, so missing one
/// turns a poll loop into a hang.
///
/// The batch is issued after the lock is released.
fn wake_batch(one: &mut VecDeque<TaskId>, all: &mut VecDeque<TaskId>) -> Vec<TaskId> {
    let mut batch = Vec::new();
    if let Some(w) = one.pop_front() {
        batch.push(w);
    }
    batch.extend(all.drain(..));
    batch
}

/// Wake everything parked in either list, for a teardown that fails them all at
/// once rather than one per transition.
fn drain_pair(a: &mut VecDeque<TaskId>, b: &mut VecDeque<TaskId>) -> Vec<TaskId> {
    let mut out: Vec<TaskId> = a.drain(..).collect();
    out.extend(b.drain(..));
    out
}

/// Outcome of one turn of a `recv`/`send` loop.
enum Step {
    /// Finished; carries the byte count.
    Done(usize),
    /// Registered as a waiter. The caller checks for a signal and then parks.
    Parked,
}

// ---------------------------------------------------------------------------
// Endpoint
// ---------------------------------------------------------------------------

/// What an endpoint is doing. Operations are legal in only some of these states;
/// the rest are reported rather than approximated.
#[derive(Clone)]
enum Phase {
    /// Created; no name, no peer.
    Unbound,
    /// Named and resolvable, not yet accepting.
    Bound { addr: SockAddr },
    /// Named and accepting, holding up to `backlog` queued connections.
    Listening { addr: SockAddr, backlog: i32 },
    /// Paired with a peer over a shared `Stream`.
    Connected {
        stream: Arc<Stream>,
        side: Side,
        /// The name this endpoint is reachable by. Kept after `accept` so
        /// `getsockname` on an accepted socket reports the name its peer
        /// connected to.
        bound: Option<SockAddr>,
        /// The peer's name, unnamed where the peer bound nothing.
        peer: SockAddr,
    },
    /// No descriptor refers to this endpoint.
    Closed,
}

/// The options this layer carries.
#[derive(Clone, Copy)]
struct Options {
    /// `SO_REUSEADDR`. Read at `bind`, and not consulted afterwards, which is
    /// what makes it permission to take a name rather than a mode the socket
    /// then runs in.
    reuse: bool,
    /// `SO_SNDBUF`: the level at which `send` blocks.
    sndbuf: usize,
    /// `SO_RCVBUF`, reported back unchanged.
    rcvbuf: usize,
    /// `SO_ERROR`, cleared by being read.
    error: i32,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            reuse: false,
            sndbuf: DEFAULT_BUF,
            rcvbuf: DEFAULT_BUF,
            error: 0,
        }
    }
}

struct Inner {
    phase: Phase,
    options: Options,
    /// Connections taken by neither side yet.
    pending: VecDeque<VnodeRef>,
    /// Tasks blocked in `accept`.
    accept_waiters: VecDeque<TaskId>,
    /// Tasks in `poll` waiting for `accept` to be ready.
    accept_pollers: VecDeque<TaskId>,
    /// Tasks blocked in `connect` to a socket that is bound but not listening.
    connect_waiters: VecDeque<TaskId>,
    /// Open file descriptions on this endpoint. The descriptor that created it
    /// is counted by `on_open`, so this starts at zero.
    refs: usize,
}

/// State shared by every descriptor on one socket endpoint.
pub struct SocketCore {
    inner: Spinlock<Inner>,
}

/// A socket endpoint as a vnode.
struct SocketVnode {
    core: Arc<SocketCore>,
}

/// A shareable reference to one endpoint, as the descriptor table stores it.
pub type SocketHandle = Arc<SocketCore>;

// ---------------------------------------------------------------------------
// Node index
// ---------------------------------------------------------------------------

/// Every socket endpoint, keyed by node identity.
///
/// `recv` and `send` start from a descriptor and reach their endpoint through
/// the handle the descriptor table holds, so they do not come here. `connect`
/// is the exception: it starts from a *path*, and a resolved vnode is all it
/// has.
///
/// Entries hold a weak reference to the vnode, so an entry stops keeping the
/// node alive and is swept on the next lookup. Holding a strong reference
/// instead would be a leak with no way to observe it: the node would outlive
/// every descriptor forever.
static NODES: Spinlock<Vec<(Weak<dyn Vnode>, SocketHandle)>> = Spinlock::new(Vec::new());

fn register(node: &VnodeRef, core: &SocketHandle) {
    NODES.lock().push((Arc::downgrade(node), core.clone()));
}

/// The endpoint behind `node`, or [`FsError::NotASocket`].
///
/// Compared by `Arc::ptr_eq` on the vnode, never by any address a node reports
/// about itself: the filesystem entry and the endpoint behind it are the same
/// object, and two sockets are distinct because their vnodes are.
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
                // The node is gone, so its entry describes nothing. Swept after
                // the walk rather than during it, since the cursor is a borrow
                // of the vector being modified.
                swept = true;
            }
        }
    }
    if swept {
        nodes.retain(|(weak, _)| weak.strong_count() > 0);
    }
    found.ok_or(FsError::NotASocket)
}

// ---------------------------------------------------------------------------
// Construction
// ---------------------------------------------------------------------------

impl SocketCore {
    fn new() -> SocketHandle {
        Arc::new(SocketCore {
            inner: Spinlock::new(Inner {
                phase: Phase::Unbound,
                options: Options::default(),
                pending: VecDeque::new(),
                accept_waiters: VecDeque::new(),
                accept_pollers: VecDeque::new(),
                connect_waiters: VecDeque::new(),
                refs: 0,
            }),
        })
    }

    /// Wrap `core` in a vnode and index the pair, so a node and its endpoint
    /// can be found from each other. Every socket is built through here, which
    /// is what makes the index complete.
    fn vnode(core: &SocketHandle) -> VnodeRef {
        let node: VnodeRef = Arc::new(SocketVnode { core: core.clone() });
        register(&node, core);
        node
    }
}

/// `socket(2)`: a new, unbound, stream endpoint.
pub fn create() -> VnodeRef {
    SocketCore::vnode(&SocketCore::new())
}

/// `socketpair(2)`: two endpoints connected to each other, with no name on
/// either side.
pub fn create_pair() -> (VnodeRef, VnodeRef) {
    pair(SockAddr::unnamed(), None, None)
}

/// Build two connected endpoints sharing one stream.
///
/// `listener_bound` is the name the listener side keeps, so that `getsockname`
/// on an accepted socket reports the name its peer connected to. Shared by
/// `socketpair` and the accepted half of a connection, so the two cannot drift
/// in how a half-open pair behaves.
fn pair(peer: SockAddr, listener_bound: Option<SockAddr>, caller_bound: Option<SockAddr>) -> (VnodeRef, VnodeRef) {
    let stream = Stream::new();
    let listener = SocketCore::new();
    let caller = SocketCore::new();

    {
        let mut g = listener.inner.lock();
        g.phase = Phase::Connected {
            stream: stream.clone(),
            side: Side::A,
            bound: listener_bound,
            peer: SockAddr::unnamed(),
        };
    }
    {
        let mut g = caller.inner.lock();
        g.phase = Phase::Connected {
            stream,
            side: Side::B,
            bound: caller_bound,
            peer,
        };
    }
    (SocketCore::vnode(&listener), SocketCore::vnode(&caller))
}
// ---------------------------------------------------------------------------
// Naming
// ---------------------------------------------------------------------------

/// The name an endpoint is reachable by, if any.
fn bound_addr(phase: &Phase) -> Option<SockAddr> {
    match phase {
        Phase::Bound { addr } | Phase::Listening { addr, .. } => Some(addr.clone()),
        Phase::Connected { bound, .. } => bound.clone(),
        _ => None,
    }
}

/// Whether another socket may take this endpoint's name, as `SO_REUSEADDR`
/// allows.
///
/// True for a socket that is named but has no connection it could lose: bound
/// and not listening, or listening with nothing queued. False once a peer is
/// connected, so a live connection can never be taken over, and false for an
/// unbound socket, which has no name to take.
pub fn claimable(core: &SocketHandle) -> bool {
    let g = core.inner.lock();
    match &g.phase {
        Phase::Bound { .. } => true,
        Phase::Listening { .. } => g.pending.is_empty(),
        _ => false,
    }
}

/// `bind(2)`. The filesystem half -- creating the directory entry -- is the
/// caller's; this records the name and refuses a second bind.
pub fn bind(core: &SocketHandle, addr: SockAddr, reuse: bool) -> Result<(), FsError> {
    match &addr {
        SockAddr::UnixPath(p) => {
            if p.is_empty() {
                return Err(FsError::DestAddressRequired);
            }
            if p.len() > MAX_NAME {
                return Err(FsError::Invalid);
            }
        }
        SockAddr::UnixAbstract(name) => {
            if name.is_empty() {
                return Err(FsError::DestAddressRequired);
            }
            if name.len() > MAX_NAME {
                return Err(FsError::Invalid);
            }
        }
    }

    let to_wake = {
        let mut g = core.inner.lock();
        match &g.phase {
            // POSIX makes a second bind an error, and the error is the useful
            // one: the socket already has a name, and the caller needs to know
            // it cannot have another.
            Phase::Unbound => {}
            _ => return Err(FsError::Invalid),
        }
        g.options.reuse = reuse;
        g.phase = Phase::Bound { addr };
        // Anything that arrived before `listen` can proceed now, so release the
        // tasks parked in `connect`.
        drain_pair(&mut g.connect_waiters, &mut VecDeque::new())
    };
    for t in to_wake {
        crate::task::sched::wake(t);
    }
    Ok(())
}

/// `listen(2)`.
pub fn listen(core: &SocketHandle, backlog: i32) -> Result<(), FsError> {
    let backlog = backlog.clamp(0, BACKLOG_MAX);
    let to_wake = {
        let mut g = core.inner.lock();
        let addr = match &g.phase {
            Phase::Bound { addr } => addr.clone(),
            // Re-tuning the backlog of a socket already listening is allowed and
            // changes nothing else.
            Phase::Listening { addr, .. } => {
                g.phase = Phase::Listening {
                    addr: addr.clone(),
                    backlog,
                };
                return Ok(());
            }
            // POSIX makes this an error, and it is a real one: the socket has no
            // name for a peer to find.
            Phase::Unbound => return Err(FsError::Invalid),
            Phase::Connected { .. } => return Err(FsError::OperationNotSupported),
            Phase::Closed => return Err(FsError::BadDescriptor),
        };
        g.phase = Phase::Listening { addr, backlog };
        let mut ready: Vec<TaskId> = g.accept_waiters.drain(..).collect();
        ready.extend(g.accept_pollers.drain(..));
        ready
    };
    for t in to_wake {
        crate::task::sched::wake(t);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Connecting and accepting
// ---------------------------------------------------------------------------

/// `connect(2)`. `listener` is the vnode a path resolved to.
///
/// A socket that is bound but not yet listening is a legal target, so this
/// parks until it starts listening rather than refusing. The peer has published
/// a name it has not begun serving, and the alternative leaves the caller to
/// poll to discover when that changes.
pub fn connect(caller: &SocketHandle, listener: &VnodeRef, peer_addr: SockAddr) -> Result<(), FsError> {
    let server = handle_of(listener)?;
    let server_addr = {
        let g = server.inner.lock();
        match &g.phase {
            Phase::Listening { addr, backlog } => {
                // Refuse the new connection rather than dropping an older one. A
                // server that silently lost its first client because a second
                // arrived would be a fault with no way to diagnose.
                if g.pending.len() >= (*backlog as usize).max(1) {
                    return Err(FsError::ConnectionRefused);
                }
                addr.clone()
            }
            // Not listening yet. Park until it is, or until the name goes away.
            Phase::Bound { .. } => {
                if !wait_for_listen(&server) {
                    return Err(FsError::Interrupted);
                }
                // Re-checked: the socket may have closed or become connected
                // while this task was parked.
                let g = server.inner.lock();
                match &g.phase {
                    Phase::Listening { addr, .. } => addr.clone(),
                    Phase::Closed => return Err(FsError::ConnectionRefused),
                    Phase::Connected { .. } => return Err(FsError::AlreadyConnected),
                    _ => return Err(FsError::ConnectionRefused),
                }
            }
            // A socket with no name cannot be found by anyone, so connecting to
            // one is the peer's absence rather than a protocol error.
            Phase::Unbound | Phase::Closed => return Err(FsError::ConnectionRefused),
            // Already the far end of a connection.
            Phase::Connected { .. } => return Err(FsError::AlreadyConnected),
        }
    };
    let caller_addr = bound_addr(&caller.inner.lock().phase);
    link(&server, &server_addr, caller, caller_addr, peer_addr);
    Ok(())
}

/// Park until `server` starts listening. Returns `false` if a signal ended the
/// wait, in which case the caller reports `EINTR`.
fn wait_for_listen(server: &SocketHandle) -> bool {
    loop {
        let parked = {
            let mut g = server.inner.lock();
            match &g.phase {
                // Ready, or gone. Either way there is nothing to wait for.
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

/// Pair `caller` with a new endpoint queued on `server`, both over one stream.
///
/// The two endpoint locks are taken one after the other and never at the same
/// time, so two connections in opposite directions cannot deadlock.
fn link(
    server: &SocketHandle,
    server_addr: &SockAddr,
    caller: &SocketHandle,
    caller_addr: Option<SockAddr>,
    peer_addr: SockAddr,
) {
    let stream = Stream::new();
    let accepted = SocketCore::new();
    {
        let mut g = accepted.inner.lock();
        g.phase = Phase::Connected {
            stream: stream.clone(),
            side: Side::A,
            // Retained so `getsockname` on the accepted socket reports the name
            // its peer connected to, which is the only name it has.
            bound: Some(server_addr.clone()),
            peer: peer_addr.clone(),
        };
    }
    {
        let mut g = caller.inner.lock();
        g.phase = Phase::Connected {
            stream,
            side: Side::B,
            bound: caller_addr,
            peer: server_addr.clone(),
        };
    }

    let node = SocketCore::vnode(&accepted);
    let to_wake = {
        let mut g = server.inner.lock();
        g.pending.push_back(node);
        let mut ready: Vec<TaskId> = g.accept_waiters.drain(..).collect();
        ready.extend(g.accept_pollers.drain(..));
        ready
    };
    for t in to_wake {
        crate::task::sched::wake(t);
    }
}

/// `accept(2)`: the oldest connection the peer has neither taken nor handed over.
pub fn accept(listener: &SocketHandle) -> Result<VnodeRef, FsError> {
    loop {
        let (node, woke) = {
            let mut g = listener.inner.lock();
            if let Some(node) = g.pending.pop_front() {
                // Room in the queue, so a blocked `connect` may proceed.
                let woke = drain_pair(&mut g.connect_waiters, &mut VecDeque::new());
                (Some(node), woke)
            } else {
                match &g.phase {
                    // A listener that has closed has no more connections coming,
                    // and a task parked in `accept` has to be told so rather than
                    // left waiting for one that cannot arrive.
                    Phase::Closed => return Err(FsError::BadDescriptor),
                    // Anything else means there is nothing queued. A socket that
                    // is merely bound is still a listener in waiting, so this is
                    // a park rather than an error.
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
        if let Some(node) = node {
            return Ok(node);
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

// ---------------------------------------------------------------------------
// Transfer
// ---------------------------------------------------------------------------

/// `recv(2)`.
pub fn recv(core: &SocketHandle, buf: &mut [u8], flags: u32, nonblock: bool) -> Result<usize, FsError> {
    let peek = flags & msg::PEEK != 0;
    let wait = !nonblock && flags & msg::DONTWAIT == 0;

    loop {
        // (endpoint lock, then stream lock) -- see the lock-order note.
        let (step, woke) = {
            let g = core.inner.lock();
            let (stream, side) = match &g.phase {
                Phase::Connected { stream, side, .. } => (stream.clone(), *side),
                Phase::Closed => return Err(FsError::BadDescriptor),
                // A socket with no peer has nothing to receive from, and the
                // error names that rather than reporting an empty read.
                _ => return Err(FsError::NotConnected),
            };
            let mut s = stream.state.lock();
            let d = match side {
                Side::A => &mut s.ba,
                Side::B => &mut s.ab,
            };
            if d.len > 0 {
                let n = d.pop_into(buf, peek);
                // Space freed, so a blocked sender may proceed.
                let woke = wake_batch(&mut d.write_waiters, &mut d.write_pollers);
                (Step::Done(n), woke)
            } else if d.source_gone {
                // The peer will send nothing more. EOF is a successful read of
                // zero bytes, not an error.
                return Ok(0);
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
            Step::Done(n) => return Ok(n),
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
    let wait = !nonblock && flags & msg::DONTWAIT == 0;
    // An empty send transfers nothing and must not block or report a dead peer:
    // it is a request to send no bytes, which is satisfiable either way.
    if buf.is_empty() {
        return Ok(0);
    }

    loop {
        let (step, woke) = {
            let g = core.inner.lock();
            let (stream, side) = match &g.phase {
                Phase::Connected { stream, side, .. } => (stream.clone(), *side),
                Phase::Closed => return Err(FsError::BadDescriptor),
                _ => return Err(FsError::NotConnected),
            };
            let limit = g.options.sndbuf;
            let mut s = stream.state.lock();
            let d = match side {
                Side::A => &mut s.ab,
                Side::B => &mut s.ba,
            };
            if d.sink_gone {
                // The peer is gone and will never read these bytes. Dropping
                // the call here would be a silent data loss, so the default is
                // the signal a write to a broken pipe has always raised, and
                // `MSG_NOSIGNAL` is how a caller asks for the error instead.
                if flags & msg::NOSIGNAL == 0 {
                    if let Some(pid) = crate::task::sched::current_task_id() {
                        crate::sig::kill(pid.0 as u64, crate::sig::SIGPIPE);
                    }
                }
                return Err(FsError::BrokenPipe);
            }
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
                d.push(&buf[..n]);
                // Bytes arrived, so a blocked receiver may proceed.
                let woke = wake_batch(&mut d.read_waiters, &mut d.read_pollers);
                (Step::Done(n), woke)
            }
        };
        for t in woke {
            crate::task::sched::wake(t);
        }
        match step {
            Step::Done(n) => return Ok(n),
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

/// The half an endpoint occupies, for the `EINTR` path which has to find its own
/// waiter slot again. `None` if the endpoint stopped being connected while
/// parked, in which case the connection has already been torn down and there is
/// no slot left to remove.
fn side_of(core: &SocketHandle) -> Option<Side> {
    let g = core.inner.lock();
    match &g.phase {
        Phase::Connected { side, .. } => Some(*side),
        _ => None,
    }
}

/// Drop this task's `recv` waiter slot, so a later `send` does not wake a queue
/// entry for a task that has already left.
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

/// Drop this task's `send` waiter slot.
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

/// The stream an endpoint is connected over, if it still is.
fn side_stream(core: &SocketHandle, side: Option<Side>) -> Option<(Arc<Stream>, Side)> {
    let g = core.inner.lock();
    match &g.phase {
        Phase::Connected { stream, side: live, .. } => {
            Some((stream.clone(), side.unwrap_or(*live)))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Shutdown
// ---------------------------------------------------------------------------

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
        // Destructured rather than indexed in a tuple, so the two directions
        // are disjoint borrows of the guard.
        let StreamInner { ab, ba } = &mut *s;
        let (out, into) = match side {
            Side::A => (ab, ba),
            Side::B => (ba, ab),
        };
        let mut wake = Vec::new();
        if how == shut::RD || how == shut::RDWR {
            // Nothing more will be read here, so the peer observes `EPIPE` on
            // its next send rather than filling a ring nobody drains.
            into.sink_gone = true;
            wake.extend(drain_pair(&mut into.write_waiters, &mut into.write_pollers));
        }
        if how == shut::WR || how == shut::RDWR {
            // Buffered bytes stay queued; only the arrival of more stops.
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

// ---------------------------------------------------------------------------
// Names and options
// ---------------------------------------------------------------------------

/// `getsockname(2)`.
///
/// A socket with no name reports an empty address rather than an error: the
/// answer is "none", and it is a successful answer.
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

/// `setsockopt(2)`, for the options this layer carries.
pub fn setopt(core: &SocketHandle, level: u32, name: u32, value: &[u8]) -> Result<(), FsError> {
    // `SOL_SOCKET` is 1 on Linux and mlibc's headers; only that level has
    // options here, so anything else is refused rather than half-interpreted.
    const SOL_SOCKET: u32 = 1;
    const SO_REUSEADDR: u32 = 2;
    const SO_SNDBUF: u32 = 7;
    const SO_RCVBUF: u32 = 8;
    const SO_ERROR: u32 = 4;

    if level != SOL_SOCKET {
        return Err(FsError::OperationNotSupported);
    }
    // Every option here takes an `int`, and reading fewer bytes than that would
    // take whatever the caller left in the register as the value.
    if value.len() < 4 {
        return Err(FsError::Invalid);
    }
    let v = i32::from_ne_bytes([value[0], value[1], value[2], value[3]]);

    let mut g = core.inner.lock();
    match name {
        SO_REUSEADDR => g.options.reuse = v != 0,
        SO_SNDBUF => g.options.sndbuf = v.max(0) as usize,
        SO_RCVBUF => g.options.rcvbuf = v.max(0) as usize,
        // Setting `SO_ERROR` to clear it is not a thing; only reading clears it,
        // and a write here is refused rather than quietly ignored.
        SO_ERROR => return Err(FsError::OperationNotSupported),
        _ => return Err(FsError::OperationNotSupported),
    }
    Ok(())
}

/// `getsockopt(2)`, for the options this layer carries. Returns the length
/// written into `out`.
pub fn getopt(core: &SocketHandle, level: u32, name: u32, out: &mut [u8]) -> Result<usize, FsError> {
    const SOL_SOCKET: u32 = 1;
    const SO_TYPE: u32 = 3;
    const SO_ERROR: u32 = 4;
    const SO_SNDBUF: u32 = 7;
    const SO_RCVBUF: u32 = 8;
    const SO_ACCEPTCONN: u32 = 30;
    const SO_DOMAIN: u32 = 39;

    if level != SOL_SOCKET {
        return Err(FsError::OperationNotSupported);
    }
    if out.len() < 4 {
        // The caller cannot hold the answer. Reported rather than truncated,
        // because a truncated `SO_ERROR` is indistinguishable from a real zero.
        return Err(FsError::Invalid);
    }

    let (v, listening) = {
        let mut g = core.inner.lock();
        let listening = matches!(g.phase, Phase::Listening { .. });
        let v = match name {
            // Only `SOCK_STREAM` exists, so this is a constant rather than
            // something read back from the endpoint.
            SO_TYPE => 1,
            // Reading clears it, which is the whole contract of `SO_ERROR` and
            // the reason a caller checks it exactly once after connecting.
            SO_ERROR => {
                let e = g.options.error;
                g.options.error = 0;
                e
            }
            SO_SNDBUF => g.options.sndbuf as i32,
            // Reported as given. The receive ring is not sized from this value,
            // so a caller that reads it back gets what it set.
            SO_RCVBUF => g.options.rcvbuf as i32,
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

// ---------------------------------------------------------------------------
// Readiness
// ---------------------------------------------------------------------------

/// Readiness snapshot for `poll`.
///
/// A socket is ready in a direction only when the operation would complete
/// without blocking, which is the same test the blocking loop makes. Reporting
/// more than that makes a poll loop cancel and re-probe and get the same
/// answer, forever.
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
            // Only the directions the caller asked about are reported, so a
            // poller waiting to write is not woken by incoming data.
            if want_read && rd.readable() {
                events |= driver_common::POLLIN;
                if rd.len == 0 && rd.source_gone {
                    // End-of-file: a read returns zero at once, so the caller
                    // needs the hangup as well as the readability.
                    events |= driver_common::POLLHUP;
                }
            }
            if want_write {
                if wr.sink_gone {
                    // A send fails with EPIPE at once.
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
        // An unbound socket has no peer and no queue: nothing is ever ready,
        // and reporting otherwise would spin a poller.
        Phase::Unbound => {}
        Phase::Closed => {
            events |= driver_common::POLLHUP;
        }
    }
    events
}

/// Register `task` for a readiness wakeup, atomically with the readiness test.
///
/// The test and the registration happen under the same locks, so a send, a
/// connection or a close between them cannot be missed. Returns `true` when
/// already ready.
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
            // Registered only for the direction asked about, for the same
            // reason the test above is gated: waiting to be told about data on a
            // descriptor nobody is reading parks a task that is waiting to
            // write, and the write event never arrives because it is not the
            // event being watched for.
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
        // Nothing can become ready, so nothing is registered: a task waiting on
        // this would sleep until a timeout rather than being told it will never
        // be ready.
        Phase::Unbound => return true,
        Phase::Closed => return true,
    }
    false
}

/// Remove `task` from every poller list. Idempotent.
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

// ---------------------------------------------------------------------------
// Teardown
// ---------------------------------------------------------------------------

/// The last descriptor on an endpoint is gone.
///
/// Marks the endpoint closed and reports the disconnection to the peer: the
/// direction this end was writing ends, so the peer reads end-of-file, and the
/// direction this end was reading ends, so the peer gets `EPIPE`. Connections
/// queued for `accept` are closed too, since no caller will ever take them.
fn teardown(core: &SocketHandle) -> Vec<TaskId> {
    let mut wake;
    let queued: Vec<VnodeRef>;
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
        // Nothing on this endpoint can be served any more, so every waiter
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

    // The peer of a connection this endpoint was part of.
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

    // Each queued connection. Nobody will ever accept it, so the only thing left
    // to do is report the disconnection to its peer -- the connecting side,
    // which is watching for exactly this.
    for node in queued {
        if let Ok(peer) = handle_of(&node) {
            wake.extend(report_disconnected(&peer));
        }
    }
    wake
}

/// Tell a peer that this endpoint is finished, and wake everyone waiting on
/// either end of the connection.
///
/// Touches only the stream, not the endpoint's own lifecycle: the caller has
/// already settled that, and a queued connection is discarded rather than
/// closed by a descriptor going away.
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

// ---------------------------------------------------------------------------
// Vnode
// ---------------------------------------------------------------------------

impl Vnode for SocketVnode {
    fn kind(&self) -> NodeKind {
        NodeKind::Socket
    }

    /// `read(2)` on a socket.
    ///
    /// Reaches `recv` with no flags, which is all `read` can express. A caller
    /// that needs `MSG_PEEK` or `MSG_DONTWAIT` has to use `recv`, and one that
    /// needs `MSG_NOSIGNAL` has to use `send`.
    fn read_at(&self, _offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        recv(&self.core, buf, 0, false)
    }

    /// `write(2)` on a socket. See [`SocketVnode::read_at`] about the flags.
    fn write_at(&self, _offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        send(&self.core, buf, 0, false)
    }

    fn poll_events(&self, interest: u16) -> u16 {
        readiness(&self.core, interest)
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
        // Last descriptor gone: the socket is unusable and the peer is told.
        drop(g);
        for t in teardown(&self.core) {
            crate::task::sched::wake(t);
        }
    }
}
