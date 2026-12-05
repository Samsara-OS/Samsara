// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! sata port implementation — ata command execution.

#![no_std]
#![allow(missing_docs)]

extern crate alloc;

use core::ptr::NonNull;
use core::sync::atomic::{AtomicU32, Ordering};
use alloc::vec::Vec;
use alloc::boxed::Box;
use alloc::sync::Arc;

use driver_common::{DriverError, DriverResult, alloc_dma_pages, free_dma_pages, phys_to_virt};
use crate::ahci::{AhciRegisters, AhciPortRegisters, AhciCommandHeader, AHCI_CMD_FIS_LEN, AHCI_CMD_WRITE};
use crate::ata::{IdentifyData, CommandTable, PrdtEntry, build_read_dma_ext_fis, build_write_dma_ext_fis, build_flush_cache_ext_fis, build_identify_fis, build_set_features_fis, status};

pub struct SataPort {
    controller: NonNull<AhciRegisters>,
    port_num: u8,
    port_regs: NonNull<AhciPortRegisters>,
    cmd_slot: u32,
}

impl SataPort {
    pub fn new(port_num: u8) -> DriverResult<Self> {
        // placeholder; real ports come from ahci.rs via from_ahci_port.
        Err(DriverError::NotSupported)
    }
    
    pub(crate) fn from_ahci_port(controller: NonNull<AhciRegisters>, port_num: u8) -> Self {
        let port_regs = unsafe { 
            NonNull::new_unchecked(
                &(*controller.as_ptr()).ports[port_num as usize] as *const AhciPortRegisters as *mut AhciPortRegisters
            )
        };
        
        Self {
            controller,
            port_num,
            port_regs,
            cmd_slot: 0,
        }
    }
    
    fn port_regs(&self) -> &AhciPortRegisters {
        unsafe { self.port_regs.as_ref() }
    }
    
    fn wait_ready(&self, timeout_ms: u32) -> DriverResult<()> {
        let port_regs = self.port_regs();
        let mut timeout = timeout_ms * 1000;
        
        loop {
            let ssts = port_regs.ssts.load(Ordering::Acquire);
            let det = (ssts >> 0) & 0xF;
            if det != 3 {
                return Err(DriverError::NotFound);
            }
            
            let tfd = port_regs.tfd.load(Ordering::Acquire);
            if (tfd & (status::BSY | status::DRQ)) == 0 {
                return Ok(());
            }
            
            if timeout == 0 {
                return Err(DriverError::Timeout);
            }
            timeout -= 1;
            core::hint::spin_loop();
        }
    }
    
    fn find_free_slot(&self) -> Option<u32> {
        let port_regs = self.port_regs();
        let ci = port_regs.ci.load(Ordering::Acquire);
        let sact = port_regs.sact.load(Ordering::Acquire);
        let used = ci | sact;
        
        for i in 0..32 {
            if (used >> i) & 1 == 0 {
                return Some(i);
            }
        }
        None
    }
    
    fn execute_command(&mut self, fis: [u8; 64], prdt: &[PrdtEntry], is_write: bool) -> DriverResult<()> {
        let slot = self.find_free_slot().ok_or(DriverError::Busy)?;
        self.cmd_slot = slot;
        
        let port_regs = self.port_regs();
        
        let clb = port_regs.clb.load(Ordering::Acquire) as u64 | 
                  ((port_regs.clbu.load(Ordering::Acquire) as u64) << 32);
        let cmd_header_ptr = unsafe { phys_to_virt(clb) } as *mut AhciCommandHeader;
        let cmd_header = unsafe { &mut *cmd_header_ptr.add(slot as usize) };
        
        let ctba = cmd_header.ctba as u64 | ((cmd_header.ctbau as u64) << 32);
        let cmd_table_ptr = unsafe { phys_to_virt(ctba) } as *mut CommandTable;
        let cmd_table = unsafe { &mut *cmd_table_ptr };
        
        unsafe { core::ptr::write_bytes(cmd_table as *mut _ as *mut u8, 0, core::mem::size_of::<CommandTable>()) };
        
        cmd_table.cfis.copy_from_slice(&fis);
        
        // command header flags: cfl = 5 dwords (64-byte register h2d fis),
        // plus the w bit for writes. a command with cfl == 0 is dropped by
        // the controller without an error interrupt, leaving ci set and the
        // wait below spinning to timeout.
        cmd_header.opts = AHCI_CMD_FIS_LEN | if is_write { AHCI_CMD_WRITE } else { 0 };
        cmd_header.prdtl = prdt.len() as u16;
        cmd_header.prdbc = 0;
        for (i, entry) in prdt.iter().enumerate() {
            if i >= 64 {
                return Err(DriverError::InvalidArgument);
            }
            cmd_table.prdt[i] = *entry;
        }
        
        // clear any stale interrupt status before issuing
        port_regs.is.store(0xFFFFFFFF, Ordering::Release);
        
        port_regs.ci.fetch_or(1u32 << slot, Ordering::Release);
        
        // wait for completion
        self.wait_for_completion(slot, is_write)
    }
    
