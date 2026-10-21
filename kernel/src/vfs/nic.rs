// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! `/dev/ethN`: a character-device view over a registered network interface.
//!
//! The TCP/IP stack lives in user space (`lwipd`), and its only way in is this
//! device: raw frames in, raw frames out, and one `ioctl` that reports the MAC
//! address and MTU the driver read from the hardware. Nothing here knows
//! anything about IP — a frame handed to `write` goes on the wire unmodified,
//! and a frame delivered by `read` is whatever the interface received.
//!
//! One honesty about the wakeup path: the virtio-net driver is polled, so a
//! frame arriving wakes nobody by interrupt. A reader that parks instead
//! re-probes every timer tick (see [`nudge`]), which bounds input latency at
//! one tick — ten milliseconds, and well under a slirp round trip.

use super::FsError;
use crate::sync::Spinlock;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::sync::Arc;
use driver_common::{CharDevice, NetDevice};

/// `ioctl` request: report the interface's MAC address and MTU.
///
/// `data` receives eight bytes — the six MAC bytes followed by the MTU as a
/// big-endian u16. A fixed binary layout rather than a `struct ifreq` because
/// nothing here is an `ifreq`: the caller wants two constants and the answer
/// should not pretend otherwise. Big-endian for the same reason the wire
/// protocols are — the value travels between programs written by different
/// hands, and a self-describing ordering prevents the classic little/big
/// memcpy bug.
pub const NIC_GET_INFO: u32 = 0x4e69; // 'N' 'i' — "NIC info"

/// Largest frame the device will hand out or accept. Under an Ethernet MTU of
/// 1500 the longest frame is 1514; the headroom covers VLAN tags.
const MAX_FRAME: usize = 2048;

/// Waiters parked for a wakeup that no interrupt will ever deliver. The set
/// lives here rather than in the scheduler's poll tables because the wake
/// source is ours (the tick nudge), not poll's.
static WAITERS: Spinlock<BTreeSet<usize>> = Spinlock::new(BTreeSet::new());

/// One network interface as a device node.
pub struct NicCharDevice {
    /// The `/dev` name this instance is published under (`eth0`, ...), for the
    /// device's own name field only.
    #[allow(dead_code)]
    name: String,
    dev: Arc<dyn NetDevice>,
}

impl NicCharDevice {
    fn has_frame(&self) -> bool {
        self.dev.has_rx()
    }
}

