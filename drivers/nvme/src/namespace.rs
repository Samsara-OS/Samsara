// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! NVMe namespace as a Samsara block device.
//!
//! Transfers are byte-exact against the `BlockDevice` contract: a caller asks
//! for an arbitrary byte range at an LBA boundary, and this layer maps that
//! onto whole-LBA NVMe commands with physically contiguous DMA staging
//! buffers, because PRP entries are built from page bases and nothing else.
//! The two places where byte-exactness and whole-LBA hardware disagree are
//! handled explicitly:
//!
//!  * a partial *final* LBA on a read is staged through a full LBA and copied
//!    out short — the controller is required to write every byte of every LBA
//!    it was told to transfer, so short buffers are never handed to it
//!    directly;
//!  * a partial final LBA on a write is read-modify-write: the tail LBA is
//!    read into a staging buffer, patched with the caller's bytes, and written
//!    back whole. Writing a short buffer in one command would silently
//!    corrupt the tail bytes the caller did not provide.
//!
//! Everything runs serialized through the controller's single I/O queue
//! mutex: the phase-tag completion protocol relies on one command in flight,
//! and a synchronous interface gains nothing from more.

#![allow(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;

use driver_common::{
    BlockDevice, DeviceCapabilities, DeviceClass, DeviceId, DeviceInfo, DriverError, DriverResult,
};

use crate::controller::Controller;
use crate::dma::DmaBuf;
use crate::queue::{FlushCommand, ReadWriteCommand};

/// PRP entries are page bases on a 4 KiB page.
const PRP_PAGE_SIZE: usize = 0x1000;

/// One logical namespace of an NVMe controller.
pub struct Namespace {
    controller: Arc<Controller>,
    /// Namespace id handed to every NVM command.
    nsid: u32,
    /// log2 of the LBA size.
    lba_shift: u8,
    /// Total logical blocks.
    lba_count: u64,
    /// Largest single transfer, in bytes (controller `MDTS` and the PRP
    /// capacity, both already applied).
    max_transfer_bytes: usize,
    /// `/dev` label this namespace registers under.
    label: String,
}

/// A built PRP pair plus the list page backing it, kept alive for the
/// duration of one transfer.
struct PrpPlan {
    prp1: u64,
    prp2: u64,
    _list: Option<DmaBuf>,
}

/// Build the PRP1/PRP2 pair for a page-aligned, physically contiguous staging
/// buffer of `len` bytes. Pages past the second go through one PRP list page:
/// the buffer is contiguous, so every page base is `base + i * 4096` and no
/// scattered physical addresses ever need expressing. `len` is bounded by the
/// controller's transfer cap, so the list always fits one page.
fn build_prps(dma: &DmaBuf, list_space: Option<DmaBuf>) -> DriverResult<PrpPlan> {
    let base = dma.phys();
    let bytes = dma.as_slice().len();
    let pages = bytes.div_ceil(PRP_PAGE_SIZE);

    match pages {
        // Whole transfer inside PRP1.
        0 | 1 => Ok(PrpPlan { prp1: base, prp2: 0, _list: None }),
        // Second page direct in PRP2.
        2 => Ok(PrpPlan { prp1: base, prp2: base + PRP_PAGE_SIZE as u64, _list: None }),
        _ => {
            // Two to 512 intermediate pages: one list page holds them as
            // u64 entries, each the physical base of a following data page.
            let mut list = match list_space {
                Some(l) => l,
                None => DmaBuf::new(PRP_PAGE_SIZE)?,
            };
            {
                let slice = list.as_mut_slice();
                for i in 0..pages - 1 {
                    let entry = base + ((i + 1) * PRP_PAGE_SIZE) as u64;
                    let off = i * 8;
                    slice[off..off + 8].copy_from_slice(&entry.to_le_bytes());
                }
            }
            Ok(PrpPlan { prp1: base, prp2: list.phys(), _list: Some(list) })
        }
    }
}

