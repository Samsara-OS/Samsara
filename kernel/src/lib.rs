// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! # Samsara

#![no_std]
#![feature(abi_x86_interrupt)]
#![warn(missing_docs)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::sync::Arc;
use driver_common::{BlockDevice, CharDevice, NetDevice, Vnode, VnodeRef};

pub mod abi;
pub mod bootargs;
pub mod bootfs;
pub mod console;
pub mod cred;
pub mod devices;
pub mod drivers;
pub mod drm;
pub mod elf;
pub mod entropy;
pub mod epoll;
pub mod eventfd;
pub mod framebuffer;
pub mod interrupts;
pub mod inet;
pub mod ipc;
pub mod io;
pub mod itimer;
pub mod log;
pub mod memory;
pub mod multiboot2;
pub mod netlink;
pub mod pipe;
pub mod rtc;
pub mod sig;
pub mod signalfd;
pub mod smp;
pub mod timerfd;
pub mod socket;
pub mod sync;
pub mod task;
pub mod time;
pub mod user;
pub mod vfs;
pub mod vt;

use core::arch::asm;
use core::panic::PanicInfo;

pub const MB2_BOOTLOADER_MAGIC: u32 = 0x36D76289;

#[no_mangle]
pub extern "C" fn kmain(magic: u32, mbi_phys: u64) -> ! {
    io::uart::init();
    log::init(log::Level::Debug);

    log::kinfo!("Samsara/Nutcracker booting");
    log::kinfo!("kernel: Samsara, userspace: Nutcracker; (C) 2026 Harsh Nikarsa - GPLv3+");

    if magic != MB2_BOOTLOADER_MAGIC {
        panic!(
            "invalid bootloader magic {:#x}, expected {:#x}",
            magic, MB2_BOOTLOADER_MAGIC
        );
    }
    log::kdebug!("multiboot2 magic verified ({:#x})", magic);

    let boot_info = multiboot2::parse(mbi_phys);
    if let Some(name) = boot_info.bootloader_name {
        log::kinfo!("booted by: {}", name);
    }
    if let Some(cmdline) = boot_info.command_line {
        log::kinfo!("cmdline: \"{}\"", cmdline);
    }

    // ---- memory management -------------------------------------------------
    memory::init(&boot_info);
    // Copy the loader's command line now that the heap exists: `/proc/cmdline`
    // is how plymouth (and anything else that reads boot policy) sees it.
    bootargs::set_cmdline(boot_info.command_line);

    // ---- display -----------------------------------------------------------
    framebuffer::init(boot_info.framebuffer.as_ref());
    console::init();
    log_console();

    interrupts::init();

    // ---- PCI subsystem ------------------------------------------------------
    io::pci::init();

    // ---- framebuffer fallback ----------------------------------------------
    io::bochs::init();
    if framebuffer::active() && !console::active() {
        console::init();
        log_console();
    }

    // ---- system call ABI ---------------------------------------------------
    abi::register_defaults();

    // ---- SMP ---------------------------------------------------------------
    smp::init(&boot_info);

    // ---- virtual filesystem ------------------------------------------------
    vfs::init(vfs::ramfs::new_root());
    rtc::diag_dump();
    entropy::diag();
    let _ = vfs::mount("/dev", vfs::devfs::new_root());
    // `/dev/shm`: POSIX shared memory (shm_open, named semaphores) needs a
    // writable, memory-backed mount whose files support MAP_SHARED aliases.
    let _ = vfs::devfs::register_subdir(
        "shm",
        Arc::new(vfs::devfs::DevSubdir::new("shm")),
    );
    let _ = vfs::mount("/dev/shm", vfs::tmpfs::new_root());
    vfs::set_mount_source("/dev/shm", "tmpfs", "tmpfs");
    // real Linux VTs: `/dev/tty0` and `/dev/tty1`..`/dev/tty63` with the
    // `tty` major, VT_*/KD* ioctls, and termios/winsize queries.  A console
    // program opens one of these to own the display; the framebuffer console
    // remains the text renderer.
    vt::register();
    // `/dev/fb0`, for programs that want the display as a device.
    if framebuffer::active() {
        let _ = vfs::devfs::register("fb0", alloc::sync::Arc::new(vfs::devfs::FbDevice));
    }
    // `/dev/dri/card0`, the drm card: master/auth, gem dumb buffers and kms
    // over the same stdvga aperture the fbdev scanout lives in.
    drm::init();
    let _ = vfs::mount("/proc", vfs::procfs::new_root());
    vfs::procfs::register_defaults();
    // `/sys`: the kobject tree udev enumerates.  Every device directory
    // has a real `uevent` and `subsystem` link, and `/sys/class` names the
    // same devices as symlinks, exactly as libudev's scan expects.
    let _ = vfs::mount("/sys", vfs::sysfs::new_root());

    // /dev/console backs the standard descriptors of kernel-started processes.
    vfs::devfs::register_standard_streams();

    // it is registered after the devfs mount so a spawn can find it.
    let _ = vfs::devfs::register(
        "console",
        alloc::sync::Arc::new(vfs::devfs::ConsoleDevice) as alloc::sync::Arc<dyn driver_common::CharDevice>,
    );
    // ---- the userland ------------------------------------------------------
    seed_userland(&boot_info);

    // ---- block devices (NVMe, AHCI/SATA) ------------------------------------
    drivers::nvme::init();
    drivers::storage::init();

    // Every disk is exposed whole; a DOS table also gets its partitions as
    // /dev/sda1, /dev/nvme0n1p1, ... so mkfs and the installed root can
    // address the filesystem where it actually lives.
    vfs::devfs::scan_partitions();

    // ---- network devices (virtio-net) ---------------------------------------
    drivers::netd::init();

    // every registered nic also becomes a character device (`/dev/eth0`, ...).
    vfs::nic::publish();

    // ---- tcp/ip over the first registered nic --------------------------------
    let mut spawn_resolver = false;
    let nics = vfs::devfs::net_devices();
    if let Some((name, dev)) = nics.first() {
        match drivers::tcpd::init(dev.clone()) {
            Ok(()) => {
                log::kinfo!("tcpd: ipv4 stack on {}", name);
                // dhcp completes on the timer tick, which cannot write
                // /etc/resolv.conf; a task does it before the first name
                // lookup reads the file.  Deferred until after init, below.
                spawn_resolver = true;
            }
            Err(e) => log::kwarn!("tcpd: {} did not come up: {:?}", name, e),
        }
    } else {
        log::kdebug!("tcpd: no nic to attach");
    }

    // ---- character devices (PTY) --------------------------------------------
    drivers::pty::init();

    // ---- power management and audio --------------------------------------
    // These register device nodes, so they run after devfs exists.
    pm::init(boot_info.rsdp);
    ac97::init();
    hda::init();
    // the boot pty gets the real screen geometry while the console can still
    // answer for it; the pty driver itself cannot see the framebuffer.
    crate::drivers::pty::set_boot_winsize(crate::console::winsize());

    // ---- persistent filesystem (ext2) ---------------------------------------
    // ramfs first: the session root is the unpacked rootfs module and stays
    // the root; disk filesystems are detected (nvme/ahci probes above ran to
    // completion and registered their block devices) but mounted only when
    // the cmdline names `root=ext2`. a mount at "/" *replaces* the base
    // filesystem, and the old unconditional mount put every write of every
    // process on the disk the moment an ext2 signature was found -- the
    // wrong default in the direction of disaster on unprepared hardware.
    // ramfs is the default now; the disk-root boot is grub's second entry.
    match crate::bootargs::root(boot_info.command_line) {
        crate::bootargs::Root::Ext2 => {
            let candidates = crate::vfs::devfs::block_devices();
            match drivers::ext2::mount_first("/", &candidates) {
                Ok(()) => {}
                Err(e) => log::kdebug!("ext2: no mountable filesystem found: {:?}", e),
            }
        }
        crate::bootargs::Root::Ramfs => {
            log::kinfo!(
                "root: ramfs (rootfs module); disk filesystems detected but not mounted \
                 -- boot with \"root=ext2\" to run from the disk"
            );
        }
    }

    // ---- input drivers ------------------------------------------------------
    devices::init_input();

    // exercise the heap to prove the full stack works end-to-end.
    let mut probe = alloc::vec::Vec::<u64>::new();
    for i in 0..64u64 {
        probe.push(i * i);
    }
    log::kdebug!(
        "heap self-test: {} entries, checksum {:#x}",
        probe.len(),
        probe.iter().fold(0u64, |a, b| a ^ b)
    );
    drop(probe);

    log::kinfo!("Samsara initialized successfully");

    // ---- scheduler takes over ----------------------------------------------
    crate::user::start_first_user();
    // Linux init programs require PID 1, so no kernel task may take the first
    // process id.  Spawn the resolver only after init has claimed it.
    if spawn_resolver {
        task::sched::spawn("net-resolver", net_resolver_task, 0);
    }
    log::kinfo!("scheduler online; handing over CPU");
    // no idle task exists anymore: this loop context IS the bsp's idle, and
    // every ap parks the same way from `ap_entry` once its lapic is up.
    task::sched::enter_scheduler();
}

