// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Linear framebuffer driver.

use crate::memory::{pmm, vmm};
use crate::multiboot2::FramebufferInfo;
use crate::sync::OnceCell;

const FRAMEBUFFER_VIRT: usize = 0xFFFF_FE80_0000_0000;

const PALETTE_RGB: [(u8, u8, u8); 16] = [
    (0x00, 0x00, 0x00), //  0 black
    (0x00, 0x00, 0xAA), //  1 blue
    (0x00, 0xAA, 0x00), //  2 green
    (0x00, 0xAA, 0xAA), //  3 cyan
    (0xAA, 0x00, 0x00), //  4 red
    (0xAA, 0x00, 0xAA), //  5 magenta
    (0xAA, 0x55, 0x00), //  6 brown
    (0xAA, 0xAA, 0xAA), //  7 light grey
    (0x55, 0x55, 0x55), //  8 dark grey
    (0x55, 0x55, 0xFF), //  9 light blue
    (0x55, 0xFF, 0x55), // 10 light green
    (0x55, 0xFF, 0xFF), // 11 light cyan
    (0xFF, 0x55, 0x55), // 12 light red
    (0xFF, 0x55, 0xFF), // 13 light magenta
    (0xFF, 0xFF, 0x55), // 14 yellow
    (0xFF, 0xFF, 0xFF), // 15 white
];

#[derive(Clone, Copy)]
struct PixelFormat {
    bpp: u8,
    red_pos: u8,
    red_size: u8,
    green_pos: u8,
    green_size: u8,
    blue_pos: u8,
    blue_size: u8,
}

impl PixelFormat {
    fn fit_channel(value: u8, pos: u8, size: u8) -> u32 {
        let v = value as u32;
        let mask = (1u32 << size) - 1;
        let scaled = if size >= 8 {
            v
        } else {
            // Round to nearest so mid-tones don't systematically darken.
            (v * mask + 127) / 255
        };
        (scaled & mask) << pos
    }

    fn pack(&self, r: u8, g: u8, b: u8) -> u32 {
        Self::fit_channel(r, self.red_pos, self.red_size)
            | Self::fit_channel(g, self.green_pos, self.green_size)
            | Self::fit_channel(b, self.blue_pos, self.blue_size)
    }
}

pub struct Framebuffer {
    base: usize,
    phys: usize,
    offset: usize,
    pitch: usize,
    width: usize,
    height: usize,
    /// Native pixel layout of the display.
    format: PixelFormat,
    map_len: usize,
    palette: [u32; 16],
}

#[derive(Clone, Copy)]
pub struct FbGeometry {
    pub phys: usize,
    pub offset: usize,
    pub size: usize,
    pub map_len: usize,
    pub width: usize,
    pub height: usize,
    pub pitch: usize,
    pub bpp: u8,
    pub red_pos: u8,
    pub red_size: u8,
    pub green_pos: u8,
    pub green_size: u8,
    pub blue_pos: u8,
    pub blue_size: u8,
}

static FRAMEBUFFER: OnceCell<Framebuffer> = OnceCell::new();

static CONSOLE_TERMINAL: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

pub fn set_console_terminal(pid: usize) {
    CONSOLE_TERMINAL.store(pid, core::sync::atomic::Ordering::Relaxed);
}

pub fn is_console_terminal(pid: usize) -> bool {
    let named = CONSOLE_TERMINAL.load(core::sync::atomic::Ordering::Relaxed);
    named != 0 && named == pid
}

// Who is drawing on the framebuffer, and display hand-off.
static FB_TAKER: crate::sync::Spinlock<Option<usize>> = crate::sync::Spinlock::new(None);

pub fn fb_taker_take(pid: usize) {
    let mut g = FB_TAKER.lock();
    match *g {
        Some(prev) if prev == pid => {}
        Some(prev) => {
            crate::log::kdebug!(
                "framebuffer: taken from pid {} by pid {}",
                prev,
                pid
            );
            *g = Some(pid);
        }
        None => {
            crate::log::kdebug!("framebuffer: taken by pid {}", pid);
            *g = Some(pid);
        }
    }
}

pub fn fb_taker_task() -> usize {
    FB_TAKER.lock().unwrap_or(0)
}

