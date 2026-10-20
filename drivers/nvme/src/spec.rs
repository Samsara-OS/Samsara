// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! NVMe register, queue-entry and command constants.
//!
//! Straight port of the NVMe spec module, flattened from the
//! field/register DSL into plain offsets and bit helpers. Every offset here is
//! from the NVMe 1.4 base specification; anything the controller can differ on
//! (doorbell stride, page size, timeouts) is read from CAP at runtime.

#![allow(missing_docs)]

/// Submission queue entry size: 64 bytes.
pub const SQ_ENTRY_SIZE: usize = 0x40;

/// Completion queue entry size: 16 bytes.
pub const CQ_ENTRY_SIZE: usize = 0x10;

/// Doorbell area offset in BAR0.
pub const DOORBELL_OFFSET: usize = 0x1000;

/// Submission tail doorbell (relative to the queue doorbell).
pub const SQ_TAIL_DOORBELL: usize = 0;

/// Completion head doorbell (relative to the queue doorbell).
pub const CQ_HEAD_DOORBELL: usize = 4;

// ---- MMIO register offsets -------------------------------------------------

/// Controller capabilities (u64).
pub const REG_CAP: usize = 0x00;
/// Version (u32).
pub const REG_VS: usize = 0x08;
/// Interrupt mask set (u32).
pub const REG_INTMS: usize = 0x0c;
/// Interrupt mask clear (u32).
pub const REG_INTMC: usize = 0x10;
/// Controller configuration (u32).
pub const REG_CC: usize = 0x14;
/// Controller status (u32).
pub const REG_CSTS: usize = 0x1c;
/// Admin queue attributes (u32).
pub const REG_AQA: usize = 0x24;
/// Admin submission queue base address (u64).
pub const REG_ASQ: usize = 0x28;
/// Admin completion queue base address (u64).
pub const REG_ACQ: usize = 0x30;

// ---- CAP fields ------------------------------------------------------------

/// CAP.MQES: maximum queue entries supported (bits 0..15), entries - 1.
pub const CAP_MQES_SHIFT: u32 = 0;
pub const CAP_MQES_MASK: u64 = 0xffff;
/// CAP.CQR (bit 16), contiguous queues required.
pub const CAP_CQR_SHIFT: u32 = 16;
/// CAP.TO (bits 24..31): timeout in 500 ms units.
pub const CAP_TO_SHIFT: u32 = 24;
pub const CAP_TO_MASK: u64 = 0xff;
/// CAP.DSTRD (bits 32..35): doorbell stride, 4 << DSTRD bytes.
pub const CAP_DSTRD_SHIFT: u32 = 32;
pub const CAP_DSTRD_MASK: u64 = 0xf;
/// CAP.MPSMIN (bits 48..51): minimum page size is 1 << (MPSMIN + 12).
pub const CAP_MPSMIN_SHIFT: u32 = 48;
pub const CAP_MPSMIN_MASK: u64 = 0xf;
/// CAP.MPSMAX (bits 52..55).
pub const CAP_MPSMAX_SHIFT: u32 = 52;
pub const CAP_MPSMAX_MASK: u64 = 0xf;

// ---- CC fields -------------------------------------------------------------

/// CC.EN (bit 0): enable.
pub const CC_EN_SHIFT: u32 = 0;
/// CC.MPS (bits 7..10): memory page size is 1 << (MPS + 12).
pub const CC_MPS_SHIFT: u32 = 7;
pub const CC_MPS_MASK: u32 = 0xf;
/// CC.IOCQES (bits 20..23): I/O completion queue entry size, log2.
pub const CC_IOCQES_SHIFT: u32 = 20;
/// CC.IOSQES (bits 16..19): I/O submission queue entry size, log2.
pub const CC_IOSQES_SHIFT: u32 = 16;

// ---- CSTS fields -----------------------------------------------------------

/// CSTS.RDY (bit 0): ready.
pub const CSTS_RDY_SHIFT: u32 = 0;
/// CSTS.CFS (bit 1): controller fatal status.
pub const CSTS_CFS_SHIFT: u32 = 1;
/// CSTS.SHST (bits 2..3): shutdown status.
pub const CSTS_SHST_SHIFT: u32 = 2;

// ---- AQA fields ------------------------------------------------------------