/// keep `/etc/resolv.conf` in step with the address the stack learned.
fn net_resolver_task(_: usize) {
    loop {
        crate::inet::service_resolver();
        crate::task::sched::sleep_ticks(10);
    }
}

fn seed_userland(info: &multiboot2::BootInfo) -> usize {
    let planted = bootfs::unpack(info);
    log::kdebug!("userland: rootfs module unpacked, {} entries", planted);
    planted
}

fn log_console() {
    if let Some(fb) = framebuffer::get() {
        log::kinfo!(
            "console: framebuffer text mode active ({} cols x {} rows)",
            fb.width() / console::FONT_W,
            fb.height() / console::FONT_H
        );
    }
}

static REPORT_LAST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    log::kemerg!("KERNEL PANIC: {}", info);
    crate::console::freeze_output();
    loop {
        unsafe { asm!("cli; hlt", options(nomem, nostack)) };
    }
}

#[no_mangle]
pub extern "Rust" fn alloc_dma_pages(pages: usize) -> Option<u64> {
    crate::memory::alloc_dma_pages(pages)
}

#[no_mangle]
pub extern "Rust" fn tty_signal(pgid: u32, sig: u32) {
    if pgid == 0 {
        return;
    }
    for task in crate::task::sched::tasks_in_group(pgid) {
        let _ = crate::sig::kill(task as u64, sig);
    }
}

