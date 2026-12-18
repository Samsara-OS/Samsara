// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! kernel synchronization primitives.

use core::arch::asm;
use core::cell::UnsafeCell;
use core::fmt;
use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub use core::sync::atomic::AtomicU64;
pub use core::sync::atomic::AtomicUsize;

/// [`AtomicBool`] re-export for early boot code before locking exists.
pub type SpinAtomicFlag = AtomicBool;

/// disable interrupts, returning whether they were on.
fn irq_disable() -> bool {
    let flags: u64;
    unsafe {
        asm!("pushfq", "pop {0}", out(reg) flags, options(nomem, nostack));
        asm!("cli", options(nostack));
    }
    flags & (1 << 9) != 0
}

/// re-enable interrupts only if they were on at [`irq_disable`] time.
fn irq_enable(was_enabled: bool) {
    if was_enabled {
        unsafe {
            asm!("sti", options(nostack));
        }
    }
}

/// spinlock: atomic test-and-set, irq-safe.
pub struct Spinlock<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

// safety: access is serialized by the atomic flag; T is only reachable
// behind a guard that holds exclusive access for the lock lifetime.
unsafe impl<T: Send> Sync for Spinlock<T> {}
unsafe impl<T: Send> Send for Spinlock<T> {}

impl<T> Spinlock<T> {
    /// new spinlock holding `value`.
    pub const fn new(value: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(value),
        }
    }

    /// acquire, spinning, irqs off.
    pub fn lock(&self) -> SpinlockGuard<'_, T> {
        let if_was_set = irq_disable();
        let mut wait_start: Option<u64> = None;
        let mut spins: u32 = 0;
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
            spins = spins.wrapping_add(1);
            if spins & 0x00FF_FFFF == 0 {
                if let Some(now) = crate::time::monotonic_millis() {
                    let start = *wait_start.get_or_insert(now);
                    if now.saturating_sub(start) >= 5_000 {
                        crate::panic_screen::nonfatal(format_args!(
                            "deadlock: spinlock unavailable for 5 seconds"
                        ));
                    }
                }
            }
        }
        SpinlockGuard {
            lock: self,
            if_was_set,
            _not_send: PhantomData,
        }
    }

    /// acquire only if currently free.
    pub fn try_lock(&self) -> Option<SpinlockGuard<'_, T>> {
        let if_was_set = irq_disable();
        if self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            Some(SpinlockGuard {
                lock: self,
                if_was_set,
                _not_send: PhantomData,
            })
        } else {
            irq_enable(if_was_set);
            None
        }
    }

    /// true if some cpu holds the lock.
    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Relaxed)
    }
}

/// raii guard, released on drop.
pub struct SpinlockGuard<'a, T> {
    lock: &'a Spinlock<T>,
    if_was_set: bool,
    _not_send: PhantomData<*const ()>,
}

impl<T> core::ops::Deref for SpinlockGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // safety: guard holds exclusive access to the inner value.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> core::ops::DerefMut for SpinlockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // safety: guard holds exclusive access to the inner value.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T: fmt::Debug> fmt::Debug for SpinlockGuard<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

impl<T> Drop for SpinlockGuard<'_, T> {
    fn drop(&mut self) {
        // clear the flag before re-enabling irqs: an irq firing while the
        // lock is still held would re-enter the owner spinning forever.
        self.lock.locked.store(false, Ordering::Release);
        irq_enable(self.if_was_set);
    }
}

/// write-once cell usable in statics.
pub struct OnceCell<T> {
    state: AtomicU8,
    value: UnsafeCell<core::mem::MaybeUninit<T>>,
}

const ONCE_UNSET: u8 = 0;
const ONCE_INITIALIZING: u8 = 1;
const ONCE_READY: u8 = 2;

unsafe impl<T: Send + Sync> Sync for OnceCell<T> {}

impl<T> OnceCell<T> {
    /// empty cell.
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(ONCE_UNSET),
            value: UnsafeCell::new(core::mem::MaybeUninit::uninit()),
        }
    }

    /// set `value`; err(value) if already initialized.
    pub fn set(&self, value: T) -> Result<(), T> {
        // Claim the cell before writing.  Publishing READY first would let a
        // concurrent get() observe the state while the value is still
        // uninitialized; a third INITIALIZING state keeps that window closed.
        loop {
            match self.state.load(Ordering::Acquire) {
                ONCE_READY => return Err(value),
                ONCE_INITIALIZING => core::hint::spin_loop(),
                _ => {
                    if self
                        .state
                        .compare_exchange(
                            ONCE_UNSET,
                            ONCE_INITIALIZING,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                    {
                        break;
                    }
                }
            }
        }
        // safety: the INITIALIZING claim gives this thread exclusive init
        // rights until READY is published.
        unsafe {
            (*self.value.get()).write(value);
        }
        self.state.store(ONCE_READY, Ordering::Release);
        Ok(())
    }

    /// stored value, or `None` until init.
    pub fn get(&self) -> Option<&T> {
        if self.state.load(Ordering::Acquire) == ONCE_READY {
            // safety: written exactly once before ready became visible.
            Some(unsafe { (*self.value.get()).assume_init_ref() })
        } else {
            None
        }
    }
}
