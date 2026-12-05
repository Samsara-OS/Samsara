// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! pty (pseudo-terminal) driver for samsara.

#![no_std]
#![allow(missing_docs)]

extern crate alloc;

use core::sync::atomic::{AtomicU32, AtomicUsize, AtomicBool, Ordering};
use alloc::vec::Vec;
use alloc::vec;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::string::String;
use spin::Mutex;

use driver_common::{
    DriverError, DriverResult, CharDevice, DeviceInfo, DeviceClass, DeviceCapabilities,
    DriverRegistration, DriverEntry, register_char_device,
    register_char_device_in_dir, FsError,
};

mod ldisc;
pub use ldisc::LineDiscipline;
// re-export the termios bits so `Default for Termios` below can use them.
pub use ldisc::{
    ECHO, ECHOE, ECHOKE, ICANON, ICRNL, IEXTEN, ISIG, IXON, OPOST, ONLCR, VDISCARD, VEOF, VEOL,
    VEOL2, VERASE, VINTR, VKILL, VLNEXT, VMIN, VQUIT, VREPRINT, VSUSP, VSTART, VSTOP, VSWTC,
    VTIME, VWERASE,
};

extern "Rust" {
    fn tty_signal(pgid: u32, sig: u32);
}

extern "Rust" {
    fn tty_current_task() -> u32;
}

extern "Rust" {
    fn tty_wake(task: u32);
}

extern "Rust" {
    fn tty_park(deadline: u64);
}

extern "Rust" {
    fn tty_ticks() -> u64;
}

extern "Rust" {
    fn tty_clear_timeout();
}

extern "Rust" {
    fn tty_check_pgrp(pgid: u64, tty_sid: u64) -> bool;
}

extern "Rust" {
    fn tty_check_sctty(want: u64) -> bool;
}

extern "Rust" {
    fn tty_current_sid() -> u32;
    fn tty_current_pgid() -> u32;
}

extern "Rust" {
    fn tty_sctty_arg() -> u64;
}

#[derive(Default)]
struct Waiters {
    tasks: Mutex<Vec<u32>>,
}

impl Waiters {
    const fn new() -> Self {
        Self {
            tasks: Mutex::new(Vec::new()),
        }
    }

    fn register(&self, task: u32) {
        if task == 0 {
            return;
        }
        let mut t = self.tasks.lock();
        if !t.contains(&task) {
            t.push(task);
        }
    }

    fn unregister(&self, task: u32) {
        if task == 0 {
            return;
        }
        self.tasks.lock().retain(|t| *t != task);
    }

    fn wake_all(&self) {
        let ids = {
            let mut t = self.tasks.lock();
            core::mem::take(&mut *t)
        };
        for id in ids {
            // safety: the kernel exports this symbol (kernel/src/lib.rs).
            unsafe { tty_wake(id) };
        }
    }

    fn is_empty(&self) -> bool {
        self.tasks.lock().is_empty()
    }
}

const MAX_PTYS: u32 = 256;
const BUFFER_SIZE: usize = 4096;

pub struct PtyMaster {
    id: u32,
    slave: Arc<PtySlave>,
    output_buffer: Mutex<VecDeque<u8>>,
    packet_mode: AtomicBool,
    closed: AtomicBool,
    /// live master descriptors; forked children inherit and then close theirs.
    open_count: AtomicUsize,
    read_waiters: Waiters,
    write_waiters: Waiters,
}

