// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! minimal multiboot2 info structure parser, dependency-free.

use crate::memory::{MemRegion, RegionKind};

#[derive(Debug, Clone, Copy, Default)]
pub struct FramebufferInfo {
    pub phys_addr: u64,
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
    pub bpp: u8,
    /// pixel layout: 0 = indexed, 1 = direct rgb, 2 = ega text.
    pub fb_type: u8,
    pub red_pos: u8,
    pub red_size: u8,
    pub green_pos: u8,
    pub green_size: u8,
    pub blue_pos: u8,
    pub blue_size: u8,
}

#[derive(Debug, Default)]
pub struct BootInfo {
    pub bootloader_name: Option<&'static str>,
    pub command_line: Option<&'static str>,
    pub regions: [MemRegion; MAX_REGIONS],
    pub region_count: usize,
    pub framebuffer: Option<FramebufferInfo>,
    pub modules: [Option<BootModule>; MAX_MODULES],
    pub rsdp: u64,
}

#[derive(Debug, Copy, Clone)]
pub struct BootModule {
    pub start: u64,
    pub length: u64,
    pub name: Option<&'static str>,
}

const MAX_MODULES: usize = 8;

impl BootInfo {
    fn push_region(&mut self, region: MemRegion) {
        if self.region_count < MAX_REGIONS {
            self.regions[self.region_count] = region;
            self.region_count += 1;
        }
    }
}

const MAX_REGIONS: usize = 32;

// multiboot2 tag types we understand.
const TAG_END: u32 = 0;
const TAG_CMDLINE: u32 = 1;
const TAG_BOOTLOADER_NAME: u32 = 2;
const TAG_MODULE: u32 = 3;
const TAG_MEMORY_MAP: u32 = 6;
const TAG_FRAMEBUFFER: u32 = 8;
const TAG_RSDP_OLD: u32 = 14;
const TAG_RSDP_NEW: u32 = 15;

// memory map entry types.
const MMAP_AVAILABLE: u32 = 1;

