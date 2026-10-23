// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! `/dev/ethN`: a character-device view over a registered network interface.

use super::FsError;
use crate::sync::Spinlock;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::sync::Arc;
use driver_common::{CharDevice, NetDevice};

/// `ioctl` request: report the interface's MAC address and MTU.
pub const NIC_GET_INFO: u32 = 0x4e69; // 'N' 'i' — "NIC info"

/// Largest frame the device will hand out or accept. Under an Ethernet MTU of
/// 1500 the longest frame is 1514; the headroom covers VLAN tags.
const MAX_FRAME: usize = 2048;

/// Waiters parked for a wakeup that no interrupt will ever deliver.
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

    /// Deliver one received frame.
    fn read(&self, buf: &mut [u8]) -> usize {
        if buf.is_empty() {
            return 0;
        }
        let n = buf.len().min(MAX_FRAME);
        match self.dev.receive(&mut buf[..n]) {
            Ok(n) => n,
            // Empty ring raced with the readiness probe: no frame, and the
            Err(_) => 0,
        }
    }

    /// Transmit one frame.
    fn write(&self, buf: &[u8]) -> usize {
        if buf.is_empty() || buf.len() > MAX_FRAME {
            return 0;
        }
        for _ in 0..100 {
            match self.dev.transmit(buf) {
                Ok(n) => return n,
                Err(e) if e == driver_common::DriverError::Busy => {
                    // Ring full.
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

    /// Drop a waited registration.
    fn unpark(&self, task: usize) {
        WAITERS.lock().remove(&task);
    }

    /// The one request: MAC and MTU.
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
