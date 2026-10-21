// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! NVMe controller bring-up and namespace discovery.
//!
//! Owns the register window, the admin queue and the single poll-mode I/O
//! queue. Polling rather than interrupts is a deliberate simplification: the
//! block interface this driver sits behind is synchronous (a caller reads and
//! waits in the same frame), so an interrupt buys nothing but shared state,
//! while a phase-tag poll with a hard deadline gives every operation a bounded,
//! observable completion path.
//!
//! The reset sequence is strictly ordered: the controller only accepts queue
//! register writes while `CSTS.RDY == 0`, only accepts admin commands after
//! `CC.EN` with the queues registered, and only answers I/O commands after the
//! I/O queues exist. Readiness waits use `CAP.TO` (in 500 ms units), which is
//! the controller's own word for how long its bring-up may take.

#![allow(missing_docs)]

extern crate alloc;

use core::hint::spin_loop;
use core::sync::atomic::AtomicU32;

use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use driver_common::{DriverError, DriverResult, map_device_mmio, ticks, timer_hz};
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::dma::DmaBuf;
use crate::pci::PciDevice;
use crate::queue::{
    CreateCqCommand, CreateSqCommand, IdentifyCommand, Queue, mmio_read32, mmio_read64,
    mmio_write32, mmio_write64,
};
use crate::spec;

/// Admin queue entries. Small by design: the admin queue carries queue
/// creation and identifies, all of which run once at bring-up.
const ADMIN_QUEUE_SIZE: usize = 32;

/// I/O queue entries, capped. Depth beyond this is blind parallelism for a
/// synchronous caller that serializes every transfer anyway.
const IO_QUEUE_SIZE_MAX: usize = 1024;

/// Hard ceiling on one data transfer: 512 pages, so a PRP chain always fits a
/// single list page, with `prp1` anchoring the first page.
const MAX_TRANSFER_PAGES: usize = 512;

/// Host page size. The PMM hands out 4 KiB frames and the physical map covers
/// them one-to-one, so every DMA buffer this driver builds is 4 KiB based.
const HOST_PAGE_SIZE: usize = 0x1000;

/// A live NVMe controller.
pub struct Controller {
    /// Virtual address of BAR0 in the physical map.
    regs: u64,
    /// Bytes between two doorbells, from `CAP.DSTRD`.
    #[allow(dead_code)]
    doorbell_stride: usize,
    /// `CC.MPS` this driver configured: host page size, log2 - 12.
    mps: u8,
    /// Minimum supported page size in bytes, from `CAP.MPSMIN`. `MDTS` is
    /// expressed in these units, so transfer caps are too.
    mps_min: usize,

    /// Serial number, from the controller identify.
    serial: Mutex<alloc::string::String>,
    /// Model name, from the controller identify.
    model: Mutex<alloc::string::String>,
    /// Firmware revision, from the controller identify.
    revision: Mutex<alloc::string::String>,

    /// Admin commands: one in flight, under the mutex, forever.
    pub(crate) admin_queue: Mutex<Queue>,
    /// I/O commands: one in flight, under the mutex, forever.
    pub(crate) io_queue: Mutex<Queue>,
    /// Diagnostic: TaskId of the last task observed holding io_queue (0 if none).
    /// Written under the io_queue lock so it is always consistent with the lock state.
    io_queue_holder: AtomicUsize,

    /// Namespaces the controller reports.
    ns_count: AtomicU32,
    /// `MDTS` as reported: maximum transfer in `mps_min`-byte units, 0 = the
    /// controller does not restrict it.
    mdts: AtomicU32,
}

impl Controller {
    /// Largest single data transfer this driver will ever issue, in bytes.
    /// `MDTS` (when nonzero) and the PRP-list capacity both cap it.
    pub fn max_transfer_bytes(&self) -> usize {
        let mdts = self.mdts.load(core::sync::atomic::Ordering::Relaxed);
        let mdts_bytes = if mdts != 0 {
            (mdts.saturating_mul(self.mps_min as u32)) as usize
        } else {
            usize::MAX
        };
        mdts_bytes.min(MAX_TRANSFER_PAGES * HOST_PAGE_SIZE)
    }

    /// Device serial number.
    pub fn serial(&self) -> alloc::string::String {
        self.serial.lock().clone()
    }

