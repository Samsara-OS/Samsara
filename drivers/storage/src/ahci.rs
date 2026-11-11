// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! AHCI (Advanced Host Controller Interface) implementation.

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

// The controller/port structs hold MMIO pointers (`NonNull`) and are shared
unsafe impl Send for AhciController {}
unsafe impl Sync for AhciController {}
unsafe impl Send for AhciPort {}
unsafe impl Sync for AhciPort {}
unsafe impl Send for SataPort {}
unsafe impl Sync for SataPort {}
use crate::port::SataPort;

#[repr(C)]
pub struct AhciRegisters {
    pub cap: AtomicU32,        // 0x00: Host Capabilities
    pub ghc: AtomicU32,        // 0x04: Global Host Control
    pub is: AtomicU32,         // 0x08: Interrupt Status
    pub pi: AtomicU32,         // 0x0C: Ports Implemented
    pub vs: AtomicU32,         // 0x10: Version
    pub ccc_ctl: AtomicU32,    // 0x14: Command Completion Coalescing Control
    pub ccc_pts: AtomicU32,    // 0x18: Command Completion Coalescing Ports
    pub em_loc: AtomicU32,     // 0x1C: Enclosure Management Location
    pub em_ctl: AtomicU32,     // 0x20: Enclosure Management Control
    pub cap2: AtomicU32,       // 0x24: Host Capabilities Extended
    pub bohc: AtomicU32,       // 0x28: BIOS/OS Handoff Control and Status
    // Pad 0x2C..0x100: the AHCI spec reserves this gap for NVMHCI and the
    // port registers begin at 0x100 (stride 0x80). The previous padding
    // stopped at 0xA0, shifting every port onto reserved HBA memory --
    // QEMU returns 0 for reads there and ignores writes, so all ports
    // looked empty no matter what the engine code did.
    _reserved: [u8; 0x100 - 0x2C],
    pub ports: [AhciPortRegisters; 32], // 0x100 - 0x10FF
}

#[repr(C)]
pub struct AhciPortRegisters {
    pub clb: AtomicU32,        // 0x00: Command List Base Address
    pub clbu: AtomicU32,       // 0x04: Command List Base Address Upper 32 bits
    pub fb: AtomicU32,         // 0x08: FIS Base Address
    pub fbu: AtomicU32,        // 0x0C: FIS Base Address Upper 32 bits
    pub is: AtomicU32,         // 0x10: Interrupt Status
    pub ie: AtomicU32,         // 0x14: Interrupt Enable
    pub cmd: AtomicU32,        // 0x18: Command and Status
    _reserved0: AtomicU32,     // 0x1C: Reserved
    pub tfd: AtomicU32,        // 0x20: Task File Data
    pub sig: AtomicU32,        // 0x24: Signature
    pub ssts: AtomicU32,       // 0x28: Serial ATA Status
    pub sctl: AtomicU32,       // 0x2C: Serial ATA Control
    pub serr: AtomicU32,       // 0x30: Serial ATA Error
    pub sact: AtomicU32,       // 0x34: Serial ATA Active
    pub ci: AtomicU32,         // 0x38: Command Issue
    pub sntf: AtomicU32,       // 0x3C: SNotification Register
    pub fbs: AtomicU32,        // 0x40: FIS-based Switching Control
    pub devslp: AtomicU32,     // 0x44: Device Sleep
    _reserved1: [AtomicU32; 11], // 0x48 - 0x70
    pub vs: [AtomicU32; 4],    // 0x74 - 0x80: Vendor Specific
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
        
        // HBA Reset: GHC.HR is bit 0, and the bit clears itself when the
        // reset completes. (Bit 31 is GHC.AE, AHCI Enable, which stays set
        // -- waiting for it to clear would be a guaranteed timeout.)
        regs.ghc.fetch_or(1u32, Ordering::Release);
        let mut timeout = 10_000;
        while regs.ghc.load(Ordering::Acquire) & 1 != 0 {
            core::hint::spin_loop();
            timeout -= 1;
            if timeout == 0 {
                return Err(DriverError::Timeout);
            }
        }
        
        // Enable AHCI mode: GHC.AE (bit 31), set after the reset and left on.
        regs.ghc.fetch_or(1u32 << 31, Ordering::Release);
        
        // Initialize each implemented port. A port with no device reports
        // NotFound and stays empty -- one empty slot must not sink the
        // controller.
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
        
        // Allocate command list (32 commands, 1024 bytes each, 1K aligned)
        let cmd_list_pages = 1;
        let cmd_list_phys = unsafe { alloc_dma_pages(cmd_list_pages) }.ok_or(DriverError::OutOfMemory)?;
        let cmd_list_virt = unsafe { phys_to_virt(cmd_list_phys) } as *mut u8;
        unsafe { core::ptr::write_bytes(cmd_list_virt, 0, 1024) };
        
        // Allocate FIS receive area (256 bytes, 256-byte aligned)
        let fis_pages = 1;
        let fis_phys = unsafe { alloc_dma_pages(fis_pages) }.ok_or(DriverError::OutOfMemory)?;
        let fis_virt = unsafe { phys_to_virt(fis_phys) } as *mut u8;
        unsafe { core::ptr::write_bytes(fis_virt, 0, 256) };
        
        // Allocate command tables (32 tables, each up to 4KB)
        let mut cmd_tables = Vec::with_capacity(32);
        for _ in 0..32 {
            let table_phys = unsafe { alloc_dma_pages(1) }.ok_or(DriverError::OutOfMemory)?;
            let table_virt = unsafe { phys_to_virt(table_phys) } as *mut u8;
            unsafe { core::ptr::write_bytes(table_virt, 0, 4096) };
            cmd_tables.push(table_phys);
        }
        