#[no_mangle]
pub extern "Rust" fn tty_check_pgrp(pgid: u64, tty_sid: u64) -> bool {
    // a terminal may only be manipulated by a member of its own session.
    if tty_sid == 0 {
        // the terminal has no session, so there is nothing to be a member of.
        return false;
    }
    if crate::task::sched::current_sid() != tty_sid as u32 {
        return false;
    }
    // the target must be a live process group in the terminal's session.
    crate::task::sched::tasks_in_group(pgid as u32)
        .first()
        .map(|t| crate::task::sched::task_groups(*t).sid == tty_sid as u32)
        .unwrap_or(false)
}

#[no_mangle]
pub extern "Rust" fn tty_check_sctty(want: u64) -> bool {
    let cur = match crate::task::sched::current_task_id() {
        Some(t) => t,
        None => return false,
    };
    let (sid, pgid, leader) = match crate::task::sched::task_session_info(cur.0) {
        Some(info) => info,
        None => return false,
    };
    // sid 0 means the caller passed null: any of its own session will do.
    if want != 0 {
        // the pointer is only dereferenced here, after the null check.
        let Some(claimed) = (unsafe { crate::abi::user_read_u32(want) }) else {
            return false;
        };
        if claimed as u64 != sid as u64 {
            return false;
        }
    }
    // the caller's process group must be an orphan: nobody else in it.
    let members = crate::task::sched::tasks_in_group(pgid);
    if members.iter().any(|t| *t != cur.0) {
        return false;
    }
    // a session leader may always take one; anyone else only if they have none.
    if !leader && tty_session_attached(sid as u64) {
        return false;
    }
    true
}

