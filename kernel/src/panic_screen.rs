// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! graphical panic screen
//!
//! The renderer is deliberately lock-free and allocation-free.  A panic can
//! happen while any kernel lock is held, including the console lock, so it
//! paints the linear framebuffer directly and formats messages into stack
//! buffers.  Non-fatal problems (detected hangs and deadlocks) show a ten
//! second countdown and reset the machine; fatal failures stay on screen.

use crate::console;
use crate::framebuffer::Framebuffer;
use crate::io::uart;
use core::arch::asm;
use core::fmt::{self, Write as _};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::framebuffer;

const OWNER_NONE: usize = usize::MAX;
static OWNER: AtomicUsize = AtomicUsize::new(OWNER_NONE);
static ACTIVE: AtomicBool = AtomicBool::new(false);

const FATAL_HEADING: &[u8] =
    b"the kernel ran into a fatal problem it couldn't recover from";
const NONFATAL_HEADING: &[u8] =
    b"Woopsies ! Your kernel ran into some minor problems";

const REBOOT_SECONDS: u64 = 10;
const DOTS_PERIOD_MS: u64 = 250;

const BG_RGB: (u8, u8, u8) = (16, 13, 32);
const GROUND_RGB: (u8, u8, u8) = (36, 26, 77); // samsara.svg #241a4d
const LOGO_RGB: (u8, u8, u8) = (255, 255, 255);
const FATAL_RGB: (u8, u8, u8) = (255, 120, 120);
const NONFATAL_RGB: (u8, u8, u8) = (255, 215, 130);
const DETAIL_RGB: (u8, u8, u8) = (245, 244, 255);
const COUNTDOWN_RGB: (u8, u8, u8) = (255, 255, 255);

struct TextBuf<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl fmt::Write for TextBuf<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let room = self.buf.len().saturating_sub(self.len);
        let n = bytes.len().min(room);
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
        Ok(())
    }
}

fn format_args_into<'a>(buf: &'a mut [u8], args: fmt::Arguments<'_>) -> &'a [u8] {
    let len = {
        let mut writer = TextBuf { buf, len: 0 };
        let _ = fmt::write(&mut writer, args);
        writer.len
    };
    &buf[..len]
}

fn current_cpu() -> usize {
    if crate::interrupts::apic::online() {
        crate::smp::this_cpu()
    } else {
        0
    }
}

/// Claim the panic screen once; another cpu that panics later parks itself.
fn begin_panic() -> usize {
    // Stop this cpu taking interrupts while it claims and owns the screen.
    unsafe {
        asm!("cli", options(nostack));
    }
    let cpu = current_cpu();
    if OWNER
        .compare_exchange(OWNER_NONE, cpu, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        park_this_cpu();
    }
    ACTIVE.store(true, Ordering::Release);
    crate::console::freeze_output();
    halt_other_cpus(cpu);
    cpu
}

fn halt_other_cpus(owner: usize) {
    if !crate::interrupts::apic::online() {
        return;
    }
    let count = crate::smp::cpu_count().min(crate::smp::MAX_CPUS);
    for idx in 0..count {
        if idx == owner || !crate::smp::online(idx) {
            continue;
        }
        let target = crate::smp::apic_id(idx);
        if target != crate::smp::APIC_ID_UNSET {
            crate::interrupts::apic::send_ipi(
                target,
                crate::smp::ipi::RESCHED_VECTOR as u32,
            );
        }
    }
}

/// true while one cpu owns the panic screen.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

/// true on a cpu that must stop because another cpu owns the panic screen.
pub fn halt_if_background() -> bool {
    if !ACTIVE.load(Ordering::Acquire) || !crate::interrupts::apic::online() {
        return false;
    }
    let owner = OWNER.load(Ordering::Acquire);
    owner != OWNER_NONE && owner != crate::smp::this_cpu()
}

/// park a cpu forever with interrupts disabled.
pub fn park_this_cpu() -> ! {
    loop {
        unsafe {
            asm!("cli; hlt", options(nomem, nostack));
        }
    }
}

fn monotonic_millis() -> u64 {
    crate::time::monotonic_millis().unwrap_or_else(crate::time::millis)
}

/// paint the fatal panic screen and halt forever.
pub fn fatal(args: fmt::Arguments<'_>) -> ! {
    let mut buf = [0u8; 2048];
    let detail = format_args_into(&mut buf, args);
    begin_panic();

    uart::write(b"KERNEL PANIC: ");
    uart::write(detail);
    uart::write(b"\n");

    if let Some(fb) = framebuffer::get() {
        let _ = render_static(fb, FATAL_HEADING, detail, FATAL_RGB, false);
    }
    park_this_cpu();
}