    /// Device model name.
    pub fn model(&self) -> alloc::string::String {
        self.model.lock().clone()
    }

    /// Firmware revision.
    pub fn revision(&self) -> alloc::string::String {
        self.revision.lock().clone()
    }

    /// Number of namespaces reported by the controller.
    pub fn namespace_count(&self) -> u32 {
        self.ns_count.load(core::sync::atomic::Ordering::Relaxed)
    }

    /// Bring a controller up from its PCI device: map registers, run the reset
    /// sequence (admin queue first, then the I/O queue over admin commands),
    /// then identify. Returns only once the controller is ready for I/O.
    pub fn bring_up(device: &PciDevice) -> DriverResult<Arc<Self>> {
        let bar0 = device.bar0_64();
        // The register block runs into the doorbell area (0x1000 + 2 doors per
        // queue); a smaller BAR is not the register map this code expects.
        if bar0 == 0 || device.bar0_size() < 0x2000 {
            return Err(DriverError::NotFound);
        }
        // Registers — and above all the CSTS/MPS polling this sequence stands
        // on — must come from an uncached mapping: through the ordinary
        // physical map the reads are cacheable, and a controller that flips
        // one bit in response to a config write would forever read back the
        // stale line it sat in.
        let regs = match unsafe { map_device_mmio(bar0, device.bar0_size()) } {
            Some(v) => v,
            None => return Err(DriverError::NotFound),
        };

        // MMIO decoding and bus mastering must be on before any register
        // access or DMA. The controller's DMA into queue memory is what
        // mastering buys; doorbell writes alone would not need it.
        let mut dev = device.clone();
        dev.enable_memory_space();
        dev.enable_bus_master();

        let caps = Capabilities::read(regs)?;
        let vs = mmio_read32(regs, spec::REG_VS);
        driver_common::kinfo!(
            "nvme: version {}.{}, mqes={}, timeout={}ms, dstrd={}",
            (vs >> 16) & 0xffff,
            (vs >> 8) & 0xff,
            caps.mqes,
            caps.reset_timeout_ms,
            caps.doorbell_stride,
        );

        let controller = Arc::new(Controller {
            regs,
            doorbell_stride: caps.doorbell_stride,
            mps: caps.mps,
            mps_min: caps.mps_min,
            serial: Mutex::new(alloc::string::String::new()),
            model: Mutex::new(alloc::string::String::new()),
            revision: Mutex::new(alloc::string::String::new()),
            admin_queue: Mutex::new(Queue::new(
                regs,
                caps.doorbell_stride,
                0,
                caps.admin_depth(),
            )?),
            io_queue: Mutex::new(Queue::new(
                regs,
                caps.doorbell_stride,
                1,
                caps.io_depth(),
            )?),
            io_queue_holder: AtomicUsize::new(0),
            ns_count: AtomicU32::new(0),
            mdts: AtomicU32::new(0),
        });

        controller.reset(&caps)?;
        controller.identify()?;

        Ok(controller)
    }