pub struct PtySlave {
    id: u32,
    master: Mutex<Option<Arc<PtyMaster>>>,
    ldisc: Mutex<LineDiscipline>,
    winsize: Mutex<Winsize>,
    foreground_pgid: AtomicU32,
    session: AtomicU32,
    closed: AtomicBool,
    /// live slave descriptors; the pair only hangs up when the last one closes.
    open_count: AtomicUsize,
    read_waiters: Waiters,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Termios {
    pub c_iflag: u32,
    pub c_oflag: u32,
    pub c_cflag: u32,
    pub c_lflag: u32,
    pub c_line: u8,
    pub c_cc: [u8; 32],
    pub c_ispeed: u32,
    pub c_ospeed: u32,
}

impl Default for Termios {
    fn default() -> Self {
        // conventional posix terminal state: canonical input with editing.
        Self {
            c_iflag: ICRNL | IXON,
            c_oflag: OPOST | ONLCR,
            // b38400 | cs8 | cread | hupcl, spelled out to dodge bit names.
            c_cflag: 0x0000_04BF,
            // iexten gates vlnext/vwerase/vreprint/vdiscard.
            c_lflag: ISIG | ICANON | ECHO | ECHOE | ECHOKE | IEXTEN,
            c_line: 0,
            c_cc: {
                let mut cc = [0u8; 32];
                cc[VINTR] = 3; // ^c
                cc[VQUIT] = 28; // ^backslash
                cc[VERASE] = 127; // del
                cc[VKILL] = 21; // ^u
                cc[VEOF] = 4; // ^d
                cc[VTIME] = 0;
                cc[VMIN] = 1;
                cc[VSWTC] = 0;
                cc[VSTART] = 17; // ^q resumes output
                cc[VSTOP] = 19; // ^s stops output
                cc[VSUSP] = 26; // ^z
                cc[VEOL] = 0;
                cc[VREPRINT] = 18; // ^r
                cc[VDISCARD] = 15; // ^o
                cc[VWERASE] = 23; // ^w
                cc[VLNEXT] = 22; // ^v quotes the next character
                cc[VEOL2] = 0;
                cc
            },
            c_ispeed: 38400,
            c_ospeed: 38400,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Winsize {
    pub ws_row: u16,
    pub ws_col: u16,
    pub ws_xpixel: u16,
    pub ws_ypixel: u16,
}

static PTY_MANAGER: Mutex<Option<PtyManager>> = Mutex::new(None);

struct PtyManager {
    next_id: AtomicU32,
    masters: alloc::collections::BTreeMap<u32, Arc<PtyMaster>>,
    slaves: alloc::collections::BTreeMap<u32, Arc<PtySlave>>,
}

impl PtyManager {
    fn new() -> Self {
        Self {
            next_id: AtomicU32::new(0),
            masters: alloc::collections::BTreeMap::new(),
            slaves: alloc::collections::BTreeMap::new(),
        }
    }
    
    fn allocate(&mut self) -> DriverResult<(Arc<PtyMaster>, Arc<PtySlave>)> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if id >= MAX_PTYS {
            return Err(DriverError::OutOfMemory);
        }
        
        let slave = Arc::new(PtySlave {
            id,
            master: Mutex::new(None),
            ldisc: Mutex::new(LineDiscipline::new()),
            winsize: Mutex::new(Winsize { ws_row: 24, ws_col: 80, ws_xpixel: 0, ws_ypixel: 0 }),
            foreground_pgid: AtomicU32::new(0),
            session: AtomicU32::new(0),
            closed: AtomicBool::new(false),
            open_count: AtomicUsize::new(0),
            read_waiters: Waiters::new(),
        });
        
        let master = Arc::new(PtyMaster {
            id,
            slave: slave.clone(),
            output_buffer: Mutex::new(VecDeque::with_capacity(BUFFER_SIZE)),
            packet_mode: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            open_count: AtomicUsize::new(0),
            read_waiters: Waiters::new(),
            write_waiters: Waiters::new(),
        });
        
        *slave.master.lock() = Some(master.clone());
        
        self.masters.insert(id, master.clone());
        self.slaves.insert(id, slave.clone());
        
        Ok((master, slave))
    }
    
    fn free(&mut self, id: u32) {
        self.masters.remove(&id);
        self.slaves.remove(&id);
    }
    
    fn get_master(&self, id: u32) -> Option<Arc<PtyMaster>> {
        self.masters.get(&id).cloned()
    }
    
    fn get_slave(&self, id: u32) -> Option<Arc<PtySlave>> {
        self.slaves.get(&id).cloned()
    }
}

pub fn init() {
    *PTY_MANAGER.lock() = Some(PtyManager::new());
    if let Err(e) = register_devices() {
        driver_common::kerror!("pty: failed to register devices: {:?}", e);
    }
}

/// set the boot console pty's (pair 0) window size.
///
/// the pty driver can't see the framebuffer, and the console device falls
/// back to 24x80 once the kernel takes the display over, so the kernel
/// calls this while the console is still attached.
pub fn set_boot_winsize(ws: Winsize) {
    if let Some(slave) = get_slave(0) {
        slave.set_winsize(ws);
    }
}

pub fn allocate() -> DriverResult<(Arc<PtyMaster>, Arc<PtySlave>)> {
    PTY_MANAGER.lock().as_mut().unwrap().allocate()
}

pub fn get_master(id: u32) -> Option<Arc<PtyMaster>> {
    PTY_MANAGER.lock().as_ref().and_then(|m| m.get_master(id))
}

pub fn get_slave(id: u32) -> Option<Arc<PtySlave>> {
    PTY_MANAGER.lock().as_ref().and_then(|m| m.get_slave(id))
}

pub mod ioctl {
    pub const TCGETS: u32 = 0x5401;
    pub const TCSETS: u32 = 0x5402;
    pub const TCSETSW: u32 = 0x5403;
    pub const TCSETSF: u32 = 0x5404;
    pub const TCGETA: u32 = 0x5405;
    pub const TCSETA: u32 = 0x5406;
    pub const TCSETAW: u32 = 0x5407;
    pub const TCSETAF: u32 = 0x5408;
    pub const TCSBRK: u32 = 0x5409;
    pub const TCXONC: u32 = 0x540A;
    pub const TCFLSH: u32 = 0x540B;
    pub const TIOCGPGRP: u32 = 0x540F;
    pub const TIOCSPGRP: u32 = 0x5410;
    pub const TIOCGWINSZ: u32 = 0x5413;
    pub const TIOCSWINSZ: u32 = 0x5414;
    pub const FIONREAD: u32 = 0x541B;
    pub const TIOCGSID: u32 = 0x5429;
    pub const TIOCGPTN: u32 = 0x80045430;
    /// lock/unlock the pty slave (linux).
    pub const TIOCSPTLCK: u32 = 0x40045431;
    pub const TIOCSCTTY: u32 = 0x540E;
}

impl PtyMaster {
    pub fn id(&self) -> u32 {
        self.id
    }
    
    pub fn slave_name(&self) -> String {
        alloc::format!("pts/{}", self.id)
    }
    
    pub fn read(&self, buf: &mut [u8]) -> usize {
        if self.closed.load(Ordering::Acquire) {
            return 0;
        }
        
        // what the terminal draws is what the program on the slave wrote.
        let mut output = self.output_buffer.lock();
        let mut n = 0;
        while n < buf.len() {
            if let Some(byte) = output.pop_front() {
                buf[n] = byte;
                n += 1;
            } else {
                break;
            }
        }
        // the slave is gone and nothing is buffered: the master must see
        // end-of-file, exactly as closing the last slave descriptor does on
        // linux.  terminals rely on this to close their window when the
        // shell exits.
        let eof = n == 0 && self.slave.closed.load(Ordering::Acquire);
        drop(output);
        if eof {
            return 0;
        }
        // whatever was just taken is room a blocked writer can use.
        if n > 0 {
            self.write_waiters.wake_all();
        }
        n
    }
    
    pub fn write(&self, buf: &[u8]) -> usize {
        if self.closed.load(Ordering::Acquire) {
            return 0;
        }

        // output being stopped does not stop input.

        let mut echo = alloc::vec::Vec::new();
        let mut signal = None;
        {
            let mut ldisc = self.slave.ldisc.lock();
            for &byte in buf {
                let (mut e, s) = ldisc.input_char(byte);
                echo.append(&mut e);
                if s.is_some() {
                    signal = s;
                }
            }
        }

        if !echo.is_empty() {
            // Echo is the terminal drawing what was just typed. It must never
            // block the terminal's own write: the only task that can drain
            // this buffer is the one asking for room, which would deadlock
            // until a timeout. Linux drops echo under backpressure, and so
            // does this path.
            {
                let mut master_out = self.output_buffer.lock();
                for &byte in echo.iter() {
                    if master_out.len() >= BUFFER_SIZE {
                        break;
                    }
                    master_out.push_back(byte);
                }
            }
            self.read_waiters.wake_all();
        }

        if let Some(sig) = signal {
            let pgid = self.slave.foreground_pgid.load(Ordering::Acquire);
            if pgid != 0 {
                // safety: the kernel exports this symbol (kernel/src/lib.rs);
                // it delivers to every task in the foreground group.
                unsafe { tty_signal(pgid, sig as u32) };
            }
        }

        // wake readers of the slave and anything parked on the master.
        self.slave.read_waiters.wake_all();
        self.read_waiters.wake_all();

        buf.len()
    }
    
    pub fn has_data(&self) -> bool {
        // readable means the program has produced something to draw.
        !self.output_buffer.lock().is_empty()
    }
    
    pub fn set_packet_mode(&self, enable: bool) {
        self.packet_mode.store(enable, Ordering::Release);
    }
    
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.slave.closed.store(true, Ordering::Release);
        
        // a blocked reader must not stay parked on a terminal that will never
        // produce another byte; eof is the only way out. a writer parked for
        // output room must be released too, or it waits on a buffer nobody
        // will drain again.
        self.slave.read_waiters.wake_all();
        self.read_waiters.wake_all();
        self.write_waiters.wake_all();
        
        *self.slave.master.lock() = None;
    }
}

impl PtySlave {
    pub fn id(&self) -> u32 {
        self.id
    }
    
