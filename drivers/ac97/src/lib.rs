#![no_std]

//! Intel AC'97 controller (ICH NAB/NABM register layout).
//!
//! Playback is done with bus-master DMA. A 32-entry buffer descriptor list
//! describes a circular 128 KiB sample buffer; the PCM-out engine is re-armed
//! whenever the controller marks the list complete (SR_DCH). PIO sample
//! writes do nothing on this hardware and are not used.

use alloc::sync::Arc;
use audio_common::Format;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};
use driver_common::{alloc_dma_pages, kwarn, phys_to_virt, CharDevice, FsError};

extern crate alloc;

// ---- Native Audio Bus (mixer), BAR0 I/O ports -----------------------------
const NAB_RESET: u16 = 0x00;
const NAB_MASTER_VOLUME: u16 = 0x02;
const NAB_PCM_OUT_VOLUME: u16 = 0x18;
const NAB_POWERDOWN: u16 = 0x26;
const NAB_EXT_AUDIO_CTRL: u16 = 0x2a;
const NAB_FRONT_DAC_RATE: u16 = 0x2c;
const EACS_VRA: u16 = 1 << 0;

// ---- Native Audio Bus Master, BAR1 I/O ports ------------------------------
const PO_BDBAR: u16 = 0x10;
const PO_LVI: u16 = 0x15;
const PO_SR: u16 = 0x16;
const PO_CR: u16 = 0x1b;
const GLOB_CNT: u16 = 0x2c;
const GLOB_STA: u16 = 0x30;

const CR_RR: u8 = 1 << 1;
const CR_RPBM: u8 = 1 << 0;
const SR_DCH: u16 = 1 << 0;
const SR_WCLEAR: u16 = (1 << 4) | (1 << 3) | (1 << 2); // FIFOE | BCIS | LVBCI
const GC_WR: u32 = 1 << 2;
const GC_CR: u32 = 1 << 1;
const GS_S0CR: u32 = 1 << 8;

const BDL_ENTRIES: usize = 32;
const BUFFER_BYTES: usize = 4096;
const DMA_ALIGN: u64 = 4;
const TIMEOUT_SPINS: u32 = 1_000_000;

// The lock serializes all access to the UnsafeCell fields.
unsafe impl Send for Ac97 {}
unsafe impl Sync for Ac97 {}

struct Lock(AtomicBool);
impl Lock {
    fn acquire(&self) {
        while self
            .0
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
    }
    fn release(&self) {
        self.0.store(false, Ordering::Release);
    }
}

pub struct Ac97 {
    nab: u16,
    nabm: u16,
    bdl_phys: u64,
    buf_phys: u64,
    buffer: usize,
    fmt: UnsafeCell<Format>,
    running: UnsafeCell<bool>,
    buf_pos: UnsafeCell<usize>,
    lock: Lock,
}

impl Ac97 {
    unsafe fn format(&self) -> &mut Format {
        &mut *self.fmt.get()
    }
    unsafe fn running(&self) -> &mut bool {
        &mut *self.running.get()
    }

    unsafe fn codec_init(&self) {
        // A zero written to the reset register resets the LM4549 mixer.
        audio_common::outw(self.nab + NAB_RESET, 0);
        // Power up ADC/DAC and the mixer; the codec comes up partially
        // powered down and stays silent otherwise.
        audio_common::outw(self.nab + NAB_POWERDOWN, 0);
        // Without variable-rate enable the codec ignores the DAC rate
        // register and renders at a fixed 48 kHz.
        audio_common::outw(self.nab + NAB_EXT_AUDIO_CTRL, EACS_VRA);
        audio_common::outw(self.nab + NAB_FRONT_DAC_RATE, self.format().rate as u16);
        // 0x8000 is mute; zero is maximum volume, unmuted.
        audio_common::outw(self.nab + NAB_MASTER_VOLUME, 0);
        audio_common::outw(self.nab + NAB_PCM_OUT_VOLUME, 0);
    }

    unsafe fn set_rate(&self, rate: u32) {
        self.format().rate = rate;
        audio_common::outw(self.nab + NAB_FRONT_DAC_RATE, rate as u16);
    }

    unsafe fn reset_engine(&self) {
        audio_common::outb(self.nabm + PO_CR, CR_RR);
    }

    /// Publish the whole descriptor list, then start PCM-out DMA.
    unsafe fn start(&self) {
        self.reset_engine();

        let bdl = phys_to_virt(self.bdl_phys) as *mut u32;
        for i in 0..BDL_ENTRIES {
            let address = self.buf_phys + (i * BUFFER_BYTES) as u64;
            let entry = bdl.add(i * 2);
            // AC'97 BDLE: dword 0 is the 32-bit physical buffer address,
            // dword 1 is the length in 16-bit samples (bit 31 = IOC).
            core::ptr::write_volatile(entry, (address as u32) & !3);
            core::ptr::write_volatile(entry.add(1), (BUFFER_BYTES / 2) as u32);
        }

        audio_common::outl(self.nabm + PO_BDBAR, self.bdl_phys as u32);
        audio_common::outb(self.nabm + PO_LVI, (BDL_ENTRIES - 1) as u8);
        // SR bits 2..4 are write-one-to-clear; SR_DCH is read-only.
        audio_common::outw(self.nabm + PO_SR, SR_WCLEAR);
        audio_common::outb(self.nabm + PO_CR, CR_RPBM);
        *self.running() = true;
    }

