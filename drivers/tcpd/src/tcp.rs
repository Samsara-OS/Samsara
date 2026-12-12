// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! tcp: handshake, sequenced transfer, acking, retransmission and close.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::ip;
use crate::{Addr, Ipv4Addr};

pub const FIN: u8 = 0x01;
pub const SYN: u8 = 0x02;
pub const RST: u8 = 0x04;
pub const PSH: u8 = 0x08;
pub const ACK: u8 = 0x10;

const RECV_WINDOW: u32 = 65535;
const MAX_OOO: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Closed,
    SynSent,
    SynReceived,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    Closing,
    LastAck,
    TimeWait,
}

/// one parsed tcp segment, with its payload owned.
pub struct Segment {
    pub src: Ipv4Addr,
    pub dst: Ipv4Addr,
    pub sport: u16,
    pub dport: u16,
    pub seq: u32,
    pub ack: u32,
    pub window: u16,
    pub syn: bool,
    pub ack_flag: bool,
    pub fin: bool,
    pub rst: bool,
    pub psh: bool,
    pub payload: Vec<u8>,
}

impl Segment {
    pub fn parse(src: Ipv4Addr, dst: Ipv4Addr, data: &[u8]) -> Option<Segment> {
        if data.len() < 20 {
            return None;
        }
        let off = ((data[12] >> 4) as usize) * 4;
        if off < 20 || off > data.len() {
            return None;
        }
        if ip::tcp_checksum(src, dst, data) != 0 {
            return None;
        }
        let flags = data[13];
        Some(Segment {
            src,
            dst,
            sport: u16::from_be_bytes([data[0], data[1]]),
            dport: u16::from_be_bytes([data[2], data[3]]),
            seq: u32::from_be_bytes([data[4], data[5], data[6], data[7]]),
            ack: u32::from_be_bytes([data[8], data[9], data[10], data[11]]),
            window: u16::from_be_bytes([data[14], data[15]]),
            syn: flags & SYN != 0,
            ack_flag: flags & ACK != 0,
            fin: flags & FIN != 0,
            rst: flags & RST != 0,
            psh: flags & PSH != 0,
            payload: data[off..].to_vec(),
        })
    }

    fn seq_len(&self) -> u32 {
        self.payload.len() as u32 + u32::from(self.syn) + u32::from(self.fin)
    }
}

pub struct TcpConn {
    pub state: State,
    snd_una: u32,
    snd_nxt: u32,
    snd_wnd: u16,
    iss: u32,
    rcv_nxt: u32,
    peer_mss: u16,
    /// bytes from `snd_una` onward: sent-but-unacked first, then queued.
    sendq: VecDeque<u8>,
    pub recvq: VecDeque<u8>,
    ooo: Vec<(u32, Vec<u8>)>,
    fin_sent: bool,
    fin_acked: bool,
    fin_pending: bool,
    pub peer_fin: bool,
    pub recv_shut: bool,
    last_ack: u64,
    rto: u64,
    retries: u8,
    pending_ack: bool,
    pub dead: bool,
    last_activity: u64,
}

impl TcpConn {
    pub fn new() -> Self {
        TcpConn {
            state: State::Closed,
            snd_una: 0,
            snd_nxt: 0,
            snd_wnd: RECV_WINDOW as u16,
            iss: 0,
            rcv_nxt: 0,
            peer_mss: 536,
            sendq: VecDeque::new(),
            recvq: VecDeque::new(),
            ooo: Vec::new(),
            fin_sent: false,
            fin_acked: false,
            fin_pending: false,
            peer_fin: false,
            recv_shut: false,
            last_ack: 0,
            rto: 1,
            retries: 0,
            pending_ack: false,
            dead: false,
            last_activity: 0,
        }
    }

    pub fn established(&self) -> bool {
        matches!(
            self.state,
            State::Established
                | State::FinWait1
                | State::FinWait2
                | State::CloseWait
                | State::Closing
                | State::LastAck
        )
    }

    pub fn send_buffered(&self) -> usize {
        self.sendq.len()
    }

    pub fn push_send(&mut self, data: &[u8]) {
        self.sendq.extend(data.iter().copied());
    }

    fn window_adv(&self) -> u16 {
        let used = self.recvq.len().min(RECV_WINDOW as usize);
        (RECV_WINDOW as usize - used) as u16
    }
}

