#![no_std]

use core::sync::atomic::{AtomicU64, Ordering};

pub const SNDCTL_DSP_RESET: u32 = 0x5000;
pub const SNDCTL_DSP_SYNC: u32 = 0x5001;
pub const SNDCTL_DSP_SPEED: u32 = 0x5002;
pub const SNDCTL_DSP_STEREO: u32 = 0x5003;
pub const SNDCTL_DSP_GETBLKSIZE: u32 = 0x5004;
pub const SNDCTL_DSP_SETFMT: u32 = 0x5005;
pub const SNDCTL_DSP_CHANNELS: u32 = 0x5006;
pub const SNDCTL_DSP_GETOSPACE: u32 = 0x5012;
pub const SNDCTL_DSP_SETTRIGGER: u32 = 0x5010;
pub const SNDCTL_DSP_GETFMTS: u32 = 0x500b;
pub const SNDCTL_DSP_GETISPACE: u32 = 0x500d;
pub const SNDCTL_DSP_GETERROR: u32 = 0x500e;
pub const SNDCTL_DSP_NONBLOCK: u32 = 0x500f;

#[derive(Clone, Copy)]
pub struct Format {
    pub rate: u32,
    pub channels: u32,
    pub bits: u32,
}

impl Default for Format {
    fn default() -> Self {
        Self { rate: 44100, channels: 2, bits: 16 }
    }
}

pub fn handle_ioctl(cmd: u32, data: &mut [u8], fmt: &mut Format) -> Result<(), ()> {
    let word = |data: &[u8]| -> u32 {
        let mut v = 0u32;
        for (i, b) in data.iter().take(4).enumerate() {
            v |= (*b as u32) << (8 * i);
        }
        v
    };
    let set = |data: &mut [u8], v: u32| {
        for (i, b) in data.iter_mut().take(4).enumerate() {
            *b = ((v >> (8 * i)) & 0xff) as u8;
        }
    };
    match cmd {
        SNDCTL_DSP_RESET => *fmt = Format::default(),
        SNDCTL_DSP_SYNC => {}
        SNDCTL_DSP_SPEED => {
            let v = word(data);
            if v < 8000 || v > 192000 { return Err(()); }
            fmt.rate = v;
            set(data, v);
        }
        SNDCTL_DSP_STEREO => {
            let v = word(data);
            fmt.channels = if v != 0 { 2 } else { 1 };
            set(data, fmt.channels - 1);
        }
        SNDCTL_DSP_CHANNELS => {
            let v = word(data);
            if v != 1 && v != 2 { return Err(()); }
            fmt.channels = v;
            set(data, v);
        }
        SNDCTL_DSP_SETFMT => {
            let v = word(data);
            fmt.bits = match v {
                0x08 => 8,
                0x10 => 16,
                0x1000 => 32,
                0x4000 => 32,
                _ => return Err(()),
            };
            set(data, v);
        }
        SNDCTL_DSP_GETBLKSIZE => set(data, 4096),
        SNDCTL_DSP_GETOSPACE => {
            if data.len() < 16 { return Err(()); }
            set(data, 8);         // fragments
            set(&mut data[4..], 8);  // fragstotal
            set(&mut data[8..], 512); // fragsize
            set(&mut data[12..], 4096); // bytes
        }
        SNDCTL_DSP_SETTRIGGER => set(data, 2),
        SNDCTL_DSP_GETISPACE | SNDCTL_DSP_GETERROR | SNDCTL_DSP_NONBLOCK => set(data, 2),
        SNDCTL_DSP_GETFMTS => set(data, 0x10), // AFMT_S16_LE
        0x5017 => set(data, 2),
        _ => return Err(()),
    }
    Ok(())
}

#[inline(always)]
pub unsafe fn inb(port: u16) -> u8 {
    let v: u8;
    core::arch::asm!("in al, dx", in("dx") port, out("al") v, options(nostack, preserves_flags));
    v
}

#[inline(always)]
pub unsafe fn inw(port: u16) -> u16 {
    let v: u16;
    core::arch::asm!("in ax, dx", in("dx") port, out("ax") v, options(nostack, preserves_flags));
    v
}

#[inline(always)]
pub unsafe fn outb(port: u16, value: u8) {
    core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nostack, preserves_flags));
}

#[inline(always)]
pub unsafe fn outw(port: u16, value: u16) {
    core::arch::asm!("out dx, ax", in("dx") port, in("ax") value, options(nostack, preserves_flags));
}

#[inline(always)]
pub unsafe fn pci_read32(bus: u8, dev: u8, func: u8, offset: u8) -> u32 {
    let addr = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((func as u32) << 8)
        | ((offset as u32) & 0xfc);
    outb(0xcf8, 0x80);
    outl(0xcf8, addr);
    inl(0xcfc)
}

#[inline(always)]
pub unsafe fn pci_write32(bus: u8, dev: u8, func: u8, offset: u8, value: u32) {
    let addr = 0x8000_0000u32
        | ((bus as u32) << 16)
        | ((dev as u32) << 11)
        | ((func as u32) << 8)
        | ((offset as u32) & 0xfc);
    outb(0xcf8, 0x80);
    outl(0xcf8, addr);
    outl(0xcfc, value);
}

#[inline(always)]
pub unsafe fn outl(port: u16, value: u32) {
    core::arch::asm!("out dx, eax", in("dx") port, in("eax") value, options(nostack, preserves_flags));
}

#[inline(always)]
pub unsafe fn inl(port: u16) -> u32 {
    let v: u32;
    core::arch::asm!("in eax, dx", in("dx") port, out("eax") v, options(nostack, preserves_flags));
    v
}

pub struct PciDevice {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
}

pub fn find_class(class: u8, subclass: u8) -> Option<PciDevice> {
    for bus in 0u8..=255 {
        for dev in 0u8..=31 {
            for func in 0u8..=7 {
                unsafe {
                    let c = pci_read32(bus, dev, func, 8);
                    if ((c >> 24) as u8) == class && ((c >> 16) as u8) == subclass {
                        return Some(PciDevice { bus, dev, func });
                    }
                }
            }
        }
    }
    None
}

static DMA_ALLOC: AtomicU64 = AtomicU64::new(0);

pub type DmaAlloc = fn(usize) -> Option<(usize, usize)>;

pub fn set_dma_allocator(f: DmaAlloc) {
    DMA_ALLOC.store(f as usize as u64, Ordering::SeqCst);
}

pub fn dma_alloc(len: usize) -> Option<(usize, usize)> {
    let raw = DMA_ALLOC.load(Ordering::SeqCst);
    if raw == 0 { return None; }
    let f: DmaAlloc = unsafe { core::mem::transmute(raw as usize) };
    f(len)
}
