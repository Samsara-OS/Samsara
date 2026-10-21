// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Virtio-net network device driver.
//!
//! Implements a virtio-net Ethernet device on top of the generic virtio
//! transport. Uses two virtqueues: queue 0 for receive (RX), queue 1 for
//! transmit (TX).

#![allow(missing_docs)]

extern crate alloc;

use core::ptr;
use core::sync::atomic::Ordering;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use driver_common::{
    DriverError, DriverResult, NetDevice, DeviceCapabilities, DeviceClass, DeviceId, DeviceInfo,
    alloc_dma_pages, free_dma_pages, phys_to_virt,
};

use crate::virtio::{desc_flags, CONFIG_SPACE_OFFSET, VirtioDevice, VirtQueue};

// Size of the virtio-net header prepended to each buffer.
const NET_HDR_SIZE: usize = 12;

/// Maximum RX buffers pre-submitted to the device.
const RX_BUF_COUNT: usize = 8;
/// Size of each RX buffer (header + payload).
const RX_BUF_SIZE: usize = 2048 + NET_HDR_SIZE;

// ---------------------------------------------------------------------------
// RX buffer tracking.
// ---------------------------------------------------------------------------

/// An RX buffer pre-submitted to the device, with its descriptor index.
///
/// Raw pointers are used because the buffer's virtual address is derived
/// from a physical DMA allocation. The buffer is only accessed from the
/// driver's own context, so `Send`/`Sync` are implemented manually.
struct RxBuf {
    phys: u64,
    virt: *mut u8,
    len: usize,
    desc_index: u16,
}

/// A TX buffer submitted to the device, awaiting completion.
struct TxBuf {
    phys: u64,
    virt: *mut u8,
    len: usize,
    desc_index: u16,
    frame_len: usize,
}

// ---------------------------------------------------------------------------
// Virtio-net device.
// ---------------------------------------------------------------------------

/// A virtio-net device: two virtqueues (RX, TX) and buffer pools.
pub struct NetDeviceInner {
    virtio: VirtioDevice,
    rx_queue: Arc<Mutex<VirtQueue>>,
    tx_queue: Arc<Mutex<VirtQueue>>,
    rx_bufs: Mutex<Vec<RxBuf>>,
    free_rx_desc: Mutex<Vec<u16>>,
    tx_bufs: Mutex<Vec<TxBuf>>,
    free_tx_desc: Mutex<Vec<u16>>,
    mac: [u8; 6],
    mtu: u16,
}

// Raw pointers are only touched from the driver's own context, so it is safe
// to send the device between threads.
unsafe impl Send for NetDeviceInner {}
unsafe impl Sync for NetDeviceInner {}

impl NetDeviceInner {
    /// Create a new virtio-net device from a PCI device.
    pub fn new(pci: &crate::pci::PciDevice) -> DriverResult<Self> {
        driver_common::kdebug!("netd: creating device from PCI {:02x}:{:02x}.{:x}", pci.bus, pci.device, pci.function);
        let virtio = VirtioDevice::new(pci)?;
        driver_common::kdebug!("netd: virtio device created");

        // Find RX and TX queues by scanning for non-zero queue sizes.
        let mut rx_queue: Option<Arc<Mutex<VirtQueue>>> = None;
        let mut tx_queue: Option<Arc<Mutex<VirtQueue>>> = None;

        for qi in 0..16u16 {
            match virtio.setup_queue(qi) {
                Ok(q) => {
                    let qsize = q.lock().max_size;
                    driver_common::kdebug!("netd: queue {} available (size={})", qi, qsize);
                    if rx_queue.is_none() {
                        rx_queue = Some(q);
                    } else if tx_queue.is_none() {
                        tx_queue = Some(q);
                        break;
                    }
                }
                Err(_) => {
                    // Queue not available, try next.
                    continue;
                }
            }
        }

        let rx_queue = rx_queue.ok_or(DriverError::NotFound)?;
        let tx_queue = tx_queue.ok_or(DriverError::NotFound)?;
        driver_common::kdebug!("netd: rx and tx queues found");

        // Read MAC and MTU from device config space.
        let mac = virtio.mac_address();
        let mtu = virtio.mtu();

        // Allocate RX buffers and pre-submit them.
        let mut rx_bufs = Vec::with_capacity(RX_BUF_COUNT);
        let mut free_rx_desc: Vec<u16> = Vec::with_capacity(RX_BUF_COUNT);

        for i in 0..RX_BUF_COUNT {
            let buf = Self::rx_buf_new(RX_BUF_SIZE, i as u16, &virtio, &rx_queue)?;
            free_rx_desc.push(buf.desc_index);
            rx_bufs.push(buf);
        }

        // Submit all RX buffers to the device.
        Self::submit_rx_bufs(&virtio, &rx_queue, &rx_bufs)?;

        // Initialize free TX descriptor pool.
        let max_tx_desc = tx_queue.lock().max_size;
        let mut free_tx_desc: Vec<u16> = (0..max_tx_desc).collect();

        // Mark the device as ready (DRIVER_OK) now that queues are configured.
        virtio.mark_ready();

        Ok(Self {
            virtio,
            rx_queue,
            tx_queue,
            rx_bufs: Mutex::new(rx_bufs),
            free_rx_desc: Mutex::new(free_rx_desc),
            tx_bufs: Mutex::new(Vec::new()),
            free_tx_desc: Mutex::new(free_tx_desc),
            mac,
            mtu,
        })
    }