/// AQA.ASQS (bits 16..27): admin submission queue size, entries - 1.
pub const AQA_ASQS_SHIFT: u32 = 16;
/// AQA.ACQS (bits 0..11): admin completion queue size, entries - 1.
pub const AQA_ACQS_SHIFT: u32 = 0;

// ---- Admin command set -----------------------------------------------------

/// Delete submission queue.
pub const ADMIN_DELETE_SQ: u8 = 0x00;
/// Create submission queue.
pub const ADMIN_CREATE_SQ: u8 = 0x01;
/// Delete completion queue.
pub const ADMIN_DELETE_CQ: u8 = 0x04;
/// Create completion queue.
pub const ADMIN_CREATE_CQ: u8 = 0x05;
/// Identify.
pub const ADMIN_IDENTIFY: u8 = 0x06;
/// Set features.
pub const ADMIN_SET_FEATURES: u8 = 0x09;
/// Get features.
pub const ADMIN_GET_FEATURES: u8 = 0x0a;

// ---- Generic NVM command set -----------------------------------------------

/// Flush.
pub const NVM_FLUSH: u8 = 0x00;
/// Write.
pub const NVM_WRITE: u8 = 0x01;
/// Read.
pub const NVM_READ: u8 = 0x02;

// ---- Identify constants ----------------------------------------------------

/// Identify namespace id list.
pub const IDENT_CNS_NS_LIST: u8 = 2;
/// Identify namespace structure.
pub const IDENT_CNS_NAMESPACE: u8 = 0;
/// Identify controller structure.
pub const IDENT_CNS_CONTROLLER: u8 = 1;

// ---- Identify structure offsets --------------------------------------------

/// Identify: serial number, 20 bytes at offset 4.
pub const IDENT_SERIAL_OFF: usize = 4;
/// Identify: model, 40 bytes at offset 24.
pub const IDENT_MODEL_OFF: usize = 24;
/// Identify: firmware revision, 8 bytes at offset 64.
pub const IDENT_FWREV_OFF: usize = 64;
/// Identify: number of namespaces (u32 at 516).
pub const IDENT_NN_OFF: usize = 516;
/// Identify: MDTS (u8 at 77): maximum data transfer size.
pub const IDENT_MDTS_OFF: usize = 77;
/// Identify namespace: NSZE (u64 at 0): namespace size in LBAs.
pub const IDENT_NSZE_OFF: usize = 0;
/// Identify namespace: FLBAS (u8 at 26), low 4 bits select the LBA format.
pub const IDENT_FLBAS_OFF: usize = 26;
/// Identify namespace: LBAF (u32 at 128), per-format descriptors.
pub const IDENT_LBAF_OFF: usize = 128;
/// Within one LBAF descriptor, LBADS (bits 16..23): LBA data size, log2.
pub const LBAF_LBADS_SHIFT: u32 = 16;

// ---- Completion entry fields -----------------------------------------------

/// Completion entry: command-specific result (u32 at 0).
pub const CQE_RESULT_OFF: usize = 0;
/// Completion entry: (u32 at 8): SQID in the high half, SQ head pointer low.
pub const CQE_DW2_OFF: usize = 8;
/// Completion entry: (u32 at 12): status in the top 15 bits, phase tag bit 16,
/// CID in the low 16 bits.
pub const CQE_DW3_OFF: usize = 12;

// ---- CQE DW3 field extraction ----------------------------------------------

/// Extract the command id from a completion DW3.
#[inline]
pub fn cqe_cid(dw3: u32) -> u16 {
    (dw3 & 0xffff) as u16
}

/// Extract the phase tag from a completion DW3.
#[inline]
pub fn cqe_phase(dw3: u32) -> u8 {
    ((dw3 >> 16) & 1) as u8
}

/// Extract the 15-bit status from a completion DW3.
#[inline]
pub fn cqe_status(dw3: u32) -> u16 {
    ((dw3 >> 17) & 0x7fff) as u16
}

/// Extract the submission-queue id from a completion DW2.
#[inline]
pub fn cqe_sqid(dw2: u32) -> u16 {
    ((dw2 >> 16) & 0xffff) as u16
}

/// Extract the submission-queue head pointer from a completion DW2.
#[inline]
pub fn cqe_sqhead(dw2: u32) -> u16 {
    (dw2 & 0xffff) as u16
}
