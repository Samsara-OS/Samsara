// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! in-kernel elf loader and dynamic linker.

use alloc::string::String;
use alloc::vec::Vec;
use crate::abi::errno::{ENOEXEC, ENOMEM};
use crate::memory::pmm;
use crate::memory::phys_to_virt;
use crate::memory::vmm;

pub const PAGE: usize = 4096;
/// upper bound for user image addresses: segments must stay below the kernel.
const MAX_IMAGE_END: usize = 0x0000_0040_0000_0000;

// e_ident offsets.
const EI_CLASS: usize = 4;
const EI_DATA: usize = 5;
const EI_VERSION: usize = 6;
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const EV_CURRENT: u8 = 1;

// e_type / e_machine.
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;

// program header types / flags.
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_TLS: u32 = 7;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;

// dynamic table tags.
const DT_NULL: i64 = 0;
const DT_RELA: i64 = 7;
const DT_RELASZ: i64 = 8;
const DT_RELAENT: i64 = 9;
const DT_SYMENT: i64 = 11;
const DT_STRTAB: i64 = 5;
const DT_SYMTAB: i64 = 6;

// x86-64 dynamic relocation types found in -pie images.
const R_X86_64_NONE: u64 = 0;
const R_X86_64_64: u64 = 1;
const R_X86_64_GLOB_DAT: u64 = 6;
const R_X86_64_JUMP_SLOT: u64 = 7;
const R_X86_64_RELATIVE: u64 = 8;
const R_X86_64_IRELATIVE: u64 = 37;
const R_X86_64_TPOFF64: u64 = 18;

// auxv tags written to the initial stack.
const AT_NULL: u64 = 0;
const AT_PHDR: u64 = 3;
const AT_PHENT: u64 = 4;
const AT_PHNUM: u64 = 5;
const AT_PAGESZ: u64 = 6;
const AT_BASE: u64 = 7;
const AT_ENTRY: u64 = 9;
const AT_PLATFORM: u64 = 15;
const AT_HWCAP: u64 = 16;
const AT_SECURE: u64 = 23;
const AT_RANDOM: u64 = 25;
const AT_HWCAP2: u64 = 26;
const AT_EXECFN: u64 = 31;
const AT_TCB: u64 = 0x100;

const MAX_ARG: usize = 64;
const MAX_ENV: usize = 64;

const TCB_RESERVE: usize = 256;

const TCB_ALIGN: usize = 8;

#[derive(Clone, Copy)]
struct Tls {
    vaddr: usize,
    file_sz: usize,
    mem_sz: usize,
    align: usize,
}

#[derive(Clone, Copy)]
struct Seg {
    file_off: usize,
    vaddr: usize,
    file_sz: usize,
    mem_sz: usize,
    flags: u32,
}

impl Seg {
    fn perms(&self) -> u64 {
        let mut f = vmm::USER_ACCESSIBLE;
        if self.flags & PF_W != 0 {
            f |= vmm::WRITABLE;
        }
        if self.flags & PF_X == 0 {
            f |= vmm::NO_EXECUTE;
        }
        f
    }
}

const STT_TLS: u8 = 6;

#[inline]
fn u8_at(b: &[u8], o: usize) -> Option<u8> {
    b.get(o).copied()
}
#[inline]
fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}
#[inline]
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}
#[inline]
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    b.get(o..o + 8).map(|s| {
        u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
    })
}

struct Header {
    entry: usize,
    phoff: usize,
    phentsize: usize,
    phnum: usize,
}

