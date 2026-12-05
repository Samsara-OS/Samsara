// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! a minimal DHCP client, enough to learn address, gateway and resolver.

use alloc::vec::Vec;

use crate::Ipv4Addr;

pub const CLIENT_PORT: u16 = 68;
pub const SERVER_PORT: u16 = 67;

const MAGIC: u32 = 0x6382_5363;
const BOOTP_LEN: usize = 236;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Init,
    Selecting,
    Requesting,
    Bound,
}

pub struct Client {
    mac: [u8; 6],
    xid: u32,
    stage: Stage,
    /// tick at which the next discover/request may go out.
    next_send: u64,
    retries: u8,
    offered: Option<(Ipv4Addr, Ipv4Addr)>,
}

/// a decoded server reply.
pub struct Reply {
    pub kind: u8,
    pub yiaddr: Ipv4Addr,
    pub mask: Option<Ipv4Addr>,
    pub router: Option<Ipv4Addr>,
    pub dns: Option<Ipv4Addr>,
    pub server_id: Option<Ipv4Addr>,
}

impl Client {
    pub fn new(mac: [u8; 6]) -> Self {
        Client {
            mac,
            xid: 0,
            stage: Stage::Init,
            next_send: 0,
            retries: 0,
            offered: None,
        }
    }

    pub fn start(&mut self, rng: &mut u64, now: u64) {
        let mut x = *rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *rng = x;
        self.xid = (x >> 16) as u32;
        self.stage = Stage::Selecting;
        self.next_send = now;
        self.retries = 0;
    }

    pub fn wants_send(&self, now: u64) -> bool {
        matches!(self.stage, Stage::Selecting | Stage::Requesting) && now >= self.next_send
    }

    pub fn mark_sent(&mut self, now: u64) {
        let hz = driver_common::timer_hz().max(1);
        self.next_send = now + hz * 2;
        self.retries = self.retries.saturating_add(1);
    }

    /// true when the client gives up so the caller can fall back to statics.
    pub fn tick(&mut self, _rng: &mut u64, _now: u64) -> bool {
        self.retries >= 8 && self.stage != Stage::Bound
    }

    pub fn bound(&self) -> bool {
        self.stage == Stage::Bound
    }

    /// build the current discover or request.
    pub fn build_request(&self, _mac: [u8; 6]) -> Vec<u8> {
        let mut p = vec![0u8; BOOTP_LEN];
        p[0] = 1; // BOOTREQUEST
        p[1] = 1; // ethernet
        p[2] = 6; // address length
        p[3] = 0;
        p[4..8].copy_from_slice(&self.xid.to_be_bytes());
        // seconds since start is left zero; broadcast flag is set.
        p[10..12].copy_from_slice(&0x8000u16.to_be_bytes());
        p[28..34].copy_from_slice(&self.mac);
        p.extend_from_slice(&MAGIC.to_be_bytes());

        let request = self.stage == Stage::Requesting;
        p.extend_from_slice(&[53, 1, if request { 3 } else { 1 }]);
        if let Some((ip, server)) = self.offered {
            if request {
                p.extend_from_slice(&[50, 4]);
                p.extend_from_slice(&ip.octets());
                p.extend_from_slice(&[54, 4]);
                p.extend_from_slice(&server.octets());
            }
        }
        // parameter request list: mask, router, dns
        p.extend_from_slice(&[55, 3, 1, 3, 6]);
        p.push(255);
        // pad to the 300-byte minimum some servers expect.
        while p.len() < 300 {
            p.push(0);
        }
        p
    }

    pub fn apply(&mut self, reply: Reply) {
        match reply.kind {
            2 => {
                // offer: remember and ask for it.
                if let Some(server) = reply.server_id {
                    self.offered = Some((reply.yiaddr, server));
                    self.stage = Stage::Requesting;
                    self.next_send = driver_common::ticks();
                    self.retries = 0;
                }
            }
            5 => {
                if let Some((ip, _)) = self.offered {
                    if reply.yiaddr.is_unspecified() || reply.yiaddr == ip {
                        self.stage = Stage::Bound;
                    }
                } else {
                    self.stage = Stage::Bound;
                }
            }
            6 => {
                // nack: start over.
                self.stage = Stage::Selecting;
                self.offered = None;
                self.next_send = driver_common::ticks();
                self.retries = 0;
            }
            _ => {}
        }
    }
}

/// true when this datagram is a bootp/dhcp server response.
pub fn is_reply(payload: &[u8]) -> bool {
    payload.len() >= BOOTP_LEN + 4 && payload[0] == 2
}

pub fn parse_reply(payload: &[u8]) -> Option<Reply> {
    if !is_reply(payload) {
        return None;
    }
    let magic = u32::from_be_bytes([payload[236], payload[237], payload[238], payload[239]]);
    if magic != MAGIC {
        return None;
    }
    let yiaddr = Ipv4Addr::new(payload[16], payload[17], payload[18], payload[19]);
    let mut kind = 0u8;
    let mut mask = None;
    let mut router = None;
    let mut dns = None;
    let mut server_id = None;
    let mut i = 240;
    while i < payload.len() {
        let opt = payload[i];
        if opt == 255 {
            break;
        }
        if opt == 0 {
            i += 1;
            continue;
        }
        if i + 1 >= payload.len() {
            break;
        }
        let len = payload[i + 1] as usize;
        if i + 2 + len > payload.len() {
            break;
        }
        let v = &payload[i + 2..i + 2 + len];
        match (opt, len) {
            (53, 1) => kind = v[0],
            (1, 4) => mask = Some(Ipv4Addr::new(v[0], v[1], v[2], v[3])),
            (3, 4) => router = Some(Ipv4Addr::new(v[0], v[1], v[2], v[3])),
            (6, 4..) => dns = Some(Ipv4Addr::new(v[0], v[1], v[2], v[3])),
            (54, 4) => server_id = Some(Ipv4Addr::new(v[0], v[1], v[2], v[3])),
            _ => {}
        }
        i += 2 + len;
    }
    Some(Reply {
        kind,
        yiaddr,
        mask,
        router,
        dns,
        server_id,
    })
}

use alloc::vec;