fn after(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

fn before(a: u32, b: u32) -> bool {
    (b.wrapping_sub(a) as i32) > 0
}

fn base_rto() -> u64 {
    (driver_common::timer_hz().max(1) / 4).max(1)
}

/// emit one segment, filling in the checksum.
fn emit(
    local_ip: Ipv4Addr,
    peer_ip: Ipv4Addr,
    sport: u16,
    dport: u16,
    seq: u32,
    ack: u32,
    window: u16,
    flags: u8,
    options: &[u8],
    payload: &[u8],
    out: &mut Vec<(Ipv4Addr, u8, Vec<u8>)>,
) {
    let off = ((20 + options.len() + 3) / 4) as u8;
    let total = off as usize * 4 + payload.len();
    let mut seg = Vec::with_capacity(total);
    seg.extend_from_slice(&sport.to_be_bytes());
    seg.extend_from_slice(&dport.to_be_bytes());
    seg.extend_from_slice(&seq.to_be_bytes());
    seg.extend_from_slice(&ack.to_be_bytes());
    seg.push(off << 4);
    seg.push(flags);
    seg.extend_from_slice(&window.to_be_bytes());
    seg.extend_from_slice(&[0, 0, 0, 0]); // checksum, urgent
    seg.extend_from_slice(options);
    while seg.len() < (off as usize) * 4 {
        seg.push(0);
    }
    seg.extend_from_slice(payload);
    let csum = ip::tcp_checksum(local_ip, peer_ip, &seg);
    seg[16..18].copy_from_slice(&csum.to_be_bytes());
    out.push((peer_ip, 6, seg));
}

fn mss_option(mss: u16) -> [u8; 4] {
    [2, 4, (mss >> 8) as u8, (mss & 0xff) as u8]
}

/// begin an active open. caller has already picked the local port.
pub fn start_connect(
    conn: &mut TcpConn,
    local: Addr,
    peer: Addr,
    iss: u32,
    local_ip: Ipv4Addr,
    _mac: [u8; 6],
    mtu: u16,
    out: &mut Vec<(Ipv4Addr, u8, Vec<u8>)>,
) {
    conn.iss = iss;
    conn.snd_una = iss;
    conn.snd_nxt = iss.wrapping_add(1);
    conn.rcv_nxt = 0;
    conn.snd_wnd = RECV_WINDOW as u16;
    conn.peer_mss = (mtu.saturating_sub(40)).max(536);
    conn.state = State::SynSent;
    conn.last_ack = driver_common::ticks();
    conn.rto = base_rto();
    conn.retries = 0;
    let opt = mss_option((mtu.saturating_sub(40)).max(536));
    emit(
        if local.ip.is_unspecified() { local_ip } else { local.ip },
        peer.ip,
        local.port,
        peer.port,
        iss,
        0,
        RECV_WINDOW as u16,
        SYN,
        &opt,
        &[],
        out,
    );
}

/// answer an incoming SYN on a listening socket.
pub fn accept_syn(
    conn: &mut TcpConn,
    seg: &Segment,
    iss: u32,
    local_ip: Ipv4Addr,
    iface_ip: Ipv4Addr,
    _mac: [u8; 6],
    mtu: u16,
    out: &mut Vec<(Ipv4Addr, u8, Vec<u8>)>,
) {
    conn.iss = iss;
    conn.snd_una = iss;
    conn.snd_nxt = iss.wrapping_add(1);
    conn.rcv_nxt = seg.seq.wrapping_add(1);
    conn.snd_wnd = seg.window.max(1);
    conn.peer_mss = (mtu.saturating_sub(40)).max(536);
    conn.state = State::SynReceived;
    conn.last_ack = driver_common::ticks();
    conn.rto = base_rto();
    conn.retries = 0;
    let src_ip = if local_ip.is_unspecified() { iface_ip } else { local_ip };
    let opt = mss_option((mtu.saturating_sub(40)).max(536));
    emit(
        src_ip,
        seg.src,
        seg.dport,
        seg.sport,
        iss,
        conn.rcv_nxt,
        RECV_WINDOW as u16,
        SYN | ACK,
        &opt,
        &[],
        out,
    );
}

/// send as much queued data as the peer's window allows, then a pending FIN.
pub fn flush_send(
    conn: &mut TcpConn,
    local: Addr,
    peer: Addr,
    iface_ip: Ipv4Addr,
    _mac: [u8; 6],
    _mtu: u16,
    out: &mut Vec<(Ipv4Addr, u8, Vec<u8>)>,
) {
    if !conn.established() && conn.state != State::CloseWait && conn.state != State::LastAck {
        return;
    }
    let src_ip = if local.ip.is_unspecified() { iface_ip } else { local.ip };
    loop {
        let in_flight = conn.snd_nxt.wrapping_sub(conn.snd_una) as usize;
        let queued = conn.sendq.len();
        if in_flight >= queued {
            break;
        }
        let flight_left = (conn.snd_wnd as usize).saturating_sub(in_flight);
        if flight_left == 0 {
            break;
        }
        let n = (queued - in_flight)
            .min(flight_left)
            .min(conn.peer_mss as usize);
        if n == 0 {
            break;
        }
        let payload: Vec<u8> = conn
            .sendq
            .iter()
            .skip(in_flight)
            .take(n)
            .copied()
            .collect();
        let seq = conn.snd_nxt;
        emit(
            src_ip,
            peer.ip,
            local.port,
            peer.port,
            seq,
            conn.rcv_nxt,
            conn.window_adv(),
            ACK | PSH,
            &[],
            &payload,
            out,
        );
        conn.snd_nxt = conn.snd_nxt.wrapping_add(n as u32);
    }
    // a FIN goes out only when everything ahead of it has been sent.
    if conn.fin_pending && !conn.fin_sent && conn.snd_nxt == conn.snd_una.wrapping_add(conn.sendq.len() as u32) {
        let seq = conn.snd_nxt;
        emit(
            src_ip,
            peer.ip,
            local.port,
            peer.port,
            seq,
            conn.rcv_nxt,
            conn.window_adv(),
            ACK | FIN,
            &[],
            &[],
            out,
        );
        conn.snd_nxt = conn.snd_nxt.wrapping_add(1);
        conn.fin_sent = true;
        conn.fin_pending = false;
        match conn.state {
            State::Established | State::SynReceived => conn.state = State::FinWait1,
            State::CloseWait => conn.state = State::LastAck,
            _ => {}
        }
    }
}

pub fn start_close(
    conn: &mut TcpConn,
    local: Addr,
    peer: Addr,
    iface_ip: Ipv4Addr,
    mac: [u8; 6],
    mtu: u16,
    out: &mut Vec<(Ipv4Addr, u8, Vec<u8>)>,
) {
    if matches!(
        conn.state,
        State::FinWait1 | State::FinWait2 | State::Closing | State::LastAck | State::TimeWait
    ) {
        return;
    }
    if !conn.established() && conn.state != State::SynReceived {
        return;
    }
    conn.fin_pending = true;
    flush_send(conn, local, peer, iface_ip, mac, mtu, out);
    if !conn.fin_sent {
        // data still in flight; the fin follows when it is acknowledged
        conn.fin_pending = true;
    }
}

pub fn send_reset(
    seg: &Segment,
    iface_ip: Ipv4Addr,
    _mac: [u8; 6],
    _mtu: u16,
    out: &mut Vec<(Ipv4Addr, u8, Vec<u8>)>,
) {
    // a reset answering a segment with an ack carries none of its own.
    let flags = if seg.ack_flag { RST } else { RST | ACK };
    let ack = seg.seq.wrapping_add(seg.seq_len());
    emit(
        iface_ip,
        seg.src,
        seg.dport,
        seg.sport,
        seg.ack,
        ack,
        0,
        flags,
        &[],
        &[],
        out,
    );
}

fn deliver(conn: &mut TcpConn, payload: &[u8]) {
    conn.recvq.extend(payload.iter().copied());
}

pub fn on_segment(
    conn: &mut TcpConn,
    seg: &Segment,
    local_ip: Ipv4Addr,
    iface_ip: Ipv4Addr,
    mac: [u8; 6],
    mtu: u16,
    out: &mut Vec<(Ipv4Addr, u8, Vec<u8>)>,
) {
    let src_ip = if local_ip.is_unspecified() { iface_ip } else { local_ip };
    conn.last_activity = driver_common::ticks();

    if conn.state == State::SynSent {
        if seg.rst && seg.ack_flag && seg.ack == conn.iss.wrapping_add(1) {
            conn.state = State::Closed;
            conn.dead = true;
            return;
        }
        if seg.syn && seg.ack_flag && seg.ack == conn.iss.wrapping_add(1) {
            conn.snd_una = seg.ack;
            conn.snd_nxt = seg.ack;
            conn.rcv_nxt = seg.seq.wrapping_add(1);
            conn.snd_wnd = seg.window.max(1);
            conn.state = State::Established;
            conn.last_ack = driver_common::ticks();
            conn.rto = base_rto();
            conn.retries = 0;
            let peer = Addr::new(seg.src, seg.sport);
            let local = Addr::new(src_ip, seg.dport);
            emit(
                src_ip,
                peer.ip,
                local.port,
                peer.port,
                conn.snd_nxt,
                conn.rcv_nxt,
                conn.window_adv(),
                ACK,
                &[],
                &[],
                out,
            );
        }
        return;
    }

    if conn.state == State::SynReceived {
        if seg.rst {
            conn.state = State::Closed;
            conn.dead = true;
            return;
        }
        if seg.ack_flag && seg.ack == conn.iss.wrapping_add(1) {
            conn.snd_una = seg.ack;
            conn.snd_nxt = seg.ack;
            conn.snd_wnd = seg.window.max(1);
            conn.state = State::Established;
            conn.last_ack = driver_common::ticks();
            conn.rto = base_rto();
            conn.retries = 0;
            if !seg.payload.is_empty() && seg.seq == conn.rcv_nxt {
                deliver(conn, &seg.payload);
                conn.rcv_nxt = conn.rcv_nxt.wrapping_add(seg.payload.len() as u32);
            }
        }
        return;
    }

    if seg.rst {
        conn.state = State::Closed;
        conn.peer_fin = true;
        conn.rto = base_rto();
        return;
    }

    if !seg.ack_flag {
        return;
    }

    // an ack beyond anything sent is a protocol error; answer with the truth.
    if after(seg.ack, conn.snd_nxt) {
        emit(
            src_ip,
            seg.src,
            seg.dport,
            seg.sport,
            conn.snd_nxt,
            conn.rcv_nxt,
            conn.window_adv(),
            ACK,
            &[],
            &[],
            out,
        );
        return;
    }

    // ack our own data.
    let acked = seg.ack.wrapping_sub(conn.snd_una);
    if acked > 0 {
        let drain = (acked as usize).min(conn.sendq.len());
        conn.sendq.drain(..drain);
        let extra = acked as usize - drain;
        if conn.fin_sent && extra >= 1 {
            conn.fin_acked = true;
        }
        conn.snd_una = seg.ack;
        if conn.snd_nxt.wrapping_sub(conn.snd_una) == 0 {
            conn.last_ack = driver_common::ticks();
        }
        conn.rto = base_rto();
        conn.retries = 0;
    }
    conn.snd_wnd = seg.window.max(1);

    // peer data.
    if !seg.payload.is_empty() && !conn.recv_shut {
        // Data proves the peer is alive. Restart the retransmit/idle timer so
        // a long download is not eventually closed as a dead connection.
        conn.last_ack = driver_common::ticks();
        conn.retries = 0;
        conn.rto = base_rto();
        let len = seg.payload.len() as u32;
        if seg.seq == conn.rcv_nxt {
            deliver(conn, &seg.payload);
            conn.rcv_nxt = conn.rcv_nxt.wrapping_add(len);
            conn.pending_ack = true;
        } else if after(seg.seq, conn.rcv_nxt) {
            if conn.ooo.len() < MAX_OOO {
                conn.ooo.push((seg.seq, seg.payload.clone()));
            }
            conn.pending_ack = true;
        } else if before(seg.seq, conn.rcv_nxt) {
            // trim the part already delivered.
            let skip = conn.rcv_nxt.wrapping_sub(seg.seq) as usize;
            if skip < seg.payload.len() {
                deliver(conn, &seg.payload[skip..]);
                conn.rcv_nxt = conn.rcv_nxt
                    .wrapping_add((seg.payload.len() - skip) as u32);
                conn.pending_ack = true;
            }
        }
        // drain anything that has become contiguous.
        loop {
            let Some(pos) = conn
                .ooo
                .iter()
                .position(|(seq, _)| *seq == conn.rcv_nxt)
            else {
                break;
            };
            let (_, data) = conn.ooo.remove(pos);
            conn.recvq.extend(data.iter().copied());
            conn.rcv_nxt = conn.rcv_nxt.wrapping_add(data.len() as u32);
        }
    }

    // fin takes the sequence number after the payload.
    let fin_at = seg.seq.wrapping_add(seg.payload.len() as u32);
    if seg.fin && !conn.peer_fin && fin_at == conn.rcv_nxt {
        conn.peer_fin = true;
        conn.rcv_nxt = conn.rcv_nxt.wrapping_add(1);
        conn.pending_ack = true;
        conn.state = match conn.state {
            State::Established => State::CloseWait,
            State::FinWait1 => {
                if conn.fin_acked {
                    State::TimeWait
                } else {
                    State::Closing
                }
            }
            State::FinWait2 => State::TimeWait,
            other => other,
        };
    }

    // state transitions driven by our own fin being acknowledged.
    if conn.fin_acked {
        conn.state = match conn.state {
            State::FinWait1 => {
                if conn.peer_fin {
                    State::TimeWait
                } else {
                    State::FinWait2
                }
            }
            State::Closing => State::TimeWait,
            State::LastAck => State::Closed,
            other => other,
        };
    }

    // keep sending while the window allows.
    let peer = Addr::new(seg.src, seg.sport);
    let local = Addr::new(src_ip, seg.dport);
    flush_send(conn, local, peer, iface_ip, mac, mtu, out);

    if conn.pending_ack {
        conn.pending_ack = false;
        emit(
            src_ip,
            seg.src,
            seg.dport,
            seg.sport,
            conn.snd_nxt,
            conn.rcv_nxt,
            conn.window_adv(),
            ACK,
            &[],
            &[],
            out,
        );
    }
}

/// retransmit timers and time-wait expiry.
pub fn tick(
    conn: &mut TcpConn,
    now: u64,
    local: Addr,
    peer: Addr,
    iface_ip: Ipv4Addr,
    mac: [u8; 6],
    mtu: u16,
    out: &mut Vec<(Ipv4Addr, u8, Vec<u8>)>,
) {
    if conn.state == State::Closed {
        return;
    }
    if conn.state == State::TimeWait {
        if now.saturating_sub(conn.last_activity) > base_rto() * 2 {
            conn.dead = true;
        }
        return;
    }
    // Nothing in flight means there is nothing to retransmit. In particular an
    // established download waiting for the next segment must not be driven to
    // Closed by the idle timer; only outstanding data (or a pending FIN) uses
    // this timer.
    let in_flight = conn.snd_nxt.wrapping_sub(conn.snd_una);
    if conn.established() && in_flight == 0 && !(conn.fin_sent && !conn.fin_acked) {
        return;
    }
    if now.saturating_sub(conn.last_ack) < conn.rto {
        return;
    }
    // a peer that vanishes must not hold the entry forever.
    if conn.retries >= 8 {
        conn.state = State::Closed;
        conn.peer_fin = true;
        conn.dead = false;
        return;
    }
    conn.retries += 1;
    conn.last_ack = now;
    conn.rto = (conn.rto * 2).min(base_rto() * 32);

    let src_ip = if local.ip.is_unspecified() { iface_ip } else { local.ip };
    match conn.state {
        State::SynSent => {
            let opt = mss_option((mtu.saturating_sub(40)).max(536));
            emit(
                src_ip,
                peer.ip,
                local.port,
                peer.port,
                conn.iss,
                0,
                RECV_WINDOW as u16,
                SYN,
                &opt,
                &[],
                out,
            );
        }
        State::SynReceived => {
            let opt = mss_option((mtu.saturating_sub(40)).max(536));
            emit(
                src_ip,
                peer.ip,
                local.port,
                peer.port,
                conn.iss,
                conn.rcv_nxt,
                RECV_WINDOW as u16,
                SYN | ACK,
                &opt,
                &[],
                out,
            );
        }
        _ => {
            // go back n from the oldest unacknowledged byte.
            let in_flight = conn.snd_nxt.wrapping_sub(conn.snd_una) as usize;
            if in_flight > 0 {
                let mut sent = 0usize;
                while sent < in_flight {
                    let n = (in_flight - sent).min(conn.peer_mss as usize);
                    let payload: Vec<u8> = conn
                        .sendq
                        .iter()
                        .skip(sent)
                        .take(n)
                        .copied()
                        .collect();
                    emit(
                        src_ip,
                        peer.ip,
                        local.port,
                        peer.port,
                        conn.snd_una.wrapping_add(sent as u32),
                        conn.rcv_nxt,
                        conn.window_adv(),
                        ACK | PSH,
                        &[],
                        &payload,
                        out,
                    );
                    sent += n;
                }
            } else if conn.fin_sent && !conn.fin_acked {
                emit(
                    src_ip,
                    peer.ip,
                    local.port,
                    peer.port,
                    conn.snd_nxt.wrapping_sub(1),
                    conn.rcv_nxt,
                    conn.window_adv(),
                    ACK | FIN,
                    &[],
                    &[],
                    out,
                );
            }
        }
    }
    let _ = mac;
}