    pub fn name(&self) -> String {
        alloc::format!("pts/{}", self.id)
    }
    
    pub fn read(&self, buf: &mut [u8]) -> usize {
        if self.closed.load(Ordering::Acquire) {
            return 0;
        }
        self.ldisc.lock().read_into(buf)
    }
    
    pub fn write(&self, buf: &[u8]) -> usize {
        if self.closed.load(Ordering::Acquire) {
            return 0;
        }
        // xon/xoff: hold output while stopped, but keep accepting it so the
        // data isn't lost; tcxonc(tcoon) replays it to the master.
        if self.ldisc.lock().output_stopped() {
            self.ldisc.lock().hold_output(buf);
            return buf.len();
        }

        // clone the master out and drop the lock before any waiting happens.
        let master_opt = self.master.lock().clone();
        let master = match master_opt.as_ref() {
            Some(m) => m,
            None => return 0,
        };

        // every byte gets in, waiting for the terminal to drain as needed.
        let out = self.ldisc.lock().process_output(buf);
        const WRITE_TIMEOUT_TICKS: u64 = 200;
        let deadline = unsafe { tty_ticks() } + WRITE_TIMEOUT_TICKS;
        let mut n = 0;

        while n < out.len() {
            {
                let mut master_out = master.output_buffer.lock();
                while n < out.len() && master_out.len() < BUFFER_SIZE {
                    master_out.push_back(out[n]);
                    n += 1;
                }
            }
            // wake the terminal for what was just queued, before deciding
            // whether to park.
            master.read_waiters.wake_all();
            if n == out.len() {
                break;
            }
            if self.closed.load(Ordering::Acquire) || master.closed.load(Ordering::Acquire) {
                break;
            }
            // safety: reached only from a user task writing to the pty.
            let me = unsafe { tty_current_task() };
            master.write_waiters.register(me);
            {
                let master_out = master.output_buffer.lock();
                if master_out.len() < BUFFER_SIZE {
                    // drained between the push attempt and here.
                    master.write_waiters.unregister(me);
                    continue;
                }
            }
            // safety: as above -- a user task, and `me` is this task.
            unsafe { tty_clear_timeout() };
            unsafe { tty_park(deadline) };
            unsafe { tty_clear_timeout() };
            master.write_waiters.unregister(me);
            if unsafe { tty_ticks() } >= deadline {
                break;
            }
        }
        master.read_waiters.wake_all();

        // `out` is post-opost and `n` counts it; report input consumed instead.
        self.ldisc.lock().input_consumed_for(buf, n)
    }
    