/// paint the non-fatal panic screen, count down for ten real seconds, and
/// reboot.  Used for recoverable kernel failures such as deadlocks/hangs.
pub fn nonfatal(args: fmt::Arguments<'_>) -> ! {
    let mut buf = [0u8; 1024];
    let detail = format_args_into(&mut buf, args);
    begin_panic();

    uart::write(b"KERNEL WOOPSSIE: ");
    uart::write(detail);
    uart::write(b"\n");
    uart::write(b"rebooting in 10s...\n");

    let fb = framebuffer::get();
    let slot = fb.and_then(|fb| {
        render_static(fb, NONFATAL_HEADING, detail, NONFATAL_RGB, true)
    });
    // Start the real ten-second countdown once the screen is actually up.
    let start = monotonic_millis();
    let mut last_remaining = u64::MAX;
    let mut last_dots = usize::MAX;

    loop {
        let elapsed = monotonic_millis().saturating_sub(start);
        let remaining = if elapsed >= REBOOT_SECONDS * 1000 {
            0
        } else {
            REBOOT_SECONDS - elapsed / 1000
        };
        let dots = 3 - ((elapsed / DOTS_PERIOD_MS) % 3) as usize;

        if remaining != last_remaining || dots != last_dots {
            if let (Some(fb), Some(slot)) = (fb, slot) {
                draw_countdown(fb, slot, remaining, dots);
            }
            last_remaining = remaining;
            last_dots = dots;
        }
        if elapsed >= REBOOT_SECONDS * 1000 {
            break;
        }
        // no interrupts: pause briefly instead of monopolising the bus
        for _ in 0..100_000 {
            core::hint::spin_loop();
        }
    }

    uart::write(b"\nrebooting now\n");
    pm::reboot()
}

#[derive(Clone, Copy)]
struct CountdownSlot {
    y: usize,
    sy: usize,
    bg: u32,
}

fn render_static(
    fb: &Framebuffer,
    heading: &[u8],
    detail: &[u8],
    heading_rgb: (u8, u8, u8),
    reserve_countdown: bool,
) -> Option<CountdownSlot> {
    let w = fb.width();
    let h = fb.height();
    if w < 16 || h < 16 {
        return None;
    }

    let bg = fb.pack_rgb(BG_RGB.0, BG_RGB.1, BG_RGB.2);
    fb.fill(bg);

    let margin_x = (w / 20).max(12).min(64);
    let max_cols = (w.saturating_sub(margin_x.saturating_mul(2))
        / console::GLYPH_W)
        .max(8);
    let margin_bottom = (h / 30).max(8);
    let section_gap = (h / 50).max(8);
    let logo_gap = (h / 40).max(8);
    let max_logo_r = (w.min(h) / 5).max(8);
    let head_sy = 2usize;
    let head_lh = console::GLYPH_H * head_sy;
    let count_sy = 2usize;
    let count_lh = console::GLYPH_H * count_sy;

    let heading_lines = count_lines(heading, max_cols);
    let mut detail_sy = 2usize;
    let mut detail_lh = console::GLYPH_H * detail_sy;
    let mut detail_lines = count_lines(detail, max_cols);
    let mut text_h = heading_lines
        .saturating_mul(head_lh)
        .saturating_add(section_gap)
        .saturating_add(detail_lines.saturating_mul(detail_lh));
    if reserve_countdown {
        text_h = text_h
            .saturating_add(section_gap)
            .saturating_add(count_lh);
    }

    let center_y = h / 2;
    let below_center = h.saturating_sub(center_y);
    let mut available_r = below_center.saturating_sub(
        margin_bottom
            .saturating_add(logo_gap)
            .saturating_add(text_h),
    );
    if available_r < 24 && detail_sy > 1 {
        detail_sy = 1;
        detail_lh = console::GLYPH_H;
        detail_lines = count_lines(detail, max_cols);
        text_h = heading_lines
            .saturating_mul(head_lh)
            .saturating_add(section_gap)
            .saturating_add(detail_lines.saturating_mul(detail_lh));
        if reserve_countdown {
            text_h = text_h
                .saturating_add(section_gap)
                .saturating_add(count_lh);
        }
        available_r = below_center.saturating_sub(
            margin_bottom
                .saturating_add(logo_gap)
                .saturating_add(text_h),
        );
    }

    let logo_r = max_logo_r
        .min(available_r.max(8))
        .max(8)
        .min(w / 2)
        .min(center_y.max(1));
    draw_logo(fb, w / 2, center_y, logo_r);

    let mut y = center_y
        .saturating_add(logo_r)
        .saturating_add(logo_gap);
    let heading_color = fb.pack_rgb(heading_rgb.0, heading_rgb.1, heading_rgb.2);
    y = draw_wrapped_centered(fb, heading, max_cols, 1, head_sy, heading_color, y);
    y = y.saturating_add(section_gap);
    let detail_color = fb.pack_rgb(DETAIL_RGB.0, DETAIL_RGB.1, DETAIL_RGB.2);
    let detail_end = draw_wrapped_centered(fb, detail, max_cols, 1, detail_sy, detail_color, y);
    let countdown_y = detail_end.saturating_add(section_gap);
    if reserve_countdown {
        Some(CountdownSlot {
            y: countdown_y,
            sy: count_sy,
            bg,
        })
    } else {
        None
    }
}

