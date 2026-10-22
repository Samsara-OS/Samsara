// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Linear framebuffer driver.
//!
//! The bootloader's Multiboot2 framebuffer tag describes a linear graphics
//! mode; this driver maps that physical range into the kernel address space
//! and exposes pixel-level drawing primitives plus a precomputed palette for
//! the classic sixteen VGA/ANSI colors.
//!
//! Only direct-RGB 24/32 bpp modes are supported. Without one, the console
//! falls back to the debug UART.

use crate::memory::{pmm, vmm};
use crate::multiboot2::FramebufferInfo;
use crate::sync::OnceCell;

/// Virtual address the bootloader's framebuffer is mapped at.
///
/// Must not collide with anything the boot stub pre-maps: it fills the first
/// GiB of physical memory (2 MiB pages) at `0xffff_ff80_0000_0000`
/// (`PML4[511]`, `PDPT[0]`), the kernel image/higher-half physmap at
/// `0xffff_ffff_8000_0000`, and the kernel heap at `0xffff_ff00_0000_0000`.
/// This window lives under `PML4[509]`, which nothing else maps.
const FRAMEBUFFER_VIRT: usize = 0xFFFF_FE80_0000_0000;

/// The sixteen classic VGA/ANSI colors as 8-bit RGB triples.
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

/// 32-bit RGB packed in the native format of one framebuffer.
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
    /// Scale one 8-bit channel into the channel's mask and shift it in place.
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

/// A mapped linear framebuffer.
///
/// Pixel access is `&self`-safe: draws go through volatile writes to the
/// framebuffer's backing memory, so a shared reference is enough and no lock
/// is needed to render.
pub struct Framebuffer {
    /// Virtual address of the first pixel byte.
    base: usize,
    /// Page-aligned physical base of the mapped range.
    phys: usize,
    /// Byte offset of the first pixel from [`Framebuffer::phys`].
    offset: usize,
    /// Distance in bytes between scanlines.
    pitch: usize,
    /// Visible width in pixels.
    width: usize,
    /// Visible height in pixels.
    height: usize,
    /// Native pixel layout of the display.
    format: PixelFormat,
    /// Length of the mapped range in bytes, rounded up to a whole frame.
    map_len: usize,
    /// Precomputed packed form of [`PALETTE_RGB`] for this mode.
    palette: [u32; 16],
}

/// A snapshot of the active framebuffer's geometry, used to hand the mode to
/// user space (see the `FB_INFO` syscall).
#[derive(Clone, Copy)]
pub struct FbGeometry {
    /// Page-aligned physical base of the mapped range.
    pub phys: usize,
    /// Byte offset of the first visible pixel from [`FbGeometry::phys`].
    ///
    /// Always zero. A mode whose first pixel is not at a page boundary cannot be
    /// described through the framebuffer character-device interface: `mmap` on
    /// that device returns a page-aligned address and there is no field in the
    /// interface for "and then skip this many bytes", so a caller that obeys the
    /// reported geometry draws somewhere other than where the pixels are.
    /// [`crate::framebuffer::install`] refuses such a mode rather than install one
    /// it cannot describe.
    pub offset: usize,
    /// Size of the visible window in bytes: `pitch * height`.
    pub size: usize,
    /// Length of the mapped range in bytes, rounded up to a whole frame.
    ///
    /// This is the number `mmap` on `/dev/fb0` can actually hand out, and it is
    /// what the fixed-properties block reports as the length of the memory area.
    /// It is larger than [`FbGeometry::size] whenever the last scanline does not
    /// end exactly on a frame boundary, which for any width that is not a
    /// multiple of 512 pixels at 32 bits per pixel is the normal case rather than
    /// the exception.
    ///
    /// A caller is entitled to round its own request up to a frame boundary -- a
    /// mapping always covers whole frames -- so a device that reported only the
    /// visible area would refuse such a request, and refusing it means a failure
    /// that looks like a permissions problem rather than a rounding one.
    pub map_len: usize,
    /// Visible width in pixels.
    pub width: usize,
    /// Visible height in pixels.
    pub height: usize,
    /// Distance in bytes between scanlines.
    pub pitch: usize,
    /// Bits per pixel (24 or 32).
    pub bpp: u8,
    /// Bit position of the red channel.
    pub red_pos: u8,
    /// Width of the red channel in bits.
    pub red_size: u8,
    /// Bit position of the green channel.
    pub green_pos: u8,
    /// Width of the green channel in bits.
    pub green_size: u8,
    /// Bit position of the blue channel.
    pub blue_pos: u8,
    /// Width of the blue channel in bits.
    pub blue_size: u8,
}