    pub fn has_data(&self) -> bool {
        self.ldisc.lock().is_readable()
    }
    
    pub fn get_termios(&self) -> Termios {
        self.ldisc.lock().get_termios()
    }
    
    pub fn set_termios(&self, termios: Termios) {
        self.ldisc.lock().set_termios(termios);
    }
    
    pub fn get_winsize(&self) -> Winsize {
        *self.winsize.lock()
    }
    
    pub fn set_winsize(&self, ws: Winsize) {
        *self.winsize.lock() = ws;
    }
    
    pub fn get_pgid(&self) -> u32 {
        self.foreground_pgid.load(Ordering::Acquire)
    }
    
    pub fn set_pgid(&self, pgid: u32) {
        self.foreground_pgid.store(pgid, Ordering::Release);
    }
    
    /// ioctl handler for the slave; `data` is an abi-stable byte blob.
    pub fn ioctl(&self, cmd: u32, data: &mut [u8]) -> DriverResult<()> {
        match cmd {
            // the bsd "a" (immediate) variants are accepted as synonyms.
            ioctl::TCGETS | ioctl::TCGETA => copy_out(data, &self.get_termios()),
            ioctl::TCSETS | ioctl::TCSETSW | ioctl::TCSETSF
            | ioctl::TCSETA | ioctl::TCSETAW | ioctl::TCSETAF => {
                let t: Termios = copy_in(data)?;
                self.set_termios(t);
                // a termios change can make a parked reader ready (or not).
                self.read_waiters.wake_all();
                Ok(())
            }
            ioctl::TIOCGWINSZ => copy_out(data, &self.get_winsize()),
            ioctl::TIOCSWINSZ => {
                let ws: Winsize = copy_in(data)?;
                self.set_winsize(ws);
                // sigwinch goes to the fg group; parked size queries re-run.
                self.signal_winsize_change();
                Ok(())
            }
            ioctl::TIOCGPGRP => copy_out(data, &self.get_pgid()),
            ioctl::TIOCSPGRP => {
                let pgid: u32 = copy_in(data)?;
                if pgid == 0 {
                    return Err(DriverError::InvalidArgument);
                }
                // posix: only a member of the terminal's own session may set
                // the pgid.
                let ok = unsafe { tty_check_pgrp(pgid as u64, self.get_sid() as u64) };
                if !ok {
                    return Err(DriverError::InvalidArgument);
                }
                self.set_pgid(pgid);
                Ok(())
            }
            ioctl::TIOCGSID => copy_out(data, &self.get_sid()),
            ioctl::TIOCSCTTY => self.set_controlling_tty(data),
            ioctl::FIONREAD => {
                let n: u32 = self.ldisc.lock().available() as u32;
                copy_out(data, &n)
            }
            ioctl::TCXONC => {
                let action: u32 = copy_in(data)?;
                self.tcflow(action)
            }
            ioctl::TCFLSH => {
                let queue: u32 = copy_in(data)?;
                self.tcflush(queue)
            }
            ioctl::TCSBRK => {
                // a real break needs a uart; on a pty there's no line to
                // break, so a successful no-op rather than an error.
                let _dur: u32 = copy_in(data)?;
                Ok(())
            }
            _ => Err(DriverError::NotSupported),
        }
    }