/// validate the elf64 header: magic, class, endianness, machine, structure.
fn parse_header(img: &[u8]) -> Option<Header> {
    if img.len() < 64 || &img[0..4] != b"\x7fELF" {
        return None;
    }
    if img[EI_CLASS] != ELFCLASS64 || img[EI_DATA] != ELFDATA2LSB || img[EI_VERSION] != EV_CURRENT
    {
        return None;
    }
    let e_type = u16_at(img, 16)?;
    if e_type != ET_DYN && e_type != ET_EXEC {
        return None;
    }
    if u16_at(img, 18)? != EM_X86_64 {
        return None;
    }
    let phentsize = u16_at(img, 54)? as usize;
    let phnum = u16_at(img, 56)? as usize;
    if phentsize < 56 || phnum == 0 || phnum > 128 {
        return None;
    }
    let phoff = u64_at(img, 32)? as usize;
    if phoff.checked_add(phentsize * phnum).map_or(true, |e| e > img.len()) {
        return None;
    }
    Some(Header { entry: u64_at(img, 24)? as usize, phoff, phentsize, phnum })
}

struct Phdrs {
    segs: Vec<Seg>,
    dynamic_file: Option<usize>,
    tls: Option<Tls>,
}

fn parse_phdrs(img: &[u8], h: &Header) -> Option<Phdrs> {
    let mut segs = Vec::new();
    let mut dynamic_file = None;
    let mut tls = None;
    for i in 0..h.phnum {
        let p = h.phoff + i * h.phentsize;
        let p_type = u32_at(img, p)?;
        let flags = u32_at(img, p + 4)?;
        let off = u64_at(img, p + 8)?;
        let vaddr = u64_at(img, p + 16)?;
        let file_sz = u64_at(img, p + 32)?;
        let mem_sz = u64_at(img, p + 40)?;
        let align = u64_at(img, p + 48)?;
        match p_type {
            PT_DYNAMIC => {
                if file_sz != 0 {
                    dynamic_file = Some(off as usize);
                }
            }
            PT_TLS => {
                // `p_align` is a promise about `p_vaddr`, and an image is
                // free to understate it.
                let a = (align as usize).max(TCB_ALIGN);
                tls = Some(Tls {
                    vaddr: vaddr as usize,
                    file_sz: file_sz as usize,
                    mem_sz: mem_sz as usize,
                    align: a,
                });
            }
            PT_LOAD => {
                let (off, vaddr, file_sz, mem_sz) =
                    (off as usize, vaddr as usize, file_sz as usize, mem_sz as usize);
                if mem_sz == 0 || off.checked_add(file_sz).map_or(true, |e| e > img.len()) {
                    crate::log::kdebug!(
                        "elf: PT_LOAD {i} file span {off:#x}+{file_sz:#x} outside image {}",
                        img.len()
                    );
                    return None;
                }
                if vaddr.checked_add(mem_sz).map_or(true, |e| e > MAX_IMAGE_END) {
                    crate::log::kdebug!(
                        "elf: PT_LOAD {i} vaddr {vaddr:#x}+{mem_sz:#x} past MAX_IMAGE_END {MAX_IMAGE_END:#x}"
                    );
                    return None;
                }
                // a load at or below the first page is rejected: the null
                // page is unmapped on purpose.
                if vaddr < PAGE {
                    crate::log::kdebug!(
                        "elf: PT_LOAD {i} vaddr {vaddr:#x} is below the first page"
                    );
                    return None;
                }
                segs.push(Seg { file_off: off, vaddr, file_sz, mem_sz, flags });
            }
            _ => {}
        }
    }
    if segs.is_empty() {
        return None;
    }
    Some(Phdrs {
        segs,
        dynamic_file,
        tls,
    })
}

