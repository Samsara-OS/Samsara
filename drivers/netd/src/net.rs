// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! virtio-net device driver.

#![allow(missing_docs)]

extern crate alloc;

use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use driver_common::{
    DeviceCapabilities, DeviceClass, DeviceId, DeviceInfo, DriverError, DriverResult, NetDevice,
    alloc_dma_pages, free_dma_pages, phys_to_virt,
};

use crate::virtio::{DescChain, VirtioDevice, VirtQueue};

/// the header in front of every frame.  the extra `num_buffers` word only
/// exists when VIRTIO_NET_F_MRG_RXBUF is negotiated, and this driver does not
/// negotiate it.
const VIRTIO_NET_HDR_LEN: usize = 10;

const MAX_FRAME_LEN: usize = 1518;

struct RxBuf {
    phys: u64,
    pages: usize,
}

impl RxBuf {
    fn virt(&self) -> *mut u8 {
        (unsafe { phys_to_virt(self.phys) }) as *mut u8
    }
}

impl Drop for RxBuf {
    fn drop(&mut self) {
        unsafe { free_dma_pages(self.phys, self.pages) };
    }
}

struct TxBuf {
    chain: DescChain,
    phys: u64,
    pages: usize,
}

impl Drop for TxBuf {
    fn drop(&mut self) {
        unsafe { free_dma_pages(self.phys, self.pages) };
    }
}

pub struct NetDeviceInner {
    virtio: Mutex<VirtioDevice>,
    recv_queue: Arc<Mutex<VirtQueue>>,
    send_queue: Arc<Mutex<VirtQueue>>,
    tx_buffers: Mutex<Vec<TxBuf>>,
    rx_buffers: Vec<RxBuf>,
    mac: [u8; 6],
    mtu: u16,
}

unsafe impl Send for NetDeviceInner {}
unsafe impl Sync for NetDeviceInner {}

impl NetDeviceInner {
    pub fn new(pci: &crate::pci::PciDevice) -> DriverResult<Self> {
        let mut virtio = VirtioDevice::new(pci)?;
        virtio.negotiate_features()?;

        let mac = if virtio.has_mac_feature() {
            virtio.mac_address()
        } else {
            [0u8; 6]
        };
        let mtu = if virtio.has_mtu_feature() {
            virtio.mtu()
        } else {
            1500
        };

        // queue 0 receives, queue 1 transmits.
        let recv_queue = virtio.setup_queue(0)?;
        let send_queue = virtio.setup_queue(1)?;

        // pre-populate the rx queue with one page per descriptor.
        let qs = recv_queue.lock().queue_size() as usize;
        let mut rx_buffers: Vec<RxBuf> = Vec::with_capacity(qs);
        {
            let mut rxq = recv_queue.lock();
            for _ in 0..qs {
                let phys = unsafe { alloc_dma_pages(1) }.ok_or(DriverError::OutOfMemory)?;
                let virt = unsafe { phys_to_virt(phys) } as *mut u8;
                // zero the buffer so the header starts clean.
                unsafe { core::ptr::write_bytes(virt, 0, 4096) };
                rxq.add_buffer(&[(phys, 4096, true)])?;
                rx_buffers.push(RxBuf { phys, pages: 1 });
            }
        }

        // driver_ok only after queues are configured and buffers queued.
        virtio.mark_ready();

        // kick the receive queue so the device starts filling buffers.
        virtio.notify_queue(&recv_queue.lock());

        Ok(Self {            virtio: Mutex::new(virtio),
            recv_queue,
            send_queue,
            tx_buffers: Mutex::new(Vec::new()),
            rx_buffers,
            mac,
            mtu,
        })
    }

    fn reap_tx(&self, queue: &mut VirtQueue) {
        while let Some(used) = queue.get_used() {
            queue.release_used_chain(used.chain);

            let mut buffers = self.tx_buffers.lock();
            if let Some(pos) = buffers.iter().position(|buf| buf.chain == used.chain) {
                buffers.swap_remove(pos);
            }
        }
    }