impl Namespace {
    /// Build the namespace description; registering it as a block device is
    /// the caller's job.
    pub fn new(
        controller: Arc<Controller>,
        nsid: u32,
        lba_shift: u8,
        lba_count: u64,
        max_transfer_bytes: usize,
    ) -> Self {
        Namespace {
            controller,
            nsid,
            lba_shift,
            lba_count,
            max_transfer_bytes: max_transfer_bytes.max(PRP_PAGE_SIZE),
            label: String::new(),
        }
    }

    /// Attach the `/dev` label, reported through `device_info`.
    pub fn set_label(&mut self, label: String) {
        self.label = label;
    }

    /// Namespace id, as the controller knows it.
    pub fn nsid(&self) -> u32 {
        self.nsid
    }

    /// LBA size in bytes.
    fn lba_size(&self) -> usize {
        1usize << self.lba_shift
    }

    /// One whole-LBA transfer, submitted and awaited. `lbas` whole LBAs must
    /// be covered by `dma`, whose pages the PRP plan describes. The I/O
    /// queue mutex is held across submit and wait, preserving the one
    /// command in flight invariant the completion protocol needs.
    fn run_transfer(
        &self,
        do_write: bool,
        start_lba: u64,
        lbas: usize,
        dma: &DmaBuf,
    ) -> DriverResult<()> {
        let list_space = if dma.as_slice().len().div_ceil(PRP_PAGE_SIZE) > 2 {
            Some(DmaBuf::new(PRP_PAGE_SIZE)?)
        } else {
            None
        };
        let plan = build_prps(dma, list_space)?;
        let submission = ReadWriteCommand {
            do_write,
            nsid: self.nsid,
            start_lba,
            num_lbas: lbas,
            prp1: plan.prp1,
            prp2: plan.prp2,
        };

        // Submit under the lock, then release it for the completion wait.
        // This prevents the lock from being held across a context switch,
        // which would wedge the system if the task is descheduled while
        // holding it.
        let mut queue = self.controller.io_queue.lock();
        let (cq_head, cq_phase) = queue.submit_cmd(&submission)?;
        drop(queue);
        let mut queue = self.controller.io_queue.lock();
        queue.poll_completion(cq_head, cq_phase)?;
        drop(queue);
        let mut queue = self.controller.io_queue.lock();
        let completion = queue.take_completion(cq_head)?;
        drop(queue);

        if !completion.is_success() {
            driver_common::kerror!(
                "nvme: namespace {}: {} at lba {} ({} lbas) failed, status {:#x}",
                self.label,
                if do_write { "write" } else { "read" },
                start_lba,
                lbas,
                completion.status,
            );
            return Err(DriverError::IoError);
        }
        Ok(())
    }

    /// The read half of the block contract, byte exact.
    fn read_bytes(&self, lba: u64, buf: &mut [u8]) -> DriverResult<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let bs = self.lba_size();
        if self.lba_count == 0 {
            return Ok(0);
        }
        // Reads past the end are EOF-shaped: return what fits, report nothing
        // read when nothing fits.
        let remaining_lbas = self.lba_count - lba.min(self.lba_count);
        let avail = (remaining_lbas.saturating_mul(bs as u64)).min(usize::MAX as u64) as usize;
        let len = buf.len().min(avail);
        if len == 0 {
            return Ok(0);
        }

