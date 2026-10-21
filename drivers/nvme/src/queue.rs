// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! NVMe submission/completion queue pair.
//!
//! The phase-tag handshake is the whole protocol: the controller flips the
//! phase bit of an entry when it publishes it, and the host flips its notion of
//! "current phase" on every wrap, so a completion is new exactly when its
//! stored phase bit equals the host's current phase. No command-id matching —
//! the queue is used strictly one command in flight at a time, which is why it
//! needs no slot table. Anything that would break that invariant holds a mutex
//! across the whole submit-and-wait.

#![allow(missing_docs)]

extern crate alloc;

use core::hint::spin_loop;
use core::time::Duration;

use driver_common::{DriverError, DriverResult, millis, ticks, timer_hz};

use crate::dma::DmaBuf;
use crate::spec;

/// Deadline for a single command completion and for readiness waits: generous,
/// but never infinite. A controller that stops answering must fail the command
/// with a diagnosis instead of hanging the caller (and the scheduler) forever.
pub const COMPLETION_TIMEOUT: Duration = Duration::from_secs(30);

/// A completed command's answer.
#[derive(Clone, Copy, Debug)]
pub struct Completion {
    /// Command-specific result (DW0).
    pub result: u32,
    /// Submission queue the command ran on.
    pub sq_id: u16,
    /// Submission queue head pointer: how many SQ entries the controller has
    /// consumed. A later creator of a new SQ must wait until this catches up.
    pub sq_head: u16,
    /// The command id, echoed by the controller.
    pub cid: u16,
    /// The 15-bit status field. Zero is success; bits above the status code are
    /// `DNR` (do-not-retry) and vendor-specific, and callers that log should log
    /// the whole field.
    pub status: u16,
}

impl Completion {
    /// True when the controller reported success.
    pub fn is_success(&self) -> bool {
        self.status == 0
    }
}

/// A submission-queue entry under construction: 64 zeroed bytes that command
/// builders fill field by field.
pub struct SqEntry {
    bytes: [u8; spec::SQ_ENTRY_SIZE],
}

impl SqEntry {
    /// A fresh zeroed entry. Zeroing matters: fields a command does not set
    /// must stay zero or the controller can act on garbage.
    #[must_use]
    pub fn new() -> Self {
        SqEntry {
            bytes: [0u8; spec::SQ_ENTRY_SIZE],
        }
    }