static FRAMEBUFFER: OnceCell<Framebuffer> = OnceCell::new();

/// The task named as the console terminal, or `0` before any is named.
///
/// The fb holder record is only one pid, and "someone else is drawing" is not
/// yet a statement about *what* that someone is. But the system has exactly one
/// program that is the display of the console -- the terminal emulator init
/// starts before the login prompt -- and init names that task here through
/// SYS_SET_CONSOLE_TERMINAL at the spawn it knows about. Nothing in the kernel
/// decides who the terminal is; the record only answers, for whoever asks,
/// whether the process holding the display is that terminal, which is the one
/// `FBIOGET_FBTAKER` reports two fields for (holder, and whether the holder is
/// the terminal).
static CONSOLE_TERMINAL: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

/// Record which task is the console terminal, at its spawn.
pub fn set_console_terminal(pid: usize) {
    CONSOLE_TERMINAL.store(pid, core::sync::atomic::Ordering::Relaxed);
}

/// Whether `pid` is the console terminal, once one has been named at all. An
/// unnamed terminal makes every pid "not the terminal" -- a `false` is exactly
/// the answer that notices a display session, so an unbooted record errs on
/// that side.
pub fn is_console_terminal(pid: usize) -> bool {
    let named = CONSOLE_TERMINAL.load(core::sync::atomic::Ordering::Relaxed);
    named != 0 && named == pid
}

// Who is drawing on the framebuffer, and display hand-off.
//
// The kernel console is detached at boot and the fb goes to whoever maps it,
// but nothing else changed: the terminal that mapped it first keeps repainting
// its text while a display server that mapped it later paints the same pixels,
// and what a person sees is two programs fighting over one screen.
//
// The tracker answers one question: "when I go to paint, has someone else
// mapped the device since I did?" A mapper that is not the one already noted --
// `DEVICE_MMAP` on `/dev/fb0` -- becomes the taker, and the previous taker sees
// the change over `FBIOGET_FBTAKER` and stands down. On the taker's exit, or
// whenever it stops holding the device, the field clears and the terminal
// repaints everything: what it had queued while standing down was its own
// terminal state, and none of it was lost, only unrendered.
//
// Ownership is advisory, not a lock: the device is one mapping and nothing
// stops two takers racing. It arbitrates the pair the system actually runs --
// one terminal emulator and one display server -- and it does that correctly,
// which a harder scheme cannot claim to while there is no compositing stage
// to drive.
static FB_TAKER: crate::sync::Spinlock<Option<usize>> = crate::sync::Spinlock::new(None);

/// Take over the framebuffer for `pid`, noting who lost it (for logs only).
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

/// The taker of the framebuffer, if another task currently holds it.
///
/// `pid` here is the asking task: the answer it renders from is "someone else
/// has the device since I last looked", which is `Some(taker)` when `taker`
/// differs, and it keeps repainting when the answer is its own or nothing.
/// Returning the taker itself rather than a bare flag is what makes that
/// comparison possible without a second call.
/// The taker record itself: the scheduler pid of whoever holds the display, or
/// `0`. Answered verbatim so the caller can compare against its own `GET_PID`.
pub fn fb_taker_task() -> usize {
    FB_TAKER.lock().unwrap_or(0)
}

/// Return the framebuffer to whoever had it before `pid`.
///
/// Both exit paths (a clean `exit` and a `kill`) go through
/// `fdtab::close_all`, which is where this is called from. A task that never
/// took the fb reaches it and changes nothing, which is the whole contract: the
/// release answers a question about a mapping this task actually held.
///
/// The release also rings the console's bell, figuratively. The terminal
/// emulator stands down while the display is away and repaints on the next
/// draw that finds the device free again -- but nothing puts a draw in its
/// queue just because the holder left: an idle prompt has long since blinked
/// its cursor out, its polling is parked on nothing the kernel can reach, and
/// so the person who ended the session was left staring at the session's last
/// frame with a working terminal behind it, which reads as "there is no way
/// back" rather than "nothing has drawn yet". SIGWINCH to the console tenant
/// is the wake that comes with a redraw already attached: the shell's handler
/// for it redraws its prompt line, and that line's draw is what catches the
/// terminal up. The same signal arrives at every boot twice already (the
/// tenant's own birth sets its pty size), so the delivery path and the
/// handler it lands in are both proven on this exact pipe. Now that the prompt
/// is supervised by init instead of born of the kernel's exit path, the tenant
/// is init, and init forwards this signal to whichever getty it has forked as
/// the session's prompt.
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