fn draw_countdown(fb: &Framebuffer, slot: CountdownSlot, remaining: u64, dots: usize) {
    let line_h = console::GLYPH_H * slot.sy;
    let pad = (line_h / 4).max(2);
    let top = slot.y.saturating_sub(pad);
    fb.fill_rect(0, top, fb.width(), line_h + 2 * pad, slot.bg);

    let mut buf = [0u8; 64];
    let len = format_countdown(&mut buf, remaining, dots);
    let line = &buf[..len];
    let text_w = line.len() * console::GLYPH_W;
    let x = fb.width().saturating_sub(text_w) / 2;
    let color = fb.pack_rgb(COUNTDOWN_RGB.0, COUNTDOWN_RGB.1, COUNTDOWN_RGB.2);
    draw_text_line(fb, x, slot.y, line, 1, slot.sy, color);
}

fn format_countdown(buf: &mut [u8; 64], remaining: u64, dots: usize) -> usize {
    const PREFIX: &[u8] = b"rebooting in ";
    let mut n = 0usize;
    for &b in PREFIX {
        if n < buf.len() {
            buf[n] = b;
            n += 1;
        }
    }
    let mut digits = [0u8; 20];
    let mut idx = digits.len();
    let mut value = remaining;
    loop {
        idx -= 1;
        digits[idx] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for &b in &digits[idx..] {
        if n < buf.len() {
            buf[n] = b;
            n += 1;
        }
    }
    if n < buf.len() {
        buf[n] = b's';
        n += 1;
    }
    for _ in 0..dots {
        if n < buf.len() {
            buf[n] = b'.';
            n += 1;
        }
    }
    n
}

fn count_lines(text: &[u8], max_cols: usize) -> usize {
    let mut lines = 0usize;
    for_each_wrapped(text, max_cols, |_| lines += 1);
    lines
}

fn for_each_wrapped<F: FnMut(&[u8])>(text: &[u8], max_cols: usize, mut emit: F) {
    let max_cols = max_cols.max(1);
    if text.is_empty() {
        return;
    }
    let mut start = 0usize;
    while start < text.len() {
        let mut end = start;
        while end < text.len() && text[end] != b'\n' {
            end += 1;
        }
        let mut para = &text[start..end];
        if para.last() == Some(&b'\r') {
            para = &para[..para.len() - 1];
        }
        if para.is_empty() {
            emit(&[]);
        } else {
            let mut pos = 0usize;
            while pos < para.len() {
                while pos < para.len() && para[pos] == b' ' {
                    pos += 1;
                }
                if pos >= para.len() {
                    break;
                }
                let rem = &para[pos..];
                if rem.len() <= max_cols {
                    let mut line_end = rem.len();
                    while line_end > 0 && rem[line_end - 1] == b' ' {
                        line_end -= 1;
                    }
                    emit(&rem[..line_end]);
                    break;
                }
                let window = &rem[..max_cols];
                let cut = match window.iter().rposition(|&b| b == b' ') {
                    Some(idx) if idx > 0 => idx,
                    _ => max_cols,
                };
                let mut line_end = cut;
                while line_end > 0 && rem[line_end - 1] == b' ' {
                    line_end -= 1;
                }
                emit(&rem[..line_end]);
                pos += cut;
            }
        }
        if end == text.len() {
            break;
        }
        start = end + 1;
    }
}

fn draw_wrapped_centered(
    fb: &Framebuffer,
    text: &[u8],
    max_cols: usize,
    sx: usize,
    sy: usize,
    color: u32,
    start_y: usize,
) -> usize {
    let mut y = start_y;
    let line_h = console::GLYPH_H * sy;
    for_each_wrapped(text, max_cols, |line| {
        let text_w = line.len().saturating_mul(console::GLYPH_W * sx);
        let x = fb.width().saturating_sub(text_w) / 2;
        draw_text_line(fb, x, y, line, sx, sy, color);
        y = y.saturating_add(line_h);
    });
    y
}

fn draw_text_line(
    fb: &Framebuffer,
    x: usize,
    y: usize,
    line: &[u8],
    sx: usize,
    sy: usize,
    color: u32,
) {
    for (i, &ch) in line.iter().enumerate() {
        draw_glyph(
            fb,
            x + i * console::GLYPH_W * sx,
            y,
            ch,
            sx,
            sy,
            color,
        );
    }
}

fn draw_glyph(
    fb: &Framebuffer,
    x: usize,
    y: usize,
    ch: u8,
    sx: usize,
    sy: usize,
    color: u32,
) {
    let index = if (0x20..0x7f).contains(&ch) {
        ch
    } else if ch >= 0x80 {
        b'?'
    } else {
        b' '
    };
    let glyph = &console::FONT[index as usize];
    for ry in 0..console::GLYPH_H {
        let bits = glyph[ry];
        if bits == 0 {
            continue;
        }
        for cx in 0..console::GLYPH_W {
            if bits & (1 << cx) == 0 {
                continue;
            }
            let px = x + cx * sx;
            let py = y + ry * sy;
            for oy in 0..sy {
                for ox in 0..sx {
                    fb.put_pixel(px + ox, py + oy, color);
                }
            }
        }
    }
}

// ---- Samsara mark, drawn from the geometry in samsara.svg ----------------

const fn ksq(v: i64) -> i64 {
    v * v
}

const R19_SQ: i64 = ksq(19 * 256);
const R74_SQ: i64 = ksq(74 * 256);
const R85_SQ: i64 = ksq(85 * 256);
const R96_SQ: i64 = ksq(96 * 256);
const GROUND_R_SQ: i64 = ksq(105 * 256);
const SPOKE_BASE_X: i64 = 4339; // 16.948 * 256
const SPOKE_BASE_HALF: i64 = 342; // 1.334 * 256
const SPOKE_SLOPE_NUM: i64 = 297; // 0.2898 * 1024
const SPOKE_SLOPE_DEN: i64 = 1024;
const SPOKE_COS: [i64; 8] = [4096, 2896, 0, -2896, -4096, -2896, 0, 2896];
const SPOKE_SIN: [i64; 8] = [0, 2896, 4096, 2896, 0, -2896, -4096, -2896];

fn draw_logo(fb: &Framebuffer, cx: usize, cy: usize, radius: usize) {
    if radius == 0 {
        return;
    }
    let ground_r = (radius * 105 + 95) / 96;
    let x0 = cx.saturating_sub(ground_r);
    let x1 = (cx + ground_r).min(fb.width().saturating_sub(1));
    let y0 = cy.saturating_sub(ground_r);
    let y1 = (cy + ground_r).min(fb.height().saturating_sub(1));
    if x0 > x1 || y0 > y1 {
        return;
    }

    let r = radius as i64;
    let center_x2 = (cx * 4) as i64;
    let center_y2 = (cy * 4) as i64;

    for py in y0..=y1 {
        for px in x0..=x1 {
            let mut sr = 0i64;
            let mut sg = 0i64;
            let mut sb = 0i64;
            for sub in 0..4 {
                let ox = sub & 1;
                let oy = (sub >> 1) & 1;
                let qx = 4 * px as i64 + 2 * ox as i64 + 1 - center_x2;
                let qy = 4 * py as i64 + 2 * oy as i64 + 1 - center_y2;
                let u = qx * 6144 / r;
                let v = qy * 6144 / r;
                let r2 = u * u + v * v;
                let (cr, cg, cb) = if wheel_inside(u, v, r2) {
                    LOGO_RGB
                } else if r2 <= GROUND_R_SQ {
                    GROUND_RGB
                } else {
                    BG_RGB
                };
                sr += cr as i64;
                sg += cg as i64;
                sb += cb as i64;
            }
            fb.put_pixel(
                px,
                py,
                fb.pack_rgb(
                    ((sr + 2) / 4) as u8,
                    ((sg + 2) / 4) as u8,
                    ((sb + 2) / 4) as u8,
                ),
            );
        }
    }
}

fn wheel_inside(u: i64, v: i64, r2: i64) -> bool {
    if r2 <= R19_SQ {
        return true;
    }
    if (R85_SQ..=R96_SQ).contains(&r2) {
        return true;
    }
    if r2 > R74_SQ {
        return false;
    }
    for k in 0..8 {
        let ur = (u * SPOKE_COS[k] + v * SPOKE_SIN[k]) / 4096;
        let vr = (-u * SPOKE_SIN[k] + v * SPOKE_COS[k]) / 4096;
        if ur < SPOKE_BASE_X {
            continue;
        }
        let bound = SPOKE_BASE_HALF
            + (ur - SPOKE_BASE_X) * SPOKE_SLOPE_NUM / SPOKE_SLOPE_DEN;
        if vr.abs() <= bound {
            return true;
        }
    }
    false
}