    pub fn get_sid(&self) -> u32 {
        self.session.load(Ordering::Acquire)
    }

    pub fn set_sid(&self, sid: u32) {
        self.session.store(sid, Ordering::Release);
    }

    fn set_controlling_tty(&self, _data: &mut [u8]) -> DriverResult<()> {
        // safety: the kernel exports these symbols (kernel/src/lib.rs).
        let (want, sid, pgid) = unsafe {
            (
                tty_sctty_arg(),
                tty_current_sid(),
                tty_current_pgid(),
            )
        };
        if !unsafe { tty_check_sctty(want) } {
            // eperm, not einval: posix specifies this and shells expect it.
            return Err(DriverError::PermissionDenied);
        }
        self.set_sid(sid);
        // the acquiring process's group leads the terminal until it changes it.
        self.set_pgid(pgid);
        Ok(())
    }

    pub fn output_stopped(&self) -> bool {
        self.ldisc.lock().output_stopped()
    }

    fn tcflow(&self, action: u32) -> DriverResult<()> {
        // tcooff, tcoon, tcioff, tcion — linux values.
        const TCOOFF: u32 = 0;
        const TCOON: u32 = 1;
        const TCIOFF: u32 = 2;
        const TCION: u32 = 3;
        match action {
            TCOOFF => self.ldisc.lock().set_stopped(true),
            TCOON => {
                self.ldisc.lock().set_stopped(false);
                // replay whatever was written while stopped.
                let pending = core::mem::take(&mut self.ldisc.lock().held_output);
                if !pending.is_empty() {
                    // held output is the program's own bytes, waiting for the
                    // master.
                    if let Some(master) = self.master.lock().as_ref() {
                        let mut mo = master.output_buffer.lock();
                        for b in pending {
                            if mo.len() < BUFFER_SIZE {
                                mo.push_back(b);
                            }
                        }
                        drop(mo);
                        master.read_waiters.wake_all();
                    }
                }
            }
            TCIOFF => self.ldisc.lock().stop_input(),
            TCION => self.ldisc.lock().resume_input(),
            _ => return Err(DriverError::InvalidArgument),
        }
        self.read_waiters.wake_all();
        Ok(())
    }