pub fn fb_taker_release(pid: usize) {
    {
        let mut g = FB_TAKER.lock();
        if *g != Some(pid) {
            return;
        }
        crate::log::kdebug!("framebuffer: released by pid {}", pid);
        *g = None;
    }
    // Out from under the record before signalling, so a handler that draws
    // and asks for the taker reads "display free", not "about to be free".
    let tenant = crate::user::CONSOLE_TENANT.load(core::sync::atomic::Ordering::Relaxed);
    if tenant != 0 && tenant != pid {
        crate::sig::kill(tenant as u64, crate::sig::SIGWINCH);
    }
}

pub fn init(info: Option<&FramebufferInfo>) -> bool {
    let Some(info) = info else {
        crate::log::kdebug!("framebuffer: no mode provided by the bootloader");
        return false;
    };
    // Only linear direct-RGB modes with 24 or 32 bits per pixel are handled.
    if info.fb_type != 1 || (info.bpp != 24 && info.bpp != 32) {
        crate::log::kwarn!("framebuffer: unsupported mode type {} bpp {}", info.fb_type, info.bpp);
        return false;
    }
    if info.phys_addr == 0 || info.width == 0 || info.height == 0 || info.pitch == 0 {
        crate::log::kwarn!("framebuffer: bootloader reported an empty mode");
        return false;
    }

    install(
        info.phys_addr as usize,
        info.width as usize,
        info.height as usize,
        info.pitch as usize,
        PixelFormat {
            bpp: info.bpp,
            red_pos: info.red_pos,
            red_size: info.red_size,
            green_pos: info.green_pos,
            green_size: info.green_size,
            blue_pos: info.blue_pos,
            blue_size: info.blue_size,
        },
    )
}

pub fn init_mode(phys: usize, width: usize, height: usize, bpp: u8) -> bool {
    let pitch = match width.checked_mul(bpp as usize / 8) {
        Some(pitch) => pitch,
        None => {
            crate::log::kwarn!("framebuffer: mode pitch overflow");
            return false;
        }
    };
    init_mode_with_pitch(phys, width, height, pitch, bpp)
}

pub fn init_mode_with_pitch(
    phys: usize,
    width: usize,
    height: usize,
    pitch: usize,
    bpp: u8,
) -> bool {
    let format = match bpp {
        32 => PixelFormat {
            bpp: 32,
            red_pos: 16, red_size: 8,
            green_pos: 8, green_size: 8,
            blue_pos: 0, blue_size: 8,
        },
        24 => PixelFormat {
            bpp: 24,
            red_pos: 16, red_size: 8,
            green_pos: 8, green_size: 8,
            blue_pos: 0, blue_size: 8,
        },
        _ => {
            crate::log::kwarn!("framebuffer: unsupported bpp {}", bpp);
            return false;
        }
    };
    let bytes_per_pixel = bpp as usize / 8;
    if phys == 0 || width == 0 || height == 0 || pitch < width.saturating_mul(bytes_per_pixel) {
        crate::log::kwarn!("framebuffer: empty mode");
        return false;
    }
    install(phys, width, height, pitch, format)
}

fn install(phys: usize, width: usize, height: usize, pitch: usize, format: PixelFormat) -> bool {
    let Some(size) = pitch.checked_mul(height) else {
        crate::log::kwarn!("framebuffer: mode size overflow");
        return false;
    };
    let base_page = phys & !(pmm::FRAME_SIZE - 1);
    let offset = phys - base_page;
    // Refuse rather than install a mode that cannot be described.
    if offset != 0 {
        crate::log::kwarn!("framebuffer: {:#x} is not page aligned", phys);
        return false;
    }
    let frames = (offset + size).div_ceil(pmm::FRAME_SIZE);
    let map_len = frames * pmm::FRAME_SIZE;
    vmm::map_physical(
        FRAMEBUFFER_VIRT,
        base_page,
        frames,
        // A framebuffer is MMIO, not normal RAM.
        vmm::PRESENT | vmm::WRITABLE | vmm::NO_EXECUTE | vmm::CACHE_DISABLE | vmm::WRITE_THROUGH,
    );

    let mut palette = [0u32; 16];
    for (i, &(r, g, b)) in PALETTE_RGB.iter().enumerate() {
        palette[i] = format.pack(r, g, b);
    }

    let fb = Framebuffer {
        base: FRAMEBUFFER_VIRT + offset,
        phys: base_page,
        offset,
        pitch,
        width,
        height,
        format,
        map_len,
        palette,
    };
    fb.fill(0);

    if FRAMEBUFFER.set(fb).is_err() {
        crate::log::kwarn!("framebuffer: initialized twice");
        return false;
    }
    // Authorize user-space MMIO mapping of the same range so a ring-3
    // compositor/terminal can drive the display directly via `MAP_PHYS`.
    crate::memory::user_map::register_device_region(
        base_page as u64,
        map_len as u64,
    );
    crate::log::kinfo!(
        "framebuffer: {:#x} {}x{} @{}bpp, {} bytes/line",
        phys,
        width,
        height,
        format.bpp,
        pitch
    );
    true
}