    /// The whole disabled→enabled transition, in protocol order.
    fn reset(&self, caps: &Capabilities) -> DriverResult<()> {
        // Disabled first: AQA/ASQ/ACQ and the CC configuration fields below
        // EN are only writable while the controller is not enabled, and a
        // controller that comes up with RDY already set (warm reboot,
        // firmware handoff instead of a cold power-on) has to be told off
        // before waiting for it to go quiet means anything.
        let cc0 = mmio_read32(self.regs, spec::REG_CC);
        if cc0 & 1 != 0 {
            mmio_write32(self.regs, spec::REG_CC, cc0 & !1);
        }
        self.wait_ready(false, caps.reset_timeout_ms)?;

        // (Both queues were created with `caps`-permitted depths already when
        // the controller struct was built; the I/O queue's id stays 1 and both
        // memories are page-aligned and contiguous, which the Create-with-PC=1
        // commands below assert to the controller.)

        let admin_queue = self.admin_queue.lock();

        // Admin queue attributes: both admin queues share one size.
        let aqa = ((admin_queue.depth() as u32 - 1) << spec::AQA_ASQS_SHIFT)
            | ((admin_queue.depth() as u32 - 1) << spec::AQA_ACQS_SHIFT);
        mmio_write32(self.regs, spec::REG_AQA, aqa);

        // Queue base addresses: what the controller DMAs through from now
        // on. Write them before the enable, never after.
        mmio_write64(self.regs, spec::REG_ASQ, admin_queue.sq_addr());
        mmio_write64(self.regs, spec::REG_ACQ, admin_queue.cq_addr());

        // Configuration minus the enable bit: page size, so the controller
        // interprets PRP pages at the host's width, and the I/O queue
        // entry sizes, so it reads our entries at the right layout.
        let mut cc = mmio_read32(self.regs, spec::REG_CC);
        cc &= !1; // CC.EN = 0
        cc &= !(spec::CC_MPS_MASK << spec::CC_MPS_SHIFT);
        cc |= (self.mps as u32) << spec::CC_MPS_SHIFT;
        cc |= (spec::CQ_ENTRY_SIZE.ilog2() as u32) << spec::CC_IOCQES_SHIFT;
        cc |= (spec::SQ_ENTRY_SIZE.ilog2() as u32) << spec::CC_IOSQES_SHIFT;
        mmio_write32(self.regs, spec::REG_CC, cc);

        // The enable write comes last and alone: the transition 0→1 is the
        // event the controller acts on, and racing queue-address writes into
        // the same cycle would let it latch half-configured resources.
        let cc = mmio_read32(self.regs, spec::REG_CC) | 1;
        mmio_write32(self.regs, spec::REG_CC, cc);
        drop(admin_queue);

        // Enable. This is the point after which the controller owns the
        // memories registered above and admin commands may flow.
        self.wait_ready(true, caps.reset_timeout_ms)?;

        // Create the I/O completion queue, then the submission queue that
        // feeds it — that order: a SQ may not reference a CQ that does not
        // exist. The CQ gets IEN = 1 even though this driver consumes it by
        // polling: the bit only gates the interrupt line, not whether
        // completions appear in memory.
        let mut admin = self.admin_queue.lock();
        let io_queue = self.io_queue.lock();

        admin.submit_cmd(&CreateCqCommand {
            cq_addr: io_queue.cq_addr(),
            depth: io_queue.depth(),
            qid: 1,
        })?;
        let completion = admin.next_completion()?;
        if !completion.is_success() {
            driver_common::kerror!("nvme: create completion queue failed, status {:#x}", completion.status);
            return Err(DriverError::IoError);
        }

        admin.submit_cmd(&CreateSqCommand {
            sq_addr: io_queue.sq_addr(),
            depth: io_queue.depth(),
            qid: 1,
            cqid: 1,
        })?;
        let completion = admin.next_completion()?;
        if !completion.is_success() {
            driver_common::kerror!("nvme: create submission queue failed, status {:#x}", completion.status);
            return Err(DriverError::IoError);
        }

        Ok(())
    }

    /// Wait until `CSTS.RDY` reaches `want`. `CFS` (fatal status) at any point
    /// is an immediate hard failure: a fatal controller does not recover by
    /// waiting longer, and diagnosing it as an I/O error ends the bring-up.
    fn wait_ready(&self, want: bool, timeout_ms: u64) -> DriverResult<()> {
        let deadline = ticks().saturating_add(timeout_ms.saturating_mul(timer_hz()) / 1000);
        loop {
            let csts = mmio_read32(self.regs, spec::REG_CSTS);
            if (csts >> spec::CSTS_CFS_SHIFT) & 1 != 0 {
                driver_common::kerror!("nvme: controller reported fatal status during wait");
                return Err(DriverError::IoError);
            }
            let ready = (csts & 1) != 0;
            if ready == want {
                return Ok(());
            }
            if ticks() >= deadline {
                driver_common::kerror!(
                    "nvme: controller did not become ready in {}ms",
                    timeout_ms
                );
                return Err(DriverError::Timeout);
            }
            spin_loop();
        }
    }

    /// Run an identify command through the admin queue and return its
    /// completion. Every identify failure is logged here once so the callers
    /// stay shape-flat.
    fn admin_identify(&self, buffer: &mut DmaBuf, cns: u8, nsid: u32) -> DriverResult<()> {
        let mut admin = self.admin_queue.lock();
        admin.submit_cmd(&IdentifyCommand {
            buffer: buffer.phys(),
            cns,
            nsid,
        })?;
        let completion = admin.next_completion()?;
        if !completion.is_success() {
            driver_common::kerror!("nvme: identify (cns={}, nsid={}) failed with status {:#x}", cns, nsid, completion.status);
            return Err(DriverError::IoError);
        }
        Ok(())
    }

