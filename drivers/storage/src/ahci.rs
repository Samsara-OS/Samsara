// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! ahci (advanced host controller interface) implementation.

#![no_std]
#![allow(missing_docs)]

extern crate alloc;

use core::ptr::NonNull;
use core::sync::atomic::{AtomicU32, Ordering};
use alloc::vec::Vec;
use alloc::boxed::Box;
use alloc::sync::Arc;
use spin::Mutex;

use driver_common::{DriverError, DriverResult, alloc_dma_pages, free_dma_pages, phys_to_virt, virt_to_phys, PciDeviceInfo};

// the controller/port structs hold raw mmio pointers (nonnull) and are
// shared across threads.
unsafe impl Send for AhciController {}
unsafe impl Sync for AhciController {}
unsafe impl Send for AhciPort {}
unsafe impl Sync for AhciPort {}
unsafe impl Send for SataPort {}
unsafe impl Sync for SataPort {}
use crate::port::SataPort;

#[repr(C)]
pub struct AhciRegisters {
    pub cap: AtomicU32,        // 0x00: host capabilities
    pub ghc: AtomicU32,        // 0x04: global host control
    pub is: AtomicU32,         // 0x08: interrupt status
    pub pi: AtomicU32,         // 0x0c: ports implemented
    pub vs: AtomicU32,         // 0x10: version
    pub ccc_ctl: AtomicU32,    // 0x14: command completion coalescing control
    pub ccc_pts: AtomicU32,    // 0x18: command completion coalescing ports
    pub em_loc: AtomicU32,     // 0x1c: enclosure management location
    pub em_ctl: AtomicU32,     // 0x20: enclosure management control
    pub cap2: AtomicU32,       // 0x24: host capabilities extended
    pub bohc: AtomicU32,       // 0x28: bios/os handoff control and status
    // pad 0x2c..0x100: ahci reserves this gap and the port registers begin
    // at 0x100 (stride 0x80). padding that stopped at 0xa0 shifted every
    // port onto reserved hba memory -- qemu reads 0 there and ignores
    // writes, so all ports looked empty no matter what the engine code did.
    _reserved: [u8; 0x100 - 0x2C],
    pub ports: [AhciPortRegisters; 32], // 0x100 - 0x10FF
}

#[repr(C)]
pub struct AhciPortRegisters {
    pub clb: AtomicU32,        // 0x00: command list base address
    pub clbu: AtomicU32,       // 0x04: command list base address upper 32 bits
    pub fb: AtomicU32,         // 0x08: fis base address
    pub fbu: AtomicU32,        // 0x0c: fis base address upper 32 bits
    pub is: AtomicU32,         // 0x10: interrupt status
    pub ie: AtomicU32,         // 0x14: interrupt enable
    pub cmd: AtomicU32,        // 0x18: command and status
    _reserved0: AtomicU32,     // 0x1c: reserved
    pub tfd: AtomicU32,        // 0x20: task file data
    pub sig: AtomicU32,        // 0x24: signature
    pub ssts: AtomicU32,       // 0x28: serial ata status
    pub sctl: AtomicU32,       // 0x2c: serial ata control
    pub serr: AtomicU32,       // 0x30: serial ata error
    pub sact: AtomicU32,       // 0x34: serial ata active
    pub ci: AtomicU32,         // 0x38: command issue
    pub sntf: AtomicU32,       // 0x3c: snotification register
    pub fbs: AtomicU32,        // 0x40: fis-based switching control
    pub devslp: AtomicU32,     // 0x44: device sleep
    _reserved1: [AtomicU32; 11], // 0x48 - 0x70
    pub vs: [AtomicU32; 4],    // 0x74 - 0x80: vendor specific
}

pub struct AhciController {
    registers: NonNull<AhciRegisters>,
    ports: Vec<Option<Arc<AhciPort>>>,
    num_ports: u32,
    cap: u32,
    cap2: u32,
}

impl AhciController {
    pub fn new(pci_dev: PciDeviceInfo) -> DriverResult<Self> {
        let bar5 = pci_dev.bar.get(5).copied().unwrap_or(0);
        if bar5 == 0 {
            return Err(DriverError::HardwareFault);
        }
        
        let regs_ptr = unsafe { phys_to_virt(bar5) } as *mut AhciRegisters;
        let registers = NonNull::new(regs_ptr).ok_or(DriverError::HardwareFault)?;
        
        let cap = unsafe { registers.as_ref().cap.load(Ordering::Acquire) };
        let cap2 = unsafe { registers.as_ref().cap2.load(Ordering::Acquire) };
        let pi = unsafe { registers.as_ref().pi.load(Ordering::Acquire) };
        
        let num_ports = (0..32).filter(|i| (pi >> i) & 1 == 1).count() as u32;
        
        let mut controller = Self {
            registers,
            ports: Vec::with_capacity(num_ports as usize),
            num_ports,
            cap,
            cap2,
        };
        
        controller.init()?;
        Ok(controller)
    }
    
