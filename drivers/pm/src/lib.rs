#![no_std]

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};
use driver_common::{phys_to_virt, register_char_device, CharDevice, FsError};

extern crate alloc;

const APMIOC_GET_PM_EVENT: u32 = 0x8004_5101;
const APMIOC_STANDBY: u32 = 0x0000_4102;
const APMIOC_SUSPEND: u32 = 0x0000_4103;
const APMIOC_POWER_OFF: u32 = 0x0000_4104;
const APMIOC_REBOOT: u32 = 0x0000_4105;

const SLP_EN: u16 = 1 << 13;

#[inline(always)]
unsafe fn inb(port: u16) -> u8 {
    let v: u8;
    core::arch::asm!("in al, dx", in("dx") port, out("al") v, options(nostack, preserves_flags));
    v
}

#[inline(always)]
unsafe fn outb(port: u16, value: u8) {
    core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nostack, preserves_flags));
}

#[inline(always)]
unsafe fn outw(port: u16, value: u16) {
    core::arch::asm!("out dx, ax", in("dx") port, in("ax") value, options(nostack, preserves_flags));
}

#[inline(always)]
unsafe fn rd32(p: usize) -> u32 {
    core::ptr::read_volatile(phys_to_virt(p as u64) as *const u32)
}

#[inline(always)]
unsafe fn byte(p: usize) -> u8 {
    core::ptr::read_volatile(phys_to_virt(p as u64) as *const u8)
}

fn sig(p: usize) -> [u8; 4] {
    unsafe { [byte(p), byte(p + 1), byte(p + 2), byte(p + 3)] }
}

fn table_len(p: usize) -> usize {
    unsafe { rd32(p + 4) as usize }
}

struct Lock(AtomicBool);
impl Lock {
    fn acquire(&self) {
        while self.0.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            core::hint::spin_loop();
        }
    }
    fn release(&self) { self.0.store(false, Ordering::Release); }
}

#[derive(Clone, Copy)]
pub struct PmDevice {
    pm1a_cnt: u16,
    pm1b_cnt: Option<u16>,
    reset_port: Option<u16>,
    reset_value: u8,
    lock: Option<&'static Lock>,
}

impl PmDevice {
    fn sleep(&self, typ: u16) -> ! {
        self.lock.as_ref().map(|l| l.acquire());
        unsafe {
            outw(self.pm1a_cnt, SLP_EN | (typ << 10));
            if let Some(p) = self.pm1b_cnt { outw(p, SLP_EN | (typ << 10)); }
        }
        loop { core::hint::spin_loop(); }
    }

    pub fn power_off(&self) -> ! { self.sleep(7) }
    pub fn standby(&self) -> ! { self.sleep(1) }
    pub fn suspend(&self) -> ! { self.sleep(3) }

    pub fn reboot(&self) -> ! {
        self.lock.as_ref().map(|l| l.acquire());
        unsafe {
            if let Some(p) = self.reset_port {
                outb(p, self.reset_value);
            }
        }
        fallback_reboot()
    }
}

static mut DEVICE: Option<PmDevice> = None;

pub fn power_off() {
    unsafe { if let Some(d) = DEVICE { d.power_off(); } }
}

pub fn reboot() -> ! {
    unsafe {
        if let Some(d) = DEVICE {
            d.reboot();
        }
    }
    fallback_reboot()
}

/// Last-resort reset paths: PCI reset control, 8042 pulse, then triple fault.
fn fallback_reboot() -> ! {
    let mut tries = 0u32;
    loop {
        unsafe {
            match tries {
                0 => {
                    outb(0xCF9, 0x02);
                    outb(0xCF9, 0x06);
                }
                1 => {
                    outb(0x64, 0xFE);
                }
                2 => {
                    let null_idt: [u8; 10] = [0; 10];
                    core::arch::asm!(
                        "lidt [{}]",
                        in(reg) null_idt.as_ptr(),
                        options(nostack, readonly)
                    );
                    core::arch::asm!("int3", options(nostack));
                }
                _ => {}
            }
        }
        for _ in 0..1_000_000 {
            core::hint::spin_loop();
        }
        tries = tries.saturating_add(1);
    }
}

impl CharDevice for PmDevice {
    fn name(&self) -> &'static str { "apm_bios" }
    fn read(&self, _buf: &mut [u8]) -> usize { 0 }

    fn write(&self, buf: &[u8]) -> usize {
        match buf.iter().take_while(|b| **b != b'\n' && **b != b' ').copied().collect::<alloc::vec::Vec<u8>>().as_slice() {
            b"off" | b"poweroff" => self.power_off(),
            b"reboot" | b"reset" => self.reboot(),
            b"standby" => self.standby(),
            b"suspend" => self.suspend(),
            _ => {}
        }
        buf.len()
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        match cmd {
            APMIOC_GET_PM_EVENT => {
                if data.len() >= 4 { data[..4].fill(0); }
                Ok(())
            }
            APMIOC_STANDBY => { self.standby(); }
            APMIOC_SUSPEND => { self.suspend(); }
            APMIOC_POWER_OFF => { self.power_off(); }
            APMIOC_REBOOT => { self.reboot(); }
            _ => Err(FsError::NotSupported),
        }
    }
}

pub fn init(rsdp: u64) {
    if rsdp == 0 { return; }
    let r = rsdp as usize;
    unsafe {
        let mut s = [0u8; 8];
        for (i, b) in s.iter_mut().enumerate() { *b = byte(r + i); }
        if &s != b"RSD PTR " { return; }
        let rev = byte(r + 15);
        let root = if rev >= 2 { rd32(r + 24) as usize } else { rd32(r + 16) as usize };
        if sig(root) != if rev >= 2 { *b"XSDT" } else { *b"RSDT" } { return; }
        let w = if rev >= 2 { 8 } else { 4 };
        let end = table_len(root);
        let mut facp = 0usize;
        let mut off = 36;
        while off + w <= end {
            let child = if w == 8 {
                (rd32(root + off) as usize) | ((rd32(root + off + 4) as usize) << 32)
            } else {
                rd32(root + off) as usize
            };
            if sig(child) == *b"FACP" { facp = child; break; }
            off += w;
        }
        if facp == 0 { return; }
        let pm1a = rd32(facp + 0x40) & 0xffff;
        if pm1a == 0 { return; }
        let pm1b = match rd32(facp + 0x44) & 0xffff { 0 => None, p => Some(p as u16) };
        let reset = match byte(facp + 0x74) { 0 => Some((rd32(facp + 0x78) & 0xffff) as u16), _ => None };
        let val = byte(facp + 0x80);
        let dev = PmDevice {
            pm1a_cnt: pm1a as u16,
            pm1b_cnt: pm1b,
            reset_port: reset,
            reset_value: val,
            lock: None,
        };
        DEVICE = Some(dev);
        let arc = Arc::new(dev);
        let _ = register_char_device("apm_bios", arc);
    }
}