#[no_mangle]
pub extern "Rust" fn tty_session_attached(sid: u64) -> bool {
    crate::drivers::pty::session_has_controlling_tty(sid as u32)
}

#[no_mangle]
pub extern "Rust" fn tty_current_sid() -> u32 {
    crate::task::sched::current_sid()
}

#[no_mangle]
pub extern "Rust" fn tty_current_pgid() -> u32 {
    crate::task::sched::current_pgid()
}

#[no_mangle]
pub extern "Rust" fn tty_sctty_arg() -> u64 {
    crate::abi::current_ioctl_arg()
}

#[no_mangle]
pub extern "Rust" fn tty_current_task() -> u32 {
    match crate::task::sched::current_task_id() {
        Some(id) => id.0 as u32,
        None => 0,
    }
}

#[no_mangle]
pub extern "Rust" fn tty_wake(task: u32) {
    if task != 0 {
        crate::task::sched::wake(crate::task::TaskId(task as usize));
    }
}

#[no_mangle]
pub extern "Rust" fn tty_park(deadline: u64) {
    crate::task::sched::block_until(if deadline == 0 { None } else { Some(deadline) });
}

#[no_mangle]
pub extern "Rust" fn tty_ticks() -> u64 {
    crate::time::ticks()
}

#[no_mangle]
pub extern "Rust" fn tty_clear_timeout() {
    crate::task::sched::clear_timeout();
}

#[no_mangle]
pub extern "Rust" fn free_dma_pages(phys: u64, pages: usize) {
    crate::memory::free_dma_pages(phys, pages)
}

#[no_mangle]
pub extern "Rust" fn phys_to_virt(phys: u64) -> u64 {
    crate::memory::phys_to_virt(phys as usize) as u64
}

/// map an mmio window uncached (see `memory::map_device_mmio`).
#[no_mangle]
pub extern "Rust" fn map_device_mmio(phys: u64, size: u64) -> Option<u64> {
    Some(crate::memory::map_device_mmio(phys as usize, size as usize) as u64)
}

#[no_mangle]
pub extern "Rust" fn virt_to_phys(virt: u64) -> u64 {
    crate::memory::virt_to_phys(virt as usize) as u64
}

#[no_mangle]
pub extern "Rust" fn pci_read_config32(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    crate::io::pci::pci_read_config32(bus, device, function, offset)
}

#[no_mangle]
pub extern "Rust" fn pci_write_config32(bus: u8, device: u8, function: u8, offset: u8, value: u32) {
    crate::io::pci::pci_write_config32(bus, device, function, offset, value)
}

#[no_mangle]
pub extern "Rust" fn pci_find_class(class_code: u16) -> alloc::vec::Vec<driver_common::PciDeviceInfo> {
    let bodies = crate::io::pci::pci_find_class(class_code);
    // kernel-side logging (guaranteed serial): this is the exact bridge
    // the ahci storage driver uses to reach pci.
    crate::log::kinfo!(
        "kern pci_find_class({:#06x}) -> {} device(s)",
        class_code,
        bodies.len()
    );
    for d in &bodies {
        crate::log::kdebug!(
            "  {:02x}:{:02x}.{:x} [{:04x}:{:04x}] class={:04x} subclass={:02x} prog_if={:02x} rev={:02x}",
            d.addr.0, d.addr.1, d.addr.2,
            d.vendor_id, d.device_id,
            d.class_code, d.subclass, d.prog_if, d.revision
        );
        for (i, b) in d.bar.iter().enumerate() {
            crate::log::kdebug!("    bar[{}] = {:#018x}", i, b);
        }
        for (i, b) in d.bar_size.iter().enumerate() {
            crate::log::kdebug!("    bar_size[{}] = {:#x}", i, b);
        }
    }
    bodies
}

#[no_mangle]
pub extern "Rust" fn log_debug(msg: &str) {
    crate::log::kdebug!("{}", msg);
}

#[no_mangle]
pub extern "Rust" fn log_info(msg: &str) {
    crate::log::kinfo!("{}", msg);
}