    unsafe fn stop(&self) {
        audio_common::outb(self.nabm + PO_CR, 0);
        *self.running() = false;
    }

    /// When the last BDLE completes the controller asserts SR_DCH and halts.
    /// Re-arming from the current pivot restarts at the head of the list.
    unsafe fn rearm_if_halted(&self) {
        if audio_common::inw(self.nabm + PO_SR) & SR_DCH != 0 {
            audio_common::outw(self.nabm + PO_SR, SR_WCLEAR);
            audio_common::outb(self.nabm + PO_CR, CR_RPBM);
        }
    }
}

impl CharDevice for Ac97 {
    fn name(&self) -> &'static str {
        "ac97"
    }
    fn read(&self, _buf: &mut [u8]) -> usize {
        0
    }

    fn write(&self, buf: &[u8]) -> usize {
        self.lock.acquire();
        let total = unsafe {
            let capacity = BDL_ENTRIES * BUFFER_BYTES;
            let pos = *self.buf_pos.get();
            let n = buf.len().min(capacity);
            let first = n.min(capacity - pos);
            core::ptr::copy_nonoverlapping(buf.as_ptr(), (self.buffer + pos) as *mut u8, first);
            if n > first {
                core::ptr::copy_nonoverlapping(
                    buf.as_ptr().add(first),
                    self.buffer as *mut u8,
                    n - first,
                );
            }
            *self.buf_pos.get() = (pos + n) % capacity;
            n
        };
        unsafe {
            if !*self.running() {
                self.start();
            } else {
                self.rearm_if_halted();
            }
        }
        self.lock.release();
        total
    }

    fn on_close(&self) {
        self.lock.acquire();
        unsafe {
            if *self.running() {
                self.stop();
            }
            // The BDL is circular; zero it so the last playback doesn't loop.
            core::ptr::write_bytes(self.buffer as *mut u8, 0, BDL_ENTRIES * BUFFER_BYTES);
            *self.buf_pos.get() = 0;
        }
        self.lock.release();
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        self.lock.acquire();
        let fmt = unsafe { self.format() };
        let old_rate = fmt.rate;
        let result = audio_common::handle_ioctl(cmd, data, fmt);
        if result.is_ok() && fmt.rate != old_rate {
            unsafe {
                self.set_rate(fmt.rate);
                if *self.running() {
                    self.stop();
                    self.start();
                }
            }
        }
        self.lock.release();
        result.map_err(|_| FsError::Invalid)
    }
}

pub fn init() {
    let Some(pci) = audio_common::find_class(0x04, 0x01) else {
        return;
    };
    unsafe {
        let command = audio_common::pci_read32(pci.bus, pci.dev, pci.func, 0x04);
        audio_common::pci_write32(pci.bus, pci.dev, pci.func, 0x04, command | 0x07);

        let nab_bar = audio_common::pci_read32(pci.bus, pci.dev, pci.func, 0x10);
        let nabm_bar = audio_common::pci_read32(pci.bus, pci.dev, pci.func, 0x14);
        if nab_bar & 1 == 0 || nabm_bar & 1 == 0 {
            kwarn!("ac97: mixer or bus-master BAR is memory-mapped, cannot drive it");
            return;
        }
        let nab = (nab_bar & 0xfffc) as u16;
        let nabm = (nabm_bar & 0xfffc) as u16;

        // Cold reset. QEMU ignores the request but real ICH hardware needs
        // it; the status bit is read-only so the bounded wait is harmless.
        audio_common::outl(nabm + GLOB_CNT, 0);
        audio_common::outl(nabm + GLOB_CNT, GC_WR | GC_CR);
        let mut spins = 0;
        while audio_common::inl(nabm + GLOB_STA) & GS_S0CR == 0 && spins < TIMEOUT_SPINS {
            spins += 1;
            core::hint::spin_loop();
        }
        audio_common::outl(nabm + GLOB_CNT, 0);

        let bdl_phys = match alloc_dma_pages(1) {
            Some(p) if p % DMA_ALIGN == 0 && p >> 32 == 0 => p,
            _ => {
                kwarn!("ac97: unusable BDL DMA allocation");
                return;
            }
        };
        let buffer_phys = match alloc_dma_pages(BDL_ENTRIES) {
            Some(p) if p % DMA_ALIGN == 0 && p >> 32 == 0 => p,
            _ => {
                kwarn!("ac97: unusable PCM DMA allocation");
                return;
            }
        };
        // The BDL page holds exactly the 32 eight-byte entries; the PCM
        // buffer lives in the separate contiguous allocation after it.
        let buffer = phys_to_virt(buffer_phys) as usize;

        let dev = Arc::new(Ac97 {
            nab,
            nabm,
            bdl_phys,
            buf_phys: buffer_phys,
            buffer,
            fmt: UnsafeCell::new(Format::default()),
            running: UnsafeCell::new(false),
            buf_pos: UnsafeCell::new(0),
            lock: Lock(AtomicBool::new(false)),
        });
        dev.codec_init();
        let _ = driver_common::register_char_device("dsp", dev);
    }
}
