// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! NVMe namespace as a Samsara block device.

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

const PRP_PAGE_SIZE: usize = 0x1000;

pub struct Namespace {
    controller: Arc<Controller>,
    nsid: u32,
    lba_shift: u8,
    lba_count: u64,
    max_transfer_bytes: usize,
    label: String,
}

struct PrpPlan {
    prp1: u64,
    prp2: u64,
    _list: Option<DmaBuf>,
}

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

    pub fn set_label(&mut self, label: String) {
        self.label = label;
    }

    pub fn nsid(&self) -> u32 {
        self.nsid
    }

    fn lba_size(&self) -> usize {
        1usize << self.lba_shift
    }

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

        let completion = {
            let mut queue = self.controller.io_queue.lock();
            queue.submit_cmd(&submission)?;
            queue.next_completion()
        }?;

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
        let completion = {
            let mut queue = self.controller.io_queue.lock();
            queue.submit_cmd(&FlushCommand { nsid: self.nsid })?;
            queue.next_completion()
        }?;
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