/// Bring up the framebuffer from the Multiboot2 tag, if the mode is usable.
///
/// Returns whether a framebuffer is now active.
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

/// Bring up the framebuffer from explicit parameters, for device drivers
/// (such as the Bochs DISPI VGA) that program a linear mode themselves
/// instead of relying on the bootloader's tag.
///
/// `bpp` selects the packed channel layout: 24 and 32 both map to the
/// xxRRGGBB / xRGB byte order used by BIOS and DISPI linear modes. The scan
/// line length is `width * bpp / 8` with no padding.
///
/// Returns whether a framebuffer is now active.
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

/// Bring up a framebuffer with an explicit scanline pitch.
///
/// Video adapters are permitted to use a virtual scanline wider than the
/// visible width.  Callers which program such an adapter must pass the
/// reported pitch instead of assuming tightly packed rows.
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

/// Map, palette and publish a framebuffer described by raw parameters.
fn install(phys: usize, width: usize, height: usize, pitch: usize, format: PixelFormat) -> bool {
    let Some(size) = pitch.checked_mul(height) else {
        crate::log::kwarn!("framebuffer: mode size overflow");
        return false;
    };
    let base_page = phys & !(pmm::FRAME_SIZE - 1);
    let offset = phys - base_page;
    // Refuse rather than install a mode that cannot be described. The character
    // device reports the geometry and hands out a page-aligned mapping; there is
    // no field anywhere in that interface for "the first pixel is this far into
    // the mapping", so a caller that reads the geometry and obeys it draws at
    // the wrong address, by exactly `offset` bytes, with no error anywhere.
    // Every real source of a framebuffer address -- the bootloader's tag, and
    // each of the fallback modes below -- reports a page-aligned one, so this
    // refuses a case that does not arise rather than a case that should work.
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
        // A framebuffer is MMIO, not normal RAM.  A cached alias lets the CPU
        // retain stale pixels or merge writes in ways the display engine does
        // not observe reliably.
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

/// True once a usable framebuffer has been mapped.
pub fn active() -> bool {
    FRAMEBUFFER.get().is_some()
}

/// Access to the active framebuffer, if any.
pub fn get() -> Option<&'static Framebuffer> {
    FRAMEBUFFER.get()
}

impl Framebuffer {
    /// Geometry snapshot for user-space handoff.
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

    /// Visible width in pixels.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Visible height in pixels.
    pub fn height(&self) -> usize {
        self.height
    }

    /// Scanline length in bytes (may exceed `width * bpp / 8`).
    pub fn pitch(&self) -> usize {
        self.pitch
    }

    /// Packed native color of palette entry `index` (0..16).
    pub fn packed(&self, index: u8) -> u32 {
        self.palette[(index & 0x0F) as usize]
    }

    /// Pack an explicit 8-bit RGB triple into the native pixel format.
    ///
    /// Used for truecolor escape sequences (`SGR 38;2`) so colors outside the
    /// sixteen-color palette, such as the console's timestamp ramp, render
    /// exactly as authored.
    pub fn pack_rgb(&self, r: u8, g: u8, b: u8) -> u32 {
        self.format.pack(r, g, b)
    }

    /// Index of the nearest colour in the sixteen-colour palette to `(r, g, b)`.
    ///
    /// Lets indexed (256-colour) escape codes map onto the console palette.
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

    /// Bytes occupied by one pixel.
    fn bytes_per_pixel(&self) -> usize {
        self.format.bpp as usize / 8
    }

    /// Fill the entire visible area with `color`.
    pub fn fill(&self, color: u32) {
        self.fill_rect(0, 0, self.width, self.height, color);
    }

    /// Fill a rectangle with `color`, clamped to the visible area.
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

    /// Draw a single pixel at `(x, y)` in the native packed `color`.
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

    /// Shift the visible image up by `lines` pixels, leaving back-filled
    /// scanlines at the bottom.
    pub fn scroll_up(&self, lines: usize) {
        let lines = lines.min(self.height);
        if lines == 0 {
            return;
        }
        let row_bytes = self.pitch;
        let moved_rows = self.height - lines;
        let base = self.base as *mut u8;
        // Framebuffer memory is MMIO.  Do not use `copy_within` here: it
        // produces ordinary cached loads/stores and is not a valid operation
        // on device memory.  Forward copying is memmove-safe because every
        // source row is above its destination row.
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
