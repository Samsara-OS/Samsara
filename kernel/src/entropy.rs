// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Entropy for `getrandom(2)`.

use core::sync::atomic::{AtomicU64, Ordering};

/// Whether the CPU has a hardware entropy instruction we may use.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    RdSeed,
    RdRand,
    Jitter,
    None,
}

static SOURCE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0xff);
static POOL: AtomicU64 = AtomicU64::new(0);
static POOL_SEED: AtomicU64 = AtomicU64::new(0);

fn cpuid(leaf: u32, subleaf: u32) -> (u32, u32, u32, u32) {
    // SAFETY: `cpuid` is side-effect free apart from its outputs, and the
    // intrinsic handles the `rbx` save/restore.
    let r = unsafe { core::arch::x86_64::__cpuid_count(leaf, subleaf) };
    (r.eax, r.ebx, r.ecx, r.edx)
}

fn source() -> Source {
    let cached = SOURCE.load(Ordering::Relaxed);
    if cached != 0xff {
        return match cached {
            0 => Source::RdSeed,
            1 => Source::RdRand,
            2 => Source::Jitter,
            _ => Source::None,
        };
    }
    // CPUID leaf 0 gives the highest supported leaf; asking for a leaf the CPU
    let (max_leaf, _, _, _) = cpuid(0, 0);
    let mut found = Source::None;
    if max_leaf >= 7 {
        // RDSEED: leaf 7, subleaf 0, EBX bit 18.
        let (_, ebx, _, _) = cpuid(7, 0);
        if ebx & (1 << 18) != 0 {
            found = Source::RdSeed;
        }
    }
    if found == Source::None && max_leaf >= 1 {
        // RDRAND: leaf 1, ECX bit 30. No health test of its own, so it is only
        // used when RDSEED is absent.
        let (_, _, ecx, _) = cpuid(1, 0);
        if ecx & (1 << 30) != 0 {
            found = Source::RdRand;
        }
    }
    if found == Source::None && crate::io::hpet::available() {
        found = Source::Jitter;
    }
    SOURCE.store(
        match found {
            Source::RdSeed => 0,
            Source::RdRand => 1,
            Source::Jitter => 2,
            Source::None => 3,
        },
        Ordering::Release,
    );
    if found == Source::None {
        crate::log::kwarn!("entropy: no hardware source and no HPET; getrandom will fail");
    }
    found
}

fn draw() -> Option<u64> {
    match source() {
        Source::RdSeed => {
            let (lo, hi): (u64, u64);
            let ok: u32;
            // SAFETY: `rdseed` writes its two destinations and sets the carry
            unsafe {
                core::arch::asm!(
                    "rdseed {lo}",
                    "rdseed {hi}",
                    "setc {ok:l}",
                    lo = out(reg) lo,
                    hi = out(reg) hi,
                    ok = lateout(reg) ok,
                    options(nomem, nostack, preserves_flags),
                );
            }
            if ok != 0 {
                Some(lo ^ hi.rotate_left(32))
            } else {
                None
            }
        }
        Source::RdRand => {
            let v: u64;
            let ok: u32;
            // SAFETY: as above, gated on CPUID reporting RDRAND.
            unsafe {
                core::arch::asm!(
                    "rdrand {v}",
                    "setc {ok:l}",
                    v = out(reg) v,
                    ok = lateout(reg) ok,
                    options(nomem, nostack, preserves_flags),
                );
            }
            if ok != 0 {
                Some(v)
            } else {
                None
            }
        }
        Source::Jitter => Some(jitter()),
        Source::None => None,
    }
}

fn jitter() -> u64 {
    static DRAWS: AtomicU64 = AtomicU64::new(0);
    let seq = DRAWS.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9e37_79b9_7f4a_7c15);

    // The pool, folded, decides how long to wait.
    let mut x = POOL.load(Ordering::Relaxed) ^ seq;
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    let target = x & 0x3ff;

    let hpet0 = crate::io::hpet::counter();
    let tsc0 = crate::io::tsc::rdtsc();
    // Busy-wait a bounded, variable number of times.
    let mut i = 0u64;
    let mut tsc1 = tsc0;
    while i < target || (tsc1.wrapping_sub(tsc0) & 0x3f) != 0 {
        // SAFETY: `pause` is a hint with no architectural effect.
        unsafe { core::arch::asm!("pause", options(nomem, nostack)) };
        tsc1 = crate::io::tsc::rdtsc();
        i += 1;
        if i >= 4096 {
            break;
        }
    }
    let hpet1 = crate::io::hpet::counter();

    // Mix the two counter *deltas* and the trip count.
    let dh = hpet1.wrapping_sub(hpet0);
    let dt = tsc1.wrapping_sub(tsc0);
    let mut acc = seq
        ^ dh.rotate_left((dh & 63) as u32)
        ^ dt.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ i.wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
    acc ^= acc >> 31;
    acc = acc.wrapping_mul(0x94d0_49bb_1331_11eb);
    acc ^= acc >> 33;
    acc
}

