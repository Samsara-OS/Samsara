// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Inter-process communication — the heart of the microkernel.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::Spinlock;
use crate::task::TaskId;

pub type EndpointId = u64;

pub const EP_VFSD: EndpointId = 1;
pub const EP_CONSOLED: EndpointId = 2;
pub const EP_INPUTD: EndpointId = 3;
pub const EP_DEMO: EndpointId = 4;
/// Endpoint 5 was the window-manager compositor (`wmsrv`). The id stays
pub const EP_RESERVED_WMSRV: EndpointId = 5;
pub const EP_DYNAMIC_BASE: EndpointId = 6;

pub const MAX_MSG_DATA: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MsgKind {
    Call = 0,
    Reply = 1,
    Notify = 2,
    /// Hardware interrupt delivered by the kernel to a bound endpoint.
    Irq = 3,
}

impl MsgKind {
    /// Decode from the numeric wire representation.
    pub fn from_wire(v: u64) -> Option<MsgKind> {
        match v {
            0 => Some(MsgKind::Call),
            1 => Some(MsgKind::Reply),
            2 => Some(MsgKind::Notify),
            3 => Some(MsgKind::Irq),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Message {
    pub kind: MsgKind,
    pub from: EndpointId,
    pub to: EndpointId,
    pub call_id: u64,
    pub tag: u32,
    /// Fixed-size argument words; layout is the protocol's concern.
    pub args: [u64; 12],
    pub data: Vec<u8>,
}

/// Errors surfaced by the IPC syscalls (negated ABI errnos).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcError {
    NoEndpoint,
    TooBig,
    Invalid,
}

impl IpcError {
    /// Negated errno value returned over the syscall ABI.
    pub fn to_abi(self) -> i64 {
        match self {
            IpcError::NoEndpoint => crate::abi::errno::ENOENT,
            IpcError::TooBig | IpcError::Invalid => crate::abi::errno::EINVAL,
        }
    }
}

struct Endpoint {
    name: String,
    inbox: VecDeque<Message>,
    waiters: VecDeque<TaskId>,
}

static ENDPOINTS: Spinlock<BTreeMap<EndpointId, Endpoint>> = Spinlock::new(BTreeMap::new());

static NEXT_EP: AtomicU64 = AtomicU64::new(EP_DYNAMIC_BASE);

/// Allocate a fresh endpoint id (never reuses a well-known id).
fn alloc_ep_id() -> EndpointId {
    NEXT_EP.fetch_add(1, Ordering::Relaxed)
}

pub fn create_endpoint(owner: TaskId, name: &str) -> EndpointId {
    let id = alloc_ep_id();
    ENDPOINTS.lock().insert(
        id,
        Endpoint {
            name: String::from(name),
            inbox: VecDeque::new(),
            waiters: VecDeque::new(),
        },
    );
    id
}

pub fn register_well_known(id: EndpointId, name: &str) {
    let mut g = ENDPOINTS.lock();
    if !g.contains_key(&id) {
        g.insert(
            id,
            Endpoint {
                name: String::from(name),
                inbox: VecDeque::new(),
                waiters: VecDeque::new(),
            },
        );
    }
}

pub fn endpoint_alive(id: EndpointId) -> bool {
    ENDPOINTS.lock().contains_key(&id)
}

pub fn gen_call_id() -> u64 {
    static NEXT_CALL: AtomicU64 = AtomicU64::new(1);
    NEXT_CALL.fetch_add(1, Ordering::Relaxed)
}

pub fn try_recv(ep: EndpointId) -> Option<Message> {
    ENDPOINTS.lock().get_mut(&ep)?.inbox.pop_front()
}

pub enum RecvWait {
    Message(Message),
    Interrupted,
    Gone,
}

pub fn recv_wait(ep: EndpointId) -> RecvWait {
    loop {
        if let Some(m) = try_recv(ep) {
            return RecvWait::Message(m);
        }
        let mut parked = false;
        {
            let mut g = ENDPOINTS.lock();
            match g.get_mut(&ep) {
                Some(e) if e.inbox.is_empty() => {
                    if let Some(cur) = crate::task::sched::current_task_id() {
                        e.waiters.push_back(cur);
                        parked = true;
                    }
                }
                Some(_) => {}
                None => return RecvWait::Gone,
            }
        }
        if parked {
            // A deliverable signal interrupts the block. Drop our waiter slot
            // so a later send cannot wake a stale queue entry.
            if crate::sig::deliverable_now() {
                let mut g = ENDPOINTS.lock();
                if let Some(cur) = crate::task::sched::current_task_id() {
                    if let Some(e) = g.get_mut(&ep) {
                        e.waiters.retain(|w| *w != cur);
                    }
                }
                return RecvWait::Interrupted;
            }
            // Park the current thread; a sender's wake() rechains it.
            crate::task::sched::block_current();
        }
    }
}

pub fn send(dst: EndpointId, mut msg: Message) -> Result<(), IpcError> {
    if msg.data.len() > MAX_MSG_DATA {
        return Err(IpcError::TooBig);
    }
    let to_wake = {
        let mut g = ENDPOINTS.lock();
        let ep = g.get_mut(&dst).ok_or(IpcError::NoEndpoint)?;
        msg.to = dst;
        ep.inbox.push_back(msg);
        ep.waiters.pop_front()
    };
    if let Some(t) = to_wake {
        crate::task::sched::wake(t);
    }
    Ok(())
}

pub fn requeue(msg: Message) {
    let ep = msg.to;
    let mut g = ENDPOINTS.lock();
    if let Some(e) = g.get_mut(&ep) {
        e.inbox.push_front(msg);
    }
}

/// Deliver a hardware-IRQ message to a bound endpoint from interrupt context.
pub fn deliver_irq(ep: EndpointId, irq: u8) {
    let to_wake = {
        let mut g = match ENDPOINTS.try_lock() {
            Some(g) => g,
            None => {
                crate::log::kdebug!("irq{}: deliver_irq dropped (endpoint lock contended)", irq);
                return;
            }
        };
        let e = match g.get_mut(&ep) {
            Some(e) => e,
            None => return,
        };
        e.inbox.push_back(Message {
            kind: MsgKind::Irq,
            from: 0,
            to: ep,
            call_id: 0,
            tag: irq as u32,
            args: [0; 12],
            data: Vec::new(),
        });
        e.waiters.pop_front()
    };
    if let Some(t) = to_wake {
        if crate::task::sched::try_wake(t) {
            return;
        }
        // The message is queued but the receiver was not re-scheduled: the
        if crate::task::sched::try_wake(t) {
            return;
        }
        // Still not scheduled, so the task has not reached its blocked state
        crate::log::kdebug!(
            "irq{}: wake of task {} lost twice; re-queueing waiter on ep {}",
            irq,
            t.0,
            ep
        );
        let mut g = match ENDPOINTS.try_lock() {
            Some(g) => g,
            None => return,
        };
        if let Some(e) = g.get_mut(&ep) {
            e.waiters.push_front(t);
        }
    }
}

pub fn kind_name(k: MsgKind) -> &'static str {
    match k {
        MsgKind::Call => "call",
        MsgKind::Reply => "reply",
        MsgKind::Notify => "notify",
        MsgKind::Irq => "irq",
    }
}

pub fn snapshot() -> Vec<(EndpointId, String, usize, usize)> {
    let g = ENDPOINTS.lock();
    g.iter()
        .map(|(id, e)| (*id, e.name.clone(), e.inbox.len(), e.waiters.len()))
        .collect()
}