impl CharDevice for NicCharDevice {
    fn name(&self) -> &'static str {
        "net"
    }

    /// Deliver one received frame. The waiter/bookkeeping that decides whether
    /// a read blocks lives in the VFS layer; this function is the moment a
    /// frame leaves the ring, so a concurrent reader on the same device
    /// serializes naturally on the ring queue inside the driver.
    fn read(&self, buf: &mut [u8]) -> usize {
        if buf.is_empty() {
            return 0;
        }
        let n = buf.len().min(MAX_FRAME);
        match self.dev.receive(&mut buf[..n]) {
            Ok(n) => n,
            // Empty ring raced with the readiness probe: no frame, and the
            // VFS wait loop will re-probe before parking, so `0` here is "not
            // yet" rather than end-of-file only in the already-probed case.
            // Read 0 is ambiguous for a device — `readable_now` gates the wait
            // loop, and a caller that read this after data was available gets
            // the frame on its next call.
            Err(_) => 0,
        }
    }

    /// Transmit one frame.
    ///
    /// A full TX ring is transient, not an error: at TCP's worst burst the
    /// descriptor ring drains in the order of the peer's ACKs, so the right
    /// behavior is a bounded retry at tick cadence rather than failing the
    /// write. The driver reaps completed descriptors on every attempt, which
    /// is why waiting here actually makes progress.
    fn write(&self, buf: &[u8]) -> usize {
        if buf.is_empty() || buf.len() > MAX_FRAME {
            return 0;
        }
        for _ in 0..100 {
            match self.dev.transmit(buf) {
                Ok(n) => return n,
                Err(e) if e == driver_common::DriverError::Busy => {
                    // Ring full. One tick gives completed descriptors time to
                    // come back; parking inside a write is safe — this is a
                    // syscall thread with a scheduler to return to, and the
                    // reaper runs inside `transmit` itself.
                    if crate::task::sched::current_task_id().is_some() {
                        crate::task::sched::sleep_ticks(1);
                    }
                }
                Err(_) => return 0,
            }
        }
        0
    }

    fn has_data(&self) -> bool {
        self.has_frame()
    }

    /// Register `task` as a re-probe-on-tick waiter.
    ///
    /// Registering *before* probing is the same ordering lesson the pty
    /// driver's `park` relearned through a broken getty: check-first,
    /// register-second loses the call that arrives in between, and a polled
    /// driver has no interrupt to save it. If a frame is already here we
    /// leave the registration in place on purpose — clearing it would race a
    /// nudge that collected the task a moment earlier.
    fn park(&self, task: usize, interest: u16) -> bool {
        if interest & driver_common::POLLIN == 0 {
            return false;
        }
        {
            let mut w = WAITERS.lock();
            if !w.insert(task) {
                // Already waiting on this device through another descriptor;
                // one entry is all a targeted re-probe needs.
            }
        }
        if self.has_frame() {
            return true;
        }
        false
    }

    /// Drop a waited registration. Called by poll's cancel path; the read
    /// wait path prunes its own stale entries during [`nudge`], because it
    /// never learns to cancel by itself.
    fn unpark(&self, task: usize) {
        WAITERS.lock().remove(&task);
    }

    /// The one request: MAC and MTU. A shorter buffer is a reject, not a
    /// truncation — a caller that asked for four bytes is building a broken
    /// struct either way, and telling it that beats answering half.
    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        match cmd {
            NIC_GET_INFO => {
                if data.len() < 8 {
                    return Err(FsError::Invalid);
                }
                data[..6].copy_from_slice(&self.dev.mac_address());
                let mtu = self.dev.mtu();
                data[6] = (mtu >> 8) as u8;
                data[7] = (mtu & 0xff) as u8;
                Ok(())
            }
            _ => Err(FsError::NotSupported),
        }
    }
}

/// Publish every registered network interface as a `/dev` character node.
///
/// The NIC registry (`devfs::net_devices`) deliberately holds trait objects
/// without vnodes, because nothing must be able to mistake a NIC for a mount
/// target. This is the one caller that reaches into it to *add* a readable
/// surface — the stack daemon — and it publishes each device under the same
/// name the driver registered.
pub fn publish() {
    for (name, dev) in super::devfs::net_devices() {
        match super::devfs::register(
            &name,
            Arc::new(NicCharDevice {
                name: String::from(&name),
                dev,
            }) as Arc<dyn CharDevice>,
        ) {
            Ok(()) => crate::log::kdebug!("nic: /dev/{} ready for userland", name),
            Err(e) => crate::log::kdebug!("nic: /dev/{} not published: {:?}", name, e),
        }
    }
}

/// Hand every waiter one wake so it re-probes for a frame.
///
/// Waking someone who is not blocked in this device's read loop is worse than
/// useless — a task mid-way through something else would absorb the wake.
/// The predicate is "blocked *and parked*": that is exactly the state a reader
/// has after [`CharDevice::park`] returned `false`, and anything else —
/// running, ready, or merely asleep on a timer — means the registration is
/// stale and gets dropped instead.
pub fn nudge() {
    let mut w = WAITERS.lock();
    for &id in w.iter().copied().collect::<alloc::vec::Vec<usize>>().iter() {
        if crate::task::sched::parked_wait(crate::task::TaskId(id)) {
            let _ = crate::task::sched::try_wake(crate::task::TaskId(id));
        } else {
            w.remove(&id);
        }
    }
}