/// SipHash-1-3 of `(seed, input)`, the mixing step for a hardware-free draw.
fn siphash13(seed: u64, input: u64) -> u64 {
    // The constants and rounds are SipHash-1-3 from the reference
    const K0: u64 = 0x736f_6d65_7073_6575;
    const K1: u64 = 0x646f_7261_6e64_6f6d;
    const K2: u64 = 0x6c79_6765_6e65_7261;
    const K3: u64 = 0x7465_6462_7974_6573;

    let mut v0 = K0 ^ seed;
    let mut v1 = K1 ^ input;
    let mut v2 = K2 ^ input.rotate_left(32);
    let mut v3 = K3 ^ seed.rotate_left(32);

    macro_rules! round {
        ($v0:ident, $v1:ident, $v2:ident, $v3:ident) => {
            $v0 = $v0.wrapping_add($v1);
            $v1 = $v1.rotate_left(13);
            $v1 ^= $v0;
            $v0 = $v0.rotate_left(32);
            $v2 = $v2.wrapping_add($v3);
            $v3 = $v3.rotate_left(16);
            $v3 ^= $v2;
            $v0 = $v0.wrapping_add($v3);
            $v3 = $v3.rotate_left(21);
            $v3 ^= $v0;
            $v2 = $v2.wrapping_add($v1);
            $v1 = $v1.rotate_left(17);
            $v1 ^= $v2;
            $v2 = $v2.rotate_left(32);
        };
    }

    round!(v0, v1, v2, v3); // one compression round: this is SipHash-1-3

    // Finalization: the last input block, then the domain-separated final mix.
    v3 ^= input;
    round!(v0, v1, v2, v3);
    v0 ^= input;
    v2 ^= 0xff;
    round!(v0, v1, v2, v3);
    round!(v0, v1, v2, v3);
    round!(v0, v1, v2, v3);

    v0 ^ v1 ^ v2 ^ v3
}

pub fn fill(out: &mut [u8]) -> bool {
    if out.is_empty() {
        return true;
    }
    if source() == Source::None {
        return false;
    }
    // Seed the pool once from the first successful draw.
    if POOL_SEED.load(Ordering::Relaxed) == 0 {
        if let Some(v) = draw() {
            POOL_SEED.store(v | 1, Ordering::Release);
        }
    }
    for chunk in out.chunks_mut(8) {
        // Retry: an entropy instruction is allowed to report failure, and a
        // bounded number of attempts is the whole contract.
        let mut got = None;
        for _ in 0..64 {
            if let Some(v) = draw() {
                got = Some(v);
                break;
            }
        }
        let Some(v) = got else {
            return false;
        };
        // Mix through the pool so a caller never sees a raw counter value and
        // two requests in a row are not independent.
        let mixed = siphash13(POOL_SEED.load(Ordering::Relaxed), v);
        POOL.store(mixed, Ordering::Relaxed);
        let bytes = mixed.to_le_bytes();
        chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
    true
}

pub fn have_source() -> bool {
    source() != Source::None
}

pub fn source_name() -> &'static str {
    match source() {
        Source::RdSeed => "rdseed",
        Source::RdRand => "rdrand",
        Source::Jitter => "hpet-jitter",
        Source::None => "none",
    }
}

pub fn diag() {
    let name = source_name();
    let mut probe = [0u8; 8];
    let works = fill(&mut probe);
    if works {
        crate::log::kdebug!("entropy: source={} (drew {} bytes)", name, probe.len());
    } else {
        crate::log::kwarn!(
            "entropy: source={} but a draw failed; getrandom will report ENOSYS",
            name
        );
    }
}