    fn tcflush(&self, queue: u32) -> DriverResult<()> {
        // tciflush / tcoflush / tcioflush — linux values.
        const TCIFLUSH: u32 = 0;
        const TCOFLUSH: u32 = 1;
        match queue {
            TCIFLUSH => self.ldisc.lock().flush_input(),
            TCOFLUSH => self.ldisc.lock().flush_output(),
            _ => {
                self.ldisc.lock().flush_input();
                self.ldisc.lock().flush_output();
            }
        }
        Ok(())
    }

    fn signal_winsize_change(&self) {
        let pgid = self.foreground_pgid.load(Ordering::Acquire);
        if pgid != 0 {
            // sigwinch
            // safety: the kernel exports this symbol (kernel/src/lib.rs).
            unsafe { tty_signal(pgid, 28) };
        }
    }
    
    /// The slave side is gone: the master sees end-of-file, but the master
    /// descriptor itself stays open so it can still be drained.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        if let Some(master) = self.master.lock().as_ref() {
            master.read_waiters.wake_all();
            master.write_waiters.wake_all();
        }
        self.read_waiters.wake_all();
    }
}

fn copy_in<T: Copy>(data: &[u8]) -> DriverResult<T> {
    if data.len() != core::mem::size_of::<T>() {
        return Err(DriverError::InvalidArgument);
    }
    Ok(unsafe { core::ptr::read_unaligned(data.as_ptr() as *const T) })
}

fn copy_out<T: Copy>(data: &mut [u8], value: &T) -> DriverResult<()> {
    if data.len() != core::mem::size_of::<T>() {
        return Err(DriverError::InvalidArgument);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(
            value as *const T as *const u8,
            data.as_mut_ptr(),
            data.len(),
        );
    }
    Ok(())
}

pub struct PtyMasterDevice {
    master: Arc<PtyMaster>,
}

impl PtyMasterDevice {
    pub fn new(master: Arc<PtyMaster>) -> Self {
        Self { master }
    }
}

impl CharDevice for PtyMasterDevice {
    fn on_open(&self) {
        self.master.open_count.fetch_add(1, Ordering::AcqRel);
    }

