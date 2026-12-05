// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! nvme submission/completion queue pair.

#![allow(missing_docs)]

extern crate alloc;

use core::hint::spin_loop;
use core::time::Duration;

use driver_common::{DriverError, DriverResult, millis, timer_hz};

use crate::dma::DmaBuf;
use crate::spec;

pub const COMPLETION_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug)]
pub struct Completion {
    pub result: u32,
    pub sq_id: u16,
    /// sq head pointer: how many sq entries the controller has consumed.
    pub sq_head: u16,
    pub cid: u16,
    pub status: u16,
}

impl Completion {
    pub fn is_success(&self) -> bool {
        self.status == 0
    }
}

pub struct SqEntry {
    bytes: [u8; spec::SQ_ENTRY_SIZE],
}

impl SqEntry {
    /// fresh zeroed entry; zeroing matters, unset fields must stay zero.
    #[must_use]
    pub fn new() -> Self {
        SqEntry {
            bytes: [0u8; spec::SQ_ENTRY_SIZE],
        }
    }

    #[inline]
    pub fn u32_at(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[inline]
    pub fn u16_at(&mut self, offset: usize, value: u16) {
        self.bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    #[inline]
    pub fn u64_at(&mut self, offset: usize, value: u64) {
        self.bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    #[inline]
    pub fn cdw0(&mut self, opcode: u8, cid: u16) {
        self.u32_at(0, (opcode as u32) | ((cid as u32) << 16));
    }
}

impl Default for SqEntry {
    fn default() -> Self {
        Self::new()
    }
}

pub trait Command {
    fn fill(&self, entry: &mut SqEntry);
}

pub struct CreateCqCommand {
    pub cq_addr: u64,
    pub depth: usize,
    pub qid: usize,
}

impl Command for CreateCqCommand {
    fn fill(&self, entry: &mut SqEntry) {
        entry.cdw0(spec::ADMIN_CREATE_CQ, 0);
        // cdw10: qid bits 0..15, qsize (entries - 1) bits 16..31.
        entry.u32_at(0x28, (self.qid as u32) | (((self.depth as u32) - 1) << 16));
        // cdw11: pc (physically contiguous) bit 0, ien bit 1.
        entry.u32_at(0x2c, (1 << 0) | (1 << 1));
        entry.u64_at(0x18, self.cq_addr); // DPTR0
    }
}

pub struct CreateSqCommand {
    pub sq_addr: u64,
    pub depth: usize,
    pub qid: usize,
    pub cqid: usize,
}

impl Command for CreateSqCommand {
    fn fill(&self, entry: &mut SqEntry) {
        entry.cdw0(spec::ADMIN_CREATE_SQ, 0);
        // cdw10: qid bits 0..15, qsize (entries - 1) bits 16..31.
        entry.u32_at(0x28, (self.qid as u32) | (((self.depth as u32) - 1) << 16));
        // cdw11: pc bit 0, qprio bits 1..2 (0 = urgent), cqid bits 16..31.
        entry.u32_at(0x2c, (1 << 0) | ((self.cqid as u32) << 16));
        entry.u64_at(0x18, self.sq_addr); // DPTR0
    }
}

pub struct IdentifyCommand {
    pub buffer: u64,
    pub cns: u8,
    pub nsid: u32,
}

impl Command for IdentifyCommand {
    fn fill(&self, entry: &mut SqEntry) {
        entry.cdw0(spec::ADMIN_IDENTIFY, 0);
        entry.u32_at(0x04, self.nsid); // NSID
        entry.u64_at(0x18, self.buffer); // DPTR0
        // cdw10: cns bits 0..7.
        entry.u32_at(0x28, self.cns as u32);
    }
}

pub struct ReadWriteCommand {
    pub do_write: bool,
    pub nsid: u32,
    pub start_lba: u64,
    pub num_lbas: usize,
    pub prp1: u64,
    pub prp2: u64,
}

impl Command for ReadWriteCommand {
    fn fill(&self, entry: &mut SqEntry) {
        let opc = if self.do_write {
            spec::NVM_WRITE
        } else {
            spec::NVM_READ
        };
        entry.cdw0(opc, 0);
        entry.u32_at(0x04, self.nsid); // NSID
        entry.u64_at(0x18, self.prp1); // DPTR0
        entry.u64_at(0x20, self.prp2); // DPTR1
        // cdw10/cdw11: slba, full 64-bit span.
        entry.u32_at(0x28, self.start_lba as u32);
        entry.u32_at(0x2c, (self.start_lba >> 32) as u32);
        // cdw12: nlb (blocks - 1) in bits 0..15; fua/lr/prinfo all zero.
        entry.u32_at(0x30, (self.num_lbas as u16).wrapping_sub(1) as u32);
    }
}

/// flush cached writes to media (opcode 0x00).
pub struct FlushCommand {
    pub nsid: u32,
}

impl Command for FlushCommand {
    fn fill(&self, entry: &mut SqEntry) {
        entry.cdw0(spec::NVM_FLUSH, 0);
        entry.u32_at(0x04, self.nsid);
    }
}

#[inline]
fn le32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// volatile 32-bit mmio read from the physmap window.
#[inline]
pub(crate) fn mmio_read32(virt: u64, offset: usize) -> u32 {
    unsafe { core::ptr::read_volatile((virt + offset as u64) as *const u32) }
}

/// volatile 32-bit mmio write to the physmap window.
#[inline]
pub(crate) fn mmio_write32(virt: u64, offset: usize, value: u32) {
    unsafe { core::ptr::write_volatile((virt + offset as u64) as *mut u32, value) }
}

/// volatile 64-bit mmio read (cap/asq/acq).
#[inline]
pub(crate) fn mmio_read64(virt: u64, offset: usize) -> u64 {
    unsafe { core::ptr::read_volatile((virt + offset as u64) as *const u64) }
}

/// volatile 64-bit mmio write to the physmap window.
#[inline]
pub(crate) fn mmio_write64(virt: u64, offset: usize, value: u64) {
    unsafe { core::ptr::write_volatile((virt + offset as u64) as *mut u64, value) }
}

#[inline]
fn deadline_from(secs: u64) -> u64 {
    millis().saturating_add(secs.saturating_mul(1000))
}

/// one sq/cq pair, strictly blocking: one outstanding command at a time.
pub struct Queue {
    depth: usize,
    #[allow(dead_code)]
    regs: u64,
    doorbells: u64,
    sq: DmaBuf,
    cq: DmaBuf,
    sq_tail: usize,
    cq_head: usize,
    cq_phase: u8,
}

impl Queue {
    pub fn new(
        regs: u64,
        doorbell_stride: usize,
        queue_id: usize,
        depth: usize,
    ) -> DriverResult<Self> {
        let depth = depth.max(2);
        let sq = DmaBuf::new(depth * spec::SQ_ENTRY_SIZE)?;
        let cq = DmaBuf::new(depth * spec::CQ_ENTRY_SIZE)?;

        // doorbells live past the register block, two per queue id, spaced
        // by the controller's stride.
        let doorbells = regs + (spec::DOORBELL_OFFSET + queue_id * 2 * doorbell_stride) as u64;

        Ok(Queue {
            depth,
            regs,
            doorbells,
            sq,
            cq,
            sq_tail: 0,
            cq_head: 0,
            cq_phase: 1,
        })
    }

    pub fn sq_addr(&self) -> u64 {
        self.sq.phys()
    }

    pub fn cq_addr(&self) -> u64 {
        self.cq.phys()
    }

    pub fn depth(&self) -> usize {
        self.depth
    }

    pub fn submit_cmd(&mut self, command: &impl Command) -> DriverResult<()> {
        let mut entry = SqEntry::new();
        command.fill(&mut entry);

        let tail_off = self.sq_tail * spec::SQ_ENTRY_SIZE;
        // safety: the sq dmabuf holds `depth * SQ_ENTRY_SIZE` bytes and tail
        // is always in [0, depth), so the 64-byte copy stays inside it.
        unsafe {
            core::ptr::copy_nonoverlapping(
                entry.bytes.as_ptr(),
                self.sq.as_mut_slice().as_mut_ptr().add(tail_off),
                spec::SQ_ENTRY_SIZE,
            );
        }

        self.sq_tail += 1;
        self.sq_tail %= self.depth;
        mmio_write32(self.doorbells, spec::SQ_TAIL_DOORBELL, self.sq_tail as u32);
        Ok(())
    }

    pub fn next_completion(&mut self) -> DriverResult<Completion> {
        let deadline = deadline_from(COMPLETION_TIMEOUT.as_secs());

        // only the phase tag in dw3 is meaningful until the entry is ours.
        loop {
            // safety: head is in [0, depth) and the cq dmabuf holds
            // `depth * CQ_ENTRY_SIZE` bytes.
            let dw3_bytes: &[u8; 4] = unsafe {
                &*(
                    self.cq.as_slice()
                        .as_ptr()
                        .add(self.cq_head * spec::CQ_ENTRY_SIZE + spec::CQE_DW3_OFF)
                        as *const [u8; 4]
                )
            };
            let dw3 = u32::from_le_bytes(*dw3_bytes);

            if spec::cqe_phase(dw3) == self.cq_phase {
                let head_off = self.cq_head * spec::CQ_ENTRY_SIZE;
                let slice = self.cq.as_slice();
                let completion = Completion {
                    result: le32(slice, head_off + spec::CQE_RESULT_OFF),
                    sq_id: spec::cqe_sqid(le32(slice, head_off + spec::CQE_DW2_OFF)),
                    sq_head: spec::cqe_sqhead(le32(slice, head_off + spec::CQE_DW2_OFF)),
                    cid: spec::cqe_cid(dw3),
                    status: spec::cqe_status(dw3),
                };

                self.cq_head += 1;
                if self.cq_head == self.depth {
                    self.cq_head = 0;
                    self.cq_phase ^= 1;
                }

                mmio_write32(self.doorbells, spec::CQ_HEAD_DOORBELL, self.cq_head as u32);
                return Ok(completion);
            }

            if millis() >= deadline {
                return Err(DriverError::Timeout);
            }
            spin_loop();
        }
    }
}