    /// Identify the controller at CNS 1: fills the string fields, the
    /// namespace count and `MDTS`. Must run after reset, admin queue live.
    fn identify(&self) -> DriverResult<()> {
        let mut buffer = DmaBuf::new(0x1000)?;
        self.admin_identify(&mut buffer, spec::IDENT_CNS_CONTROLLER, 0)?;

        let bytes = buffer.as_slice();
        let serial = ascii_lossy(trim_ascii(&bytes[spec::IDENT_SERIAL_OFF..spec::IDENT_SERIAL_OFF + 20]));
        let model = ascii_lossy(trim_ascii(&bytes[spec::IDENT_MODEL_OFF..spec::IDENT_MODEL_OFF + 40]));
        let revision =
            ascii_lossy(trim_ascii(&bytes[spec::IDENT_FWREV_OFF..spec::IDENT_FWREV_OFF + 8]));

        *self.serial.lock() = serial;
        *self.model.lock() = model;
        *self.revision.lock() = revision;

        let nn = u32::from_le_bytes([
            bytes[spec::IDENT_NN_OFF],
            bytes[spec::IDENT_NN_OFF + 1],
            bytes[spec::IDENT_NN_OFF + 2],
            bytes[spec::IDENT_NN_OFF + 3],
        ]);
        self.ns_count.store(nn, core::sync::atomic::Ordering::Release);

        // MDTS is in pages of the controller's minimum supported page size.
        let mdts = bytes[spec::IDENT_MDTS_OFF] as u32;
        self.mdts.store(mdts, core::sync::atomic::Ordering::Release);

        driver_common::kinfo!(
            "nvme: {} {} fw {}, {} namespace(s)",
            self.model(),
            self.serial(),
            self.revision(),
            nn,
        );
        Ok(())
    }

    /// Scan the controller's namespaces: the CNS 2 list walks one page of ids
    /// at a time (a full page means the caller comes back with the last id as
    /// the continuation and continues), and each id gets its own CNS 0
    /// identify carrying the size and LBA format.
    pub fn scan_namespaces(self: &Arc<Self>) -> DriverResult<Vec<crate::Namespace>> {
        let mut namespaces = Vec::new();
        let mut buffer = DmaBuf::new(0x1000)?;
        let mut nsid: u32 = 0;

        loop {
            self.admin_identify(&mut buffer, spec::IDENT_CNS_NS_LIST, nsid)?;

            // The list is u32 ids in order, terminated by the first zero id.
            let mut ids: Vec<u32> = Vec::new();
            for word in buffer.as_slice().chunks_exact(4) {
                let id = u32::from_le_bytes(word.try_into().expect("list word"));
                if id == 0 {
                    break;
                }
                ids.push(id);
            }

            for id in &ids {
                let ns = self.identify_namespace(*id)?;
                namespaces.push(ns);
            }

            if ids.len() < 1024 {
                break;
            }
            nsid = *ids.last().expect("full page of ids");
        }

        Ok(namespaces)
    }

