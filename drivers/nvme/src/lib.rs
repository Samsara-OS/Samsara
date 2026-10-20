// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! NVMe (Non-Volatile Memory Express) driver for Samsara.
//!
//! Discovers PCIe class 0108 (NVM Express) controllers, brings each one up —
//! reset, admin queue, one poll-mode I/O queue, identify — and registers its
//! namespaces as block devices under `/dev` (`nvme0n1`, `nvme0n2`, ...).
//!
//! The completion path is polling with hard deadlines at every level: queue
//! bring-up and identify use the controller's own `CAP.TO` timeout, data
//! commands use a fixed thirty-second ceiling. Nothing here can hang past its
//! deadline; a controller that stops answering surfaces as a failed command
//! with the status word in the log, not as a wedged CPU.

#![no_std]
#![allow(missing_docs)]

extern crate alloc;

use core::sync::atomic::{AtomicUsize, Ordering};

use alloc::string::String;
use alloc::sync::Arc;

use driver_common::{DeviceId, register_block_device};

use crate::controller::Controller;
use crate::namespace::Namespace;

pub mod controller;
pub mod dma;
pub mod namespace;
pub mod pci;
pub mod queue;
pub mod spec;

/// Controllers brought up so far, for stable `/dev` numbering.
static CONTROLLER_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Discover, bring up and register every NVMe controller.
pub fn init() {
    let devices = crate::pci::find_nvme_devices();
    if devices.is_empty() {
        driver_common::kdebug!("nvme: no NVMe devices");
        return;
    }

    for device in devices {
        let id = DeviceId::new(device.bus as u32, device.device as u32, device.function);
        let index = CONTROLLER_COUNTER.fetch_add(1, Ordering::Relaxed);
        match Controller::bring_up(&device) {
            Ok(controller) => match controller.scan_namespaces() {
                Ok(namespaces) => {
                    for mut ns in namespaces {
                        let name = alloc::format!("nvme{}n{}", index, ns.nsid());
                        ns.set_label(String::from(&name));
                        if let Err(e) = register_block_device(&name, Arc::new(ns)) {
                            driver_common::kerror!("nvme: failed to register {}: {:?}", name, e);
                        }
                    }
                }
                Err(e) => {
                    driver_common::kerror!("nvme: device {:?} namespace scan failed: {:?}", id, e);
                }
            },
            Err(e) => {
                driver_common::kerror!(
                    "nvme: device {:?} failed to come up: {:?}",
                    id,
                    e
                );
            }
        }
    }
}
