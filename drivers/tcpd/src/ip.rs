// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! ipv4 address, header and checksum helpers, plus the icmp echo answer.

use alloc::vec::Vec;

use crate::{Ipv4Addr, Stack};

pub const IPV4_HEADER_LEN: usize = 20;

impl Ipv4Addr {
    pub const UNSPECIFIED: Ipv4Addr = Ipv4Addr::new(0, 0, 0, 0);
    pub const BROADCAST: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 255);

    pub const fn new(a: u8, b: u8, c: u8, d: u8) -> Self {
        Ipv4Addr([a, b, c, d])
    }

    pub const fn octets(self) -> [u8; 4] {
        self.0
    }

    pub fn to_u32(self) -> u32 {
        u32::from_be_bytes(self.0)
    }

    pub fn from_u32(v: u32) -> Self {
        Ipv4Addr(v.to_be_bytes())
    }

    pub fn is_unspecified(self) -> bool {
        self.0 == [0, 0, 0, 0]
    }
}

/// the internet checksum: one's complement of the one's complement sum.
pub fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        sum += u16::from_be_bytes([data[i], data[i + 1]]) as u32;
        i += 2;
    }
    if i < data.len() {
        sum += (data[i] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn pseudo_sum(src: Ipv4Addr, dst: Ipv4Addr, proto: u8, len: usize) -> u32 {
    let s = src.octets();
    let d = dst.octets();
    let mut sum: u32 = 0;
    sum += u16::from_be_bytes([s[0], s[1]]) as u32;
    sum += u16::from_be_bytes([s[2], s[3]]) as u32;
    sum += u16::from_be_bytes([d[0], d[1]]) as u32;
    sum += u16::from_be_bytes([d[2], d[3]]) as u32;
    sum + proto as u32 + len as u32
}

fn fold(mut sum: u32, data: &[u8]) -> u16 {
    let mut i = 0;
    while i + 1 < data.len() {
        sum += u16::from_be_bytes([data[i], data[i + 1]]) as u32;
        i += 2;
    }
    if i < data.len() {
        sum += (data[i] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// checksum over the udp pseudo header plus the datagram.
pub fn udp_checksum(src: Ipv4Addr, dst: Ipv4Addr, udp: &[u8]) -> u16 {
    fold(pseudo_sum(src, dst, 17, udp.len()), udp)
}

/// the tcp checksum shares the pseudo header shape with protocol 6.
pub fn tcp_checksum(src: Ipv4Addr, dst: Ipv4Addr, tcp: &[u8]) -> u16 {
    fold(pseudo_sum(src, dst, 6, tcp.len()), tcp)
}

/// answer an echo request, and swallow anything else.
pub fn handle_icmp(stack: &mut Stack, _src: Ipv4Addr, dst: Ipv4Addr, data: &[u8]) {
    if data.len() < 8 {
        return;
    }
    let kind = data[0];
    let code = data[1];
    if kind != 8 || code != 0 {
        return;
    }
    let mut reply = Vec::with_capacity(data.len());
    reply.push(0); // echo reply
    reply.push(0);
    reply.extend_from_slice(&[0, 0]); // checksum placeholder
    reply.extend_from_slice(&data[4..8]); // id and sequence
    reply.extend_from_slice(&data[8..]);
    let sum = checksum(&reply);
    reply[2..4].copy_from_slice(&sum.to_be_bytes());
    let to = if dst.is_unspecified() { _src } else { _src };
    stack.emit_icmp(to, reply);
}