#[no_mangle]
pub extern "Rust" fn log_warn(msg: &str) {
    crate::log::kwarn!("{}", msg);
}

#[no_mangle]
pub extern "Rust" fn log_error(msg: &str) {
    crate::log::kerror!("{}", msg);
}

#[no_mangle]
pub extern "Rust" fn log_critical(msg: &str) {
    crate::log::kemerg!("{}", msg);
}

#[no_mangle]
pub extern "Rust" fn vfs_resolve(path: &str) -> Result<VnodeRef, i32> {
    crate::vfs::resolve(path).map_err(|e| e.into())
}

#[no_mangle]
#[no_mangle]
pub extern "Rust" fn vfs_set_mount_source(path: &str, source: &str, fstype: &str) {
    crate::vfs::set_mount_source(path, source, fstype);
}

#[no_mangle]
pub extern "Rust" fn vfs_mount(path: &str, root: Arc<dyn Vnode>) -> Result<(), i32> {
    crate::vfs::mount(path, root).map_err(|e| e.into())
}

#[no_mangle]
pub extern "Rust" fn vfs_create(path: &str, kind: u8) -> Result<*mut (), i32> {
    use crate::vfs::NodeKind;
    let kind = match kind {
        0 => NodeKind::File,
        1 => NodeKind::Dir,
        2 => NodeKind::CharDevice,
        _ => return Err(-1),
    };
    crate::vfs::create(path, kind)
        .map(|v| Arc::into_raw(v) as *mut ())
        .map_err(|e| e.into())
}

#[no_mangle]
pub extern "Rust" fn vfs_devfs_register(name: &str, dev: *mut ()) -> Result<(), i32> {
    // safety: `dev` must be a `Box<Arc<dyn CharDevice>>` produced by the
    // driver via `Box::into_raw`. the box is consumed, the `Arc` adopted.
    let boxed = unsafe { Box::from_raw(dev as *mut Arc<dyn CharDevice>) };
    crate::vfs::devfs::register(name, *boxed).map_err(|e| e.into())
}

#[no_mangle]
pub extern "Rust" fn vfs_devfs_register_in_dir(
    dir: &str,
    name: &str,
    dev: *mut (),
) -> Result<(), i32> {
    // safety: `dev` must be a `Box<Arc<dyn CharDevice>>` produced by the
    // driver via `Box::into_raw`. the box is consumed, the `Arc` adopted.
    let boxed = unsafe { Box::from_raw(dev as *mut Arc<dyn CharDevice>) };
    crate::vfs::devfs::register_in_dir(
        dir,
        name,
        crate::vfs::devfs::anonymous((*boxed).clone()),
    )
    .map_err(|e| e.into())
}

#[no_mangle]
pub extern "Rust" fn vfs_devfs_register_block(name: &str, dev: *mut ()) -> Result<(), i32> {
    // safety: `dev` must be a `Box<Arc<dyn BlockDevice>>` produced by the
    // driver via `Box::into_raw`. the box is consumed, the `Arc` adopted.
    let boxed = unsafe { Box::from_raw(dev as *mut Arc<dyn BlockDevice>) };
    crate::vfs::devfs::register_block(name, *boxed).map_err(|e| e.into())
}

#[no_mangle]
pub extern "Rust" fn vfs_devfs_register_net(name: &str, dev: *mut ()) -> Result<(), i32> {
    // safety: `dev` must be a `Box<Arc<dyn NetDevice>>` produced by the
    // driver via `Box::into_raw`. the box is consumed, the `Arc` adopted.
    let boxed = unsafe { Box::from_raw(dev as *mut Arc<dyn NetDevice>) };
    crate::vfs::devfs::register_nic(name, *boxed).map_err(|e| e.into())
}

#[no_mangle]
pub extern "Rust" fn time_ticks() -> u64 {
    crate::time::ticks()
}

#[no_mangle]
pub extern "Rust" fn time_timer_hz() -> u64 {
    crate::time::TIMER_HZ
}

#[no_mangle]
pub extern "Rust" fn time_millis() -> u64 {
    crate::time::millis()
}