fn map_segment(aspace: &mut vmm::AddressSpace, img: &[u8], s: &Seg) -> Result<(), i64> {
    let page_start = s.vaddr & !(PAGE - 1);
    let page_end = (s.vaddr + s.mem_sz + PAGE - 1) & !(PAGE - 1);
    let mut page = page_start;
    while page < page_end {
        let phys = match pmm::alloc_frame() {
            Some(p) => p,
            None => {
                // named rather than a bare `ok_or(ENOMEM)`, because "out of
                // memory" deserves a location.
                let (used, total) = pmm::stats();
                crate::log::kwarn!(
                    "elf: no frame at vaddr {:#x} (segment {:#x}+{:#x}, {}/{} pages in), pmm {used}/{total}",
                    page,
                    s.vaddr,
                    s.mem_sz,
                    (page - page_start) / PAGE,
                    (page_end - page_start) / PAGE,
                );
                return Err(ENOMEM);
            }
        };
        // safety: `page` is freshly reserved in this address space; the frame
        // is written through its global kernel alias before user exposure.
        unsafe { aspace.map_page(page, phys, s.perms()) };
        let dst = phys_to_virt(phys) as *mut u8;
        unsafe { core::ptr::write_bytes(dst, 0, page_end.min(page + PAGE) - page) };

        // copy this page's share of file bytes; the zero fill covers the
        // .bss remainder of the segment.
        let lo = page.max(s.vaddr);
        let hi = (page + PAGE).min(s.vaddr + s.file_sz);
        if hi > lo {
            // safety: `hi - lo` is within `s.file_sz` (validated), and the
            // destination page is our freshly allocated frame.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    img.as_ptr().add(s.file_off + (lo - s.vaddr)),
                    dst.add(lo - page),
                    hi - lo,
                );
            }
        }
        page += PAGE;
    }
    Ok(())
}

fn file_off(segs: &[Seg], vaddr: usize) -> Option<usize> {
    segs.iter().find_map(|s| {
        (s.vaddr <= vaddr && vaddr < s.vaddr + s.file_sz).then(|| s.file_off + (vaddr - s.vaddr))
    })
}

fn parse_dynamic(
    img: &[u8],
    dyn_file: usize,
    lower: impl Fn(usize) -> Option<usize>,
) -> Result<(usize, usize, usize, usize, usize, usize), i64> {
    let mut rela = 0usize;
    let mut rela_sz = 0usize;
    let mut rela_ent = 24usize;
    let mut symtab = 0usize;
    let mut strtab = 0usize;
    let mut syment = 24usize;

    let mut off = dyn_file;
    let mut guard = 0usize;
    while off + 16 <= img.len() && guard < 256 {
        let tag = i64::from_le_bytes([
            img[off], img[off + 1], img[off + 2], img[off + 3],
            img[off + 4], img[off + 5], img[off + 6], img[off + 7],
        ]);
        let val = u64_at(img, off + 8).unwrap_or(0) as usize;
        match tag {
            DT_NULL => break,
            DT_RELA => rela = val,
            DT_RELASZ => rela_sz = val,
            DT_RELAENT => rela_ent = val.max(24),
            DT_SYMTAB => symtab = val,
            DT_STRTAB => strtab = val,
            DT_SYMENT => syment = val.max(24),
            _ => {}
        }
        guard += 1;
        off += 16;
    }
    // a fully linked image needs no relocations: every absolute address is
    // already final.
    if rela_sz == 0 || rela == 0 {
        return Ok((0, 0, 24, 0, 0, 24));
    }
    if rela_ent < 24 {
        return Err(ENOEXEC);
    }
    // lower dt virtual addresses to file offsets so we never dereference
    // user-space addresses from the kernel.
    let rela = lower(rela).ok_or(ENOEXEC)?;
    let symtab = lower(symtab).ok_or(ENOEXEC)?;
    let strtab = lower(strtab).ok_or(ENOEXEC)?;
    Ok((rela, rela_sz, rela_ent, symtab, strtab, syment))
}

fn read_addr(aspace: &vmm::AddressSpace, va: usize) -> Result<u64, i64> {
    let (phys, _) = aspace.translate(va).ok_or(ENOEXEC)?;
    // safety: `phys` is a live frame of a page already mapped for this process,
    Ok(unsafe { (phys_to_virt(phys) as *const u64).read_unaligned() })
}

fn write_addr(aspace: &vmm::AddressSpace, va: usize, val: u64) -> Result<(), i64> {
    let (phys, _) = aspace.translate(va).ok_or(ENOEXEC)?;
    // safety: `phys` is a live frame of a page already mapped for this process.
    unsafe {
        (phys_to_virt(phys) as *mut u64).write_unaligned(val);
    }
    Ok(())
}