    fn on_close(&self) {
        if self.master.open_count.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.master.close();
        }
    }

    fn read(&self, buf: &mut [u8]) -> usize {
        self.master.read(buf)
    }


    fn write(&self, buf: &[u8]) -> usize {
        self.master.write(buf)
    }
    
    fn has_data(&self) -> bool {
        self.master.has_data()
    }

    fn poll_events(&self, interest: u16) -> u16 {
        // when the last slave descriptor closes and nothing is buffered, the
        // master is at end-of-file.  Terminals poll for this to close their
        // window when the shell exits; without it they spin on read()==0.
        let eof = self.master.closed.load(Ordering::Acquire)
            || self.master.slave.closed.load(Ordering::Acquire);
        let mut ready = 0u16;
        if eof && !self.master.has_data() {
            ready |= driver_common::POLLHUP;
        }
        if interest & driver_common::POLLIN != 0
            && (self.master.has_data() || eof)
        {
            ready |= driver_common::POLLIN;
        }
        ready
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        match cmd {
            ioctl::TIOCGPTN => {
                let n = self.master.slave.id() as i32;
                if data.len() != core::mem::size_of::<i32>() {
                    return Err(FsError::Invalid);
                }
                data[..4].copy_from_slice(&n.to_ne_bytes());
                Ok(())
            }
            // linux gates the slave on an unlock via tiocsptlck; we accept
            // it as a no-op.
            ioctl::TIOCSPTLCK => Ok(()),
            // the window size, on the master as well as the slave.
            ioctl::TIOCGWINSZ | ioctl::TIOCSWINSZ => {
                self.master.slave.ioctl(cmd, data).map_err(|e| match e {
                    // translated rather than flattened, for the reason the
                    // slave's own wrapper gives.
                    DriverError::InvalidArgument => FsError::Invalid,
                    _ => FsError::NotSupported,
                })
            }
            _ => Err(FsError::NotSupported),
        }
    }

    fn park(&self, task: usize, interest: u16) -> bool {
        // gated on pollin.
        let want_read = interest & driver_common::POLLIN != 0;
        if want_read {
            if self.master.closed.load(Ordering::Acquire)
                || self.master.slave.closed.load(Ordering::Acquire)
            {
                return true;
            }
            // register before looking for data, not after.
            self.master.read_waiters.register(unsafe { tty_current_task() });
            if self.master.has_data() {
                // left registered on purpose.
                return true;
            }
        }
        let _ = task;
        false
    }

    fn unpark(&self, _task: usize) {
        // safety: the kernel exports this symbol (kernel/src/lib.rs).
        self.master.read_waiters.unregister(unsafe { tty_current_task() });
    }
    
    fn name(&self) -> &'static str {
        "pty-master"
    }
}

pub struct PtySlaveDevice {
    slave: Arc<PtySlave>,
}

impl PtySlaveDevice {
    pub fn new(slave: Arc<PtySlave>) -> Self {
        Self { slave }
    }
}

impl CharDevice for PtySlaveDevice {
    fn on_open(&self) {
        self.slave.open_count.fetch_add(1, Ordering::AcqRel);
    }

    fn on_close(&self) {
        if self.slave.open_count.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.slave.close();
        }
    }

    fn read(&self, buf: &mut [u8]) -> usize {
        self.slave.read(buf)
    }
    
    fn write(&self, buf: &[u8]) -> usize {
        self.slave.write(buf)
    }
    
    fn has_data(&self) -> bool {
        self.slave.has_data()
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        self.slave.ioctl(cmd, data).map_err(|e| match e {
            // translated rather than flattened.
            DriverError::InvalidArgument => FsError::Invalid,
            _ => FsError::NotSupported,
        })
    }

    fn is_terminal(&self) -> bool {
        true
    }

    fn acquire_session(&self, sid: u32) {
        if sid == 0 {
            return;
        }
        if self.slave.session.compare_exchange(
            0,
            sid,
            Ordering::AcqRel,
            Ordering::Acquire,
        ).is_ok()
        {
            // nothing was foreground before; the owning session leads it.
            self.slave
                .foreground_pgid
                .compare_exchange(0, sid, Ordering::AcqRel, Ordering::Acquire)
                .ok();
        }
    }

    fn park(&self, task: usize, interest: u16) -> bool {
        // gated on pollin, like the master: only report the direction the
        // caller asked about.
        let want_read = interest & driver_common::POLLIN != 0;
        if want_read {
            if self.slave.closed.load(Ordering::Acquire) {
                // closed terminal: report ready so the reader observes eof.
                return true;
            }
            // register before checking, as on the master.
            self.slave.read_waiters.register(unsafe { tty_current_task() });
            if self.slave.has_data() {
                // left registered on purpose, as on the master.
                return true;
            }
        }
        let _ = task;
        false
    }

    fn unpark(&self, _task: usize) {
        // safety: the kernel exports this symbol (kernel/src/lib.rs).
        self.slave.read_waiters.unregister(unsafe { tty_current_task() });
    }
    
    fn name(&self) -> &'static str {
        "pty-slave"
    }
}

