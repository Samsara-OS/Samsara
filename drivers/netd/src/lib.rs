// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Virtio-net network driver for Samsara.
//!
//! Discovers virtio-net PCI devices (vendor 0x1AF4, device 0x1000/0x1041),
//! negotiates virtio features, sets up transmit/receive virtqueues, and
//! registers each device as a network interface under `/dev`.

#![no_std]
#![allow(missing_docs)]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;

use driver_common::{DriverError, DriverResult, register_net_device};

use crate::net::NetDeviceInner;
use crate::pci::find_virtio_net_devices;

pub mod net;
pub mod pci;
pub mod virtio;

/// Devices brought up so far, for stable `/dev` numbering.
static DEVICE_COUNTER: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

/// Discover, bring up and register every virtio-net device.
pub fn init() {
    let devices = find_virtio_net_devices();
    if devices.is_empty() {
        driver_common::kdebug!("netd: no virtio-net devices");
        return;
    }

    for pci in devices {
        let id = driver_common::DeviceId::new(
            pci.bus as u32,
            pci.device as u32,
            pci.function,
        );
        let index = DEVICE_COUNTER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        match NetDeviceInner::new(&pci) {
            Ok(net_dev) => {
                let name = alloc::format!("eth{}", index);
                let (tx_ok, rx_ok) = net_dev.run_selftest();
                if let Err(e) = register_net_device(&name, Arc::new(net_dev)) {
                    driver_common::kerror!(
                        "netd: failed to register {}: {:?}",
                        name,
                        e
                    );
                } else {
                    driver_common::kinfo!(
                        "netd: registered {}; datapath self-test tx={} rx={}",
                        name,
                        tx_ok,
                        rx_ok
                    );
                }
            }
            Err(e) => {
                driver_common::kerror!(
                    "netd: device {:?} failed to come up: {:?}",
                    id,
                    e
                );
            }
        }
    }
}