    /// Create a new RX buffer with descriptor at index `desc_index`.
    fn rx_buf_new(
        size: usize,
        desc_index: u16,
        virtio: &VirtioDevice,
        rx_queue: &Arc<Mutex<VirtQueue>>,
    ) -> DriverResult<RxBuf> {
        let pages = size.div_ceil(4096);
        let phys = unsafe { alloc_dma_pages(pages) }.ok_or(DriverError::OutOfMemory)?;
        let virt = unsafe { phys_to_virt(phys) } as *mut u8;
        unsafe { core::ptr::write_bytes(virt, 0, pages * 4096) };

        // Write the descriptor: device writes to this buffer (WRITE flag).
        let desc = crate::virtio::Desc {
            addr: phys + NET_HDR_SIZE as u64,
            len: (size - NET_HDR_SIZE) as u32,
            flags: desc_flags::WRITE,
            next: 0,
        };
        rx_queue.lock().write_desc(desc_index, &desc);

        Ok(RxBuf {
            phys,
            virt,
            len: size,
            desc_index,
        })
    }

    /// Submit all RX buffers to the device's available ring.
    fn submit_rx_bufs(
        virtio: &VirtioDevice,
        rx_queue: &Arc<Mutex<VirtQueue>>,
        bufs: &[RxBuf],
    ) -> DriverResult<()> {
        let mut rxq = rx_queue.lock();
        for buf in bufs.iter() {
            rxq.submit(virtio.regs(), buf.desc_index);
        }
        Ok(())
    }

    /// Re-submit a single RX buffer after its data has been consumed.
    fn resubmit_rx_buf(&self, buf: RxBuf) -> DriverResult<()> {
        // Rewrite the descriptor (device may have modified it).
        let desc = crate::virtio::Desc {
            addr: buf.payload_phys(),
            len: (buf.len - NET_HDR_SIZE) as u32,
            flags: desc_flags::WRITE,
            next: 0,
        };
        self.rx_queue.lock().write_desc(buf.desc_index, &desc);

        // Put the descriptor back in the free pool.
        {
            let mut free = self.free_rx_desc.lock();
            free.push(buf.desc_index);
        }

        // Re-allocate with the same descriptor index.
        let new_buf = RxBuf {
            phys: buf.phys,
            virt: buf.virt,
            len: buf.len,
            desc_index: buf.desc_index,
        };
        // Don't free the old buffer's memory.
        core::mem::forget(buf);

        // Submit to device.
        self.rx_queue.lock().submit(self.virtio.regs(), new_buf.desc_index);

        // Add to pool.
        self.rx_bufs.lock().push(new_buf);

        Ok(())
    }
}

impl RxBuf {
    /// Physical address of the payload (after net header).
    fn payload_phys(&self) -> u64 {
        self.phys + NET_HDR_SIZE as u64
    }

    /// Payload slice (immutable).
    fn payload(&self) -> &[u8] {
        unsafe {
            core::slice::from_raw_parts(
                self.virt.add(NET_HDR_SIZE),
                self.len - NET_HDR_SIZE,
            )
        }
    }
}

impl Drop for RxBuf {
    fn drop(&mut self) {
        let pages = self.len.div_ceil(4096);
        unsafe { free_dma_pages(self.phys, pages) };
    }
}

// ---------------------------------------------------------------------------
// NetDevice trait implementation.
// ---------------------------------------------------------------------------