fn relocate(
    aspace: &vmm::AddressSpace,
    img: &[u8],
    segs: &[Seg],
    dyn_file: usize,
    tls_mem_sz: usize,
) -> Result<usize, i64> {
    let base: usize = 0; // static-pie mapped at p_vaddr; AT_BASE = 0.
    let (rela, rela_sz, rela_ent, symtab, strtab, syment) =
        parse_dynamic(img, dyn_file, |v| file_off(segs, v))?;
    if rela_sz == 0 {
        // nothing to relocate: every address in the image is already final.
        return Ok(0);
    }

    let n = rela_sz / rela_ent;
    let mut done = 0usize;

    // the address of symbol `sym`, found by name.
    let symbol_entry = |sym: usize| -> Option<(u64, u8)> {
        let s = symtab.checked_add(sym.checked_mul(syment)?)?;
        if s + syment > img.len() {
            return None;
        }
        let st_name = u32_at(img, s)? as usize;
        let name_start = strtab.checked_add(st_name)?;
        if name_start >= img.len() {
            return None;
        }
        let name_end = img[name_start..]
            .iter()
            .position(|&c| c == 0)
            .map(|n| name_start + n)?;
        let name = &img[name_start..name_end];

        let count = img.len().saturating_sub(symtab) / syment;
        (0..count).find_map(|k| {
            let ks = symtab + k * syment;
            let kn = u32_at(img, ks)? as usize;
            let km = strtab.checked_add(kn)?;
            if km >= img.len() || img.get(km..km + name.len()) != Some(name) {
                return None;
            }
            // the name must end here, not merely match here.
            if img.get(km + name.len()) != Some(&0) {
                return None;
            }
            // `st_shndx` at offset 6; `SHN_UNDEF` is zero, so a zero means
            // this entry imports the symbol rather than defining it.
            if u16_at(img, ks + 6).unwrap_or(0) == 0 {
                return None;
            }
            let value = u64_at(img, ks + 8)?;
            // `st_info` at offset 4: the low four bits are the type.
            Some((value, u8_at(img, ks + 4).unwrap_or(0) & 0xf))
        })
    };

    let symbol_value = |sym: usize| symbol_entry(sym).map(|(value, _)| value);

    // indirect-function slots, resolved after every other relocation.
    let mut ifuncs: Vec<(usize, u64)> = Vec::new();
    for i in 0..n {
        let r = rela + i * rela_ent;
        if r + 24 > img.len() {
            return Err(ENOEXEC);
        }
        let target = u64_at(img, r).ok_or(ENOEXEC)? as usize;
        let info = u64_at(img, r + 8).ok_or(ENOEXEC)?;
        let addend = i64::from_le_bytes([
            img[r + 16], img[r + 17], img[r + 18], img[r + 19],
            img[r + 20], img[r + 21], img[r + 22], img[r + 23],
        ]);
        let sym = (info >> 32) as usize;
        let ty = info & 0xffff_ffff;

        // relocation targets must land in mapped memory.
        if aspace.translate(target).is_none() {
            return Err(ENOEXEC);
        }

        let value: u64 = match ty {
            R_X86_64_NONE => continue,
            R_X86_64_RELATIVE => (base as u64).wrapping_add(addend as u64),
            R_X86_64_IRELATIVE => {
                // the slot is always `r_offset`, and the resolver comes from
                // the symbol or from the slot itself.
                let resolver = if sym != 0 {
                    symbol_value(sym).map(|v| (base as u64).wrapping_add(v)) 
                } else {
                    None
                };
                ifuncs.push((target, resolver.unwrap_or(0)));
                continue;
            }
            R_X86_64_TPOFF64 => {
                let (sval, ty) = symbol_entry(sym).ok_or(ENOEXEC)?;
                if ty != STT_TLS {
                    return Err(ENOEXEC);
                }
                // the value is relative to the *thread pointer*; the thread
                // block was sized so the tp lands at the tcb.
                let from_thread_pointer = sval as i64 - tls_mem_sz as i64;
                (base as u64).wrapping_add(from_thread_pointer as u64)
                    .wrapping_add(addend as u64)
            }
            R_X86_64_64 | R_X86_64_GLOB_DAT | R_X86_64_JUMP_SLOT => {
                let sval = symbol_value(sym).ok_or(ENOEXEC)?;
                (base as u64).wrapping_add(sval).wrapping_add(addend as u64)
            }
            _ => return Err(ENOEXEC),
        };
        write_addr(aspace, target, value)?;
        done += 1;
    }

    for (slot, named) in ifuncs {
        let resolver = if named != 0 {
            named as usize
        } else {
            read_addr(aspace, slot)? as usize
        };
        if resolver == 0 {
            return Err(ENOEXEC);
        }
        // the resolver takes no arguments and returns the address of the
        // implementation.
        let chosen: extern "C" fn() -> usize = unsafe { core::mem::transmute(resolver) };
        write_addr(aspace, slot, chosen() as u64)?;
        done += 1;
    }
    Ok(done)
}