pub fn active() -> bool {
    FRAMEBUFFER.get().is_some()
}

pub fn get() -> Option<&'static Framebuffer> {
    FRAMEBUFFER.get()
}

impl Framebuffer {
    pub fn geometry(&self) -> FbGeometry {
        FbGeometry {
            phys: self.phys,
            offset: self.offset,
            size: self.pitch * self.height,
            map_len: self.map_len,
            width: self.width,
            height: self.height,
            pitch: self.pitch,
            bpp: self.format.bpp,
            red_pos: self.format.red_pos,
            red_size: self.format.red_size,
            green_pos: self.format.green_pos,
            green_size: self.format.green_size,
            blue_pos: self.format.blue_pos,
            blue_size: self.format.blue_size,
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn pitch(&self) -> usize {
        self.pitch
    }

    pub fn packed(&self, index: u8) -> u32 {
        self.palette[(index & 0x0F) as usize]
    }

    pub fn pack_rgb(&self, r: u8, g: u8, b: u8) -> u32 {
        self.format.pack(r, g, b)
    }

    pub fn closest_palette(&self, r: u8, g: u8, b: u8) -> u8 {
        let mut best = 0u8;
        let mut best_dist = u32::MAX;
        for (i, &(pr, pg, pb)) in PALETTE_RGB.iter().enumerate() {
            let dr = pr as i32 - r as i32;
            let dg = pg as i32 - g as i32;
            let db = pb as i32 - b as i32;
            let dist = (dr * dr + dg * dg + db * db) as u32;
            if dist < best_dist {
                best_dist = dist;
                best = i as u8;
            }
        }
        best
    }

    fn bytes_per_pixel(&self) -> usize {
        self.format.bpp as usize / 8
    }

    pub fn fill(&self, color: u32) {
        self.fill_rect(0, 0, self.width, self.height, color);
    }

    pub fn fill_rect(&self, x: usize, y: usize, w: usize, h: usize, color: u32) {
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let x1 = x.saturating_add(w).min(self.width);
        let y1 = y.saturating_add(h).min(self.height);
        for py in y0..y1 {
            for px in x0..x1 {
                self.put_pixel(px, py, color);
            }
        }
    }

    pub fn put_pixel(&self, x: usize, y: usize, color: u32) {
        if x >= self.width || y >= self.height {
            return;
        }
        let off = y * self.pitch + x * self.bytes_per_pixel();
        let ptr = (self.base + off) as *mut u8;
        unsafe {
            if self.format.bpp == 32 {
                core::ptr::write_volatile(ptr as *mut u32, color);
            } else {
                core::ptr::write_volatile(ptr, (color & 0xFF) as u8);
                core::ptr::write_volatile(ptr.add(1), ((color >> 8) & 0xFF) as u8);
                core::ptr::write_volatile(ptr.add(2), ((color >> 16) & 0xFF) as u8);
            }
        }
    }

    pub fn scroll_up(&self, lines: usize) {
        let lines = lines.min(self.height);
        if lines == 0 {
            return;
        }
        let row_bytes = self.pitch;
        let moved_rows = self.height - lines;
        let base = self.base as *mut u8;
        // Framebuffer memory is MMIO.
        unsafe {
            for row in 0..moved_rows {
                let dst = base.add(row * row_bytes);
                let src = base.add((row + lines) * row_bytes);
                for byte in 0..row_bytes {
                    let value = core::ptr::read_volatile(src.add(byte));
                    core::ptr::write_volatile(dst.add(byte), value);
                }
            }
            for row in moved_rows..self.height {
                let dst = base.add(row * row_bytes);
                for byte in 0..row_bytes {
                    core::ptr::write_volatile(dst.add(byte), 0);
                }
            }
        }
    }
}
