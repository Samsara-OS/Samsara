#![no_std]

use alloc::sync::Arc;
use audio_common::Format;
use core::sync::atomic::{AtomicBool, Ordering};
use driver_common::{alloc_dma_pages, map_device_mmio, phys_to_virt, CharDevice, FsError};

extern crate alloc;

const CORB: usize = 0x40;
const RIRB: usize = 0x58;
const SD0: usize = 0x100;

struct Lock(AtomicBool);
impl Lock {
    fn acquire(&self) {
        while self.0.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            core::hint::spin_loop();
        }
    }
    fn release(&self) { self.0.store(false, Ordering::Release); }
}

struct Mmio { base: usize }

impl Mmio {
    unsafe fn rd32(&self, o: usize) -> u32 {
        core::ptr::read_volatile((self.base + o) as *const u32)
    }
    unsafe fn wr32(&self, o: usize, v: u32) {
        core::ptr::write_volatile((self.base + o) as *mut u32, v);
    }
    unsafe fn wr16(&self, o: usize, v: u16) {
        core::ptr::write_volatile((self.base + o) as *mut u16, v);
    }
    unsafe fn wr8(&self, o: usize, v: u8) {
        core::ptr::write_volatile((self.base + o) as *mut u8, v);
    }
}

pub struct Hda {
    io: Mmio,
    buffer: usize,
    fmt: Format,
    lock: Lock,
}

impl Hda {
    fn start(&self) {
        let rate = self.fmt.rate;
        let channels = self.fmt.channels.min(2) as u32;
        let bits = if self.fmt.bits == 8 { 0 } else { 1 };
        unsafe {
            self.io.wr32(SD0 + 0x18, (rate << 14) | ((channels - 1) << 8) | bits);
            self.io.wr32(SD0 + 0x10, 4096);
            self.io.wr32(SD0 + 0x14, 0);
            self.io.wr8(SD0 + 0x1c, 0x02);
        }
    }
}

impl CharDevice for Hda {
    fn name(&self) -> &'static str { "hda" }
    fn read(&self, _buf: &mut [u8]) -> usize { 0 }

    fn write(&self, buf: &[u8]) -> usize {
        self.lock.acquire();
        let n = buf.len().min(4096);
        unsafe {
            core::ptr::copy_nonoverlapping(buf.as_ptr(), self.buffer as *mut u8, n);
        }
        self.start();
        self.lock.release();
        n
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        let mut fmt = self.fmt;
        if audio_common::handle_ioctl(cmd, data, &mut fmt).is_err() {
            return Err(FsError::Invalid);
        }
        self.start();
        Ok(())
    }
}

pub fn init() {
    let Some(pci) = audio_common::find_class(0x04, 0x03) else { return; };
    let bar = unsafe { audio_common::pci_read32(pci.bus, pci.dev, pci.func, 0x10) };
    if bar & 1 != 0 { return; }
    let phys = (bar & 0xffff_f000) as u64;
    let Some(mmio) = (unsafe { map_device_mmio(phys, 0x2000) }) else { return; };
    let io = Mmio { base: mmio as usize };
    let Some(dma) = (unsafe { alloc_dma_pages(1) }) else { return; };
    unsafe {
        io.wr32(0x08, 1);
        while io.rd32(0x08) & 1 != 0 { core::hint::spin_loop(); }
        io.wr32(CORB, dma as u32);
        io.wr32(CORB + 4, (dma >> 32) as u32);
        io.wr32(RIRB, (dma + 256) as u32);
        io.wr32(RIRB + 4, ((dma + 256) >> 32) as u32);
        io.wr8(CORB + 0x0c, 0x02);
        io.wr8(RIRB + 0x0c, 0x02);
        io.wr32(0x08, 0);
    }
    let dev = Arc::new(Hda {
        io,
        buffer: unsafe { phys_to_virt(dma + 512) } as usize,
        fmt: Format::default(),
        lock: Lock(AtomicBool::new(false)),
    });
    if driver_common::register_char_device("dsp", dev.clone()).is_err() {
        let _ = driver_common::register_char_device("dsp1", dev);
    }
}