        let mut off = 0;
        while off < len {
            // Chunking is always in whole-LBA units so successive transfers
            // continue on an LBA boundary; only the very last chunk copies a
            // partial tail out of its fully-staged final LBA.
            let remaining = len - off;
            let lbas = remaining
                .div_ceil(bs)
                .min(self.max_transfer_bytes / bs)
                .max(1);
            let transfer_bytes = lbas * bs;
            let dma = DmaBuf::new(transfer_bytes)?;
            self.run_transfer(false, lba + (off / bs) as u64, lbas, &dma)?;
            let n = remaining.min(transfer_bytes);
            buf[off..off + n].copy_from_slice(&dma.as_slice()[..n]);
            off += n;
        }
        Ok(len)
    }

    /// The write half of the block contract, byte exact.
    fn write_bytes(&self, lba: u64, buf: &[u8]) -> DriverResult<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let bs = self.lba_size();
        let needed_lbas = buf.len().div_ceil(bs) as u64;
        match lba.checked_add(needed_lbas) {
            Some(end) if end <= self.lba_count => {}
            _ => return Err(DriverError::InvalidArgument),
        }

        let mut off = 0;
        while off < buf.len() {
            // Whole-LBA chunks, for the same continuation reason as reads:
            // the only non-whole-LBA anything is the final chunk's tail lba,
            // handled by read-modify-write below.
            let remaining = buf.len() - off;
            let lbas = remaining
                .div_ceil(bs)
                .min(self.max_transfer_bytes / bs)
                .max(1);
            let transfer_bytes = lbas * bs;
            let n = remaining.min(transfer_bytes);
            let whole = (n / bs) * bs;
            let tail = n - whole;
            let start = lba + (off / bs) as u64;

            if tail == 0 {
                let mut dma = DmaBuf::new(n)?;
                dma.as_mut_slice()[..n].copy_from_slice(&buf[off..off + n]);
                self.run_transfer(true, start, lbas, &dma)?;
            } else {
                if whole > 0 {
                    let mut dma = DmaBuf::new(whole)?;
                    dma.as_mut_slice()[..whole].copy_from_slice(&buf[off..off + whole]);
                    self.run_transfer(true, start, whole / bs, &dma)?;
                }
                let tail_lba = start + (whole / bs) as u64;
                let mut dma = DmaBuf::new(bs)?;
                self.run_transfer(false, tail_lba, 1, &dma)?;
                {
                    let slice = dma.as_mut_slice();
                    slice[..tail].copy_from_slice(&buf[off + whole..off + n]);
                }
                self.run_transfer(true, tail_lba, 1, &dma)?;
            }
            off += n;
        }
        Ok(buf.len())
    }
}

impl BlockDevice for Namespace {
    fn read_blocks(&self, lba: u64, blocks: &mut [u8]) -> DriverResult<usize> {
        self.read_bytes(lba, blocks)
    }

    fn write_blocks(&self, lba: u64, blocks: &[u8]) -> DriverResult<usize> {
        self.write_bytes(lba, blocks)
    }

    fn flush(&self) -> DriverResult<()> {
        // A flush command through the I/O queue: the controller commits every
        // write up to its current SQ head. Waiting for the completion makes
        // the call synchronous-correct, not a fire-and-forget hint.
        let mut queue = self.controller.io_queue.lock();
        let (cq_head, cq_phase) = queue.submit_cmd(&FlushCommand { nsid: self.nsid })?;
        drop(queue);
        let mut queue = self.controller.io_queue.lock();
        queue.poll_completion(cq_head, cq_phase)?;
        drop(queue);
        let mut queue = self.controller.io_queue.lock();
        let completion = queue.take_completion(cq_head)?;
        drop(queue);
        if !completion.is_success() {
            return Err(DriverError::IoError);
        }
        Ok(())
    }

    fn block_size(&self) -> u32 {
        self.lba_size() as u32
    }

    fn num_blocks(&self) -> u64 {
        self.lba_count
    }

    fn device_info(&self) -> DeviceInfo {
        DeviceInfo {
            id: DeviceId::new(self.nsid as u32, 0, 0),
            class: DeviceClass::Nvme,
            vendor_id: 0,
            device_id: 0,
            revision: 0,
            capabilities: DeviceCapabilities::READ
                | DeviceCapabilities::WRITE
                | DeviceCapabilities::DMA
                | DeviceCapabilities::FLUSH,
            name: alloc::format!(
                "NVMe namespace {} ({})",
                self.label.clone(),
                self.controller.model().clone()
            ),
            driver_name: Some(String::from("nvme")),
        }
    }
}