pub struct PtmxDevice;

impl CharDevice for PtmxDevice {
    fn read(&self, _buf: &mut [u8]) -> usize {
        0
    }

    fn write(&self, _buf: &[u8]) -> usize {
        0
    }

    fn has_data(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "ptmx"
    }
}

pub fn open_ptmx() -> Option<(Arc<PtyMaster>, u32)> {
    let (master, slave) = allocate().ok()?;
    Some((master, slave.id()))
}

pub fn slave_of(master: &Arc<PtyMaster>) -> Arc<PtySlave> {
    master.slave.clone()
}

pub fn controlling_tty(sid: u32) -> Option<Arc<PtySlave>> {
    if sid == 0 {
        return None;
    }
    let g = PTY_MANAGER.lock();
    let m = g.as_ref()?;
    m.slaves
        .values()
        .find(|s| s.session.load(Ordering::Acquire) == sid)
        .cloned()
}

pub fn session_has_controlling_tty(sid: u32) -> bool {
    if sid == 0 {
        return false;
    }
    let g = PTY_MANAGER.lock();
    match g.as_ref() {
        Some(m) => m.slaves.values().any(|s| s.session.load(Ordering::Acquire) == sid),
        None => false,
    }
}

pub fn register_devices() -> DriverResult<()> {
    // pair 0 is the boot console's terminal, published under a fixed name
    // because the installer and terminal refer to `/dev/pts/0` directly.
    let (_master0, slave0) = allocate()?;
    // the boot pair's slave lives in /dev/pts with the later pairs.
    register_char_device_in_dir("pts", "0", Arc::new(PtySlaveDevice { slave: slave0.clone() }))?;
    // pair 0's master is /dev/ptmx0, for anything that opens it directly.
    let master0 = slave0.master.lock().clone();
    if let Some(m) = master0 {
        register_char_device("ptmx0", Arc::new(PtyMasterDevice { master: m }))?;
    }
    register_char_device("ptmx", Arc::new(PtmxDevice))?;
    driver_common::kinfo!("pty: registered ptmx (multiplexer) and pts/0 (boot console)");
    // `/dev/tty` is deliberately not registered here.
    Ok(())
}

pub struct PtyDriver;

impl DriverEntry for PtyDriver {
    fn probe(&mut self) -> DriverResult<Vec<DeviceInfo>> {
        Ok(vec![DeviceInfo {
            id: driver_common::DeviceId::new(0, 0, 0),
            class: DeviceClass::Char,
            vendor_id: 0,
            device_id: 0,
            revision: 0,
            capabilities: DeviceCapabilities::READ | DeviceCapabilities::WRITE | DeviceCapabilities::IOCTL,
            name: alloc::string::String::from("PTY"),
            driver_name: Some(alloc::string::String::from("pty")),
        }])
    }
    
    fn attach(&mut self, _device: DeviceInfo) -> DriverResult<()> {
        register_devices()
    }
    
    fn detach(&mut self, _device_id: driver_common::DeviceId) -> DriverResult<()> {
        Ok(())
    }
}

const PTY_CAPABILITIES: DeviceCapabilities = DeviceCapabilities::from_bits_truncate(
    DeviceCapabilities::READ.bits()
        | DeviceCapabilities::WRITE.bits()
        | DeviceCapabilities::IOCTL.bits(),
);

pub static PTY_DRIVER: DriverRegistration = DriverRegistration {
    name: "pty",
    version: "1.0.0",
    classes: &[DeviceClass::Char],
    capabilities: PTY_CAPABILITIES,
};