        // Setup command list entries
        for i in 0..32 {
            let entry_ptr = unsafe { cmd_list_virt.add(i * 32) } as *mut AhciCommandHeader;
            unsafe {
                // CFL = 5 dwords: every FIS we submit is a 64-byte
                // register H2D. The W bit is per-command, set at issue
                // time in SataPort::execute_command.
                (*entry_ptr).opts = AHCI_CMD_FIS_LEN;
                (*entry_ptr).prdtl = 0;
                (*entry_ptr).ctba = cmd_tables[i] as u32;
                (*entry_ptr).ctbau = (cmd_tables[i] >> 32) as u32;
            }
        }
        
        // Program port registers
        port_regs.clb.store(cmd_list_phys as u32, Ordering::Release);
        port_regs.clbu.store((cmd_list_phys >> 32) as u32, Ordering::Release);
        port_regs.fb.store(fis_phys as u32, Ordering::Release);
        port_regs.fbu.store((fis_phys >> 32) as u32, Ordering::Release);
        
        // Clear any pending interrupts
        port_regs.is.store(0xFFFFFFFF, Ordering::Release);
        
        // Enable interrupts
        port_regs.ie.store(
            (1u32 << 30) | // TFES
            (1u32 << 26) | // HBFS
            (1u32 << 25) | // HBDS
            (1u32 << 24) | // IFS
            (1u32 << 23) | // INFS
            (1u32 << 22) | // RCS
            (1u32 << 7)  | // DMPS
            (1u32 << 6)  | // PRCS
            (1u32 << 5)  | // UFS
            (1u32 << 4)  | // SDBS
            (1u32 << 3)  | // DSS
            (1u32 << 2)  | // PSS
            (1u32 << 1)  | // DHS
            (1u32 << 0),   // DPS
            Ordering::Release
        );
        
        // Issue a COMRESET before the engine starts: emulated controllers
        // (QEMU's AHCI among them) hold the link down after an HBA reset
        // until the software pulses SCTL.DET 1 -> 0, and the emulated
        // port reset also clears CMD.ST/FRE -- so anything started before
        // the pulse would be turned back off again under it.
        let saved_sctl = port_regs.sctl.load(Ordering::Acquire) & !0xF;
        port_regs.sctl.store(saved_sctl | 1, Ordering::Release); // DET=1: COMRESET
        let mut pause = 10_000; // ~1 ms of spin
        while pause != 0 {
            core::hint::spin_loop();
            pause -= 1;
        }
        port_regs.sctl.store(saved_sctl, Ordering::Release); // DET=0: idle

        // Wait for the link to come up: DET == 3 is device present with
        // communication established. A port that stays down is NotFound --
        // an empty slot, not an error (the controller init skips those).
        let mut timeout = 1_000_000;
        loop {
            let ssts = port_regs.ssts.load(Ordering::Acquire);
            if (ssts >> 0) & 0xF == 3 {
                break;
            }
            if timeout == 0 {
                return Err(DriverError::NotFound);
            }
            timeout -= 1;
            core::hint::spin_loop();
        }

        // IPM is the interface power state and informational for a host
        // that does no power management -- some implementations report
        // 2 (Partial) while idle -- so it is logged, not required.
        let ipm = (port_regs.ssts.load(Ordering::Acquire) >> 8) & 0xF;
        if ipm != 1 {
            driver_common::kinfo!(
                "ahci: port {} device present, ipm={} (expected 1), continuing",
                port_num, ipm
            );
        }

        // Start port (FRE and ST) -- after the COMRESET, since the link
        // reset cleared both bits on the emulated controller, and a
        // command issued with the engine off never completes.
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
    
    pub fn is_present(&self) -> bool {
        let regs = unsafe { self.controller.as_ref() };
        let port_regs = &regs.ports[self.port_num as usize];
        let ssts = port_regs.ssts.load(Ordering::Acquire);
        // DET == 3 is device presence; IPM is the interface power state,
        // informational for a host that does no power management.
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
        
        // Stop port
        port_regs.cmd.fetch_and(!((1u32 << 4) | (1u32 << 0)), Ordering::Release);
        
        // Free DMA memory
        unsafe { free_dma_pages(self.cmd_list_phys, 1); }
        unsafe { free_dma_pages(self.fis_phys, 1); }
        for &table in &self.cmd_tables {
            unsafe { free_dma_pages(table, 1); }
        }
    }
}

// Command list entry, one per slot (stride 32 bytes). The hardware
// layout is: dword 0 = flags word (CFL, the command FIS length in
// dwords, bits 0..4; A bit 5; W bit 6; P bit 7; R bit 8; B bit 9;
// C bit 10; PMP bits 12..15), dword 1 = PRDTL, dword 2 = PRDBC,
// dword 3 = CTBA, dword 4 = CTBAU. The previous byte-wise layout put
// prdtl at offset 10 and left the flags word unwritten, so every
// command advertised CFL == 0 -- emulated controllers drop such
// commands silently (no error interrupt, CI never clears).
#[repr(C)]
pub struct AhciCommandHeader {
    pub opts: u16,      // Flags: CFL (bits 0..4), A, W, P, R, B, C, PMP
    pub prdtl: u16,     // Physical Region Descriptor Table Length
    pub prdbc: u32,     // Physical Region Descriptor Byte Count
    pub ctba: u32,      // Command Table Base Address
    pub ctbau: u32,     // Command Table Base Address Upper
    rsv: [u32; 4],
}

// CFL for the register H2D FIS we submit (64 bytes / 4), and the W bit
// marking a host->device (write) transfer.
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