pub fn parse(mbi_phys: u64) -> BootInfo {
    let mut info = BootInfo::default();
    let base = mbi_phys as usize;
    let total_size = unsafe { read_u32(base + 0) } as usize;

    // tags start 8 bytes in, 8-byte aligned.
    let mut offset = 8;
    while offset + 8 <= total_size {
        let tag_type = unsafe { read_u32(base + offset) };
        let tag_size = unsafe { read_u32(base + offset + 4) } as usize;
        if tag_type == TAG_END || tag_size < 8 {
            break;
        }

        match tag_type {
            TAG_BOOTLOADER_NAME => {
                if let Some(s) = unsafe { read_cstr(base + offset + 8) } {
                    info.bootloader_name = Some(s);
                }
            }
            TAG_MODULE => {
                // spec layout: header(8) | start(8) | end(8) | cmdline str;
                // some bootloaders write start/end as u32.
                let (start, end, str_off) = if tag_size >= 32 {
                    (
                        unsafe { read_u64(base + offset + 8) },
                        unsafe { read_u64(base + offset + 16) },
                        offset + 24,
                    )
                } else {
                    (
                        unsafe { read_u32(base + offset + 8) } as u64,
                        unsafe { read_u32(base + offset + 12) } as u64,
                        offset + 16,
                    )
                };
                let name = unsafe { read_cstr(base + str_off) };
                crate::log::kdebug!(
                    "multiboot2: module at {:#x}, {} bytes ({} bytes by tag), name: {:?}",
                    start,
                    end.saturating_sub(start),
                    tag_size,
                    name
                );
                let module = BootModule {
                    start,
                    length: end.saturating_sub(start),
                    name,
                };
                for slot in info.modules.iter_mut() {
                    if slot.is_none() {
                        *slot = Some(module);
                        break;
                    }
                }
            }
            TAG_CMDLINE => {
                if let Some(s) = unsafe { read_cstr(base + offset + 8) } {
                    info.command_line = Some(s);
                }
            }
            TAG_MEMORY_MAP => {
                // entries: base(8) len(8) type(4) reserved(4)
                let mut entry = offset + 16;
                let end = offset + tag_size;
                while entry + 24 <= end {
                    let start = unsafe { read_u64(base + entry) };
                    let length = unsafe { read_u64(base + entry + 8) };
                    let kind = unsafe { read_u32(base + entry + 16) };
                    if length > 0 {
                        let kind = if kind == MMAP_AVAILABLE {
                            RegionKind::Usable
                        } else {
                            RegionKind::Reserved
                        };
                        info.push_region(MemRegion {
                            start,
                            size: length,
                            kind,
                        });
                    }
                    entry += 24;
                }
            }
            TAG_RSDP_OLD | TAG_RSDP_NEW => {
                // mb2 spec: header(8) | rsdp physical addr; some tags carry
                // the signature instead.
                let word = unsafe { read_u64(base + offset + 8) };
                const RSDP_SIG: u64 = 0x2052_5450_2044_5352; // b"RSD PTR "
                let addr = if word == RSDP_SIG {
                    (base + offset + 8) as u64
                } else {
                    word
                };
                if tag_type == TAG_RSDP_NEW || info.rsdp == 0 {
                    info.rsdp = addr;
                }
                crate::log::kdebug!("multiboot2: rsdp at {:#x} (tag {})", addr, tag_type);
            }
            TAG_FRAMEBUFFER => {
                // header(8) | addr(8) pitch(4) width(4) height(4) |
                // bpp(1) type(1) reserved(2) | color info(6)
                let phys_addr = unsafe { read_u64(base + offset + 8) };
                let pitch = unsafe { read_u32(base + offset + 16) };
                let width = unsafe { read_u32(base + offset + 20) };
                let height = unsafe { read_u32(base + offset + 24) };
                let bpp = unsafe { read_u8(base + offset + 28) };
                let fb_type = unsafe { read_u8(base + offset + 29) };
                let fb = FramebufferInfo {
                    phys_addr,
                    pitch,
                    width,
                    height,
                    bpp,
                    fb_type,
                    red_pos: unsafe { read_u8(base + offset + 32) },
                    red_size: unsafe { read_u8(base + offset + 33) },
                    green_pos: unsafe { read_u8(base + offset + 34) },
                    green_size: unsafe { read_u8(base + offset + 35) },
                    blue_pos: unsafe { read_u8(base + offset + 36) },
                    blue_size: unsafe { read_u8(base + offset + 37) },
                };
                info.framebuffer = Some(fb);
                crate::log::kdebug!(
                    "multiboot2: framebuffer {:#x} {}x{} pitch {} bpp {} type {}",
                    phys_addr,
                    width,
                    height,
                    pitch,
                    bpp,
                    fb_type
                );
            }
            _ => {}
        }

        offset = align_up(offset + tag_size, 8);
    }

    info
}

fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}

/// safety: addr must be a valid mapped mbi address.
unsafe fn read_u8(addr: usize) -> u8 {
    core::ptr::read_volatile(crate::memory::phys_to_virt(addr) as *const u8)
}

/// safety: addr must be a valid mapped mbi address.
unsafe fn read_u32(addr: usize) -> u32 {
    core::ptr::read_volatile(crate::memory::phys_to_virt(addr) as *const u32)
}

/// safety: addr must be a valid mapped mbi address.
unsafe fn read_u64(addr: usize) -> u64 {
    core::ptr::read_volatile(crate::memory::phys_to_virt(addr) as *const u64)
}

unsafe fn read_cstr(addr: usize) -> Option<&'static str> {
    let virt = crate::memory::phys_to_virt(addr) as *const u8;
    let mut len = 0usize;
    while *virt.add(len) != 0 && len < 256 {
        len += 1;
    }
    if len == 0 {
        return None;
    }
    let slice = core::slice::from_raw_parts(virt, len);
    core::str::from_utf8(slice).ok()
}