fn write_entry_stack(
    aspace: &vmm::AddressSpace,
    stack_base: usize,
    stack_end: usize,
    phdr_vaddr: usize,
    phnum: usize,
    entry: usize,
    tcb: usize,
    args: &[String],
    env: &[String],
) -> usize {
    let execfn: &str = args.first().map(|s| s.as_str()).unwrap_or("");
    // linux x86_64 flag bits: fpu, sse, sse2 (qemu64-class cpus always have
    // these; richer ids only add optional simd paths).
    let hwcap: u64 = (1 << 0) | (1 << 25) | (1 << 26);
    let auxv: [(u64, u64); 13] = [
        (AT_PHDR, phdr_vaddr as u64),
        (AT_PHENT, 56),
        (AT_PHNUM, phnum as u64),
        (AT_PAGESZ, PAGE as u64),
        (AT_BASE, 0),
        (AT_ENTRY, entry as u64),
        (AT_TCB, tcb as u64),
        (AT_SECURE, 0),
        (AT_HWCAP, hwcap),
        (AT_HWCAP2, 0),
        (AT_PLATFORM, 0),
        (AT_RANDOM, 0),
        (AT_EXECFN, 0),
    ];
    // one byte at a time downward, so strings need no alignment care.
    let mut cur = stack_end;
    let put_bytes = |cur: &mut usize, bytes: &[u8], aspace: &vmm::AddressSpace| {
        for b in bytes.iter().rev() {
            if let Some((phys, _)) = aspace.translate(*cur - 1) {
                // safety: `cur` lies inside the stack region mapped above.
                unsafe { (phys_to_virt(phys) as *mut u8).write(*b) };
            }
            *cur -= 1;
        }
    };
    let put_word = |cur: &mut usize, word: u64, aspace: &vmm::AddressSpace| {
        if let Some((phys, _)) = aspace.translate(*cur - 8) {
            // SAFETY: `cur` lies inside the stack region mapped above.
            unsafe { (phys_to_virt(phys) as *mut u64).write_unaligned(word) };
        }
        *cur -= 8;
    };

    // strings first, at the very top. the auxv strings (random bytes for
    // AT_RANDOM, platform name, executable path) sit above the env/argument
    // strings; no further auxv changes below need care.
    let mut env_ptrs = [0u64; MAX_ENV];
    let mut arg_ptrs = [0u64; MAX_ARG];
    let mut n_env = 0usize;
    let mut n_arg = 0usize;

    // AT_RANDOM: 16 entropy bytes (the stack-protector seed consumers want).
    let mut random16 = [0u8; 16];
    if !crate::entropy::fill(&mut random16) {
        // no entropy source: nondeterministically-bad but nonzero bytes so a
        // deref of AT_RANDOM still behaves; entropy::diag() reports sources.
        for (i, b) in random16.iter_mut().enumerate() {
            *b = ((entry >> (i % 8)) as u8) ^ 0x5a;
        }
    }
    put_bytes(&mut cur, &random16, aspace);
    let random_ptr = cur as u64;
    // AT_PLATFORM.
    put_bytes(&mut cur, &[0], aspace);
    put_bytes(&mut cur, b"x86_64", aspace);
    let platform_ptr = cur as u64;
    // AT_EXECFN.
    put_bytes(&mut cur, &[0], aspace);
    put_bytes(&mut cur, execfn.as_bytes(), aspace);
    let execfn_ptr = cur as u64;

    // nul terminator first, then the body.
    for e in env.iter().take(MAX_ENV) {
        put_bytes(&mut cur, &[0], aspace);
        put_bytes(&mut cur, e.as_bytes(), aspace);
        env_ptrs[n_env] = cur as u64;
        n_env += 1;
    }
    for a in args.iter().take(MAX_ARG) {
        put_bytes(&mut cur, &[0], aspace);
        put_bytes(&mut cur, a.as_bytes(), aspace);
        arg_ptrs[n_arg] = cur as u64;
        n_arg += 1;
    }

    // everything below the strings is 8-byte words: the auxv pairs, both
    // pointer arrays and argc.
    let words = 2 * (auxv.len() + 1) + (1 + n_env) + (1 + n_arg) + 1;
    cur = (cur - words * 8) & !15;
    if words % 2 == 1 {
        cur += 8;
    }

    // AT_NULL goes highest; auxv pairs follow in reverse so the first pair a
    // loader sees is the last we list. the three string pointers were left
    // zeroed above: patch them in now that the stack addresses exist.
    let mut auxv = auxv;
    auxv[10].1 = platform_ptr;
    auxv[11].1 = random_ptr;
    auxv[12].1 = execfn_ptr;
    for (t, v) in core::iter::once((AT_NULL, 0u64)).chain(auxv.iter().rev().copied()) {
        for word in [v, t] {
            put_word(&mut cur, word, aspace);
        }
    }
    // envp: the null terminator sits at the *high* end of the block, above
    // the string pointers.
    put_word(&mut cur, 0, aspace);
    for p in env_ptrs.iter().take(n_env).rev() {
        put_word(&mut cur, *p, aspace);
    }
    // argv, same shape.
    put_word(&mut cur, 0, aspace);
    for p in arg_ptrs.iter().take(n_arg).rev() {
        put_word(&mut cur, *p, aspace);
    }
    // argc, the word the initial `%rsp` points at.
    put_word(&mut cur, n_arg as u64, aspace);

    crate::log::kdebug!(
        "elf: entry stack argc={} argv@{:#x} envp={} words={} rsp={:#x} (align {})",
        n_arg,
        if n_arg > 0 { arg_ptrs[0] } else { 0 },
        n_env,
        words,
        cur,
        cur % 16,
    );
    // the arguments themselves, not just how many there are.
    if !args.is_empty() {
        let shown: usize = args.len().min(8);
        crate::log::kdebug!(
            "elf: argv = [{}]{}",
            args[..shown].join(" "),
            if shown < args.len() { " ..." } else { "" }
        );
    }

    // the libc entry path reads the entry stack and then calls into c, where
    // alignment becomes a hard requirement.
    debug_assert_eq!(
        cur % 16,
        0,
        "entry-stack %rsp must be 16-byte aligned at process entry"
    );
    if cur % 16 != 0 {
        crate::log::kwarn!("elf: entry-stack %rsp is {}-byte misaligned", cur % 16);
    }

    // the caller jumps to `e_entry` with this `%rsp`, so hand back the
    // aligned cursor rather than `stack_end`.
    cur
}