impl NetDevice for NetDeviceInner {
    fn transmit(&self, frame: &[u8]) -> DriverResult<usize> {
        let frame_len = frame.len();
        if frame_len == 0 {
            return Err(DriverError::InvalidArgument);
        }

        // Allocate a TX buffer.
        let size = (frame_len + NET_HDR_SIZE).max(64) + NET_HDR_SIZE;
        let pages = size.div_ceil(4096);
        let phys = unsafe { alloc_dma_pages(pages) }.ok_or(DriverError::OutOfMemory)?;
        let virt = unsafe { phys_to_virt(phys) } as *mut u8;
        unsafe { core::ptr::write_bytes(virt, 0, pages * 4096) };

        // Copy frame into payload.
        let payload = unsafe {
            core::slice::from_raw_parts_mut(virt.add(NET_HDR_SIZE), size - NET_HDR_SIZE)
        };
        let copy_len = frame_len.min(payload.len());
        payload[..copy_len].copy_from_slice(&frame[..copy_len]);

        // Get a free TX descriptor index.
        let desc_index = {
            let mut free = self.free_tx_desc.lock();
            free.pop().ok_or(DriverError::Busy)?
        };

        // Write descriptor: driver writes to buffer (no WRITE flag).
        let desc = crate::virtio::Desc {
            addr: phys + NET_HDR_SIZE as u64,
            len: copy_len as u32,
            flags: 0,
            next: 0,
        };
        self.tx_queue.lock().write_desc(desc_index, &desc);

        // Track the TX buffer for later cleanup.
        self.tx_bufs.lock().push(TxBuf {
            phys,
            virt,
            len: size,
            desc_index,
            frame_len: copy_len,
        });

        // Submit to device.
        self.tx_queue.lock().submit(self.virtio.regs(), desc_index);

        Ok(copy_len)
    }

    fn receive(&self, buf: &mut [u8]) -> DriverResult<usize> {
        // Check the used ring for completed RX buffers.
        let mut rxq = self.rx_queue.lock();

        match rxq.pop_used() {
            Some((desc_index, frame_len)) => {
                drop(rxq);

                // Find the RX buffer with this descriptor index.
                let mut rx_bufs = self.rx_bufs.lock();
                let buf_idx = rx_bufs
                    .iter()
                    .position(|b| b.desc_index == desc_index)
                    .ok_or(DriverError::IoError)?;

                let rx_buf = rx_bufs.remove(buf_idx);

                // Copy the frame data.
                let copy_len = frame_len as usize;
                let copy_len = copy_len.min(buf.len());
                buf[..copy_len].copy_from_slice(&rx_buf.payload()[..copy_len]);

                // Re-submit the buffer with a fresh descriptor.
                let new_buf = RxBuf {
                    phys: rx_buf.phys,
                    virt: rx_buf.virt,
                    len: rx_buf.len,
                    desc_index: rx_buf.desc_index,
                };
                core::mem::forget(rx_buf);

                // Rewrite and re-submit the descriptor.
                let desc = crate::virtio::Desc {
                    addr: new_buf.payload_phys(),
                    len: (new_buf.len - NET_HDR_SIZE) as u32,
                    flags: desc_flags::WRITE,
                    next: 0,
                };
                self.rx_queue.lock().write_desc(new_buf.desc_index, &desc);
                self.rx_queue.lock().submit(self.virtio.regs(), new_buf.desc_index);

                self.rx_bufs.lock().push(new_buf);

                Ok(copy_len)
            }
            None => Err(DriverError::NotReady),
        }
    }

    fn has_rx(&self) -> bool {
        let rxq = self.rx_queue.lock();
        let used_idx = rxq.used_idx.load(Ordering::Relaxed) as usize;
        let device_used_idx = unsafe {
            core::ptr::read_volatile((rxq.used_ring + 2) as *const u16) as usize
        };
        used_idx < device_used_idx
    }

    fn mac_address(&self) -> [u8; 6] {
        self.mac
    }

    fn mtu(&self) -> u16 {
        self.mtu
    }

    fn device_info(&self) -> DeviceInfo {
        DeviceInfo {
            id: DeviceId::new(0, 0, 0),
            class: DeviceClass::Network,
            vendor_id: crate::pci::VIRTIO_VENDOR_ID,
            device_id: 0x1041,
            revision: 1,
            capabilities: DeviceCapabilities::READ
                | DeviceCapabilities::WRITE
                | DeviceCapabilities::DMA,
            name: alloc::format!(
                "virtio-net ({:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x})",
                self.mac[0], self.mac[1], self.mac[2],
                self.mac[3], self.mac[4], self.mac[5]
            ),
            driver_name: Some(alloc::string::String::from("netd")),
        }
    }
}

impl Drop for NetDeviceInner {
    fn drop(&mut self) {
        self.virtio.write_status(crate::virtio::status::DRIVER_FAILED);
    }
}