    /// Write a little-endian u32 at byte `offset` of the entry.
    #[inline]
    pub fn u32_at(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// Write a little-endian u16 at byte `offset` of the entry.
    #[inline]
    pub fn u16_at(&mut self, offset: usize, value: u16) {
        self.bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    /// Write a little-endian u64 at byte `offset` of the entry.
    #[inline]
    pub fn u64_at(&mut self, offset: usize, value: u64) {
        self.bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    /// The packed opcode/CID word (CDW0): opcode in bits 0..7, CID in 16..31.
    #[inline]
    pub fn cdw0(&mut self, opcode: u8, cid: u16) {
        self.u32_at(0x00, (opcode as u32) | ((cid as u32) << 16));
    }
}

impl Default for SqEntry {
    fn default() -> Self {
        Self::new()
    }
}

/// A command that can pack itself into a submission entry. Every admin and
/// NVM command used by this driver implements this, keeping the entry layout
/// in one place per command.
pub trait Command {
    /// Pack the command fields into `entry`.
    fn fill(&self, entry: &mut SqEntry);
}

/// Create an I/O completion queue (opcode 0x05).
pub struct CreateCqCommand {
    /// Physical address of the CQ memory.
    pub cq_addr: u64,
    /// Queue size in entries.
    pub depth: usize,
    /// Queue id.
    pub qid: usize,
}

impl Command for CreateCqCommand {
    fn fill(&self, entry: &mut SqEntry) {
        entry.cdw0(spec::ADMIN_CREATE_CQ, 0);
        // CDW10: QID bits 0..15, QSIZE (entries - 1) bits 16..31.
        entry.u32_at(0x28, (self.qid as u32) | (((self.depth as u32) - 1) << 16));
        // CDW11: PC (physically contiguous) bit 0, IEN (interrupts enabled)
        // bit 1 — 1 even in polling mode: it gates the controller's doorbell
        // interrupt generation, not whether completions land.
        entry.u32_at(0x2c, (1 << 0) | (1 << 1));
        entry.u64_at(0x18, self.cq_addr); // DPTR0
    }
}

/// Create an I/O submission queue (opcode 0x01).
pub struct CreateSqCommand {
    /// Physical address of the SQ memory.
    pub sq_addr: u64,
    /// Queue size in entries.
    pub depth: usize,
    /// Queue id.
    pub qid: usize,
    /// Completion queue this SQ feeds.
    pub cqid: usize,
}

impl Command for CreateSqCommand {
    fn fill(&self, entry: &mut SqEntry) {
        entry.cdw0(spec::ADMIN_CREATE_SQ, 0);
        // CDW10: QID bits 0..15, QSIZE (entries - 1) bits 16..31.
        entry.u32_at(0x28, (self.qid as u32) | (((self.depth as u32) - 1) << 16));
        // CDW11: PC bit 0, QPRIO bits 1..2 (0 = urgent), CQID bits 16..31.
        entry.u32_at(0x2c, (1 << 0) | ((self.cqid as u32) << 16));
        entry.u64_at(0x18, self.sq_addr); // DPTR0
    }
}

/// Identify structure (opcode 0x06).
pub struct IdentifyCommand {
    /// Physical address of the 4 KiB identify payload buffer.
    pub buffer: u64,
    /// CNS: which structure to identify (see spec::IDENT_CNS_*).
    pub cns: u8,
    /// Namespace id for namespace identifies; 0 for the controller itself.
    pub nsid: u32,
}

impl Command for IdentifyCommand {
    fn fill(&self, entry: &mut SqEntry) {
        entry.cdw0(spec::ADMIN_IDENTIFY, 0);
        entry.u32_at(0x04, self.nsid); // NSID
        entry.u64_at(0x18, self.buffer); // DPTR0
        // CDW10: CNS bits 0..7.
        entry.u32_at(0x28, self.cns as u32);
    }
}

/// Read or write data (opcode 0x02 / 0x01).
///
/// The transfer is always a page-aligned, physically contiguous [`DmaBuf`], so
/// PRP1 is the first page and the rest are covered by a single PRP list in
/// PRP2 (see `namespace::build_prps`). Metadata pointers stay zero: this
/// driver issues plain NVM commands with no protection information.
pub struct ReadWriteCommand {
    /// True = write, false = read.
    pub do_write: bool,
    /// Namespace id.
    pub nsid: u32,
    /// Starting LBA.
    pub start_lba: u64,
    /// Number of logical blocks transferred (the packed field is this - 1).
    pub num_lbas: usize,
    /// PRP1: base of the first data page.
    pub prp1: u64,
    /// PRP2: second data page base, or PRP-list page base.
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
        // CDW10/CDW11: SLBA, full 64-bit span.
        entry.u32_at(0x28, self.start_lba as u32);
        entry.u32_at(0x2c, (self.start_lba >> 32) as u32);
        // CDW12: NLB (blocks - 1) in bits 0..15. FUA/LR/PRINFO all zero.
        entry.u32_at(0x30, (self.num_lbars_rm1()) as u32);
    }
}

impl ReadWriteCommand {
    #[inline]
    fn num_lbars_rm1(&self) -> u16 {
        (self.num_lbas as u16).wrapping_sub(1)
    }
}

/// Flush cached writes to non-volatile media (opcode 0x00), optionally
/// committing a specific queue. Exactly the [`driver_common::BlockDevice::flush`]
/// backend.
pub struct FlushCommand {
    /// Namespace id to flush.
    pub nsid: u32,
}

impl Command for FlushCommand {
    fn fill(&self, entry: &mut SqEntry) {
        entry.cdw0(spec::NVM_FLUSH, 0);
        entry.u32_at(0x04, self.nsid);
    }
}

/// Read a little-endian u32 from `bytes` at `offset`.
#[inline]
fn le32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// Volatile 32-bit MMIO read from the physical-map window.
#[inline]
pub(crate) fn mmio_read32(virt: u64, offset: usize) -> u32 {
    unsafe { core::ptr::read_volatile((virt + offset as u64) as *const u32) }
}

/// Volatile 32-bit MMIO write to the physical-map window.
#[inline]
pub(crate) fn mmio_write32(virt: u64, offset: usize, value: u32) {
    unsafe { core::ptr::write_volatile((virt + offset as u64) as *mut u32, value) }
}

/// Volatile 64-bit MMIO read from the physical-map window (for CAP/ASQ/ACQ).
#[inline]
pub(crate) fn mmio_read64(virt: u64, offset: usize) -> u64 {
    unsafe { core::ptr::read_volatile((virt + offset as u64) as *const u64) }
}

/// Volatile 64-bit MMIO write to the physical-map window.
#[inline]
pub(crate) fn mmio_write64(virt: u64, offset: usize, value: u64) {
    unsafe { core::ptr::write_volatile((virt + offset as u64) as *mut u64, value) }
}

/// Monotonic-ms deadline `secs` seconds out, saturating. Uses `millis()`
/// (TSC-based when calibrated) rather than `ticks()` so the deadline keeps
/// advancing even if the CPU that owns the global tick is stalled in an
/// interrupt-masked region (e.g. spinning inside `next_completion` itself).
#[inline]
fn deadline_from(secs: u64) -> u64 {
    millis().saturating_add(secs.saturating_mul(1000))
}

/// One submission/completion queue pair, used strictly blocking: never more
/// than one command outstanding. Reused for the admin queue and for the single
/// poll-mode I/O queue; callers that can be concurrent (all `&self` users)
/// serialize the whole submit-and-wait window behind a mutex at a higher level,
/// because the one-in-flight invariant is what makes phase-tag polling
/// reclaim completions correctly.
pub struct Queue {
    /// Queue entries.
    depth: usize,
    /// Virtual address of BAR0 in the physical map.
    #[allow(dead_code)]
    regs: u64,
    /// Virtual address of the two doorbells of this queue id.
    doorbells: u64,
    /// Submission queue memory, physically contiguous and page aligned.
    sq: DmaBuf,
    /// Completion queue memory, physically contiguous and page aligned.
    cq: DmaBuf,
    /// SQ tail index, in entries.
    sq_tail: usize,
    /// CQ head index, in entries.
    cq_head: usize,
    /// Phase the host currently expects for new completions. Starts at 1: the
    /// controller writes its first entries with phase 1.
    cq_phase: u8,
}

impl Queue {
    /// Create a queue pair of `depth` entries with id `queue_id`. Both queue
    /// memories come out of the DMA page allocator: page aligned, physically
    /// contiguous and zeroed — physically contiguous because the controller is
    /// told exactly one base address, and zeroed because initial CQ entries
    /// must hold phase 0 (so they never look "new" to a host waiting for
    /// phase 1).
    pub fn new(
        regs: u64,
        doorbell_stride: usize,
        queue_id: usize,
        depth: usize,
    ) -> DriverResult<Self> {
        let depth = depth.max(2);
        let sq = DmaBuf::new(depth * spec::SQ_ENTRY_SIZE)?;
        let cq = DmaBuf::new(depth * spec::CQ_ENTRY_SIZE)?;

        // Doorbells live past the register block, two per queue id, spaced by
        // the controller's stride.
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

    /// Physical address of the submission queue.
    pub fn sq_addr(&self) -> u64 {
        self.sq.phys()
    }

    /// Physical address of the completion queue.
    pub fn cq_addr(&self) -> u64 {
        self.cq.phys()
    }

    /// Queue depth in entries.
    pub fn depth(&self) -> usize {
        self.depth
    }

    /// Copy a packed command into the SQ at the tail, advance the tail modulo
    /// depth, and ring the SQ tail doorbell — in that order; the doorbell is
    /// what tells the controller the entry exists.
    ///
    /// Returns the CQ head and phase at submission time, so the caller can
    /// poll for the completion without holding the queue mutex.
    pub fn submit_cmd(&mut self, command: &impl Command) -> DriverResult<(usize, u8)> {
        let mut entry = SqEntry::new();
        command.fill(&mut entry);

        let tail_off = self.sq_tail * spec::SQ_ENTRY_SIZE;
        // SAFETY: the SQ DmaBuf holds `depth * SQ_ENTRY_SIZE` bytes and tail
        // is always in `[0, depth)`, so the 64-byte copy stays inside it.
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
        Ok((self.cq_head, self.cq_phase))
    }

    /// Poll the CQ phase at `cq_head` without holding the queue mutex.
    /// Returns `Ok(true)` when a new completion is available, `Err(Timeout)`
    /// if the deadline passes first. The caller is responsible for ensuring
    /// no other task submits to this queue while polling (the one-in-flight
    /// invariant).
    pub fn poll_completion(&self, cq_head: usize, cq_phase: u8) -> DriverResult<()> {
        let deadline = deadline_from(COMPLETION_TIMEOUT.as_secs());

        loop {
            // SAFETY: head is in [0, depth) and the CQ DmaBuf holds
            // `depth * CQ_ENTRY_SIZE` bytes.
            let dw3_bytes: &[u8; 4] = unsafe {
                &*(
                    self.cq.as_slice()
                        .as_ptr()
                        .add(cq_head * spec::CQ_ENTRY_SIZE + spec::CQE_DW3_OFF)
                        as *const [u8; 4]
                )
            };
            let dw3 = u32::from_le_bytes(*dw3_bytes);

            if spec::cqe_phase(dw3) == cq_phase {
                return Ok(());
            }

            if millis() >= deadline {
                return Err(DriverError::Timeout);
            }
            spin_loop();
        }
    }

    /// Take the completion at `cq_head`, advance the head, and ring the CQ
    /// head doorbell. Must be called with the queue mutex held. `cq_head`
    /// must match `self.cq_head` (another task must not have consumed the
    /// completion in the meantime).
    pub fn take_completion(&mut self, cq_head: usize) -> DriverResult<Completion> {
        if self.cq_head != cq_head {
            return Err(DriverError::IoError);
        }

        let head_off = cq_head * spec::CQ_ENTRY_SIZE;
        let slice = self.cq.as_slice();
        let dw3_bytes: &[u8; 4] = unsafe {
            &*(
                slice
                    .as_ptr()
                    .add(head_off + spec::CQE_DW3_OFF)
                    as *const [u8; 4]
            )
        };
        let dw3 = u32::from_le_bytes(*dw3_bytes);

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
        Ok(completion)
    }

    /// Wait for the next completion in phase order, take it, advance the head,
    /// and ring the CQ head doorbell. Fails with [`DriverError::Timeout`] if
    /// the controller stays silent past [`COMPLETION_TIMEOUT`].
    ///
    /// The queue mutex must be held for the entire call. Used by the admin
    /// queue during single-threaded bring-up.
    pub fn next_completion(&mut self) -> DriverResult<Completion> {
        let deadline = deadline_from(COMPLETION_TIMEOUT.as_secs());

        // The phase tag in DW3 is the only field whose value is meaningful
        // before the controller finished publishing the entry, so only it may
        // be polled. The rest is read after the tag proves the entry is new.
        loop {
            // SAFETY: head is in [0, depth) and the CQ DmaBuf holds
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