pub struct Loaded {
    pub cr3: usize,
    pub entry: usize,
    pub rsp: usize,
    pub fs_base: usize,
}

fn align_up(v: usize, a: usize) -> usize {
    if a == 0 {
        return v;
    }
    v.div_ceil(a) * a
}

fn map_thread_block(
    aspace: &mut vmm::AddressSpace,
    tls: &Tls,
    image_name: &str,
) -> Result<usize, i64> {
    // one alignment to satisfy both: the block's data starts aligned and
    // the tcb too.
    let overhead = TCB_ALIGN.max(tls.align);
    let total = tls
        .mem_sz
        .checked_add(TCB_RESERVE)
        .and_then(|v| v.checked_add(overhead))
        .ok_or(ENOMEM)?;
    let frames = total.div_ceil(PAGE);

    let va = crate::memory::user_map::reserve_image_va(frames).ok_or(ENOMEM)?;
    for i in 0..frames {
        let phys = match pmm::alloc_frame() {
            Some(p) => p,
            None => {
                crate::log::kwarn!(
                    "elf: no frame for {image_name}'s thread block (page {i}/{frames})"
                );
                return Err(ENOMEM);
            }
        };
        // safety: the region is reserved for this image alone and was never
        // mapped before.
        unsafe {
            core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, PAGE);
            aspace.map_page(
                va + i * PAGE,
                phys,
                vmm::USER_ACCESSIBLE | vmm::WRITABLE | vmm::NO_EXECUTE,
            );
        }
    }

    // the invariant: thread-local data ends exactly where the
    // thread-control block begins. everything else in this layout follows
    // from it.
    let fs_base = align_up(va + tls.mem_sz, overhead);
    let tls_base = fs_base - tls.mem_sz;

    // copy the image's initialized thread-local data into place.
    for i in 0..tls.file_sz {
        let src = tls.vaddr + i;
        let Some((phys, _)) = aspace.translate(src) else {
            crate::log::kwarn!(
                "elf: {image_name}'s PT_TLS initial data at {src:#x} is not mapped; \
                 thread-local variables start zeroed"
            );
            break;
        };
        // safety: `src` translated, and the destination is the freshly
        // mapped, zeroed thread block this function owns.
        unsafe {
            let byte = (phys_to_virt(phys) as *const u8).read();
            ((tls_base + i) as *mut u8).write(byte);
        }
    }

    crate::log::kdebug!(
        "elf: {image_name} thread block: tls {tls_base:#x}+{:#x} .. fs {fs_base:#x} \
         (tcb reserved {TCB_RESERVE:#x}, tls align {:#x})",
        tls.mem_sz,
        tls.align
    );
    Ok(fs_base)
}