    fn init(&mut self) -> DriverResult<()> {
        let regs = unsafe { self.registers.as_mut() };
        
        // hba reset: ghc.hr is bit 0 and self-clears when the reset
        // completes. bit 31 is ghc.ae, which must stay set -- waiting on it
        // would be a guaranteed timeout.
        regs.ghc.fetch_or(1u32, Ordering::Release);
        let mut timeout = 10_000;
        while regs.ghc.load(Ordering::Acquire) & 1 != 0 {
            core::hint::spin_loop();
            timeout -= 1;
            if timeout == 0 {
                return Err(DriverError::Timeout);
            }
        }
        
        // enable ahci mode: ghc.ae (bit 31), after the reset, left on.
        regs.ghc.fetch_or(1u32 << 31, Ordering::Release);
        
        // init each implemented port; an empty port must not sink the
        // controller, so NotFound just leaves the slot empty.
        let pi = regs.pi.load(Ordering::Acquire);
        for i in 0..32 {
            if (pi >> i) & 1 == 1 {
                match AhciPort::new(self.registers, i as u8) {
                    Ok(port) => self.ports.push(Some(Arc::new(port))),
                    Err(DriverError::NotFound) => {
                        driver_common::kinfo!("ahci: port {} has no device", i);
                        self.ports.push(None);
                    }
                    Err(e) => return Err(e),
                }
            } else {
                self.ports.push(None);
            }
        }
        
        Ok(())
    }
    
    pub fn ports(&self) -> &[Option<Arc<AhciPort>>] {
        &self.ports
    }
}

pub struct AhciPort {
    controller: NonNull<AhciRegisters>,
    port_num: u8,
    cmd_list_phys: u64,
    fis_phys: u64,
    cmd_tables: Vec<u64>,
    sata_port: Arc<Mutex<SataPort>>,
}

impl AhciPort {
    fn new(controller: NonNull<AhciRegisters>, port_num: u8) -> DriverResult<Self> {
        let regs = unsafe { controller.as_ref() };
        let port_regs = &regs.ports[port_num as usize];
        
        // command list: 32 commands, 1024 bytes, 1k aligned
        let cmd_list_pages = 1;
        let cmd_list_phys = unsafe { alloc_dma_pages(cmd_list_pages) }.ok_or(DriverError::OutOfMemory)?;
        let cmd_list_virt = unsafe { phys_to_virt(cmd_list_phys) } as *mut u8;
        unsafe { core::ptr::write_bytes(cmd_list_virt, 0, 1024) };
        
        // fis receive area: 256 bytes, 256-byte aligned
        let fis_pages = 1;
        let fis_phys = unsafe { alloc_dma_pages(fis_pages) }.ok_or(DriverError::OutOfMemory)?;
        let fis_virt = unsafe { phys_to_virt(fis_phys) } as *mut u8;
        unsafe { core::ptr::write_bytes(fis_virt, 0, 256) };
        
        // command tables: 32 tables, up to 4k each
        let mut cmd_tables = Vec::with_capacity(32);
        for _ in 0..32 {
            let table_phys = unsafe { alloc_dma_pages(1) }.ok_or(DriverError::OutOfMemory)?;
            let table_virt = unsafe { phys_to_virt(table_phys) } as *mut u8;
            unsafe { core::ptr::write_bytes(table_virt, 0, 4096) };
            cmd_tables.push(table_phys);
        }
        
        // command list entries
        for i in 0..32 {
            let entry_ptr = unsafe { cmd_list_virt.add(i * 32) } as *mut AhciCommandHeader;
            unsafe {
                // cfl = 5 dwords: every fis we submit is a 64-byte register
                // h2d. the w bit is per-command, set at issue time in
                // SataPort::execute_command.
                (*entry_ptr).opts = AHCI_CMD_FIS_LEN;
                (*entry_ptr).prdtl = 0;
                (*entry_ptr).ctba = cmd_tables[i] as u32;
                (*entry_ptr).ctbau = (cmd_tables[i] >> 32) as u32;
            }
        }
        
        // program the port registers
        port_regs.clb.store(cmd_list_phys as u32, Ordering::Release);
        port_regs.clbu.store((cmd_list_phys >> 32) as u32, Ordering::Release);
        port_regs.fb.store(fis_phys as u32, Ordering::Release);
        port_regs.fbu.store((fis_phys >> 32) as u32, Ordering::Release);
        
        // clear any pending interrupts
        port_regs.is.store(0xFFFFFFFF, Ordering::Release);
        
        // enable interrupts
        port_regs.ie.store(
            (1u32 << 30) | // tfes
            (1u32 << 26) | // hbfs
            (1u32 << 25) | // hbds
            (1u32 << 24) | // ifs
            (1u32 << 23) | // infs
            (1u32 << 22) | // rcs
            (1u32 << 7)  | // dmps
            (1u32 << 6)  | // prcs
            (1u32 << 5)  | // ufs
            (1u32 << 4)  | // sdbs
            (1u32 << 3)  | // dss
            (1u32 << 2)  | // pss
            (1u32 << 1)  | // dhs
            (1u32 << 0),   // dps
            Ordering::Release
        );
        
        // comreset before the engine starts: emulated controllers (qemu
        // among them) hold the link down after an hba reset until software
        // pulses sctl.det 1 -> 0, and the pulse also clears cmd.st/fre --
        // anything started earlier would be turned back off under it.
        let saved_sctl = port_regs.sctl.load(Ordering::Acquire) & !0xF;
        port_regs.sctl.store(saved_sctl | 1, Ordering::Release); // DET=1: COMRESET
        let mut pause = 10_000; // ~1 ms of spin
        while pause != 0 {
            core::hint::spin_loop();
            pause -= 1;
        }
        port_regs.sctl.store(saved_sctl, Ordering::Release); // DET=0: idle

        // wait for the link: det == 3 means device present with
        // communication established. a stuck port is notfound -- an empty
        // slot, not an error.  Bound the wait by wall time (an empty q35
        // slot never leaves det 0, and a million spins per empty port cost
        // seconds of boot); the spin cap keeps it finite if the timer is
        // not running yet.
        let deadline = driver_common::millis().saturating_add(250);
        let mut spins: u64 = 0;
        loop {
            let ssts = port_regs.ssts.load(Ordering::Acquire);
            if (ssts >> 0) & 0xF == 3 {
                break;
            }
            spins += 1;
            if spins >= 80_000 || driver_common::millis() >= deadline {
                // empty slot: give back the command/FIS DMA allocated above
                // instead of stranding it behind a port that never existed.
                unsafe {
                    free_dma_pages(cmd_list_phys, 1);
                    free_dma_pages(fis_phys, 1);
                    for &table in &cmd_tables {
                        free_dma_pages(table, 1);
                    }
                }
                return Err(DriverError::NotFound);
            }
            core::hint::spin_loop();
        }

        // ipm is the interface power state, informational for a host that
        // does no power management -- some report 2 (partial) at idle --
        // so it is logged, not required.
        let ipm = (port_regs.ssts.load(Ordering::Acquire) >> 8) & 0xF;
        if ipm != 1 {
            driver_common::kinfo!(
                "ahci: port {} device present, ipm={} (expected 1), continuing",
                port_num, ipm
            );
        }

        // start the engine (fre and st) after the comreset: the link reset
        // cleared both bits, and a command issued with the engine off never
        // completes.
        port_regs.cmd.fetch_or((1u32 << 4) | (1u32 << 0), Ordering::Release);

        let sata_port = SataPort::from_ahci_port(controller, port_num);
        
        Ok(Self {
            controller,
            port_num,
            cmd_list_phys,
            fis_phys,
            cmd_tables,
            sata_port: Arc::new(Mutex::new(sata_port)),
        })
    }
    
