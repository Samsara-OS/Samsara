// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! nvme register, queue-entry and command constants.

#![allow(missing_docs)]

pub const SQ_ENTRY_SIZE: usize = 0x40;

pub const CQ_ENTRY_SIZE: usize = 0x10;

pub const DOORBELL_OFFSET: usize = 0x1000;

pub const SQ_TAIL_DOORBELL: usize = 0;

pub const CQ_HEAD_DOORBELL: usize = 4;

// ---- MMIO register offsets -------------------------------------------------

pub const REG_CAP: usize = 0x00;
pub const REG_VS: usize = 0x08;
pub const REG_INTMS: usize = 0x0c;
pub const REG_INTMC: usize = 0x10;
pub const REG_CC: usize = 0x14;
pub const REG_CSTS: usize = 0x1c;
pub const REG_AQA: usize = 0x24;
pub const REG_ASQ: usize = 0x28;
pub const REG_ACQ: usize = 0x30;

// ---- CAP fields ------------------------------------------------------------

pub const CAP_MQES_SHIFT: u32 = 0;
pub const CAP_MQES_MASK: u64 = 0xffff;
pub const CAP_CQR_SHIFT: u32 = 16;
pub const CAP_TO_SHIFT: u32 = 24;
pub const CAP_TO_MASK: u64 = 0xff;
pub const CAP_DSTRD_SHIFT: u32 = 32;
pub const CAP_DSTRD_MASK: u64 = 0xf;
pub const CAP_MPSMIN_SHIFT: u32 = 48;
pub const CAP_MPSMIN_MASK: u64 = 0xf;
pub const CAP_MPSMAX_SHIFT: u32 = 52;
pub const CAP_MPSMAX_MASK: u64 = 0xf;

// ---- CC fields -------------------------------------------------------------

pub const CC_EN_SHIFT: u32 = 0;
pub const CC_MPS_SHIFT: u32 = 7;
pub const CC_MPS_MASK: u32 = 0xf;
pub const CC_IOCQES_SHIFT: u32 = 20;
pub const CC_IOSQES_SHIFT: u32 = 16;

// ---- CSTS fields -----------------------------------------------------------

pub const CSTS_RDY_SHIFT: u32 = 0;
pub const CSTS_CFS_SHIFT: u32 = 1;
pub const CSTS_SHST_SHIFT: u32 = 2;

// ---- AQA fields ------------------------------------------------------------

pub const AQA_ASQS_SHIFT: u32 = 16;
pub const AQA_ACQS_SHIFT: u32 = 0;

// ---- Admin command set -----------------------------------------------------

pub const ADMIN_DELETE_SQ: u8 = 0x00;
pub const ADMIN_CREATE_SQ: u8 = 0x01;
pub const ADMIN_DELETE_CQ: u8 = 0x04;
pub const ADMIN_CREATE_CQ: u8 = 0x05;
pub const ADMIN_IDENTIFY: u8 = 0x06;
pub const ADMIN_SET_FEATURES: u8 = 0x09;
pub const ADMIN_GET_FEATURES: u8 = 0x0a;

// ---- Generic NVM command set -----------------------------------------------

pub const NVM_FLUSH: u8 = 0x00;
pub const NVM_WRITE: u8 = 0x01;
pub const NVM_READ: u8 = 0x02;

// ---- Identify constants ----------------------------------------------------

pub const IDENT_CNS_NS_LIST: u8 = 2;
pub const IDENT_CNS_NAMESPACE: u8 = 0;
pub const IDENT_CNS_CONTROLLER: u8 = 1;

// ---- Identify structure offsets --------------------------------------------

pub const IDENT_SERIAL_OFF: usize = 4;
pub const IDENT_MODEL_OFF: usize = 24;
pub const IDENT_FWREV_OFF: usize = 64;
pub const IDENT_NN_OFF: usize = 516;
pub const IDENT_MDTS_OFF: usize = 77;
pub const IDENT_NSZE_OFF: usize = 0;
pub const IDENT_FLBAS_OFF: usize = 26;
pub const IDENT_LBAF_OFF: usize = 128;
pub const LBAF_LBADS_SHIFT: u32 = 16;

// ---- Completion entry fields -----------------------------------------------

pub const CQE_RESULT_OFF: usize = 0;
pub const CQE_DW2_OFF: usize = 8;
pub const CQE_DW3_OFF: usize = 12;

// ---- CQE DW3 field extraction ----------------------------------------------

#[inline]
pub fn cqe_cid(dw3: u32) -> u16 {
    (dw3 & 0xffff) as u16
}

#[inline]
pub fn cqe_phase(dw3: u32) -> u8 {
    ((dw3 >> 16) & 1) as u8
}

#[inline]
pub fn cqe_status(dw3: u32) -> u16 {
    ((dw3 >> 17) & 0x7fff) as u16
}

#[inline]
pub fn cqe_sqid(dw2: u32) -> u16 {
    ((dw2 >> 16) & 0xffff) as u16
}

#[inline]
pub fn cqe_sqhead(dw2: u32) -> u16 {
    (dw2 & 0xffff) as u16
}
