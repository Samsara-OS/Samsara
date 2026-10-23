// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! NVMe (Non-Volatile Memory Express) driver for Samsara.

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

static CONTROLLER_COUNTER: AtomicUsize = AtomicUsize::new(0);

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