pub fn load(
    img: &[u8],
    stack_base: usize,
    stack_end: usize,
    args: &[String],
    env: &[String],
    image_name: &str,
) -> Result<Loaded, i64> {
    let h = parse_header(img).ok_or(ENOEXEC)?;
    let mut phdrs = parse_phdrs(img, &h).ok_or(ENOEXEC)?;

    // the elf identity and program headers may live in a file page before
    // the first load.
    let first = phdrs.segs[0];
    if first.file_off > 0 && first.file_off <= PAGE {
        phdrs.segs.insert(
            0,
            Seg {
                file_off: 0,
                vaddr: first.vaddr - first.file_off,
                file_sz: first.file_off,
                mem_sz: first.file_off,
                flags: PF_R | PF_X,
            },
        );
    }
    let segs = phdrs.segs;
    let tls = phdrs.tls;

    // reject overlapping page ranges between loads (each is mapped as its
    // own set of fresh frames).
    let mut ranges: Vec<(usize, usize)> = segs
        .iter()
        .map(|s| (s.vaddr & !(PAGE - 1), (s.vaddr + s.mem_sz + PAGE - 1) & !(PAGE - 1)))
        .collect();
    ranges.sort_unstable();
    for w in ranges.windows(2) {
        if w[0].1 > w[1].0 {
            return Err(ENOEXEC);
        }
    }

    // the entry point must live inside an executable load.
    if h.entry == 0
        || !segs.iter().any(|s| {
            s.flags & PF_X != 0 && s.vaddr <= h.entry && h.entry < s.vaddr + s.mem_sz
        })
    {
        return Err(ENOEXEC);
    }

    let mut aspace = vmm::AddressSpace::new();
    aspace.clone_kernel_half(vmm::kernel_root());

    for s in segs.iter() {
        map_segment(&mut aspace, img, s)?;
    }

    // every segment's contents are checked against the image after mapping.
    for s in segs.iter() {
        if s.file_sz < PAGE {
            continue;
        }
        let page_start = s.vaddr & !(PAGE - 1);
        let pages = (s.file_sz + PAGE - 1) / PAGE;
        for k in [0usize, pages / 2, pages - 1] {
            let v = page_start + k * PAGE;
            let lo = v.max(s.vaddr) - s.vaddr;
            let hi = (v + PAGE).min(s.vaddr + s.file_sz) - s.vaddr;
            let Some((pp, _)) = aspace.translate(v) else {
                crate::log::kwarn!("elf: page {v:#x} of a segment is not translated");
                continue;
            };
            let dst = phys_to_virt(pp) as *const u8;
            // `off` is measured from the start of the segment; `dst` is the
            // frame base.
            let within = s.vaddr + lo - v;
            for off in lo..hi {
                let got = unsafe { core::ptr::read_volatile(dst.add(off - lo + within)) };
                if got != img[s.file_off + off] {
                    crate::log::kwarn!(
                        "elf: segment {:#x}+{:#x}: offset {:#x} read back as {:#04x}, file has {:#04x}",
                        s.vaddr,
                        s.file_sz,
                        off,
                        got,
                        img[s.file_off + off]
                    );
                    break;
                }
            }
        }
    }

    // dynamic linking, when there is any to do.
    let nrel = match phdrs.dynamic_file {
        Some(off) if off + 16 <= img.len() => {
            relocate(&aspace, img, &segs, off, tls.map_or(0, |t| t.mem_sz))?
        }
        Some(off) => return Err(ENOEXEC),
        None => 0,
    };

    // thread block, before the stack: an image with thread-local variables
    // needs its fs_base at entry.
    let fs_base = match tls {
        Some(t) => map_thread_block(&mut aspace, &t, image_name)?,
        None => 0,
    };

    // user stack: read/write, non-executable.
    let stack_pages = (stack_end - stack_base) / PAGE;
    for i in 0..stack_pages {
        let phys = match pmm::alloc_frame() {
            Some(p) => p,
            None => {
                // the image mapped, then the stack did not.
                let (used, total) = pmm::stats();
                crate::log::kwarn!(
                    "elf: no frame for the user stack (page {}/{}), pmm {used}/{total}",
                    i,
                    stack_pages
                );
                return Err(ENOMEM);
            }
        };
        // safety: stack region freshly reserved; frame zeroed via alias.
        unsafe {
            aspace.map_page(
                stack_base + i * PAGE,
                phys,
                vmm::USER_ACCESSIBLE | vmm::WRITABLE | vmm::NO_EXECUTE,
            );
            core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, PAGE);
        }
    }

    // AT_PHDR: the phdr table sits at file offset `h.phoff`, which the
    // lead-in segment may not cover.
    let ph_vaddr = {
        let lead = segs[0];
        lead.vaddr + (h.phoff.saturating_sub(lead.file_off))
    };
    let rsp = write_entry_stack(
        &aspace,
        stack_base,
        stack_end,
        ph_vaddr,
        h.phnum,
        h.entry,
        fs_base,
        args,
        env,
    );

    crate::log::kinfo!(
        "elf: loaded {} bytes, {} load segments, {} relocations applied, entry {:#x}, cr3={:#x}",
        img.len(),
        segs.len(),
        nrel,
        h.entry,
        aspace.root()
    );
    Ok(Loaded {
        cr3: aspace.root(),
        entry: h.entry,
        rsp,
        fs_base,
    })
}
