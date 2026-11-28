#![no_std]

use alloc::sync::Arc;
use audio_common::{self as ac, Format};
use core::sync::atomic::{AtomicBool, Ordering};
use driver_common::{CharDevice, FsError};

extern crate alloc;

struct Lock(AtomicBool);
impl Lock {
    fn acquire(&self) {
        while self.0.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            core::hint::spin_loop();
        }
    }
    fn release(&self) {
        self.0.store(false, Ordering::Release);
    }
}

pub struct Ac97 {
    base: u16,
    fmt: Format,
    lock: Lock,
}

impl Ac97 {
    fn set_rate(&self, rate: u32) {
        unsafe { ac::outw(self.base + 0x12, (0x80 | (rate & 0xff)) as u16); }
    }
}

impl CharDevice for Ac97 {
    fn name(&self) -> &'static str { "ac97" }

    fn read(&self, _buf: &mut [u8]) -> usize { 0 }

    fn write(&self, buf: &[u8]) -> usize {
        self.lock.acquire();
        let mut i = 0;
        while i + 1 < buf.len() {
            let s = u16::from_le_bytes([buf[i], buf[i + 1]]);
            unsafe { ac::outw(self.base + 0x1c, s); }
            i += 2;
        }
        self.lock.release();
        i
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        let mut fmt = self.fmt;
        if ac::handle_ioctl(cmd, data, &mut fmt).is_err() {
            return Err(FsError::Invalid);
        }
        self.set_rate(fmt.rate);
        Ok(())
    }
}

pub fn init() {
    let Some(pci) = ac::find_class(0x04, 0x01) else { return; };
    unsafe {
        let cmd = ac::pci_read32(pci.bus, pci.dev, pci.func, 0x04);
        ac::pci_write32(pci.bus, pci.dev, pci.func, 0x04, cmd | 0x07);
        let bar = ac::pci_read32(pci.bus, pci.dev, pci.func, 0x10);
        if bar & 1 == 0 { return; }
        let base = (bar & 0xfffc) as u16;
        ac::outb(base + 0x00, 0);
        while ac::inb(base + 0x00) & 1 != 0 { core::hint::spin_loop(); }
        ac::outb(base + 0x00, 1);
        ac::outw(base + 0x02, 0x0800);
        ac::outw(base + 0x0a, 0x0800);
        let dev = Arc::new(Ac97 { base, fmt: Format::default(), lock: Lock(AtomicBool::new(false)) });
        let _ = driver_common::register_char_device("dsp", dev);
    }
}