    /// Identify one namespace and build its [`crate::Namespace`]: NSZE (the
    /// LBA count) and the LBA data size selected by `FLBAS`.
    fn identify_namespace(self: &Arc<Self>, nsid: u32) -> DriverResult<crate::Namespace> {
        let mut buffer = DmaBuf::new(0x1000)?;
        self.admin_identify(&mut buffer, spec::IDENT_CNS_NAMESPACE, nsid)?;

        let bytes = buffer.as_slice();

        let lba_count = u64::from_le_bytes([
            bytes[0],
            bytes[1],
            bytes[2],
            bytes[3],
            bytes[4],
            bytes[5],
            bytes[6],
            bytes[7],
        ]);

        // FLBAS: low four bits pick the active LBA format descriptor; each
        // descriptor is a u32 whose bits 16..23 hold the data size, log2. One
        // 4-byte read per index, not an 8-byte one: descriptors start every
        // 4 bytes, so half of them straddle an 8-byte boundary and the low
        // bits of an 8-byte read would silently be the wrong descriptor.
        let flbas = bytes[spec::IDENT_FLBAS_OFF] & 0xf;
        let desc_off = spec::IDENT_LBAF_OFF + (flbas as usize) * 4;
        if desc_off + 4 > bytes.len() {
            return Err(DriverError::InvalidState);
        }
        let desc = u32::from_le_bytes([
            bytes[desc_off],
            bytes[desc_off + 1],
            bytes[desc_off + 2],
            bytes[desc_off + 3],
        ]);
        let mut lba_shift = ((desc >> spec::LBAF_LBADS_SHIFT) & 0xff) as u8;
        // A descriptor that never got a data size written defaults to the
        // traditional 512-byte LBA, same answer the hardware would assume.
        if lba_shift == 0 {
            lba_shift = 9;
        }
        if lba_shift < 9 {
            // Sub-512-byte LBAs cannot be expressed through the block
            // interface (byte ranges smaller than one LBA):
            driver_common::kerror!("nvme: namespace {} reports unsupported {}-byte LBAs", nsid, 1usize << lba_shift);
            return Err(DriverError::NotSupported);
        }

        driver_common::kinfo!(
            "nvme: namespace {}: {} MB, {}-byte LBAs",
            nsid,
            (lba_count << lba_shift) / (1024 * 1024),
            1usize << lba_shift,
        );

        Ok(crate::Namespace::new(
            Arc::clone(self),
            nsid,
            lba_shift,
            lba_count,
            self.max_transfer_bytes(),
        ))
    }
}

/// Everything the reset sequence needs from `CAP`, read once.
struct Capabilities {
    mqes: usize,
    doorbell_stride: usize,
    mps_min: usize,
    mps: u8,
    reset_timeout_ms: u64,
}

impl Capabilities {
    fn read(regs: u64) -> DriverResult<Self> {
        let cap = mmio_read64(regs, spec::REG_CAP);
        let mps_min =
            1usize << (((cap >> spec::CAP_MPSMIN_SHIFT) & spec::CAP_MPSMIN_MASK) as u32 + 12);
        let mps_max =
            1usize << (((cap >> spec::CAP_MPSMAX_SHIFT) & spec::CAP_MPSMAX_MASK) as u32 + 12);

        // The host page size is fixed at 4 KiB; a controller that cannot
        // accept it gets nothing useful out of any DMA buffer these queues
        // are addressed with.
        if HOST_PAGE_SIZE < mps_min || HOST_PAGE_SIZE > mps_max {
            driver_common::kerror!(
                "nvme: host page size {} outside controller range {}-{}",
                HOST_PAGE_SIZE,
                mps_min,
                mps_max,
            );
            return Err(DriverError::NotSupported);
        }

        Ok(Capabilities {
            mqes: (((cap >> spec::CAP_MQES_SHIFT) & spec::CAP_MQES_MASK) as usize) + 1,
            doorbell_stride: 4 << ((cap >> spec::CAP_DSTRD_SHIFT) & spec::CAP_DSTRD_MASK) as u32,
            mps_min,
            mps: (HOST_PAGE_SIZE.ilog2() as u8) - 12,
            // `CAP.TO` is in 500 ms units, and a zero there is treated as one
            // unit: a zero-millisecond deadline would fail every reset,
            // including the ones that succeed instantly afterwards.
            reset_timeout_ms: (((cap >> spec::CAP_TO_SHIFT) & spec::CAP_TO_MASK) as u64).max(1)
                * 500,
        })
    }

    /// Admin queue depth: the fixed choice, clamped to what the controller
    /// says it can address. Two entries is the protocol minimum.
    fn admin_depth(&self) -> usize {
        ADMIN_QUEUE_SIZE.min(self.mqes).max(2)
    }

    /// I/O queue depth: the cap, clamped to `CAP.MQES`.
    fn io_depth(&self) -> usize {
        IO_QUEUE_SIZE_MAX.min(self.mqes).max(2)
    }
}

/// Trim ASCII padding from the tail of a fixed-width identify string.
fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let mut len = bytes.len();
    while len > 0 && (bytes[len - 1] == b' ' || bytes[len - 1].is_ascii_control()) {
        len -= 1;
    }
    &bytes[..len]
}

/// Copy printable ASCII into a `String`, replacing anything else.
fn ascii_lossy(bytes: &[u8]) -> alloc::string::String {
    bytes
        .iter()
        .map(|&b| if b.is_ascii_graphic() { b as char } else { '?' })
        .collect()
}