    pub fn run_selftest(&self) -> (bool, bool) {
        static ARP_REQUEST: [u8; 42] = [
            // ethernet: broadcast dst, our mac src, arp ethertype.
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x52, 0x54, 0x00, 0x12, 0x34,
            0x56, 0x08, 0x06,
            // arp: ethernet/ip, request, our mac 10.0.2.15 -> 10.0.2.2.
            0x00, 0x01, 0x08, 0x00, 0x06, 0x04, 0x00, 0x01, 0x52, 0x54, 0x00,
            0x12, 0x34, 0x56, 10, 0, 2, 15, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 10, 0, 2, 2,
        ];

        let mut tx_done = false;
        let mut rx_done = false;

        if self.transmit(&ARP_REQUEST).is_ok() {
            // wait for tx completion, bounded.
            let mut spins = 0;
            while spins < 5_000_000 {
                let mut queue = self.send_queue.lock();
                self.reap_tx(&mut queue);
                if self.tx_buffers.lock().is_empty() {
                    tx_done = true;
                    break;
                }
                drop(queue);
                spins += 1;
                core::hint::spin_loop();
            }
        }

        if tx_done {
            // wait for an arp reply on the rx ring, bounded.
            let mut spins = 0;
            let mut buf = [0u8; 1514];
            while spins < 5_000_000 {
                if self.receive(&mut buf).is_ok() {
                    rx_done = true;
                    break;
                }
                spins += 1;
                core::hint::spin_loop();
            }
        }

        (tx_done, rx_done)
    }
}

impl NetDevice for NetDeviceInner {
    fn transmit(&self, frame: &[u8]) -> DriverResult<usize> {
        if frame.is_empty() {
            return Err(DriverError::InvalidArgument);
        }
        if frame.len() > MAX_FRAME_LEN {
            return Err(DriverError::InvalidArgument);
        }

        // one page is enough for header + max frame.
        let phys = unsafe { alloc_dma_pages(1) }.ok_or(DriverError::OutOfMemory)?;
        let virt = unsafe { phys_to_virt(phys) } as *mut u8;
        unsafe {
            core::ptr::write_bytes(virt, 0, 4096);
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                virt.add(VIRTIO_NET_HDR_LEN),
                frame.len(),
            );
        }

        let total_len = VIRTIO_NET_HDR_LEN + frame.len();

        let mut queue = self.send_queue.lock();
        self.reap_tx(&mut queue);
        let chain = queue.add_buffer(&[(phys, total_len, false)])?;
        self.tx_buffers.lock().push(TxBuf {
            chain,
            phys,
            pages: 1,
        });
        self.virtio.lock().notify_queue(&queue);

        Ok(frame.len())
    }

    fn receive(&self, buf: &mut [u8]) -> DriverResult<usize> {
        let used = {
            let mut queue = self.recv_queue.lock();
            queue.get_used().ok_or(DriverError::NotReady)?
        };

        let slot = used.chain.head() as usize;
        let rx_buf = self.rx_buffers.get(slot).ok_or(DriverError::IoError)?;

        // the first virtio_net_hdr_len bytes are the virtio-net header.
        let total = (used.len as usize).min(4096);
        let payload_len = total.saturating_sub(VIRTIO_NET_HDR_LEN);
        let n = payload_len.min(buf.len());
        unsafe {
            core::ptr::copy_nonoverlapping(
                rx_buf.virt().add(VIRTIO_NET_HDR_LEN),
                buf.as_mut_ptr(),
                n,
            );
        }

        // re-add the same physical buffer so the queue stays full.
        let mut queue = self.recv_queue.lock();
        queue.release_used_chain(used.chain);
        queue.add_buffer(&[(rx_buf.phys, 4096, true)])?;
        self.virtio.lock().notify_queue(&queue);

        Ok(n)
    }

    fn has_rx(&self) -> bool {
        self.recv_queue.lock().has_used()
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
            device_id: crate::pci::device_id::NET_MODERN,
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
        self.virtio.lock().fail();
    }
}