    pub fn port_number(&self) -> u8 {
        self.port_num
    }

    pub fn is_present(&self) -> bool {
        let regs = unsafe { self.controller.as_ref() };
        let port_regs = &regs.ports[self.port_num as usize];
        let ssts = port_regs.ssts.load(Ordering::Acquire);
        // det == 3 is device presence; ipm is informational only.
        (ssts >> 0) & 0xF == 3
    }
    
    pub fn sata_port(&self) -> Arc<Mutex<SataPort>> {
        self.sata_port.clone()
    }
}

impl Drop for AhciPort {
    fn drop(&mut self) {
        let regs = unsafe { self.controller.as_ref() };
        let port_regs = &regs.ports[self.port_num as usize];
        
        // stop the engine
        port_regs.cmd.fetch_and(!((1u32 << 4) | (1u32 << 0)), Ordering::Release);
        
        // free dma memory
        unsafe { free_dma_pages(self.cmd_list_phys, 1); }
        unsafe { free_dma_pages(self.fis_phys, 1); }
        for &table in &self.cmd_tables {
            unsafe { free_dma_pages(table, 1); }
        }
    }
}

// command list entry, one per slot (stride 32 bytes): dword 0 = flags
// (cfl bits 0..4, a bit 5, w bit 6, p bit 7, r bit 8, b bit 9, c bit 10,
// pmp bits 12..15), dword 1 = prdtl, dword 2 = prdbc, dword 3 = ctba,
// dword 4 = ctbau. an earlier byte-wise layout put prdtl at offset 10 and
// left the flags word unwritten, so every command advertised cfl == 0 --
// emulated controllers drop those silently (no error interrupt, ci never
// clears).
#[repr(C)]
pub struct AhciCommandHeader {
    pub opts: u16,      // flags: cfl (bits 0..4), a, w, p, r, b, c, pmp
    pub prdtl: u16,     // physical region descriptor table length
    pub prdbc: u32,     // physical region descriptor byte count
    pub ctba: u32,      // command table base address
    pub ctbau: u32,     // command table base address upper
    rsv: [u32; 4],
}

// cfl for a 64-byte register h2d fis, and the w bit for host->device writes.
pub const AHCI_CMD_FIS_LEN: u16 = 5;
pub const AHCI_CMD_WRITE: u16 = 1 << 6;

#[repr(u8)]
enum FisType {
    RegH2D = 0x27,
    RegD2H = 0x34,
    DmaAct = 0x39,
    DmaSetup = 0x41,
    Data = 0x46,
    Bist = 0x58,
    PioSetup = 0x5F,
    DevBits = 0xA1,
}