    fn wait_for_completion(&self, slot: u32, _is_write: bool) -> DriverResult<()> {
        let port_regs = self.port_regs();
        let mut timeout = 10000000; // ~10s
        
        loop {
            let is = port_regs.is.load(Ordering::Acquire);
            
            // error bits: tfes/hbfs/hbds/ifs/infs/rcs
            if is & ((1u32 << 30) | (1u32 << 26) | (1u32 << 25) | (1u32 << 24) | (1u32 << 23) | (1u32 << 22)) != 0 {
                let serr = port_regs.serr.load(Ordering::Acquire);
                let tfd = port_regs.tfd.load(Ordering::Acquire);
                driver_common::kerror!(
                    "sata: port {} error: is={:08x} serr={:08x} tfd={:08x}",
                    self.port_num, is, serr, tfd
                );
                // clear the error bits so the port stays usable
                port_regs.is.store(is, Ordering::Release);
                return Err(DriverError::IoError);
            }
            
            let ci = port_regs.ci.load(Ordering::Acquire);
            if (ci >> slot) & 1 == 0 {
                // ci cleared but tfd.err means the command failed
                let tfd = port_regs.tfd.load(Ordering::Acquire);
                if tfd & status::ERR != 0 {
                    return Err(DriverError::IoError);
                }
                return Ok(());
            }
            
            if timeout == 0 {
                return Err(DriverError::Timeout);
            }
            timeout -= 1;
            core::hint::spin_loop();
        }
    }
    
    pub fn identify(&mut self) -> DriverResult<IdentifyData> {
        let buf_pages = 1;
        let buf_phys = unsafe { alloc_dma_pages(buf_pages) }.ok_or(DriverError::OutOfMemory)?;
        let buf_virt = unsafe { phys_to_virt(buf_phys) } as *mut u8;
        
        let prdt = [PrdtEntry::new(buf_phys, 512, true)];
        
        let fis = build_identify_fis();
        
        self.execute_command(fis, &prdt, false)?;
        
        let identify = IdentifyData::from_bytes(unsafe { core::slice::from_raw_parts(buf_virt, 512) })
            .ok_or(DriverError::IoError)?;
        
        unsafe { free_dma_pages(buf_phys, buf_pages); }
        
        Ok(identify)
    }
    
    pub fn read_sectors(&mut self, lba: u64, count: usize, buf: &mut [u8]) -> DriverResult<usize> {
        if count == 0 || count > 65535 {
            return Err(DriverError::InvalidArgument);
        }
        
        let byte_count = count * 512;

        // the caller's buffer is kernel-heap memory: outside the physmap
        // (virt_to_phys can't map it) and not physically contiguous. stage
        // through dma pages, chunked to one command's prdt (64 entries x 4k).
        const MAX_CHUNK: usize = 64 * 4096;
        let mut done = 0usize;
        let mut lba_cur = lba;
        while done < byte_count {
            let chunk_bytes = (byte_count - done).min(MAX_CHUNK);
            let pages = chunk_bytes.div_ceil(4096);
            let staging_phys = unsafe { alloc_dma_pages(pages) }.ok_or(DriverError::OutOfMemory)?;
            let staging_virt = unsafe { phys_to_virt(staging_phys) } as *mut u8;
            let sectors = chunk_bytes / 512;
        
        let prdt = [PrdtEntry::new(staging_phys, chunk_bytes as u32, true)];
        let fis = build_read_dma_ext_fis(lba_cur, sectors as u16);

        if let Err(e) = self.execute_command(fis, &prdt, false) {
            driver_common::kerror!(
                "sata: read lba={} sectors={} failed: {:?}",
                lba_cur, sectors, e
            );
            unsafe { free_dma_pages(staging_phys, pages) };
            return Err(e);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(staging_virt, buf.as_mut_ptr().add(done), chunk_bytes);
            free_dma_pages(staging_phys, pages);
        }
        done += chunk_bytes;
        lba_cur += sectors as u64;
        }
        Ok(count)
    }

    pub fn write_sectors(&mut self, lba: u64, count: usize, buf: &[u8]) -> DriverResult<usize> {
        if count == 0 || count > 65535 {
            return Err(DriverError::InvalidArgument);
        }
        
        let byte_count = count * 512;

        // same staging as read_sectors: heap buffers aren't dma-addressable.
        const MAX_CHUNK: usize = 64 * 4096;
        let mut done = 0usize;
        let mut lba_cur = lba;
        while done < byte_count {
            let chunk_bytes = (byte_count - done).min(MAX_CHUNK);
            let pages = chunk_bytes.div_ceil(4096);
            let staging_phys = unsafe { alloc_dma_pages(pages) }.ok_or(DriverError::OutOfMemory)?;
            let staging_virt = unsafe { phys_to_virt(staging_phys) } as *mut u8;
            let sectors = chunk_bytes / 512;

            unsafe {
                core::ptr::copy_nonoverlapping(buf.as_ptr().add(done), staging_virt, chunk_bytes);
            }
        // plain write_dma_ext: fua is only a write-ordering hint and
        // flush_cache covers durability; some implementations (qemu's ide)
        // don't do fua and abort every such write with abrt.
        let prdt = [PrdtEntry::new(staging_phys, chunk_bytes as u32, true)];
        let fis = build_write_dma_ext_fis(lba_cur, sectors as u16, false);

        if let Err(e) = self.execute_command(fis, &prdt, true) {
            driver_common::kerror!(
                "sata: write lba={} sectors={} failed: {:?}",
                lba_cur, sectors, e
            );
            unsafe { free_dma_pages(staging_phys, pages) };
            return Err(e);
        }
        unsafe { free_dma_pages(staging_phys, pages) };
        done += chunk_bytes;
        lba_cur += sectors as u64;
        }
        Ok(count)
    }
    
    pub fn flush_cache(&mut self) -> DriverResult<()> {
        let fis = build_flush_cache_ext_fis();
        let prdt: [PrdtEntry; 0] = [];
        self.execute_command(fis, &prdt, false)
    }
    
    pub fn set_features(&mut self, feature: u8, count: u16) -> DriverResult<()> {
        let fis = build_set_features_fis(feature, count);
        let prdt: [PrdtEntry; 0] = [];
        self.execute_command(fis, &prdt, false)
    }
}
