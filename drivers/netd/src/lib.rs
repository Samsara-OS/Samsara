// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! network device drivers for samsara: virtio-net and intel e1000.

#![no_std]
#![allow(missing_docs)]

extern crate alloc;

use alloc::sync::Arc;

use driver_common::{NetDevice, register_net_device};

use crate::e1000::E1000Device;
use crate::net::NetDeviceInner;
use crate::pci::{PciDevice, find_e1000_devices, find_virtio_net_devices};

pub mod e1000;
pub mod net;
pub mod pci;
pub mod virtio;

static DEVICE_COUNTER: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

pub fn init() {
    let virtio = find_virtio_net_devices();
    if !virtio.is_empty() {
        for pci in virtio {
            attach_virtio(pci);
        }
        return;
    }
    driver_common::kdebug!("netd: no virtio-net devices");

    let e1000 = find_e1000_devices();
    if e1000.is_empty() {
        driver_common::kdebug!("netd: no e1000 devices");
        return;
    }
    for pci in e1000 {
        attach_e1000(pci);
    }
}

fn next_name() -> alloc::string::String {
    let index = DEVICE_COUNTER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    alloc::format!("eth{}", index)
}

fn attach_virtio(pci: PciDevice) {
    let id = driver_common::DeviceId::new(
        pci.bus as u32,
        pci.device as u32,
        pci.function,
    );
    let name = next_name();
    match NetDeviceInner::new(&pci) {
        Ok(net_dev) => {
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

fn attach_e1000(pci: PciDevice) {
    let id = driver_common::DeviceId::new(
        pci.bus as u32,
        pci.device as u32,
        pci.function,
    );
    let name = next_name();
    match E1000Device::new(&pci) {
        Ok(dev) => {
            let mac = dev.mac_address();
            if let Err(e) = register_net_device(&name, Arc::new(dev)) {
                driver_common::kerror!(
                    "netd: failed to register {}: {:?}",
                    name,
                    e
                );
            } else {
                driver_common::kinfo!(
                    "netd: registered {}; e1000 {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    name,
                    mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
                );
            }
        }
        Err(e) => {
            driver_common::kerror!(
                "netd: e1000 device {:?} failed to come up: {:?}",
                id,
                e
            );
        }
    }
}
