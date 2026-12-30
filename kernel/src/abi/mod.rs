// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Samsara's system call ABI.

use crate::sig::samsara_post_syscall;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::asm;

unsafe extern "C" {
    fn syscall_entry_0();
    fn syscall_entry_1();
    fn syscall_entry_2();
    fn syscall_entry_3();
    fn syscall_entry_4();
    fn syscall_entry_5();
    fn syscall_entry_6();
    fn syscall_entry_7();
}

pub mod drm;
mod linux;

pub mod errno {
    pub const EPERM: i64 = -1;
    pub const ENOENT: i64 = -2;
    pub const ESRCH: i64 = -3;
    pub const ECHILD: i64 = -10;
    pub const EINTR: i64 = -4;
    pub const EINVAL: i64 = -22;
    pub const ENOTTY: i64 = -25;
    pub const ENOMEM: i64 = -12;
    pub const ENOEXEC: i64 = -8;
    pub const EACCES: i64 = -13;
    pub const EBUSY: i64 = -16;
    pub const EEXIST: i64 = -17;
    pub const ENOTDIR: i64 = -20;
    pub const EISDIR: i64 = -21;
    pub const ENOTEMPTY: i64 = -39;
    pub const EPIPE: i64 = -32;
    pub const ENOSYS: i64 = -38;
    pub const EIO: i64 = -5;
    pub const EAGAIN: i64 = -11;
    pub const EDEADLK: i64 = -35;
    pub const ETIMEDOUT: i64 = -110;
    pub const EBADF: i64 = -9;
    pub const EFAULT: i64 = -14;
    pub const ENODEV: i64 = -19;
    pub const ERANGE: i64 = -34;
    pub const ELOOP: i64 = -40;
    pub const ENXIO: i64 = -6;
    pub const ENAMETOOLONG: i64 = -36;

    // socket errnos, matching driver_common::FsError
    pub const ENOTSOCK: i64 = -88;
    pub const EDESTADDRREQ: i64 = -89;
    pub const EMSGSIZE: i64 = -90;
    /// posix EPROTOTYPE
    pub const EPROTOTYPE: i64 = -91;
    pub const EOPNOTSUPP: i64 = -95;
    pub const ENOPROTOOPT: i64 = -92;
    pub const EPROTONOSUPPORT: i64 = -93;
    pub const EAFNOSUPPORT: i64 = -97;
    pub const EADDRINUSE: i64 = -98;
    pub const EISCONN: i64 = -106;
    pub const ENOTCONN: i64 = -107;
    pub const ECONNREFUSED: i64 = -111;
    pub const EALREADY: i64 = -114;
    pub const EINPROGRESS: i64 = -115;
}

/// syscall numbers. never renumber; only append.
pub mod nr {
    pub const DEBUG_WRITE: u64 = 0;
    pub const YIELD: u64 = 1;
    pub const CLOCK_UPTIME_MS: u64 = 2;
    pub const KERNEL_VERSION: u64 = 3;
    pub const GETHOSTNAME: u64 = 201;
    pub const EXIT: u64 = 4;
    pub const OPEN: u64 = 5;
    pub const CLOSE: u64 = 6;
    pub const READ: u64 = 7;
    pub const WRITE: u64 = 8;
    pub const IPC_SEND: u64 = 9;
    pub const IPC_RECV: u64 = 10;
    pub const IPC_REPLY: u64 = 11;
    pub const IPC_CALL: u64 = 12;
    pub const PROC_EXIT: u64 = 14;
    pub const GET_EPID: u64 = 15;
    pub const PORT_ALLOW: u64 = 16;
    pub const IRQ_BIND: u64 = 17;
    pub const IRQ_UNBIND: u64 = 18;
    pub const MAP_ANON: u64 = 19;
    /// map device memory into this process (mmio for drivers).
    pub const MAP_PHYS: u64 = 20;
    pub const DMA_ALLOC: u64 = 21;
    pub const DMA_FREE: u64 = 22;
    pub const FORK: u64 = 23;
    pub const CLONE: u64 = 120;
    pub const PWRITE: u64 = 121;
    pub const PREAD: u64 = 122;
    pub const SET_CONSOLE_TERMINAL: u64 = 123;
    pub const FUTEX: u64 = 202;
    pub const SHMGET: u64 = 203;
    pub const SHMAT: u64 = 204;
    pub const SHMDT: u64 = 205;
    pub const SHMCTL_R: u64 = 206;
    /// `eventfd(2)`: the fd talks read/write/poll of exactly eight little-endian bytes
    pub const EVENTFD2: u64 = 207;
    /// Return the number of online CPUs. `sysconf(_SC_NPROCESSORS_ONLN)` uses this so libraries can size
    pub const GETCPUCOUNT: u64 = 208;
    pub const WAITPID: u64 = 25;
    pub const PIPE: u64 = 26;
    pub const STAT: u64 = 27;
    pub const CHMOD: u64 = 28;
    pub const CHOWN: u64 = 29;
    pub const KILL: u64 = 30;
    pub const GETUID: u64 = 31;
    pub const GETGID: u64 = 32;
    pub const GETEUID: u64 = 33;
    pub const GETEGID: u64 = 34;
    pub const GETRESUID: u64 = 35;
    pub const GETRESGID: u64 = 36;
    pub const GETGROUPS: u64 = 37;
    pub const SETGROUPS: u64 = 38;
    pub const SETUID: u64 = 39;
    pub const SETGID: u64 = 40;
    pub const SETEUID: u64 = 41;
    pub const SETEGID: u64 = 42;
    pub const SETREUID: u64 = 43;
    pub const SETREGID: u64 = 44;
    pub const SETRESUID: u64 = 45;
    pub const SETRESGID: u64 = 46;
    pub const SETFSUID: u64 = 47;
    pub const SETFSGID: u64 = 48;
    pub const UMASK: u64 = 49;
    pub const NANOSLEEP: u64 = 50;
    pub const SIGACTION: u64 = 51;
    pub const SIGPROCMASK: u64 = 52;
    pub const SIGSUSPEND: u64 = 53;
    pub const SIGALTSTACK: u64 = 54;
    pub const SIGRETURN: u64 = 55;
    pub const SIGPENDING: u64 = 56;
    pub const GET_PID: u64 = 57;
    pub const POLL: u64 = 58;
    pub const IOCTL: u64 = 59;
    pub const FB_INFO: u64 = 60;
    pub const CONSOLE_DETACH: u64 = 61;
    pub const CONSOLE_ATTACH: u64 = 62;
    pub const GET_ARGS: u64 = 63;
    pub const CHDIR: u64 = 64;
    pub const GETCWD: u64 = 65;
    pub const READDIR: u64 = 66;
    pub const MKDIR: u64 = 67;
    pub const SHM_CREATE: u64 = 68;
    pub const SHM_MAP: u64 = 69;
    pub const SHM_DESTROY: u64 = 70;
    pub const GET_ENV: u64 = 71;
    pub const SETPGID: u64 = 72;
    pub const GETPGRP: u64 = 73;
    pub const GETPGID: u64 = 74;
    pub const SETSID: u64 = 75;
    pub const GETSID: u64 = 76;
    pub const SET_FS_BASE: u64 = 77;
    pub const UNLINK: u64 = 78;
    pub const LSEEK: u64 = 79;
    pub const CLOCK_REALTIME_MS: u64 = 80;
    pub const SET_TIME: u64 = 81;
    pub const FSTAT: u64 = 82;
    pub const GETRANDOM: u64 = 83;
    pub const MUNMAP: u64 = 84;
    pub const MPROTECT: u64 = 85;
    pub const DEVICE_MMAP: u64 = 86;
    pub const TTYNAME: u64 = 87;
    pub const DUP: u64 = 88;
    pub const DUP2: u64 = 89;
    pub const PSELECT6: u64 = 90;
    pub const SYMLINK: u64 = 91;
    pub const READLINK: u64 = 92;
    pub const LSTAT: u64 = 93;
    /// `execve(2)`: (path, path_len, argv) -> never on success.
    pub const EXECVE: u64 = 94;
    pub const DUPFD: u64 = 95;
    pub const RMDIR: u64 = 96;
    pub const RENAME: u64 = 97;
    pub const LINK: u64 = 98;

    // sockets

    /// create a socket: (domain, type, protocol) -> fd.
    pub const SOCKET: u64 = 99;
    /// connected pair: (domain, type, protocol, fds: ptr<[i32; 2]>) -> 0.
    pub const SOCKETPAIR: u64 = 100;
    pub const BIND: u64 = 101;
    pub const LISTEN: u64 = 102;
    pub const ACCEPT: u64 = 103;
    pub const CONNECT: u64 = 104;
    pub const SENDTO: u64 = 105;
    pub const RECVFROM: u64 = 106;
    pub const GETSOCKNAME: u64 = 107;
    pub const GETPEERNAME: u64 = 108;
    pub const SETSOCKOPT: u64 = 109;
    pub const GETSOCKOPT: u64 = 110;
    pub const SHUTDOWN: u64 = 111;

    pub const FCNTL: u64 = 112;
    pub const MAP_ANON_AT: u64 = 113;
    pub const READV: u64 = 118;
    pub const WRITEV: u64 = 119;
    pub const SENDMSG: u64 = 114;
    pub const RECVMSG: u64 = 115;
    pub const GETRLIMIT: u64 = 116;
    pub const SETRLIMIT: u64 = 117;

    pub const EXPERIMENTAL_BASE: u64 = 0x8000_0000_0000_0000;
}

/// highest stable syscall number.
pub const NR_MAX: usize = 4096;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MsgFrame {
    pub tag: u32,
    pub from: u32,
    pub call_id: u64,
    /// twelve arg words, meaning defined by protocol.
    pub args: [u64; 12],
    pub data_len: u32,
    pub kind: u32,
    pub data: [u8; crate::ipc::MAX_MSG_DATA],
}

impl MsgFrame {
    pub const fn new() -> Self {
        MsgFrame {
            tag: 0,
            from: 0,
            call_id: 0,
            args: [0; 12],
            data_len: 0,
            kind: 0,
            data: [0; crate::ipc::MAX_MSG_DATA],
        }
    }

    pub fn payload(&self) -> &[u8] {
        &self.data[..self.data_len.min(crate::ipc::MAX_MSG_DATA as u32) as usize]
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FbInfo {
    pub phys: u64,
    pub size: u64,
    pub offset: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub bpp: u32,
    pub red_pos: u32,
    pub red_size: u32,
    pub green_pos: u32,
    pub green_size: u32,
    pub blue_pos: u32,
    pub blue_size: u32,
}

type SyscallFn = fn(u64, u64, u64, u64, u64, u64) -> i64;

static mut SYSCALL_TABLE: [Option<SyscallFn>; NR_MAX] = [None; NR_MAX];

pub fn register(number: u64, handler: SyscallFn) {
    if number >= NR_MAX as u64 {
        crate::log::kwarn!("abi: refusing experimental syscall {:#x}", number);
        return;
    }
    unsafe {
        let slot = &mut SYSCALL_TABLE[number as usize];
        if slot.is_none() {
            *slot = Some(handler);
        }
    }
}

#[no_mangle]
unsafe extern "C" fn samsara_dispatch(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64, a6: u64) -> i64 {
    let linux = crate::task::sched::current_uses_linux_abi();
    crate::task::sched::diag_syscall_enter(nr, linux, a1, a2, a3);
    let ret = if linux {
        linux::dispatch(nr, a1, a2, a3, a4, a5, a6)
    } else if nr >= NR_MAX as u64 {
        errno::ENOSYS
    } else {
        match unsafe { SYSCALL_TABLE[nr as usize] } {
            Some(f) => f(a1, a2, a3, a4, a5, a6),
            None => errno::ENOSYS,
        }
    };
    crate::task::sched::diag_syscall_exit(ret);
    ret
}

pub const KERNEL_VERSION_STRING: &[u8] =
    b"Samsara/Nutcracker 0.1.0; (C) 2026 Harsh Nikarsa; GPLv3+\n";

// default syscall implementations

fn validate_range(ptr: usize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let Some(end) = ptr.checked_add(len) else {
        return 0;
    };
    let first = ptr & !0xFFF;
    let last = (end - 1) & !0xFFF;
    for page in (first..=last).step_by(0x1000) {
        let at = page.max(ptr);
        let chunk = end.min(page + 0x1000) - at;
        if !crate::memory::user_map::ensure_user_range(at, chunk) {
            return at.saturating_sub(ptr).min(len);
        }
    }
    len
}

fn sys_debug_write(buf: u64, len: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let len = len.min(4096) as usize;
    let safe = validate_range(buf as usize, len);
    if safe == 0 {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts(buf as *const u8, safe) };
    // console::write mirrors to the uart itself.
    crate::console::write(bytes);
    safe as i64
}

fn sys_yield(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    crate::task::sched::yield_now();
    0
}

fn sys_clock_uptime_ms(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    crate::time::millis() as i64
}

fn sys_kernel_version(buf: u64, len: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let want = (len as usize).min(KERNEL_VERSION_STRING.len());
    let safe = validate_range(buf as usize, want);
    if safe == 0 || !crate::memory::user_map::ensure_user_write(buf as usize, safe) {
        return 0;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(KERNEL_VERSION_STRING.as_ptr(), buf as *mut u8, safe);
    }
    safe as i64
}

fn sys_gethostname(buf: u64, len: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    const NAME: &[u8] = b"localhost";
    // like linux: truncate rather than fail when the buffer is small.
    let want = if len == 0 {
        0
    } else {
        (len as usize).min(NAME.len() + 1)
    };
    let safe = validate_range(buf as usize, want);
    if safe == 0 || !crate::memory::user_map::ensure_user_write(buf as usize, safe) {
        return 0;
    }
    let n = safe.min(NAME.len() + 1);
    unsafe {
        core::ptr::copy_nonoverlapping(NAME.as_ptr(), buf as *mut u8, n);
        if n > NAME.len() {
            *((buf as *mut u8).add(NAME.len())) = 0;
        }
    }
    n as i64
}

fn sys_exit(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> ! {
    // a thread returning from its entry point lands here.
    if let Ok(cur) = current_task() {
        if crate::task::sched::is_thread(cur) {
            crate::task::sched::exit_current(0);
        }
    }
    crate::log::kwarn!("abi: EXIT called; halting machine");
    loop {
        unsafe { asm!("cli; hlt", options(nomem, nostack)) };
    }
}

pub fn register_defaults() {
    register(nr::DEBUG_WRITE, sys_debug_write);
    register(nr::YIELD, |_, _, _, _, _, _| sys_yield(0, 0, 0, 0, 0, 0));
    register(nr::CLOCK_UPTIME_MS, |_, _, _, _, _, _| {
        sys_clock_uptime_ms(0, 0, 0, 0, 0, 0)
    });
    register(nr::KERNEL_VERSION, sys_kernel_version);
    register(nr::EXIT, |_, _, _, _, _, _| sys_exit(0, 0, 0, 0, 0, 0));
    register(nr::OPEN, sys_open);
    register(nr::CLOSE, sys_close);
    register(nr::READ, sys_read);
    register(nr::WRITE, sys_write);
    register(nr::PIPE, sys_pipe);
    register(nr::EVENTFD2, sys_eventfd2);
    register(nr::GETCPUCOUNT, |_, _, _, _, _, _| crate::smp::cpu_count() as i64);

    // file metadata + credentials surface.
    register(nr::STAT, sys_stat);
    register(nr::CHMOD, sys_chmod);
    register(nr::CHOWN, sys_chown);
    register(nr::KILL, sys_kill);
    register(nr::GETUID, sys_getuid);
    register(nr::GETGID, sys_getgid);
    register(nr::GETEUID, sys_geteuid);
    register(nr::GETEGID, sys_getegid);
    register(nr::GETRESUID, sys_getresuid);
    register(nr::GETRESGID, sys_getresgid);
    register(nr::GETGROUPS, sys_getgroups);
    register(nr::SETGROUPS, sys_setgroups);
    register(nr::GETUID, sys_getuid);
    register(nr::GETEUID, sys_geteuid);
    register(nr::GETGID, sys_getgid);
    register(nr::GETEGID, sys_getegid);
    register(nr::SETUID, sys_setuid);
    register(nr::SETGID, sys_setgid);
    register(nr::SETEUID, sys_seteuid);
    register(nr::SETEGID, sys_setegid);
    register(nr::SETREUID, sys_setreuid);
    register(nr::SETREGID, sys_setregid);
    register(nr::SETRESUID, sys_setresuid);
    register(nr::SETRESGID, sys_setresgid);
    register(nr::SETFSUID, sys_setfsuid);
    register(nr::SETFSGID, sys_setfsgid);
    register(nr::UMASK, sys_umask);

    // signals.
    register(nr::NANOSLEEP, sys_nanosleep);
    register(nr::SIGACTION, sys_sigaction);
    register(nr::SIGPROCMASK, sys_sigprocmask);
    register(nr::SIGSUSPEND, sys_sigsuspend);
    register(nr::SIGALTSTACK, sys_sigaltstack);
    register(nr::SIGRETURN, sys_sigreturn);
    register(nr::SIGPENDING, sys_sigpending);
    register(nr::GET_PID, sys_get_pid);

    // microkernel surface: ipc, processes, irq, memory grants.
    register(nr::IPC_SEND, sys_ipc_send);
    register(nr::IPC_RECV, sys_ipc_recv);
    register(nr::IPC_REPLY, sys_ipc_reply);
    register(nr::IPC_CALL, sys_ipc_call);
    register(nr::PROC_EXIT, sys_proc_exit);
    register(nr::GET_EPID, sys_get_epid);
    register(nr::PORT_ALLOW, sys_port_allow);
    register(nr::IRQ_BIND, sys_irq_bind);
    register(nr::IRQ_UNBIND, sys_irq_unbind);
    register(nr::MAP_ANON, sys_map_anon);
    register(nr::MAP_PHYS, sys_map_phys);
    register(nr::DMA_ALLOC, sys_dma_alloc);
    register(nr::DMA_FREE, sys_dma_free);
    register(nr::GETHOSTNAME, sys_gethostname);
    register(nr::FORK, sys_fork);
    register(nr::CLONE, sys_clone);
    register(nr::FUTEX, sys_futex);
    register(nr::SHMGET, sys_shmget);
    register(nr::SHMAT, sys_shmat);
    register(nr::SHMDT, sys_shmdt);
    register(nr::SHMCTL_R, sys_shmctl_r);
    register(nr::WAITPID, sys_waitpid);
    register(nr::POLL, sys_poll);
    register(nr::IOCTL, sys_ioctl);
    register(nr::FB_INFO, sys_fb_info);
    register(nr::CONSOLE_DETACH, sys_console_detach);
    register(nr::CONSOLE_ATTACH, sys_console_attach);
    register(nr::GET_ARGS, sys_get_args);
    register(nr::GET_ENV, sys_get_env);
    register(nr::SETPGID, sys_setpgid);
    register(nr::GETPGRP, sys_getpgrp);
    register(nr::GETPGID, sys_getpgid);
    register(nr::SETSID, sys_setsid);
    register(nr::GETSID, sys_getsid);
    register(nr::SET_FS_BASE, sys_set_fs_base);
    register(nr::CHDIR, sys_chdir);
    register(nr::GETCWD, sys_getcwd);
    register(nr::READDIR, sys_readdir);
    register(nr::UNLINK, sys_unlink);
    register(nr::LSEEK, sys_lseek);
    register(nr::CLOCK_REALTIME_MS, sys_clock_realtime_ms);
    register(nr::SET_TIME, sys_set_time);
    register(nr::FSTAT, sys_fstat);
    register(nr::GETRANDOM, sys_getrandom);
    register(nr::MUNMAP, sys_munmap);
    register(nr::MPROTECT, sys_mprotect);
    register(nr::DEVICE_MMAP, sys_device_mmap);
    register(nr::TTYNAME, sys_ttyname);
    register(nr::DUP, sys_dup);
    register(nr::DUP2, sys_dup2);
    register(nr::PSELECT6, sys_pselect6);
    register(nr::MKDIR, sys_mkdir);
    register(nr::RMDIR, sys_rmdir);
    register(nr::RENAME, sys_rename);
    register(nr::LINK, sys_link);
    register(nr::PWRITE, sys_pwrite);
    register(nr::PREAD, sys_pread);
    register(nr::SOCKET, sys_socket);
    register(nr::SOCKETPAIR, sys_socketpair);
    register(nr::BIND, sys_bind);
    register(nr::LISTEN, sys_listen);
    register(nr::ACCEPT, sys_accept);
    register(nr::CONNECT, sys_connect);
    register(nr::SENDTO, sys_sendto);
    register(nr::RECVFROM, sys_recvfrom);
    register(nr::READV, sys_readv);
    register(nr::WRITEV, sys_writev);
    register(nr::SENDMSG, sys_sendmsg);
    register(nr::RECVMSG, sys_recvmsg);
    register(nr::GETRLIMIT, sys_getrlimit);
    register(nr::SETRLIMIT, sys_setrlimit);
    register(nr::GETSOCKNAME, sys_getsockname);
    register(nr::GETPEERNAME, sys_getpeername);
    register(nr::SETSOCKOPT, sys_setsockopt);
    register(nr::GETSOCKOPT, sys_getsockopt);
    register(nr::SHUTDOWN, sys_shutdown);
    register(nr::FCNTL, sys_fcntl);
    register(nr::MAP_ANON_AT, sys_map_anon_at);
    register(nr::SHM_CREATE, sys_shm_create);
    register(nr::SHM_MAP, sys_shm_map);
    register(nr::SHM_DESTROY, sys_shm_destroy);
    register(nr::SYMLINK, sys_symlink);
    register(nr::READLINK, sys_readlink);
    register(nr::LSTAT, sys_lstat);
    register(nr::EXECVE, sys_execve);
    register(nr::DUPFD, sys_dupfd);
    register(nr::SET_CONSOLE_TERMINAL, sys_set_console_terminal);

    unsafe {
        arm_syscall_cpu(0);
    }
    // counted from the table so it can't drift.
    let registered = unsafe {
        SYSCALL_TABLE
            .iter()
            .filter(|s| s.is_some())
            .count()
    };
    crate::log::kdebug!(
        "abi: {} syscalls registered; `syscall` enabled",
        registered
    );
}

// file descriptor syscalls

/// Safety: the returned slice is borrowed user memory; use it within the syscall, never store it.
pub(crate) unsafe fn user_bytes(buf: u64, len: u64) -> Option<&'static mut [u8]> {
    let len = len.min(1 << 20) as usize;
    // a zero-length buffer is real: `ioctl(fd, TIOCSCTTY, 0)`.
    if len == 0 {
        return Some(&mut []);
    }
    let ptr = buf as usize;
    // Validate every page of the range, faulting in lazily reserved pages.
    if !crate::memory::user_map::ensure_user_range(ptr, len) {
        return None;
    }
    Some(core::slice::from_raw_parts_mut(buf as *mut u8, len))
}

/// `user_bytes` for output buffers: a read-only mapping is refused instead of faulting
/// the kernel.
pub(crate) unsafe fn user_bytes_mut(buf: u64, len: u64) -> Option<&'static mut [u8]> {
    let checked = len.min(1 << 20) as usize;
    if !crate::memory::user_map::ensure_user_write(buf as usize, checked) {
        return None;
    }
    user_bytes(buf, len)
}

pub(crate) unsafe fn user_ptr_bytes(buf: u64, len: u64) -> Option<&'static mut [u8]> {
    user_bytes(buf, len)
}

pub(crate) fn user_read_u32(ptr: u64) -> Option<u32> {
    let bytes = unsafe { user_bytes(ptr, 4) }?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn user_read_u64(ptr: u64) -> Option<u64> {
    user_read_ptr(ptr)
}

fn user_read_ptr(ptr: u64) -> Option<u64> {
    let bytes = unsafe { user_bytes(ptr, 8) }?;
    let mut a = [0u8; 8];
    a.copy_from_slice(&bytes[..8]);
    Some(u64::from_le_bytes(a))
}

fn current_task() -> Result<usize, i64> {
    crate::task::sched::current_task_id()
        .map(|t| t.0)
        .ok_or(crate::abi::errno::EPERM)
}

fn user_str(ptr: u64, len: u64) -> Result<alloc::string::String, i64> {
    let bytes = unsafe { user_bytes(ptr, len) }.ok_or(errno::EINVAL)?;
    let s = core::str::from_utf8(bytes)
        .map_err(|_| errno::EINVAL)?
        .trim_end_matches('\0');
    Ok(alloc::string::String::from(s))
}

/// The task's view of `path`, expressed as a global VFS path.
fn join_clamped(root: &str, base: &str, path: &str) -> String {
    use alloc::string::ToString;
    let mut comps: Vec<&str> = Vec::new();
    if !path.starts_with('/') {
        // Seed with `base` relative to `root`
        let rel = if root == "/" {
            Some(base)
        } else if base == root {
            Some("")
        } else {
            base.strip_prefix(root)
                .and_then(|rest| rest.strip_prefix('/'))
        };
        for comp in rel.unwrap_or("").split('/') {
            match comp {
                "" | "." | ".." => {}
                c => comps.push(c),
            }
        }
    }
    for comp in path.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                comps.pop();
            }
            c => comps.push(c),
        }
    }
    let mut out = String::from(root.trim_end_matches('/'));
    for comp in comps {
        out.push('/');
        out.push_str(comp);
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

/// Render a global path the way the task sees it through its root.
pub(super) fn visible_path(root: &str, path: &str) -> alloc::string::String {
    if root == "/" {
        return alloc::string::String::from(path);
    }
    if path == root {
        return alloc::string::String::from("/");
    }
    match path.strip_prefix(root) {
        Some(rest) if rest.starts_with('/') => alloc::string::String::from(rest),
        _ => alloc::string::String::from("/"),
    }
}

fn task_abs_path(path: &str) -> alloc::string::String {
    let root = crate::task::sched::current_root();
    if path.is_empty() {
        return root;
    }
    let cwd = crate::task::sched::current_cwd();
    join_clamped(&root, &cwd, path)
}

/// Turn a `*at` syscall's `(dirfd, path)` pair into an absolute path.
pub(super) fn dirfd_abs_path(task: usize, dirfd: u64, path: &str) -> Result<String, i64> {
    const AT_FDCWD: i64 = -100;
    let root = crate::task::sched::task_root(task);
    // an absolute path ignores the directory argument altogether
    if path.starts_with('/') {
        return Ok(join_clamped(&root, "/", path));
    }
    // the argument is a c `int`: only the low 32 bits count, and glibc leaves the rest zero
    let fd = dirfd as i32 as i64;
    if fd == AT_FDCWD {
        if path.is_empty() {
            return Ok(root);
        }
        let cwd = crate::task::sched::task_cwd(task);
        return Ok(join_clamped(&root, &cwd, path));
    }
    if fd < 0 {
        return Err(errno::EBADF);
    }
    let base = crate::vfs::fdtab::path_of(task, fd as usize).map_err(|e| -> i64 { e.into() })?;
    if path.is_empty() {
        return Ok(base);
    }
    Ok(join_clamped(&root, &base, path))
}

unsafe fn read_user_strz(ptr: u64) -> Option<alloc::string::String> {
    let mut v = alloc::vec::Vec::new();
    for i in 0..4096u64 {
        let slice = user_bytes(ptr + i, 1)?;
        let b = slice[0];
        if b == 0 {
            return Some(alloc::string::String::from_utf8_lossy(&v).into_owned());
        }
        v.push(b);
    }
    None
}

unsafe fn read_argv(arr: u64) -> alloc::vec::Vec<alloc::string::String> {
    let mut out = alloc::vec::Vec::new();
    if arr == 0 {
        return out;
    }
    for i in 0..128u64 {
        let cell = match user_bytes(arr + i * 8, 8) {
            Some(b) => b,
            None => break,
        };
        let ptr = u64::from_le_bytes(cell[..8].try_into().unwrap());
        if ptr == 0 {
            break;
        }
        match unsafe { read_user_strz(ptr) } {
            Some(s) => out.push(s),
            None => break,
        }
    }
    out
}

fn copy_strvec_out(items: &[String], buf: u64, cap: u64) -> Result<i64, i64> {
    let need = 8 + items.iter().map(|a| a.len() + 1).sum::<usize>();
    if buf == 0 || cap == 0 {
        return Ok(need as i64);
    }
    let cap = cap.min(need as u64) as usize;
    if cap < 8 {
        return Ok(need as i64);
    }
    let bytes = unsafe { user_bytes(buf, cap as u64) }.ok_or(errno::EINVAL)?;
    bytes[..8].copy_from_slice(&(items.len() as u64).to_le_bytes());
    let mut off = 8usize;
    for a in items {
        if off >= cap {
            break;
        }
        let room = cap - off;
        let want = a.len() + 1;
        let take = want.min(room);
        let sbytes = take.saturating_sub(1).min(a.len());
        bytes[off..off + sbytes].copy_from_slice(&a.as_bytes()[..sbytes]);
        if take == want {
            bytes[off + a.len()] = 0;
        }
        off += take;
    }
    Ok(off as i64)
}

fn copy_args_out(task: usize, buf: u64, cap: u64) -> Result<i64, i64> {
    let args = crate::task::sched::task_args(task);
    copy_strvec_out(&args, buf, cap)
}

fn current_cred() -> Result<crate::cred::Credentials, i64> {
    Ok(crate::cred::get(current_task()?))
}

fn sys_open(path: u64, path_len: u64, flags: u64, mode: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let bytes = match unsafe { user_bytes(path, path_len) } {
        Some(b) => b,
        None => return crate::abi::errno::EINVAL,
    };
    let path_str = match core::str::from_utf8(bytes) {
        Ok(s) => s.trim_end_matches('\0'),
        Err(_) => return crate::abi::errno::EINVAL,
    };
    // relative paths resolve against the calling process's working directory.
    let abs = task_abs_path(path_str);
    sys_open_abs(task, &abs, flags, mode)
}

/// Open an already-absolute path for `task`.
pub(super) fn sys_open_abs(task: usize, abs: &str, flags: u64, mode: u64) -> i64 {
    let flags = flags as u32;
    let accmode = flags & crate::vfs::O_ACCMODE;
    let path_only = flags & crate::vfs::O_PATH != 0;
    let nofollow = flags & crate::vfs::O_NOFOLLOW != 0;
    let cred = crate::cred::get(task);

    // O_TMPFILE creates an unnamed regular file in the resolved directory.
    // O_PATH ignores it, so the descriptor simply opens the directory itself.
    if !path_only && flags & crate::vfs::O_TMPFILE != 0 {
        if accmode == crate::vfs::O_RDONLY || flags & crate::vfs::O_CREAT != 0 {
            return errno::EINVAL;
        }
        let dir = match if nofollow {
            crate::vfs::resolve_checked_nofollow(abs, &cred)
        } else {
            crate::vfs::resolve_checked(abs, &cred)
        } {
            Ok(n) => n,
            Err(e) => return e.into(),
        };
        if dir.kind() != crate::vfs::NodeKind::Dir {
            return errno::ENOTDIR;
        }
        // Creating an entry needs write and search permission on the directory,
        // the same requirement as O_CREAT.
        for access in [crate::cred::Access::Write, crate::cred::Access::Exec] {
            if !crate::cred::may_access(&cred, dir.uid(), dir.gid(), dir.mode(), access) {
                return errno::EACCES;
            }
        }
        let want = ((mode as u32) & driver_common::S_PERM_MASK) & !crate::cred::umask_of(task);
        let node = match dir.create_anonymous_file(cred.fsuid, cred.fsgid, want) {
            Ok(n) => n,
            Err(e) => return e.into(),
        };
        return crate::vfs::fdtab::install_full_cloexec(
            task,
            node,
            accmode,
            flags & crate::vfs::F_SETFL_MASK,
            flags & crate::vfs::O_CLOEXEC != 0,
        ) as i64;
    }

    // resolve (the final component is *not* access-checked by the resolver).

    // the pty multiplexer allocates on open
    if !path_only && abs == "/dev/ptmx" {
        return match open_ptmx(task, accmode, flags & crate::vfs::F_SETFL_MASK, flags & crate::vfs::O_CLOEXEC != 0) {
            Some(fd) => fd,
            None => errno::ENOMEM,
        };
    }

    // `/dev/tty` names the calling session's controlling terminal, resolved per caller.
    if !path_only && abs == "/dev/tty" {
        return open_ctty(task, accmode, flags & crate::vfs::F_SETFL_MASK, flags & crate::vfs::O_CLOEXEC != 0);
    }

    // whether `O_CREAT` made this file, which decides what `O_EXCL` means.
    let mut just_created = false;

    let resolved = if nofollow {
        crate::vfs::resolve_checked_nofollow(abs, &cred)
    } else {
        crate::vfs::resolve_checked(abs, &cred)
    };
    let node = match resolved {
        Ok(n) => n,
        // O_PATH ignores O_CREAT: it only ever opens an existing path.
        Err(crate::vfs::FsError::NotFound)
            if !path_only && flags & crate::vfs::O_CREAT != 0 =>
        {
            let want = ((mode as u32) & driver_common::S_PERM_MASK) & !crate::cred::umask_of(task);
            match crate::vfs::create_checked(
                abs,
                crate::vfs::NodeKind::File,
                cred.fsuid,
                cred.fsgid,
                want,
                &cred,
            ) {
                Ok(n) => {
                    just_created = true;
                    n
                }
                Err(e) => return e.into(),
            }
        }
        Err(e) => return e.into(),
    };

    // Without O_PATH, O_NOFOLLOW makes a final symbolic link fail with ELOOP.
    // With O_PATH, the descriptor refers to the link itself and fstat sees S_IFLNK.
    if node.kind() == crate::vfs::NodeKind::Symlink && !path_only {
        return crate::abi::errno::ELOOP;
    }

    // O_DIRECTORY requires the resolved node to actually be a directory.
    if flags & crate::vfs::O_DIRECTORY != 0 && node.kind() != crate::vfs::NodeKind::Dir {
        return crate::abi::errno::ENOTDIR;
    }
    // Linux rejects opening a directory for writing (O_PATH is exempt).
    if !path_only && node.kind() == crate::vfs::NodeKind::Dir && accmode != crate::vfs::O_RDONLY {
        return crate::abi::errno::EISDIR;
    }

    // O_CREAT|O_EXCL: the file must not already exist.
    if !just_created
        && !path_only
        && flags & (crate::vfs::O_CREAT | crate::vfs::O_EXCL)
            == crate::vfs::O_CREAT | crate::vfs::O_EXCL
    {
        return crate::abi::errno::EEXIST;
    }

    // O_PATH does not grant file I/O, so it skips the read/write access check.
    if !path_only {
        // check the requested access modes against the resolved file.
        let can_r = accmode != crate::vfs::O_WRONLY
            && crate::cred::may_access(&cred, node.uid(), node.gid(), node.mode(), crate::cred::Access::Read);
        let can_w = accmode != crate::vfs::O_RDONLY
            && crate::cred::may_access(&cred, node.uid(), node.gid(), node.mode(), crate::cred::Access::Write);
        if (accmode == crate::vfs::O_RDONLY && !can_r)
            || (accmode == crate::vfs::O_WRONLY && !can_w)
            || (accmode == crate::vfs::O_RDWR && !(can_r && can_w))
        {
            return crate::abi::errno::EACCES;
        }
    }

    if !path_only && flags & crate::vfs::O_TRUNC != 0 {
        if node.kind() == crate::vfs::NodeKind::File {
            if let Err(e) = node.truncate() {
                return e.into();
            }
        }
    }

    if path_only {
        return crate::vfs::fdtab::install_path_only(
            task,
            node,
            flags & crate::vfs::F_SETFL_MASK,
            flags & crate::vfs::O_CLOEXEC != 0,
            abs,
        ) as i64;
    }

    // A named FIFO node is the inode; descriptors talk to a stream endpoint
    // sharing the FIFO's pipe state.
    let node = if node.kind() == crate::vfs::NodeKind::Pipe {
        match node.open_fifo(
            accmode,
            flags & crate::vfs::O_NONBLOCK != 0,
            node.clone(),
        ) {
            Ok(endpoint) => endpoint,
            Err(e) => return e.into(),
        }
    } else {
        node
    };

    // DRM master and buffers belong to the open file, so each open gets its own.
    let node = crate::drm::open_file(node);
    // and each open of an input device gets its own event queue.
    let node = crate::devices::input::open_file(node);

    acquire_controlling_tty(task, &node);

    crate::vfs::fdtab::install_full_path(
        task,
        node,
        accmode,
        flags & crate::vfs::F_SETFL_MASK,
        flags & crate::vfs::O_CLOEXEC != 0,
        abs,
    ) as i64
}

fn acquire_controlling_tty(task: usize, node: &crate::vfs::VnodeRef) {
    if !node.is_terminal() {
        return;
    }
    let sid = crate::task::sched::task_groups(task).sid;
    node.acquire_session(sid);
}

fn open_ctty(task: usize, accmode: u32, status: u32, cloexec: bool) -> i64 {
    let sid = crate::task::sched::current_sid();
    // the session's own terminal first, then the descriptor fallback.
    let node = match crate::drivers::pty::controlling_tty(sid) {
        Some(slave) => crate::vfs::devfs::anonymous(alloc::sync::Arc::new(
            crate::drivers::pty::PtySlaveDevice::new(slave),
        )),
        None => match terminal_from_standard_fds(task) {
            Some(n) => n,
            None => return errno::ENXIO,
        },
    };
    crate::vfs::fdtab::install_full_cloexec(task, node, accmode, status, cloexec) as i64
}

fn terminal_from_standard_fds(task: usize) -> Option<crate::vfs::VnodeRef> {
    for fd in 0..3 {
        if let Ok(node) = crate::vfs::fdtab::get(task, fd) {
            if node.is_terminal() {
                return Some(node);
            }
        }
    }
    None
}

fn open_ptmx(task: usize, accmode: u32, status: u32, cloexec: bool) -> Option<i64> {
    let (master, index) = crate::drivers::pty::open_ptmx()?;
    let name = alloc::format!("{}", index);
    let slave = crate::drivers::pty::slave_of(&master);
    // published as `/dev/pts/<n>`, which is the path `ptsname(3)` reports.
    if crate::vfs::devfs::register_in_dir(
        "pts",
        &name,
        crate::vfs::devfs::anonymous(alloc::sync::Arc::new(
            crate::drivers::pty::PtySlaveDevice::new(slave),
        )),
    )
    .is_err()
    {
        return Some(errno::EIO);
    }
    let node = crate::vfs::devfs::anonymous(alloc::sync::Arc::new(
        crate::drivers::pty::PtyMasterDevice::new(master),
    ));
    Some(crate::vfs::fdtab::install_full_cloexec(task, node, accmode, status, cloexec) as i64)
}

fn read_iov(ptr: u64) -> Option<(u64, u64)> {
    let base = user_read_ptr(ptr)?;
    let len = user_read_ptr(ptr + 8)?;
    Some((base, len))
}

fn sys_readv(fd: u64, iov: u64, iovcnt: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // bounded so a caller cannot make this walk the descriptor space.
    const MAX_IOV: u64 = 1024;
    if iovcnt > MAX_IOV {
        return errno::EINVAL;
    }
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    // decoded first, so a bad descriptor is not discovered halfway through and the buffers
    let mut vecs: alloc::vec::Vec<(u64, u64)> = alloc::vec::Vec::new();
    for i in 0..iovcnt {
        match read_iov(iov + i * 16) {
            Some(v) => vecs.push(v),
            None => return errno::EFAULT,
        }
    }
    let mut total = 0u64;
    for (base, len) in vecs {
        if len == 0 {
            continue;
        }
        // one page at a time: a segment larger than a megabyte is read in pieces.
        let mut done = 0u64;
        while done < len {
            let chunk = (len - done).min(1 << 20);
            let dst = match unsafe { user_bytes_mut(base + done, chunk) } {
                Some(b) => b,
                None => break,
            };
            let n = loop {
                match crate::vfs::fdtab::read(task, fd as usize, dst) {
                    Ok(n) => break n,
                    Err(e) if e.is_interrupted() => {
                        if crate::sig::should_restart() {
                            crate::sig::defer_pending();
                            continue;
                        }
                        return if total > 0 { total as i64 } else { errno::EINTR };
                    }
                    Err(e) => return if total > 0 { total as i64 } else { e.into() },
                }
            };
            if n == 0 {
                // end of file: what has been read is the answer; the rest of the vector is left alone
                return total as i64;
            }
            total += n as u64;
            done += n as u64;
            if (n as u64) < chunk {
                // a short read means there is nothing more right now.
                return total as i64;
            }
        }
    }
    total as i64
}

fn sys_writev(fd: u64, iov: u64, iovcnt: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    const MAX_IOV: u64 = 1024;
    if iovcnt > MAX_IOV {
        return errno::EINVAL;
    }
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mut vecs: alloc::vec::Vec<(u64, u64)> = alloc::vec::Vec::new();
    for i in 0..iovcnt {
        match read_iov(iov + i * 16) {
            Some(v) => vecs.push(v),
            None => return errno::EFAULT,
        }
    }
    let mut total = 0u64;
    for (base, len) in vecs {
        if len == 0 {
            continue;
        }
        let mut done = 0u64;
        while done < len {
            let chunk = (len - done).min(1 << 20);
            let src = match unsafe { user_bytes(base + done, chunk) } {
                Some(b) => b,
                None => break,
            };
            let n = loop {
                match crate::vfs::fdtab::write(task, fd as usize, src) {
                    Ok(n) => break n,
                    Err(e) if e.is_interrupted() => {
                        if crate::sig::should_restart() {
                            crate::sig::defer_pending();
                            continue;
                        }
                        return if total > 0 { total as i64 } else { errno::EINTR };
                    }
                    Err(e) => return if total > 0 { total as i64 } else { e.into() },
                }
            };
            if n == 0 {
                return total as i64;
            }
            total += n as u64;
            done += n as u64;
            if (n as u64) < chunk {
                return total as i64;
            }
        }
    }
    total as i64
}

fn sys_close(fd: u64, _a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    match crate::vfs::fdtab::close(task, fd as usize) {
        Ok(_) => 0,
        Err(e) => e.into(),
    }
}

fn sys_read(fd: u64, buf: u64, len: u64, _a3: u64, _a4: u64, _a5: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mem = match unsafe { user_bytes_mut(buf, len) } {
        Some(m) => m,
        None => {
            return crate::abi::errno::EINVAL;
        }
    };
    loop {
        match crate::vfs::fdtab::read(task, fd as usize, mem) {
            Ok(n) => return n as i64,
            Err(e) if e.is_interrupted() => {
                // `EINTR`: retry transparently when every deliverable signal requested `SA_RESTART`
                if crate::sig::should_restart() {
                    crate::sig::defer_pending();
                    continue;
                }
                return crate::abi::errno::EINTR;
            }
            Err(e) => return e.into(),
        }
    }
}

fn sys_write(fd: u64, buf: u64, len: u64, _a3: u64, _a4: u64, _a5: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mem = match unsafe { user_bytes(buf, len) } {
        Some(m) => m,
        None => return crate::abi::errno::EINVAL,
    };
    // nothing here loops on a short count, and for a terminal that is correct.
    loop {
        match crate::vfs::fdtab::write(task, fd as usize, mem) {
            Ok(n) => return n as i64,
            Err(e) if e.is_interrupted() => {
                if crate::sig::should_restart() {
                    crate::sig::defer_pending();
                    continue;
                }
                return crate::abi::errno::EINTR;
            }
            Err(e) => return e.into(),
        }
    }
}

pub mod framebuffer_ioctl {
    use crate::framebuffer::FbGeometry;

    pub const FBIOGET_VSCREENINFO: u32 = 0x4600;

    // size asserts against the real fbdev structs:
    const _FB_FIX_LEN: () = assert!(core::mem::size_of::<FbFixScreeninfo>() == 80);
    const _FB_VAR_LEN: () = assert!(core::mem::size_of::<FbVarScreeninfo>() == 160);
    // and the offsets the fbdev video driver's arithmetic relies on:
    const _: () = assert!(core::mem::offset_of!(FbFixScreeninfo, smem_start) == 16);
    const _: () = assert!(core::mem::offset_of!(FbFixScreeninfo, smem_len) == 24);
    const _: () = assert!(core::mem::offset_of!(FbFixScreeninfo, type_) == 28);
    const _: () = assert!(core::mem::offset_of!(FbFixScreeninfo, visual) == 36);
    const _: () = assert!(core::mem::offset_of!(FbFixScreeninfo, line_length) == 48);
    const _: () = assert!(core::mem::offset_of!(FbFixScreeninfo, mmio_start) == 56);
    const _: () = assert!(core::mem::offset_of!(FbFixScreeninfo, capabilities) == 72);
    const _: () = assert!(core::mem::offset_of!(FbVarScreeninfo, bits_per_pixel) == 24);
    const _: () = assert!(core::mem::offset_of!(FbVarScreeninfo, grayscale) == 28);
    const _: () = assert!(core::mem::offset_of!(FbVarScreeninfo, red) == 32);
    const _: () = assert!(core::mem::offset_of!(FbVarScreeninfo, transp) == 68);
    const _: () = assert!(core::mem::offset_of!(FbVarScreeninfo, activate) == 84);
    const _: () = assert!(core::mem::offset_of!(FbVarScreeninfo, pixclock) == 100);
    pub const FBIOGET_FSCREENINFO: u32 = 0x4602;
    pub const FBIOPUT_VSCREENINFO: u32 = 0x4601;
    pub const FBIOPAN_DISPLAY: u32 = 0x4606;

    pub const FBIOGET_FBTAKER: u32 = 0x4620;

    pub const FB_ACTIVATE_NOW: u32 = 0x1;
    pub const FB_ACTIVATE_NOSEEK: u32 = 0x2;
    pub const FB_ACTIVATE_NOWONTEST: u32 = 0x4;
    pub const FB_ACTIVATE_TEST: u32 = 0x8;

    pub const FB_TYPE_PACKED_PIXELS: u32 = 0;
    pub const FB_VISUAL_TRUECOLOR: u32 = 2;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct FbBitfield {
        pub offset: u32,
        pub length: u32,
        pub msb_right: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct FbVarScreeninfo {
        pub xres: u32,
        pub yres: u32,
        pub xres_virtual: u32,
        pub yres_virtual: u32,
        pub xoffset: u32,
        pub yoffset: u32,
        pub bits_per_pixel: u32,
        pub grayscale: u32,
        pub red: FbBitfield,
        pub green: FbBitfield,
        pub blue: FbBitfield,
        pub transp: FbBitfield,
        pub nonstd: u32,
        pub activate: u32,
        pub height: u32,
        pub width: u32,
        /// accel flags; zero means none.
        pub accel_flags: u32,
        pub pixclock: u32,
        pub left_margin: u32,
        pub right_margin: u32,
        pub upper_margin: u32,
        pub lower_margin: u32,
        pub hsync_len: u32,
        pub vsync_len: u32,
        pub sync: u32,
        pub vmode: u32,
        pub rotate: u32,
        pub colorspace: u32,
        pub reserved: [u32; 4],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct FbFixScreeninfo {
        pub id: [u8; 16],
        pub smem_start: usize,
        pub smem_len: u32,
        pub type_: u32,
        pub type_aux: u32,
        pub visual: u32,
        pub xpanstep: u16,
        pub ypanstep: u16,
        pub ywrapstep: u16,
        pub line_length: u32,
        /// mmio base; zero when it is memory, not registers.
        pub mmio_start: usize,
        /// mmio length; zero means none.
        pub mmio_len: u32,
        pub accel: u32,
        pub capabilities: u16,
        pub reserved: [u16; 2],
    }

    impl FbFixScreeninfo {
        pub fn from_geometry(g: &FbGeometry) -> Self {
            FbFixScreeninfo {
                id: [0; 16],
                // page-aligned by construction.
                smem_start: g.phys,
                smem_len: g.map_len as u32,
                type_: FB_TYPE_PACKED_PIXELS,
                type_aux: 0,
                visual: FB_VISUAL_TRUECOLOR,
                // no panning support.
                xpanstep: 0,
                ypanstep: 0,
                ywrapstep: 0,
                line_length: g.pitch as u32,
                mmio_start: 0,
                mmio_len: 0,
                accel: 0,
                capabilities: 0,
                reserved: [0; 2],
            }
        }
    }

    impl FbVarScreeninfo {
        pub fn from_geometry(g: &FbGeometry) -> Self {
            // virtual == visible: no double buffering.
            FbVarScreeninfo {
                xres: g.width as u32,
                yres: g.height as u32,
                xres_virtual: g.width as u32,
                yres_virtual: g.height as u32,
                xoffset: 0,
                yoffset: 0,
                bits_per_pixel: g.bpp as u32,
                // channel layout comes from the mode.
                red: FbBitfield {
                    offset: g.red_pos as u32,
                    length: g.red_size as u32,
                    msb_right: 0,
                },
                green: FbBitfield {
                    offset: g.green_pos as u32,
                    length: g.green_size as u32,
                    msb_right: 0,
                },
                blue: FbBitfield {
                    offset: g.blue_pos as u32,
                    length: g.blue_size as u32,
                    msb_right: 0,
                },
                // the rest zero: no greyscale, no margins, no accel.
                ..Default::default()
            }
        }
    }
}

pub(crate) mod uapi_ioctl {
    pub const TCGETS: u32 = 0x5401;
    pub const TCSETS: u32 = 0x5402;
    pub const TCSETSW: u32 = 0x5403;
    pub const TCSETSF: u32 = 0x5404;
    pub const TIOCGPGRP: u32 = 0x540F;
    pub const TIOCSPGRP: u32 = 0x5410;
    pub const TIOCGWINSZ: u32 = 0x5413;
    pub const TIOCSWINSZ: u32 = 0x5414;
    pub const FIONREAD: u32 = 0x541B;
    pub const TIOCGSID: u32 = 0x5429;
    pub const TIOCSCTTY: u32 = 0x540E;
    pub const TCGETA: u32 = 0x5405;
    pub const TCSETA: u32 = 0x5406;
    pub const TCSETAW: u32 = 0x5407;
    pub const TCSETAF: u32 = 0x5408;
    pub const TCSBRK: u32 = 0x5409;
    pub const TCXONC: u32 = 0x540A;
    pub const TCFLSH: u32 = 0x540B;
    pub const TIOCGPTN: u32 = 0x80045430;
    pub const TIOCSPTLCK: u32 = 0x40045431;
}

/// argument size in bytes for an ioctl request.
fn ioctl_arg_len(cmd: u32) -> Option<usize> {
    use uapi_ioctl::*;
    use framebuffer_ioctl::*;

    use crate::vfs::nic::NIC_GET_INFO;
    let termios = core::mem::size_of::<crate::drivers::pty::Termios>();
    match cmd {
        TCGETS | TCGETA | TCSETS | TCSETSW | TCSETSF | TCSETA | TCSETAW | TCSETAF => {
            Some(termios)
        }
        TIOCGWINSZ | TIOCSWINSZ => Some(core::mem::size_of::<crate::drivers::pty::Winsize>()),
        // these all take or return a single int/pid_t.
        TIOCGPGRP | TIOCSPGRP | TIOCGSID | FIONREAD | TCXONC | TCFLSH | TIOCGPTN => Some(4),
        // tiocsptlck unlocks the pty slave.
        TIOCSPTLCK => Some(4),
        0x5420 => Some(4), // TIOCPKT
        TCSBRK => Some(4),
        // tiocsctty: the one request whose arg is a pointer, not a value.
        TIOCSCTTY => Some(0),
        FBIOGET_VSCREENINFO | FBIOPUT_VSCREENINFO | FBIOPAN_DISPLAY => {
            Some(core::mem::size_of::<FbVarScreeninfo>())
        }
        FBIOGET_FSCREENINFO => Some(core::mem::size_of::<FbFixScreeninfo>()),
        FBIOGET_FBTAKER => Some(8),
        // nic probe, `_IO('N','i')` (see vfs::nic): eight bytes.
        NIC_GET_INFO => Some(8),
        // block-device queries used by mkfs, GRUB and blockdev(8).
        0x8008_1272 | 0x1260 => Some(8), // BLKGETSIZE64 / BLKGETSIZE
        0x1268 | 0x8008_1270 => Some(4), // BLKSSZGET / BLKBSZGET
        0x1261 | 0x125f => Some(0),      // BLKFLSBUF / BLKRRPART
        // sync_file merge/info.
        crate::abi::drm::SYNC_IOC_MERGE => Some(48),
        crate::abi::drm::SYNC_IOC_FILE_INFO => Some(56),
        // drm, type 'd': the command carries its own size (see abi::drm)
        _ if cmd >> IOC_TYPE_SHIFT & IOC_TYPE_MASK == DRM_IOCTL_TYPE => Some(
            ((cmd >> IOC_SIZE_SHIFT) & IOC_SIZE_MASK).min(4096) as usize,
        ),
        // evdev, `_IO*('E', ...)`.
        _ if cmd >> IOC_TYPE_SHIFT & IOC_TYPE_MASK == EVDEV_IOCTL_TYPE => {
            // copy length, bounded like everything else here.
            Some(((cmd >> IOC_SIZE_SHIFT) & IOC_SIZE_MASK).min(4096) as usize)
        }
        // VT and keyboard ioctls. `linux/vt.h` uses `_IO` for several of these even though
        0x5600 => Some(4),                     // VT_OPENQRY
        0x5601 | 0x5602 => Some(8),             // VT_GETMODE/VT_SETMODE
        0x5603 => Some(6),                      // VT_GETSTATE
        0x5604..=0x5607 => Some(4),              // VT_SENDSIG .. VT_WAITACTIVE
        0x5608 => Some(0),                      // VT_DISALLOCATE
        0x4B33 | 0x4B3A | 0x4B3B => Some(4),      // KDGKBTYPE/KDSETMODE/KDGETMODE
        0x4B44 | 0x4B45 | 0x4B64 | 0x4B65 => Some(4), // KDGKBMODE/KDSKBMODE/LEDs
        // font and screen-map queries copy no scalar back
        0x4B40 | 0x4B41 | 0x4B60 | 0x4B61 => Some(0),
        _ => None,
    }
}

fn ioctl_arg_is_value(cmd: u32) -> bool {
    // evdev's grab/release requests carry the value in the argument word.
    if cmd >> IOC_TYPE_SHIFT & IOC_TYPE_MASK == EVDEV_IOCTL_TYPE {
        let nr = cmd & 0xff;
        return (0x90..=0x9f).contains(&nr);
    }
    // VT and keyboard requests whose argument is an int, not a pointer.
    matches!(
        cmd,
        0x4B3A | 0x4B45 | 0x4B65 | 0x540A | 0x540B | 0x5604..=0x5607
    )
}

fn dispatch_value_ioctl(task: usize, fd: u64, cmd: u32, arg: u64) -> i64 {
    let width = if matches!(
        cmd,
        0x4B3A | 0x4B45 | 0x4B65 | 0x540A | 0x540B | 0x5604..=0x5607
    ) {
        4
    } else {
        (((cmd >> IOC_SIZE_SHIFT) & IOC_SIZE_MASK) as usize).clamp(1, 8)
    };
    let mut data = alloc::vec![0u8; width];
    data[..width].copy_from_slice(&arg.to_le_bytes()[..width]);
    let node = match crate::vfs::fdtab::get(task, fd as usize) {
        Ok(node) => node,
        Err(e) => return e.into(),
    };
    match node.ioctl_as(task as usize, cmd, &mut data) {
        Ok(()) => 0,
        Err(crate::vfs::FsError::NotSupported) => errno::ENOTTY,
        Err(e) => e.into(),
    }
}

const IOC_TYPE_SHIFT: u32 = 8;
const IOC_TYPE_MASK: u32 = 0xff;
const IOC_SIZE_SHIFT: u32 = 16;
const IOC_SIZE_MASK: u32 = 0x3fff;
const EVDEV_IOCTL_TYPE: u32 = b'E' as u32;
const DRM_IOCTL_TYPE: u32 = b'd' as u32;

fn sys_ioctl(fd: u64, request: u64, arg: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(task) => task,
        Err(e) => return e,
    };
    // the libc prototype takes an int request
    let cmd = request as u32;
    // Requests about the descriptor itself work on every file type, so they are answered
    // here rather than by the vnode. Rust's `set_nonblocking` uses FIONBIO, not fcntl.
    const FIONBIO: u32 = 0x5421;
    const FIONCLEX: u32 = 0x5450;
    const FIOCLEX: u32 = 0x5451;
    match cmd {
        FIONBIO => {
            let Some(bytes) = (unsafe { user_bytes(arg, 4) }) else {
                return errno::EFAULT;
            };
            let on = bytes.iter().any(|&b| b != 0);
            let status = match crate::vfs::fdtab::fd_flags(task, fd as usize) {
                Ok((_, status)) => status,
                Err(e) => return e.into(),
            };
            let status = if on {
                status | crate::vfs::O_NONBLOCK
            } else {
                status & !crate::vfs::O_NONBLOCK
            };
            return match crate::vfs::fdtab::set_fd_status(task, fd as usize, status) {
                Ok(()) => 0,
                Err(e) => e.into(),
            };
        }
        FIOCLEX | FIONCLEX => {
            return match crate::vfs::fdtab::set_fd_cloexec(task, fd as usize, cmd == FIOCLEX) {
                Ok(()) => 0,
                Err(e) => e.into(),
            };
        }
        _ => {}
    }
    let len = match ioctl_arg_len(cmd) {
        Some(len) => len,
        None => return errno::ENOTTY,
    };
    // some requests carry their argument in the word itself.
    if ioctl_arg_is_value(cmd) {
        return dispatch_value_ioctl(task, fd, cmd, arg);
    }
    // stash the raw arg for tiocsctty, the pointer-valued request.
    IOCTL_ARG.store(arg, core::sync::atomic::Ordering::Relaxed);
    // Linux's TCGETS/TCSETS* carry the 36-byte kernel termios. Ours is longer (it adds
    // the speeds), and writing all of it overruns the caller's buffer.
    let user_len = match cmd {
        0x5401..=0x5404 if crate::task::sched::current_uses_linux_abi() => 36,
        _ => len,
    };
    let user = match unsafe { user_bytes(arg, user_len as u64) } {
        Some(user) => user,
        None => return errno::EINVAL,
    };
    // drivers see only a bounded kernel-side copy, never a user pointer.
    let mut data = alloc::vec![0u8; len];
    data[..user_len].copy_from_slice(user);
    let node = match crate::vfs::fdtab::get(task, fd as usize) {
        Ok(node) => node,
        Err(e) => return e.into(),
    };
    match node.ioctl_as(task as usize, cmd, &mut data) {
        Ok(()) => {
            // copy back only what the driver changed. Input-only requests often pass a
            // `static const` struct in read-only memory (elogind's VT_SETMODE does).
            if data[..user_len] != user[..] {
                match unsafe { user_bytes_mut(arg, user_len as u64) } {
                    Some(out) => out.copy_from_slice(&data[..user_len]),
                    None => return errno::EFAULT,
                }
            }
            0
        }
        Err(crate::vfs::FsError::NotSupported) => errno::ENOTTY,
        Err(e) => e.into(),
    }
}

static IOCTL_ARG: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn current_ioctl_arg() -> u64 {
    IOCTL_ARG.load(core::sync::atomic::Ordering::Relaxed)
}

fn sys_pipe(pair: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mem = match unsafe { user_bytes(pair, 8) } {
        Some(m) => m,
        None => return crate::abi::errno::EINVAL,
    };
    let (read, write) = crate::pipe::create();
    let fd_r = crate::vfs::fdtab::install(task, read);
    let fd_w = crate::vfs::fdtab::install(task, write);
    mem[..4].copy_from_slice(&(fd_r as u32).to_le_bytes());
    mem[4..8].copy_from_slice(&(fd_w as u32).to_le_bytes());
    0
}

/// `eventfd2(initval, flags)`: linux's eventfd counter behind an fd; the counter
fn sys_eventfd2(initval: u64, flags: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    const EFD_SEMAPHORE: u64 = 1;
    // EFD_NONBLOCK == O_NONBLOCK, EFD_CLOEXEC == O_CLOEXEC.
    const EFD_NONBLOCK: u64 = 0x800;
    const EFD_CLOEXEC: u64 = 0x80000;
    if (flags & !(EFD_SEMAPHORE | EFD_NONBLOCK | EFD_CLOEXEC)) != 0 {
        return errno::EINVAL;
    }
    // a counter above EVENTFD_MAX can never become readable; refuse up front, like linux.
    if initval > crate::eventfd::EVENTFD_MAX {
        return errno::EINVAL;
    }
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = crate::eventfd::create(initval, (flags & EFD_SEMAPHORE) != 0);
    crate::vfs::fdtab::install_full_cloexec(
        task,
        node,
        crate::vfs::O_RDWR,
        flags as u32 & EFD_NONBLOCK as u32, // == O_NONBLOCK
        (flags & EFD_CLOEXEC) != 0,
    ) as i64
}

#[repr(C)]
pub(crate) struct PollFd {
    pub(crate) fd: i32,
    pub(crate) events: u16,
    pub(crate) revents: u16,
}

const MAX_POLLFDS: usize = 128;

fn ms_to_ticks(ms: u64) -> u64 {
    ms.saturating_add(9) / 10
}

const POLL_MAX_SPINS: u32 = 4;

fn sys_poll(fds: u64, nfds: u64, timeout_ms: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    // timeout is a signed 32-bit int; syscall callers leave it zero-extended.
    let tmo = (timeout_ms as i32) as i64;
    let n = nfds as usize;
    if n > MAX_POLLFDS {
        return crate::abi::errno::EINVAL;
    }

    // no fds: never ready, the timeout is a plain sleep.
    if n == 0 {
        if tmo < 0 {
            loop {
                crate::task::sched::block_until(None);
                if crate::sig::deliverable_now() {
                    // poll is never restarted after a signal handler, even with SA_RESTART.
                    return crate::abi::errno::EINTR;
                }
            }
        }
        if tmo > 0 && crate::task::sched::sleep_ticks_interruptible(ms_to_ticks(tmo as u64)) {
            return crate::abi::errno::EINTR;
        }
        return 0;
    }

    let sz = n * core::mem::size_of::<PollFd>();
    let pfsize = core::mem::size_of::<PollFd>();

    // Copy the request into kernel memory first.
    let mut polls: alloc::vec::Vec<PollFd> = alloc::vec::Vec::with_capacity(n);
    {
        let mem = match unsafe { user_bytes(fds, sz as u64) } {
            Some(m) => m,
            None => return crate::abi::errno::EINVAL,
        };
        for i in 0..n {
            let off = i * pfsize;
            polls.push(PollFd {
                fd: i32::from_ne_bytes([mem[off], mem[off + 1], mem[off + 2], mem[off + 3]]),
                events: u16::from_ne_bytes([mem[off + 4], mem[off + 5]]),
                revents: 0,
            });
        }
    }

    let ret = wait_on_polls(task, &mut polls, tmo);

    // Re-translate after the wait. If the buffer is gone, the caller is going away too
    let mem = match unsafe { user_bytes(fds, sz as u64) } {
        Some(m) => m,
        None => return crate::abi::errno::EFAULT,
    };
    for (i, p) in polls.iter().enumerate() {
        let off = i * pfsize + 6;
        mem[off..off + 2].copy_from_slice(&p.revents.to_ne_bytes());
    }
    ret
}

pub(crate) fn wait_on_polls(task: usize, polls: &mut alloc::vec::Vec<PollFd>, tmo: i64) -> i64 {
    wait_on_polls_until(task, polls, tmo, &|| false)
}

/// `wait_on_polls`, also returning 0 early once `stale` says the set being polled changed.
pub(crate) fn wait_on_polls_until(
    task: usize,
    polls: &mut alloc::vec::Vec<PollFd>,
    tmo: i64,
    stale: &dyn Fn() -> bool,
) -> i64 {
    let n = polls.len();
    crate::task::sched::diag_note_poll(task, n, tmo);

    let deadline: Option<u64> = if tmo > 0 {
        Some(crate::time::ticks() + ms_to_ticks(tmo as u64))
    } else {
        None
    };

    // rounds in which a node claimed ready while parking.
    let mut spins = 0u32;

    loop {
        // poll/select are never restarted after a signal handler, even with SA_RESTART.
        if crate::sig::deliverable_now() {
            return crate::abi::errno::EINTR;
        }

        // snapshot the vnodes so a fd closed mid-poll is stable per iteration.
        let mut nodes: alloc::vec::Vec<Option<(crate::vfs::VnodeRef, u32)>> =
            alloc::vec::Vec::with_capacity(n);
        for p in polls.iter() {
            if p.fd < 0 {
                nodes.push(None);
                continue;
            }
            nodes.push(crate::vfs::fdtab::get_with_access(task, p.fd as usize).ok());
        }

        // readiness: POLLNVAL for closed fds; negative fds are ignored
        let mut ready = 0usize;
        for (i, p) in polls.iter_mut().enumerate() {
            if p.fd < 0 {
                p.revents = 0;
                continue;
            }
            let rev = match &nodes[i] {
                None => driver_common::POLLNVAL,
                Some((node, access)) => {
                    let full = node.poll_events(p.events);
                    let mut r = full & p.events;
                    // EOF/error are always reported, wanted or not.
                    r |= full & (driver_common::POLLHUP | driver_common::POLLERR);
                    if *access == crate::vfs::O_WRONLY {
                        r &= !driver_common::POLLIN;
                    }
                    if *access == crate::vfs::O_RDONLY {
                        r &= !driver_common::POLLOUT;
                    }
                    r
                }
            };
            p.revents = rev;
            if rev != 0 {
                ready += 1;
            }
        }
        if ready > 0 {
            return ready as i64;
        }
        if tmo == 0 || stale() {
            return 0;
        }
        if let Some(dl) = deadline {
            if crate::time::ticks() >= dl {
                return 0;
            }
        }

        // park on every still-unready pollable.
        let mut became = false;
        for (i, slot) in nodes.iter().enumerate() {
            if polls[i].fd < 0 {
                continue;
            }
            if let Some((node, _)) = slot {
                if node.poll_park(task, polls[i].events) {
                    became = true;
                }
            }
        }
        if became {
            // a node said ready while parking: cancel the registrations and re-probe.
            for slot in &nodes {
                if let Some((node, _)) = slot {
                    node.poll_cancel(task);
                }
            }
            spins += 1;
            if spins < POLL_MAX_SPINS {
                continue;
            }
            // spin limit reached: park on the registrations and let the wake deliver.
            for (i, slot) in nodes.iter().enumerate() {
                if polls[i].fd < 0 {
                    continue;
                }
                if let Some((node, _)) = slot {
                    node.poll_park(task, polls[i].events);
                }
            }
            crate::task::sched::clear_timeout();
            crate::task::sched::block_until(deadline);
            crate::task::sched::clear_timeout();
            for slot in &nodes {
                if let Some((node, _)) = slot {
                    node.poll_cancel(task);
                }
            }
            spins = 0;
            continue;
        }
        spins = 0;

        // block until a waiter fires or the deadline passes.
        crate::task::sched::clear_timeout();
        crate::task::sched::block_until(deadline);
        crate::task::sched::clear_timeout();

        // drop the registrations; the loop re-probes from scratch.
        for slot in &nodes {
            if let Some((node, _)) = slot {
                node.poll_cancel(task);
            }
        }
    }
}

// stat / permission / credential syscalls

#[repr(C)]
struct AbiStat {
    mode: u32,
    uid: u32,
    gid: u32,
    kind: u32,
    size: u64,
}

#[repr(C)]
struct AbiStatEx {
    mode: u32,
    uid: u32,
    gid: u32,
    kind: u32,
    size: u64,
    dev: u32,
    rdev: u32,
    ino: u64,
    nlink: u64,
    atime: i64,
    atime_nsec: u32,
    mtime: i64,
    mtime_nsec: u32,
    ctime: i64,
    ctime_nsec: u32,
    blocks: u64,
    blksize: u32,
    _pad2: u32,
}

fn st_mode(node: &dyn crate::vfs::Vnode) -> u32 {
    let kind = if node.is_block() {
        0o060000
    } else {
        node.kind().s_ifmt()
    };
    node.mode() | kind
}

impl AbiStatEx {
    fn of(node: &dyn crate::vfs::Vnode) -> Self {
        let size = node.size_hint();
        let (secs, nanos) = node.mtime().unwrap_or((0, 0));
        AbiStatEx {
            mode: st_mode(node),
            uid: node.uid(),
            gid: node.gid(),
            kind: node.kind() as u32,
            size,
            dev: node.fs_dev(),
            rdev: node.rdev(),
            ino: node.inode(),
            nlink: 1,
            atime: secs,
            atime_nsec: nanos,
            mtime: secs,
            mtime_nsec: nanos,
            ctime: secs,
            ctime_nsec: nanos,
            blocks: (size + 511) / 512,
            blksize: 4096,
            _pad2: 0,
        }
    }
}

fn sys_device_mmap(fd: u64, offset: u64, len: u64, prot: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    if len == 0 {
        return errno::EINVAL;
    }
    // linux's PROT_* bits, unmodified
    const PROT_READ: u64 = 1;
    const PROT_WRITE: u64 = 2;
    const PROT_EXEC: u64 = 4;
    if prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
        return errno::EINVAL;
    }
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    // only a node that declares a physical range can be mapped this way
    let (phys, max_len) = if let Some((base_phys, base_len)) = node.mmap_phys_for(task as usize, offset) {
        let end = match offset.checked_add(len) {
            Some(e) if e <= base_len => e,
            _ => return errno::EINVAL,
        };
        let _ = end;
        let base = match base_phys.checked_add(offset) {
            Some(b) => b,
            None => return errno::EINVAL,
        };
        (base, base_len - offset)
    } else if let Some((p, l)) = node.mmap_phys_at(task as usize, offset, len) {
        (p, l)
    } else {
        return errno::ENODEV;
    };
    if len > max_len {
        return errno::EINVAL;
    }
    // map a device range as uncached and write-through.
    let mut flags = crate::memory::vmm::USER_ACCESSIBLE
        | crate::memory::vmm::NO_EXECUTE
        | crate::memory::vmm::CACHE_DISABLE
        | crate::memory::vmm::WRITE_THROUGH;
    if prot & PROT_WRITE != 0 {
        flags |= crate::memory::vmm::WRITABLE;
    }
    // `map_phys` takes a frame count; round up so the final partial frame is covered.
    let frames = (len as usize).div_ceil(crate::memory::pmm::FRAME_SIZE);

    // the framebuffer is the one device whose map is a claim on the display.
    if let Ok(fbnode) = crate::vfs::resolve("/dev/fb0") {
        if alloc::sync::Arc::ptr_eq(&node, &fbnode) {
            crate::framebuffer::fb_taker_take(task);
            // Hand the display over
            crate::console::detach();
        }
    }

    match crate::memory::user_map::map_phys(phys, frames, flags) {
        Some(va) => va as i64,
        None => errno::EPERM,
    }
}

fn sys_munmap(va: u64, size: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::unmap_anon(va as usize, size as usize) {
        Ok(_) => 0,
        Err(e) => e,
    }
}

fn sys_mprotect(va: u64, size: u64, prot: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::protect_anon(va as usize, size as usize, prot as u32) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_getrandom(buf: u64, len: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    if len == 0 {
        return 0;
    }
    // bound the request.
    const MAX_RANDOM: u64 = 1 << 20;
    if len > MAX_RANDOM {
        return errno::EINVAL;
    }
    let mem = match unsafe { user_bytes_mut(buf, len) } {
        Some(m) => m,
        None => return errno::EFAULT,
    };
    // any entropy instruction can report failure transiently
    if !crate::entropy::fill(mem) {
        return errno::ENOSYS;
    }
    len as i64
}

fn sys_fstat(fd: u64, out: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // log the layout once.
    static ONCE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if !ONCE.swap(true, core::sync::atomic::Ordering::Relaxed) {
        crate::log::kdebug!(
            "abi: AbiStatEx size={} mtime@{} blocks@{}",
            core::mem::size_of::<AbiStatEx>(),
            core::mem::offset_of!(AbiStatEx, mtime),
            core::mem::offset_of!(AbiStatEx, blocks),
        );
    }
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    // by fd, not by path: that is what fstat means.
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    let st = AbiStatEx::of(node.as_ref());
    let mem = match unsafe { user_bytes_mut(out, core::mem::size_of::<AbiStatEx>() as u64) } {
        Some(m) => m,
        None => return errno::EINVAL,
    };
    // safety: repr(C) with every gap explicit, and mem is exactly its size.
    unsafe {
        core::ptr::write_unaligned(
            mem.as_mut_ptr() as *mut AbiStatEx,
            st,
        );
    }
    0
}

fn sys_stat(path: u64, path_len: u64, out: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    stat_impl(path, path_len, out, true)
}

fn sys_lstat(path: u64, path_len: u64, out: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    stat_impl(path, path_len, out, false)
}

fn stat_impl(path: u64, path_len: u64, out: u64, follow_final: bool) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path = match user_str(path, path_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let cred = crate::cred::get(task);
    let node = match crate::vfs::resolve_with(
        &task_abs_path(&path),
        follow_final,
        Some(&cred),
    ) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    let st = AbiStat {
        mode: st_mode(node.as_ref()),
        uid: node.uid(),
        gid: node.gid(),
        kind: node.kind() as u32,
        size: node.size_hint(),
    };
    let sz = core::mem::size_of::<AbiStat>();
    if unsafe { user_bytes_mut(out, sz as u64) }.is_none() {
        return errno::EINVAL;
    }
    // safety: [out, out+sz) validated by user_bytes above.
    unsafe {
        core::ptr::copy_nonoverlapping(&st as *const AbiStat as *const u8, out as *mut u8, sz);
    }
    0
}

fn sys_symlink(
    target: u64,
    target_len: u64,
    path: u64,
    path_len: u64,
    _a5: u64,
    _a6: u64,
) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let target_str = match user_str(target, target_len) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let link_path = match user_str(path, path_len) {
        Ok(s) => s,
        Err(e) => return e,
    };
    // both arguments are counted, so an embedded NUL is a caller bug.
    if target_str.contains('\0') || link_path.contains('\0') {
        return errno::EINVAL;
    }
    if target_str.is_empty() {
        // an empty target breaks invisibly later; EINVAL now.
        return errno::EINVAL;
    }
    // ENAMETOOLONG: the one error that says what to change.
    const NAME_MAX: usize = 255;
    if link_path.split('/').any(|c| c.len() > NAME_MAX) {
        return errno::ENAMETOOLONG;
    }
    let cred = crate::cred::get(task);
    let abs = task_abs_path(&link_path);
    match crate::vfs::symlink_as(&abs, &target_str, cred.fsuid, cred.fsgid, 0o777, &cred) {
        Ok(()) => 0,
        Err(e) => e.into(),
    }
}

fn sys_readlink(path: u64, path_len: u64, buf: u64, buflen: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path_str = match user_str(path, path_len) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if path_str.contains('\0') {
        return errno::EINVAL;
    }
    let abs = task_abs_path(&path_str);
    sys_readlink_abs(task, &abs, buf, buflen)
}

/// Read the target of the symbolic link at an already-absolute path.
pub(super) fn sys_readlink_abs(task: usize, abs: &str, buf: u64, buflen: u64) -> i64 {
    let cred = crate::cred::get(task);
    // no-follow: readlink describes the link itself.
    let node = match crate::vfs::resolve_checked_nofollow(abs, &cred) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    let target = match node.symlink_target() {
        Some(t) => t,
        // not a link: EINVAL, not ENOENT -- the file is there, the request does not apply.
        None => return errno::EINVAL,
    };
    // ERANGE rather than a truncated copy.
    if (target.len() as u64) > buflen {
        return errno::ERANGE;
    }
    let dst = match unsafe { user_bytes_mut(buf, target.len() as u64) } {
        Some(b) => b,
        None => return errno::EFAULT,
    };
    // SAFETY: [buf, buf+target.len()) validated by user_bytes above.
    unsafe {
        core::ptr::copy_nonoverlapping(target.as_ptr(), dst.as_mut_ptr(), target.len());
    }
    target.len() as i64
}

fn sys_chmod(path: u64, path_len: u64, mode: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path = match user_str(path, path_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let cred = crate::cred::get(task);
    let node = match crate::vfs::resolve_checked(&task_abs_path(&path), &cred) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    chmod_node(&cred, node.as_ref(), mode as u32)
}

/// Change a resolved node's mode, enforcing chmod rules.
pub(super) fn chmod_node(
    cred: &crate::cred::Credentials,
    node: &dyn crate::vfs::Vnode,
    mode: u32,
) -> i64 {
    // only the owner (or root) may chmod.
    if cred.fsuid != node.uid() && !cred.is_privileged() {
        return errno::EPERM;
    }
    let mut m = mode & driver_common::S_PERM_MASK;
    // unprivileged chmod clears setuid/setgid.
    if !cred.is_privileged() {
        m &= !(driver_common::S_ISUID | driver_common::S_ISGID);
    }
    match node.set_mode(m) {
        Ok(()) => 0,
        Err(e) => e.into(),
    }
}

fn sys_chown(path: u64, path_len: u64, uid: u64, gid: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path = match user_str(path, path_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let uid = uid as u32;
    let gid = gid as u32;
    let cred = crate::cred::get(task);
    let node = match crate::vfs::resolve_checked(&task_abs_path(&path), &cred) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    chown_node(&cred, node.as_ref(), uid as u32, gid as u32)
}

/// Change the owner of an already-resolved node, enforcing chown rules.
pub(super) fn chown_node(
    cred: &crate::cred::Credentials,
    node: &dyn crate::vfs::Vnode,
    uid: u32,
    gid: u32,
) -> i64 {
    let uid_changed = uid != u32::MAX;
    let gid_changed = gid != u32::MAX;
    let priv_ = cred.is_privileged();
    let owner = cred.fsuid == node.uid();

    // chown of the owner needs privilege; the owner may chgrp only to a group they belong to.
    if uid_changed && !priv_ {
        return errno::EPERM;
    }
    if gid_changed && !priv_ {
        let gid_ok = owner && (cred.fsgid == gid || cred.groups.iter().any(|&g| g == gid));
        if !gid_ok {
            return errno::EPERM;
        }
    }
    let target_uid = if uid_changed { uid } else { u32::MAX };
    let target_gid = if gid_changed { gid } else { u32::MAX };
    if let Err(e) = node.set_owner(target_uid, target_gid) {
        return e.into();
    }
    // ownership change clears setuid/setgid for unprivileged callers.
    if !priv_ {
        let _ = node.set_mode(node.mode() & !(driver_common::S_ISUID | driver_common::S_ISGID));
    }
    0
}

fn sys_fchown(fd: u64, uid: u64, gid: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    let cred = crate::cred::get(task);
    chown_node(&cred, node.as_ref(), uid as u32, gid as u32)
}

fn sys_kill(pid: u64, sig: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    crate::sig::kill(pid, sig as u32)
}

fn sys_getuid(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match current_cred() {
        Ok(c) => c.uid as i64,
        Err(e) => e,
    }
}

fn sys_getgid(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match current_cred() {
        Ok(c) => c.gid as i64,
        Err(e) => e,
    }
}

fn sys_geteuid(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match current_cred() {
        Ok(c) => c.euid as i64,
        Err(e) => e,
    }
}

fn sys_getegid(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match current_cred() {
        Ok(c) => c.egid as i64,
        Err(e) => e,
    }
}

fn sys_getresuid(ruid: u64, euid: u64, suid: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let c = match current_cred() {
        Ok(c) => c,
        Err(e) => return e,
    };
    // linux takes three separate pointers, not one array
    if ruid != 0 {
        if let Err(e) = user_write_u32(ruid, c.uid) {
            return e;
        }
    }
    if euid != 0 {
        if let Err(e) = user_write_u32(euid, c.euid) {
            return e;
        }
    }
    if suid != 0 {
        if let Err(e) = user_write_u32(suid, c.suid) {
            return e;
        }
    }
    0
}

fn sys_getresgid(rgid: u64, egid: u64, sgid: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let c = match current_cred() {
        Ok(c) => c,
        Err(e) => return e,
    };
    if rgid != 0 {
        if let Err(e) = user_write_u32(rgid, c.gid) {
            return e;
        }
    }
    if egid != 0 {
        if let Err(e) = user_write_u32(egid, c.egid) {
            return e;
        }
    }
    if sgid != 0 {
        if let Err(e) = user_write_u32(sgid, c.sgid) {
            return e;
        }
    }
    0
}

fn write_u32s(out: u64, words: &[u32]) -> i64 {
    let sz = words.len() * 4;
    let mem = match unsafe { user_bytes(out, sz as u64) } {
        Some(m) => m,
        None => return errno::EINVAL,
    };
    let n = words.len().min(mem.len() / 4);
    for (i, w) in words.iter().take(n).enumerate() {
        mem[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    0
}

fn sys_getgroups(count: u64, list: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let c = match current_cred() {
        Ok(c) => c,
        Err(e) => return e,
    };
    let n = c.groups.len() as i64;
    if count == 0 || list == 0 {
        return n;
    }
    let take = (count.min(c.groups.len() as u64)) as usize;
    let _ = write_u32s(list, &c.groups[..take]);
    n
}

fn sys_setgroups(count: u64, list: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    const MAX_GROUPS: usize = 64;
    let count = count.min(MAX_GROUPS as u64) as usize;
    let sz = count * 4;
    let mem = match unsafe { user_bytes(list, sz as u64) } {
        Some(m) => m,
        None => return errno::EINVAL,
    };
    let mut groups = alloc::vec::Vec::with_capacity(count);
    for i in 0..count {
        groups.push(u32::from_le_bytes([
            mem[i * 4],
            mem[i * 4 + 1],
            mem[i * 4 + 2],
            mem[i * 4 + 3],
        ]));
    }
    match crate::cred::update(task, |c| c.setgroups(groups)) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_setuid(uid: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    match crate::cred::update(task, |c| c.setuid(uid as u32)) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_setgid(gid: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    match crate::cred::update(task, |c| c.setgid(gid as u32)) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_seteuid(euid: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    match crate::cred::update(task, |c| c.seteuid(euid as u32)) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_setegid(egid: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    match crate::cred::update(task, |c| c.setegid(egid as u32)) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_setreuid(ruid: u64, euid: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    match crate::cred::update(task, |c| c.setreuid(ruid as u32, euid as u32)) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_setregid(rgid: u64, egid: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    match crate::cred::update(task, |c| c.setregid(rgid as u32, egid as u32)) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_setresuid(ruid: u64, euid: u64, suid: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    match crate::cred::update(task, |c| c.setresuid(ruid as u32, euid as u32, suid as u32)) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_setresgid(rgid: u64, egid: u64, sgid: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    match crate::cred::update(task, |c| c.setresgid(rgid as u32, egid as u32, sgid as u32)) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_setfsuid(fsuid: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mut old = 0u32;
    let _ = crate::cred::update(task, |c| {
        old = c.setfsuid(fsuid as u32);
        Ok(())
    });
    old as i64
}

fn sys_setfsgid(fsgid: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mut old = 0u32;
    let _ = crate::cred::update(task, |c| {
        old = c.setfsgid(fsgid as u32);
        Ok(())
    });
    old as i64
}

fn sys_umask(mask: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    crate::cred::set_umask(task, mask as u32) as i64
}

// signal syscalls

/// Safety: ptr must be a user buffer; validated inside, read unaligned.
unsafe fn read_sigaction(ptr: u64, out: &mut crate::sig::SigAction) -> bool {
    let sz = core::mem::size_of::<crate::sig::SigAction>() as u64;
    match unsafe { user_bytes(ptr, sz) } {
        Some(buf) => {
            // safety: buffer validated; out is kernel stack.
            unsafe {
                *out = (buf.as_ptr() as *const crate::sig::SigAction).read_unaligned();
            }
            true
        }
        None => false,
    }
}

/// Safety: ptr must be a user buffer; validated inside, written unaligned.
unsafe fn write_sigaction(ptr: u64, a: &crate::sig::SigAction) -> bool {
    let sz = core::mem::size_of::<crate::sig::SigAction>() as u64;
    match unsafe { user_bytes_mut(ptr, sz) } {
        Some(buf) => {
            // safety: buffer validated; a is kernel-owned.
            unsafe {
                (buf.as_mut_ptr() as *mut crate::sig::SigAction).write_unaligned(*a);
            }
            true
        }
        None => false,
    }
}

/// Safety: ptr must be a user buffer; validated inside.
unsafe fn read_u64(ptr: u64, out: &mut u64) -> bool {
    match unsafe { user_bytes(ptr, 8) } {
        Some(buf) => {
            let bytes = unsafe { core::slice::from_raw_parts(buf.as_ptr(), 8) };
            *out = u64::from_le_bytes(bytes.try_into().unwrap());
            true
        }
        None => false,
    }
}

/// Safety: ptr must be a user buffer; validated inside.
unsafe fn write_u64(ptr: u64, v: u64) -> bool {
    match unsafe { user_bytes(ptr, 8) } {
        Some(buf) => {
            buf[..8].copy_from_slice(&v.to_le_bytes());
            true
        }
        None => false,
    }
}

fn sys_nanosleep(ms: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // 100 Hz tick = 10 ms.
    let ticks = ms.saturating_add(9) / 10;
    if crate::task::sched::sleep_ticks_interruptible(ticks) {
        errno::EINTR // never restarted (posix)
    } else {
        0
    }
}

fn sys_get_pid(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // getpid(2) returns the thread-group id: every thread of a process must see the same pid
    match crate::task::sched::current_task_id() {
        Some(t) => crate::task::sched::tgid_of(t.0) as i64,
        None => errno::EPERM,
    }
}

fn sys_get_tid(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // gettid(2) is the kernel task id, distinct from the group id.
    match crate::task::sched::current_task_id() {
        Some(t) => t.0 as i64,
        None => errno::EPERM,
    }
}

fn sys_sigaction(sig: u64, act: u64, oldact: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    if sig == 0 || sig > crate::sig::SIG_MAX as u64 {
        // Linux accepts signals 1..=64, including the real-time range.
        return errno::EINVAL;
    }
    let mut a = crate::sig::SigAction {
        sa_handler: 0,
        sa_flags: 0,
        sa_restorer: 0,
        sa_mask: 0,
    };
    let have_act = act != 0 && unsafe { read_sigaction(act, &mut a) };
    if act != 0 && !have_act {
        return errno::EINVAL;
    }
    let mut old = crate::sig::SigAction {
        sa_handler: 0,
        sa_flags: 0,
        sa_restorer: 0,
        sa_mask: 0,
    };
    let r = crate::sig::sigaction(
        task,
        sig as u32,
        if have_act { Some(&a) } else { None },
        if oldact != 0 { Some(&mut old) } else { None },
    );
    if r < 0 {
        return r;
    }
    if oldact != 0 && !unsafe { write_sigaction(oldact, &old) } {
        return errno::EINVAL;
    }
    0
}

fn sys_sigprocmask(how: u64, set: u64, oldset: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mut new = 0u64;
    let have_set = set != 0 && unsafe { read_u64(set, &mut new) };
    if set != 0 && !have_set {
        return errno::EINVAL;
    }
    let mut old = 0u64;
    let r = crate::sig::sigprocmask(
        task,
        how,
        if have_set { Some(new) } else { None },
        if oldset != 0 { Some(&mut old) } else { None },
    );
    if r < 0 {
        return r;
    }
    if oldset != 0 && !unsafe { write_u64(oldset, old) } {
        return errno::EINVAL;
    }
    0
}

fn sys_sigpending(set: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    if set == 0 {
        return errno::EINVAL;
    }
    if !unsafe { write_u64(set, crate::sig::sigpending(task)) } {
        return errno::EINVAL;
    }
    0
}

fn sys_sigsuspend(mask: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    crate::sig::sigsuspend(mask)
}

fn sys_sigaltstack(ss: u64, old_ss: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let sz = core::mem::size_of::<crate::sig::AltStack>() as u64;
    let mut a = crate::sig::AltStack {
        ss_base: 0,
        ss_size: 0,
        ss_flags: 0,
    };
    let have_ss = ss != 0
        && match unsafe { user_bytes(ss, sz) } {
            Some(buf) => {
                unsafe {
                    a = (buf.as_ptr() as *const crate::sig::AltStack).read_unaligned();
                }
                true
            }
            None => false,
        };
    if ss != 0 && !have_ss {
        return errno::EINVAL;
    }
    let mut old = crate::sig::AltStack {
        ss_base: 0,
        ss_size: 0,
        ss_flags: 0,
    };
    let r = crate::sig::sigaltstack(
        task,
        if have_ss { Some(&a) } else { None },
        if old_ss != 0 { Some(&mut old) } else { None },
    );
    if r < 0 {
        return r;
    }
    if old_ss != 0 {
        match unsafe { user_bytes_mut(old_ss, sz) } {
            Some(buf) => {
                unsafe {
                    (buf.as_mut_ptr() as *mut crate::sig::AltStack).write_unaligned(old);
                }
            }
            None => return errno::EINVAL,
        }
    }
    0
}

fn sys_sigreturn(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    crate::sig::sigreturn()
}

// ipc / process syscalls (the microkernel surface)

fn read_msg_frame(ptr: u64) -> Result<Box<MsgFrame>, i64> {
    let sz = core::mem::size_of::<MsgFrame>();
    if validate_range(ptr as usize, sz) < sz {
        return Err(errno::EINVAL);
    }
    let m = Box::new(MsgFrame::new());
    // safety: [ptr, ptr+sz) validated above; m is kernel-owned.
    unsafe {
        core::ptr::copy_nonoverlapping(ptr as *const u8, (&*m as *const MsgFrame) as *mut u8, sz);
    }
    Ok(m)
}

fn write_msg_frame(ptr: u64, f: &MsgFrame) -> Result<(), i64> {
    let sz = core::mem::size_of::<MsgFrame>();
    if !crate::memory::user_map::ensure_user_write(ptr as usize, sz) {
        return Err(errno::EINVAL);
    }
    // safety: the range is validated above.
    unsafe {
        core::ptr::copy_nonoverlapping(f as *const MsgFrame as *const u8, ptr as *mut u8, sz);
    }
    Ok(())
}

fn frame_to_message(frame: &MsgFrame, kind: crate::ipc::MsgKind, from: u64, to: u64) -> crate::ipc::Message {
    crate::ipc::Message {
        kind,
        from,
        to,
        call_id: frame.call_id,
        tag: frame.tag,
        args: frame.args,
        data: frame.payload().to_vec(),
    }
}

fn message_to_frame(m: &crate::ipc::Message) -> MsgFrame {
    let mut f = MsgFrame::new();
    f.tag = m.tag;
    f.from = m.from as u32;
    f.call_id = m.call_id;
    f.args = m.args;
    f.kind = m.kind as u32;
    let n = m.data.len().min(crate::ipc::MAX_MSG_DATA);
    f.data_len = n as u32;
    f.data[..n].copy_from_slice(&m.data[..n]);
    f
}

fn sys_ipc_send(dst: u64, frame: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let ep = match crate::task::sched::current_endpoint() {
        Some(e) => e,
        None => return errno::EPERM,
    };
    let f = match read_msg_frame(frame) {
        Ok(f) => f,
        Err(e) => return e,
    };
    let msg = frame_to_message(&f, crate::ipc::MsgKind::Notify, ep, dst);
    match crate::ipc::send(dst, msg) {
        Ok(()) => 0,
        Err(e) => e.to_abi(),
    }
}

fn sys_ipc_reply(dst: u64, call_id: u64, frame: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let ep = match crate::task::sched::current_endpoint() {
        Some(e) => e,
        None => return errno::EPERM,
    };
    let f = match read_msg_frame(frame) {
        Ok(f) => f,
        Err(e) => return e,
    };
    let mut msg = frame_to_message(&f, crate::ipc::MsgKind::Reply, ep, dst);
    msg.call_id = call_id;
    match crate::ipc::send(dst, msg) {
        Ok(()) => 0,
        Err(e) => e.to_abi(),
    }
}

fn sys_ipc_recv(frame: u64, nonblock: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let ep = match crate::task::sched::current_endpoint() {
        Some(e) => e,
        None => return errno::EPERM,
    };
    // nonblocking, when asked: take it or say EAGAIN.
    if nonblock != 0 {
        return match crate::ipc::try_recv(ep) {
            Some(msg) => {
                let f = message_to_frame(&msg);
                match write_msg_frame(frame, &f) {
                    Ok(()) => 0,
                    Err(e) => e,
                }
            }
            None => errno::EAGAIN,
        };
    }
    // block until a message arrives on this endpoint.
    loop {
        match crate::ipc::recv_wait(ep) {
            crate::ipc::RecvWait::Message(msg) => {
                let f = message_to_frame(&msg);
                return match write_msg_frame(frame, &f) {
                    Ok(()) => 0,
                    Err(e) => e,
                };
            }
            crate::ipc::RecvWait::Interrupted => {
                if crate::sig::should_restart() {
                    crate::sig::defer_pending();
                    continue;
                }
                return errno::EINTR;
            }
            crate::ipc::RecvWait::Gone => return errno::ENOENT,
        }
    }
}

fn sys_ipc_call(dst: u64, frame: u64, reply: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let ep = match crate::task::sched::current_endpoint() {
        Some(e) => e,
        None => return errno::EPERM,
    };
    let f = match read_msg_frame(frame) {
        Ok(f) => f,
        Err(e) => return e,
    };
    let call_id = crate::ipc::gen_call_id();
    {
        let mut msg = frame_to_message(&f, crate::ipc::MsgKind::Call, ep, dst);
        msg.call_id = call_id;
        if let Err(e) = crate::ipc::send(dst, msg) {
            return e.to_abi();
        }
    }
    // wait for the matching reply; requeue anything else woken with us.
    loop {
        match crate::ipc::recv_wait(ep) {
            crate::ipc::RecvWait::Message(msg) => {
                if msg.kind == crate::ipc::MsgKind::Reply && msg.call_id == call_id && msg.from == dst
                {
                    let f = message_to_frame(&msg);
                    return match write_msg_frame(reply, &f) {
                        Ok(()) => 0,
                        Err(e) => e,
                    };
                }
                crate::ipc::requeue(msg);
            }
            crate::ipc::RecvWait::Interrupted => {
                if crate::sig::should_restart() {
                    crate::sig::defer_pending();
                    continue;
                }
                return errno::EINTR;
            }
            crate::ipc::RecvWait::Gone => return errno::ENOENT,
        }
    }
}

fn sys_get_epid(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::task::sched::current_endpoint() {
        Some(e) => e as i64,
        None => errno::EPERM,
    }
}

fn sys_proc_exit(code: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // with the name and the id.
    crate::log::kinfo!(
        "proc: {} pid {} exiting (status {})",
        crate::task::sched::current_name(),
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        code as i32
    );
    // wait(2) stores a normal exit as (code & 0xff) << 8
    crate::task::sched::exit_group(((code as i32) & 0xff) << 8)
}

/// Linux `exit(2)`: terminate the calling thread.
fn sys_exit_thread(code: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    crate::task::sched::exit_current(((code as i32) & 0xff) << 8)
}

/// Linux `exit_group(2)`: terminate every thread of the calling process.
fn sys_exit_group(code: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // only failures are worth a line in the normal log.
    if code as i32 != 0 {
        crate::log::kinfo!(
            "proc: {} pid {} exit_group (status {})",
            crate::task::sched::current_name(),
            crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
            code as i32
        );
    }
    crate::task::sched::exit_group(((code as i32) & 0xff) << 8)
}

fn sys_fork(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::task::sched::fork_current() {
        Ok(pid) => pid.0 as i64,
        Err(e) => e,
    }
}

fn sys_clone(
    flags: u64,
    child_stack: u64,
    ptid: u64,
    ctid: u64,
    tls: u64,
    _a6: u64,
) -> i64 {
    // linux's CLONE_* bits. The sharing bits this kernel does not model are accepted because
    const CLONE_VM: u64 = 0x0000_0100;
    const CLONE_FS: u64 = 0x0000_0200;
    const CLONE_FILES: u64 = 0x0000_0400;
    const CLONE_SIGHAND: u64 = 0x0000_0800;
    const CLONE_VFORK: u64 = 0x0000_4000;
    const CLONE_THREAD: u64 = 0x0001_0000;
    const CLONE_SYSVSEM: u64 = 0x0004_0000;
    const CLONE_SETTLS: u64 = 0x0008_0000;
    const CLONE_PARENT_SETTID: u64 = 0x0010_0000;
    const CLONE_CHILD_CLEARTID: u64 = 0x0020_0000;
    const CLONE_DETACHED: u64 = 0x0040_0000;
    const CLONE_CHILD_SETTID: u64 = 0x0100_0000;

    let known = CLONE_VM
        | CLONE_FS
        | CLONE_FILES
        | CLONE_SIGHAND
        | CLONE_VFORK
        | CLONE_THREAD
        | CLONE_SYSVSEM
        | CLONE_SETTLS
        | CLONE_PARENT_SETTID
        | CLONE_CHILD_CLEARTID
        | CLONE_DETACHED
        | CLONE_CHILD_SETTID
        // low byte is the exit signal, not a CLONE_* flag
        | 0xff;
    if flags & !known != 0 {
        // logged, not refused: the caller wants to know which flag.
        crate::log::kwarn!("clone: refused unsupported flags {:#x}", flags & !known);
        return errno::EINVAL;
    }

    let tid = match crate::task::sched::clone_current(
        child_stack as usize,
        tls as usize,
        flags & CLONE_VM != 0,
        flags & CLONE_FILES != 0,
        flags & CLONE_THREAD != 0,
        if flags & CLONE_CHILD_CLEARTID != 0 {
            Some(ctid as usize)
        } else {
            None
        },
    ) {
        Ok(tid) => tid,
        Err(e) => return e,
    };
    crate::log::kinfo!(
        "clone: thread {} created by {} (\"{}\")",
        tid.0,
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        crate::task::sched::current_name()
    );

    if flags & CLONE_PARENT_SETTID != 0 {
        if let Some(bytes) = unsafe { user_bytes(ptid, 4) } {
            bytes.copy_from_slice(&(tid.0 as u32).to_le_bytes());
        }
    }
    if flags & CLONE_CHILD_SETTID != 0 {
        if let Some(bytes) = unsafe { user_bytes(ctid, 4) } {
            bytes.copy_from_slice(&(tid.0 as u32).to_le_bytes());
        }
    }
    tid.0 as i64
}

/// Convert a futex `timespec` argument into a monotonic deadline in timer ticks.
fn futex_deadline(timeout: u64, absolute: bool, realtime: bool) -> Result<Option<u64>, i64> {
    if timeout == 0 {
        return Ok(None);
    }
    let Some(bytes) = (unsafe { user_bytes(timeout, 16) }) else {
        return Err(errno::EFAULT);
    };
    let sec = i64::from_le_bytes(bytes[0..8].try_into().unwrap());
    let nsec = i64::from_le_bytes(bytes[8..16].try_into().unwrap());
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return Err(errno::EINVAL);
    }
    let ns = sec as i128 * 1_000_000_000 + nsec as i128;
    let mono_now = crate::time::ticks() as i128 * (1_000_000_000 / crate::time::TIMER_HZ as i128);
    let target = if !absolute {
        mono_now + ns
    } else if realtime {
        // Translate the absolute realtime value onto the monotonic clock.
        let rt_now = crate::rtc::epoch_millis() as i128 * 1_000_000;
        ns - (rt_now - mono_now)
    } else {
        ns
    };
    if target <= mono_now {
        return Ok(Some(0));
    }
    let ticks = ((target as u128) * crate::time::TIMER_HZ as u128 + 999_999_999) / 1_000_000_000;
    Ok(Some(ticks as u64))
}

// A PI futex word holds the owner's tid, plus these flag bits.
const FUTEX_WAITERS: u32 = 0x8000_0000;
const FUTEX_OWNER_DIED: u32 = 0x4000_0000;
const FUTEX_TID_MASK: u32 = 0x3fff_ffff;

/// The futex word at `phys`, shared with user code on other cpus.
fn futex_atomic(phys: u64) -> &'static core::sync::atomic::AtomicU32 {
    // SAFETY: the caller checked alignment and that the page is mapped and writable.
    unsafe {
        &*(crate::memory::phys_to_virt(phys as usize) as *const core::sync::atomic::AtomicU32)
    }
}

fn futex_tid() -> u32 {
    crate::task::sched::current_task_id().map(|t| t.0 as u32).unwrap_or(0) & FUTEX_TID_MASK
}

/// Acquire a PI futex, sleeping while another thread owns it. No priority boosting yet.
fn futex_lock_pi(phys: u64, deadline: Option<u64>) -> i64 {
    use core::sync::atomic::Ordering::SeqCst;
    let word = futex_atomic(phys);
    let tid = futex_tid();
    // Once we have slept, others may be asleep too: keep WAITERS set so that our
    // unlock comes back to the kernel and wakes them.
    let mut contended = 0u32;
    loop {
        let value = word.load(SeqCst);
        if value & FUTEX_TID_MASK == tid {
            return errno::EDEADLK;
        }
        if value & FUTEX_TID_MASK == 0 {
            let owned = tid | contended | (value & (FUTEX_WAITERS | FUTEX_OWNER_DIED));
            if word.compare_exchange(value, owned, SeqCst, SeqCst).is_ok() {
                return 0;
            }
            continue;
        }
        if deadline.is_some_and(|at| at == 0 || crate::time::ticks() >= at) {
            return errno::ETIMEDOUT;
        }
        if crate::sig::deliverable_now() {
            return errno::EINTR;
        }
        let waiting = value | FUTEX_WAITERS;
        if value != waiting && word.compare_exchange(value, waiting, SeqCst, SeqCst).is_err() {
            continue;
        }
        contended = FUTEX_WAITERS;
        // the loop re-reads the word whatever the reason for waking.
        let _ = crate::task::sched::futex_wait(phys, waiting, deadline, !0);
    }
}

fn futex_trylock_pi(phys: u64) -> i64 {
    use core::sync::atomic::Ordering::SeqCst;
    let word = futex_atomic(phys);
    let tid = futex_tid();
    let value = word.load(SeqCst);
    if value & FUTEX_TID_MASK == tid {
        return errno::EDEADLK;
    }
    if value & FUTEX_TID_MASK != 0
        || word.compare_exchange(value, value | tid, SeqCst, SeqCst).is_err()
    {
        return errno::EAGAIN;
    }
    0
}

fn futex_unlock_pi(phys: u64) -> i64 {
    use core::sync::atomic::Ordering::SeqCst;
    let word = futex_atomic(phys);
    if word.load(SeqCst) & FUTEX_TID_MASK != futex_tid() {
        return errno::EPERM;
    }
    word.store(0, SeqCst);
    crate::task::sched::futex_wake(phys, 1, !0);
    0
}

fn sys_futex(
    uaddr: u64,
    op: u64,
    val: u64,
    timeout: u64,
    uaddr2: u64,
    val3: u64,
) -> i64 {
    const FUTEX_WAIT: u64 = 0;
    const FUTEX_WAKE: u64 = 1;
    const FUTEX_REQUEUE: u64 = 3;
    const FUTEX_CMP_REQUEUE: u64 = 4;
    const FUTEX_WAKE_OP: u64 = 5;
    const FUTEX_LOCK_PI: u64 = 6;
    const FUTEX_UNLOCK_PI: u64 = 7;
    const FUTEX_TRYLOCK_PI: u64 = 8;
    const FUTEX_LOCK_PI2: u64 = 13;
    const FUTEX_WAIT_BITSET: u64 = 9;
    const FUTEX_WAKE_BITSET: u64 = 10;
    const FUTEX_PRIVATE_FLAG: u64 = 128;
    const FUTEX_CLOCK_REALTIME: u64 = 256;

    // Commands occupy the low seven bits; the private/realtime flags sit above them.
    let base_op = op & 0x7f;

    // A futex word is a naturally aligned u32
    if uaddr & 3 != 0 {
        return errno::EINVAL;
    }

    // both directions need the futex word mapped. PI operations also store to it, so
    // break copy-on-write before the physical address is taken.
    let writes_word = matches!(
        base_op,
        FUTEX_LOCK_PI | FUTEX_UNLOCK_PI | FUTEX_TRYLOCK_PI | FUTEX_LOCK_PI2
    );
    let word = if writes_word {
        unsafe { user_bytes_mut(uaddr, 4) }
    } else {
        unsafe { user_bytes(uaddr, 4) }
    };
    if word.is_none() {
        return errno::EFAULT;
    }
    let Some(phys) = crate::memory::vmm::AddressSpace::current_user_aspace_phys(uaddr as usize)
    else {
        return errno::EFAULT;
    };

    match base_op {
        FUTEX_WAIT | FUTEX_WAIT_BITSET => {
            let deadline = match futex_deadline(
                timeout,
                base_op == FUTEX_WAIT_BITSET,
                op & FUTEX_CLOCK_REALTIME != 0,
            ) {
                Ok(deadline) => deadline,
                Err(error) => return error,
            };
            let bitset = if base_op == FUTEX_WAIT_BITSET {
                if val3 as u32 == 0 {
                    return errno::EINVAL;
                }
                val3 as u32
            } else {
                !0
            };
            if deadline == Some(0) {
                // Already expired: the value check still takes precedence over the timeout
                let current = unsafe {
                    (crate::memory::phys_to_virt(phys as usize) as *const u32).read_volatile()
                };
                return if current != val as u32 {
                    errno::EAGAIN
                } else {
                    errno::ETIMEDOUT
                };
            }
            // The word is 32 bits but `val` arrives sign-extended in a register
            match crate::task::sched::futex_wait(phys as u64, val as u32, deadline, bitset) {
                crate::task::sched::FutexWait::ValueChanged => errno::EAGAIN,
                crate::task::sched::FutexWait::TimedOut => errno::ETIMEDOUT,
                crate::task::sched::FutexWait::Woken => 0,
            }
        }
        FUTEX_WAKE | FUTEX_WAKE_BITSET => {
            let bitset = if base_op == FUTEX_WAKE_BITSET {
                if val3 as u32 == 0 {
                    return errno::EINVAL;
                }
                val3 as u32
            } else {
                !0
            };
            let n = crate::task::sched::futex_wake(phys as u64, val as i64, bitset);
            // linux returns the count woken; 0 or 1 here.
            n as i64
        }
        FUTEX_REQUEUE | FUTEX_CMP_REQUEUE => {
            if uaddr2 & 3 != 0 || unsafe { user_bytes(uaddr2, 4) }.is_none() {
                return errno::EINVAL;
            }
            let Some(dst) =
                crate::memory::vmm::AddressSpace::current_user_aspace_phys(uaddr2 as usize)
            else {
                return errno::EFAULT;
            };
            let expected = (base_op == FUTEX_CMP_REQUEUE).then_some(val3 as u32);
            match crate::task::sched::futex_requeue(
                phys as u64,
                dst as u64,
                val as i64,
                timeout as i64,
                expected,
            ) {
                Some(n) => n as i64,
                None => errno::EAGAIN,
            }
        }
        FUTEX_WAKE_OP => {
            if uaddr2 & 3 != 0 || unsafe { user_bytes_mut(uaddr2, 4) }.is_none() {
                return errno::EINVAL;
            }
            let Some(dst) =
                crate::memory::vmm::AddressSpace::current_user_aspace_phys(uaddr2 as usize)
            else {
                return errno::EFAULT;
            };
            // FUTEX_WAKE_OP evaluates an atomic operation on uaddr2 and wakes waiters on both words
            let encoded = val3 as u32;
            let op = (encoded >> 28) & 0xf;
            let cmp = (encoded >> 24) & 0xf;
            let oparg = (encoded >> 12) & 0xfff;
            let cmparg = encoded & 0xfff;
            let word = crate::memory::phys_to_virt(dst) as *mut u32;
            let old = unsafe { word.read_volatile() };
            let new = match op {
                0 => oparg,                    // FUTEX_OP_SET
                1 => old.wrapping_add(oparg),  // FUTEX_OP_ADD
                2 => old | oparg,              // FUTEX_OP_OR
                3 => old & !oparg,             // FUTEX_OP_ANDN
                4 => old ^ oparg,              // FUTEX_OP_XOR
                _ => return errno::EINVAL,
            };
            let take = match cmp {
                0 => old == cmparg, // CMP_EQ
                1 => old != cmparg, // CMP_NE
                2 => old < cmparg,  // CMP_LT
                3 => old <= cmparg, // CMP_LE
                4 => old > cmparg,  // CMP_GT
                5 => old >= cmparg, // CMP_GE
                _ => return errno::EINVAL,
            };
            if take {
                // SAFETY: aligned, mapped, user-owned word.
                unsafe { word.write_volatile(new) };
            }
            let first = crate::task::sched::futex_wake(phys as u64, val as i64, !0);
            let second = crate::task::sched::futex_wake(dst as u64, timeout as i64, !0);
            (first + second) as i64
        }
        FUTEX_LOCK_PI | FUTEX_LOCK_PI2 => {
            // LOCK_PI always takes an absolute CLOCK_REALTIME deadline; LOCK_PI2 picks
            // the clock from the flag.
            let realtime = base_op == FUTEX_LOCK_PI || op & FUTEX_CLOCK_REALTIME != 0;
            match futex_deadline(timeout, true, realtime) {
                Ok(deadline) => futex_lock_pi(phys as u64, deadline),
                Err(error) => error,
            }
        }
        FUTEX_TRYLOCK_PI => futex_trylock_pi(phys as u64),
        FUTEX_UNLOCK_PI => futex_unlock_pi(phys as u64),
        _ => {
            crate::log::kwarn!("futex: operation {base_op:#x} is not implemented");
            errno::ENOSYS
        }
    }
}

fn sys_execve(path: u64, path_len: u64, argv: u64, envp: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path_str = match user_str(path, path_len) {
        Ok(p) => p,
        Err(e) => {
            crate::log::kdebug!("EXECD bg: path unreadable ({:?})", e);
            return e;
        }
    };
    if path_str.contains('\0') {
        crate::log::kdebug!("EXECD bg: NUL in path");
        return errno::EINVAL;
    }
    let args = unsafe { read_argv(argv) };
    // an empty argv is not "no arguments"; argc can never be zero.
    let args = if args.is_empty() {
        alloc::vec![task_abs_path(&path_str)]
    } else {
        args
    };

    // the caller's envp; fall back to the recorded env.
    let env = if envp == 0 {
        crate::task::sched::task_env(task)
    } else {
        unsafe { read_argv(envp) }
    };
    let env = if env.is_empty() {
        crate::task::sched::task_env(task)
    } else {
        env
    };

    let cred = crate::cred::get(task);
    let (node, mut exe_path) = match crate::vfs::resolve_checked_path(&task_abs_path(&path_str), &cred) {
        Ok(n) => n,
        Err(e) => {
            crate::log::kdebug!("EXECD bg: {}: resolve {:?}", path_str, e);
            return e.into();
        }
    };
    // a directory resolves but cannot be run.
    if node.kind() == crate::vfs::NodeKind::Dir {
        crate::log::kdebug!("EXECD bg: {} is a directory", path_str);
        return errno::EACCES;
    }

    // read the file, then load from memory.
    let size = node.size_hint() as usize;
    if size == 0 {
        crate::log::kdebug!("EXECD bg: {} is empty", path_str);
        return errno::ENOEXEC;
    }
    let mut image = alloc::vec![0u8; size];
    let mut filled = 0usize;
    while filled < size {
        match node.read_at(filled as u64, &mut image[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) => return e.into(),
        }
    }
    image.truncate(filled);
    if image.is_empty() {
        return errno::ENOEXEC;
    }

    let mut exec_name = path_str.clone();
    let mut exec_args = args;
    let mut setid = Some((node.uid(), node.gid(), node.mode()));
    for _ in 0..4 {
        if !image.starts_with(b"#!") {
            break;
        }
        // setuid/setgid scripts are ignored, as on Linux.
        setid = None;
        let line_end = image.iter().position(|byte| *byte == b'\n').unwrap_or(image.len());
        if line_end > 127 {
            return errno::ENOEXEC;
        }
        let line = match core::str::from_utf8(&image[2..line_end]) {
            Ok(line) => line.trim(),
            Err(_) => return errno::ENOEXEC,
        };
        let separator = line.find(char::is_whitespace).unwrap_or(line.len());
        let interpreter = &line[..separator];
        if interpreter.is_empty() || !interpreter.starts_with('/') {
            return errno::ENOEXEC;
        }
        let optional_arg = line[separator..].trim();

        let (interpreter_node, interpreter_path) =
            match crate::vfs::resolve_checked_path(&task_abs_path(interpreter), &cred) {
                Ok(node) => node,
                Err(error) => return error.into(),
            };
        if interpreter_node.kind() == crate::vfs::NodeKind::Dir {
            return errno::EACCES;
        }
        let interpreter_size = interpreter_node.size_hint() as usize;
        if interpreter_size == 0 {
            return errno::ENOEXEC;
        }
        let mut interpreter_image = alloc::vec![0u8; interpreter_size];
        let mut interpreter_filled = 0usize;
        while interpreter_filled < interpreter_size {
            match interpreter_node
                .read_at(interpreter_filled as u64, &mut interpreter_image[interpreter_filled..])
            {
                Ok(0) => break,
                Ok(count) => interpreter_filled += count,
                Err(error) => return error.into(),
            }
        }
        interpreter_image.truncate(interpreter_filled);
        if interpreter_image.is_empty() {
            return errno::ENOEXEC;
        }

        let interpreted_path = exec_name;
        let mut interpreter_args = alloc::vec![String::from(interpreter)];
        if !optional_arg.is_empty() {
            interpreter_args.push(String::from(optional_arg));
        }
        interpreter_args.push(interpreted_path);
        interpreter_args.extend(exec_args.into_iter().skip(1));
        exec_args = interpreter_args;
        exec_name = String::from(interpreter);
        exe_path = interpreter_path;
        image = interpreter_image;
    }

    crate::log::kdebug!("execve: {} -> {} bytes", path_str, image.len());

    match crate::task::sched::exec_path_with_env(image, exec_args, &exec_name, &exe_path, env, setid) {
        // exec_path only returns on failure.
        Err(e) => e,
        Ok(()) => errno::ENOENT,
    }
}

fn sys_waitpid(pid: u64, status_ptr: u64, flags: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    const WNOHANG: u64 = 1;
    // Validate the status buffer before reaping
    if status_ptr != 0 && unsafe { user_bytes(status_ptr, 4) }.is_none() {
        return errno::EFAULT;
    }
    loop {
        // a deliverable signal interrupts (or restarts) the wait.
        if crate::sig::deliverable_now() {
            if crate::sig::should_restart() {
                crate::sig::defer_pending();
            } else {
                return errno::EINTR;
            }
        }
        let no_hang = flags & WNOHANG != 0;
        match crate::task::sched::waitpid(pid as usize, no_hang) {
            crate::task::sched::WaitResult::Reaped(child, status) => {
                if status_ptr != 0 {
                    let bytes = match unsafe { user_bytes(status_ptr, 4) } {
                        Some(b) => b,
                        None => return errno::EFAULT,
                    };
                    bytes.copy_from_slice(&status.to_le_bytes());
                }
                // the reaped pid rides in the return register.
                return child.0 as i64;
            }
            // WNOHANG: report "child still running" without parking.
            crate::task::sched::WaitResult::StillRunning => return 0,
            // blocked, then the child died: retry to reap.
            crate::task::sched::WaitResult::Wait => continue,
            crate::task::sched::WaitResult::Err(e) => return e,
        }
    }
}

fn sys_get_args(buf: u64, cap: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    match copy_args_out(task, buf, cap) {
        Ok(n) => n,
        Err(e) => e,
    }
}

fn sys_get_env(buf: u64, cap: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    // a process spawned before the environment existed (or one that inherited none) gets
    let env = crate::task::sched::task_env(task);
    let env = if env.is_empty() {
        crate::user::default_env(&crate::task::sched::task_cwd(task))
    } else {
        env
    };
    match copy_strvec_out(&env, buf, cap) {
        Ok(n) => n,
        Err(e) => e,
    }
}

fn sys_setpgid(pid: u64, pgid: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    // pid == 0 means the caller itself, per posix.
    let target = if pid == 0 { task } else { pid as usize };
    // pgid == 0 means "use the target's pid", i.e. make it a leader.
    let want = if pgid == 0 {
        target as u32
    } else {
        pgid as u32
    };
    if crate::task::sched::setpgid(target, want) {
        0
    } else {
        errno::EPERM
    }
}

fn sys_getpgrp(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    if current_task().is_err() {
        return errno::EPERM;
    }
    crate::task::sched::current_pgid() as i64
}

fn sys_getpgid(pid: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let target = if pid == 0 { task } else { pid as usize };
    let pgid = crate::task::sched::task_groups(target).pgid;
    if pgid == 0 {
        errno::ESRCH
    } else {
        pgid as i64
    }
}

fn sys_setsid(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::task::sched::setsid() {
        Ok(sid) => sid as i64,
        Err(e) => e,
    }
}

fn sys_getsid(pid: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let target = if pid == 0 { task } else { pid as usize };
    let sid = crate::task::sched::task_groups(target).sid;
    if sid == 0 {
        errno::ESRCH
    } else {
        sid as i64
    }
}

fn sys_set_fs_base(base: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // IA32_FS_BASE. a zero base is legal ("no TCB"), not rejected.
    if !crate::task::sched::set_current_fs_base(base as usize) {
        return errno::EPERM;
    }
    unsafe {
        core::arch::asm!("wrmsr", in("ecx") 0xc000_0100u32, in("eax") base as u32, in("edx") (base >> 32) as u32, options(nostack, preserves_flags));
    }
    0
}

fn sys_chdir(path: u64, path_len: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path = match user_str(path, path_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let cred = crate::cred::get(task);
    let abs = task_abs_path(&path);
    let node = match crate::vfs::resolve_checked(&abs, &cred) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if node.kind() != crate::vfs::NodeKind::Dir {
        return errno::ENOTDIR;
    }
    // store the normalized absolute form (collapses `.`/`..`).
    crate::task::sched::set_current_cwd(crate::vfs::normalize_abs(&abs));
    0
}

/// chroot(2): make `path` the task's filesystem root.
fn sys_chroot(path: u64, path_len: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path = match user_str(path, path_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let cred = crate::cred::get(task);
    if !cred.is_privileged() {
        return errno::EPERM;
    }
    let abs = task_abs_path(&path);
    let node = match crate::vfs::resolve_checked(&abs, &cred) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if node.kind() != crate::vfs::NodeKind::Dir {
        return errno::ENOTDIR;
    }
    let root = crate::vfs::normalize_abs(&abs);
    crate::task::sched::set_current_root(root.clone());
    let cwd = crate::task::sched::current_cwd();
    let inside = root == "/"
        || cwd == root
        || cwd.strip_prefix(&root).map(|rest| rest.starts_with('/')).unwrap_or(false);
    if !inside {
        crate::task::sched::set_current_cwd(root);
    }
    0
}

fn sys_getcwd(buf: u64, cap: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let cwd = visible_path(
        &crate::task::sched::current_root(),
        &crate::task::sched::current_cwd(),
    );
    if buf == 0 || cap == 0 {
        return cwd.len() as i64;
    }
    let cap = (cap as usize).min(cwd.len());
    let bytes = match unsafe { user_bytes_mut(buf, cap as u64) } {
        Some(b) => b,
        None => return errno::EINVAL,
    };
    bytes.copy_from_slice(&cwd.as_bytes()[..cap]);
    cap as i64
}

fn sys_readdir(path: u64, path_len: u64, buf: u64, cap: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path = match user_str(path, path_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let cred = crate::cred::get(task);
    let node = match crate::vfs::resolve_checked(&task_abs_path(&path), &cred) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if node.kind() != crate::vfs::NodeKind::Dir {
        return errno::ENOTDIR;
    }
    let mut entries = match node.list() {
        Ok(e) => e,
        Err(e) => return e.into(),
    };
    // posix wants `.` and `..` in every listing.
    entries.insert(0, (String::from(".."), crate::vfs::NodeKind::Dir));
    entries.insert(0, (String::from("."), crate::vfs::NodeKind::Dir));
    let need = entries.iter().map(|(n, _)| n.len() + 1).sum::<usize>();
    if buf == 0 || cap == 0 {
        return need as i64;
    }
    let cap = cap.min(need as u64) as usize;
    let bytes = match unsafe { user_bytes_mut(buf, cap as u64) } {
        Some(b) => b,
        None => return errno::EINVAL,
    };
    let mut off = 0usize;
    for (name, _) in &entries {
        if off >= cap {
            break;
        }
        let n = (name.len() + 1).min(cap - off);
        bytes[off..off + n.saturating_sub(1)].copy_from_slice(&name.as_bytes()[..n.saturating_sub(1)]);
        if n == name.len() + 1 {
            bytes[off + name.len()] = 0;
        }
        off += n;
    }
    off as i64
}

fn sys_unlink(dirfd: u64, path: u64, path_len: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path = match user_str(path, path_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let abs = match dirfd_abs_path(task, dirfd, &path) {
        Ok(abs) => abs,
        Err(e) => return e,
    };
    sys_unlink_abs(task, &abs)
}

/// Unlink an already-absolute path.
pub(super) fn sys_unlink_abs(task: usize, abs: &str) -> i64 {
    let cred = crate::cred::get(task);
    // dirs are not unlinkable; rmdir exists for that.
    if let Ok(node) = crate::vfs::resolve_checked(abs, &cred) {
        if node.kind() == crate::vfs::NodeKind::Dir {
            return errno::EISDIR;
        }
    }
    match crate::vfs::remove_checked(abs, &cred) {
        Ok(_) => 0,
        Err(e) => e.into(),
    }
}

fn sys_rmdir(dirfd: u64, path: u64, path_len: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path = match user_str(path, path_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let abs = match dirfd_abs_path(task, dirfd, &path) {
        Ok(abs) => abs,
        Err(e) => return e,
    };
    sys_rmdir_abs(task, &abs)
}

/// Remove an already-absolute empty directory.
pub(super) fn sys_rmdir_abs(task: usize, abs: &str) -> i64 {
    let cred = crate::cred::get(task);
    // rmdir on a non-dir is ENOTDIR.
    let node = match crate::vfs::resolve_checked(abs, &cred) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if node.kind() != crate::vfs::NodeKind::Dir {
        return errno::ENOTDIR;
    }
    // a non-empty directory is not removed.
    match node.list() {
        Ok(entries)
            if entries
                .iter()
                .any(|(name, _)| !matches!(name.as_str(), "." | "..")) =>
        {
            return errno::ENOTEMPTY
        }
        Ok(_) => {}
        Err(e) => return e.into(),
    }
    match crate::vfs::remove_checked(abs, &cred) {
        Ok(_) => 0,
        Err(e) => e.into(),
    }
}

fn sys_rename(
    oldfd: u64,
    old: u64,
    old_len: u64,
    newfd: u64,
    new: u64,
    new_len: u64,
) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let old_path = match user_str(old, old_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let new_path = match user_str(new, new_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let cred = crate::cred::get(task);
    let old_abs = match dirfd_abs_path(task, oldfd, &old_path) {
        Ok(abs) => abs,
        Err(e) => return e,
    };
    let new_abs = match dirfd_abs_path(task, newfd, &new_path) {
        Ok(abs) => abs,
        Err(e) => return e,
    };
    match crate::vfs::rename_checked(&old_abs, &new_abs, &cred) {
        Ok(_) => 0,
        Err(e) => e.into(),
    }
}

// socket syscalls

// linux's values, so a program computing them from its own headers agrees.
const AF_UNIX: u64 = 1;
const SOCK_STREAM: u64 = 1;
const SOCK_DGRAM: u64 = 2;
const SOCK_RAW: u64 = 3;
const SOCK_SEQPACKET: u64 = 5;
const SOCK_NONBLOCK: u64 = 0o4000;
const SOCK_CLOEXEC: u64 = 0o2000000;

const SA_PATH_MAX: usize = 108;

fn with_restart<T>(mut op: impl FnMut() -> Result<T, crate::vfs::FsError>) -> Result<T, i64> {
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if e.is_interrupted() => {
                if crate::sig::should_restart() {
                    crate::sig::defer_pending();
                    continue;
                }
                return Err(errno::EINTR);
            }
            Err(e) => return Err(e.into()),
        }
    }
}

struct AbiSockAddr {
    family: u16,
    path: [u8; SA_PATH_MAX],
    len: usize,
}

impl AbiSockAddr {
    fn read(ptr: u64, addrlen: u64) -> Result<Self, i64> {
        // two bytes of family and nothing else is not an address.
        if addrlen < 2 {
            return Err(errno::EINVAL);
        }
        let want = (addrlen as usize).min(2 + SA_PATH_MAX);
        let bytes = unsafe { user_bytes(ptr, want as u64) }.ok_or(errno::EFAULT)?;
        let mut path = [0u8; SA_PATH_MAX];
        path[..want - 2].copy_from_slice(&bytes[2..want]);
        Ok(AbiSockAddr {
            family: u16::from_le_bytes([bytes[0], bytes[1]]),
            path,
            len: want - 2,
        })
    }

    fn decode(&self) -> Result<crate::socket::SockAddr, i64> {
        let raw = &self.path[..self.len];
        if self.family as u64 == crate::netlink::AF_NETLINK {
            // struct sockaddr_nl: family, pad, pid, groups.
            if raw.len() < 10 {
                return Err(errno::EINVAL);
            }
            let pid = u32::from_le_bytes([raw[2], raw[3], raw[4], raw[5]]);
            let groups = u32::from_le_bytes([raw[6], raw[7], raw[8], raw[9]]);
            return Ok(crate::socket::SockAddr::Netlink { pid, groups });
        }
        if self.family as u64 != AF_UNIX {
            return Err(errno::EAFNOSUPPORT);
        }
        if raw.is_empty() {
            return Err(errno::EDESTADDRREQ);
        }
        // abstract namespace: the leading NUL is the marker, not part of the name.
        if raw[0] == 0 {
            if raw.len() == 1 {
                return Err(errno::EDESTADDRREQ);
            }
            return Ok(crate::socket::SockAddr::UnixAbstract(raw[1..].to_vec()));
        }
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        let path = core::str::from_utf8(&raw[..end]).map_err(|_| errno::EINVAL)?;
        if path.is_empty() {
            return Err(errno::EDESTADDRREQ);
        }
        Ok(crate::socket::SockAddr::UnixPath(alloc::string::String::from(path)))
    }
}

/// Copy as much of a rendered sockaddr as `max_len` allows, returning its full length.
fn write_sockaddr_bytes(addr: u64, max_len: usize, framed: &[u8]) -> Result<usize, i64> {
    let room = max_len.min(framed.len());
    if room > 0 {
        let bytes = unsafe { user_bytes(addr, room as u64) }.ok_or(errno::EFAULT)?;
        bytes[..room].copy_from_slice(&framed[..room]);
    }
    Ok(framed.len())
}

/// write a sockaddr for the syscalls whose `addrlen` argument is a `socklen_t *`.
fn write_addr(addr: u64, addrlen: u64, value: &crate::socket::SockAddr) -> Result<(), i64> {
    if addr == 0 || addrlen == 0 {
        return Err(errno::EFAULT);
    }
    let room = match user_read_u32(addrlen) {
        Some(n) => n as usize,
        None => return Err(errno::EFAULT),
    };
    let mut framed = [0u8; 2 + SA_PATH_MAX];
    let written = render_addr(value, &mut framed);
    let full = write_sockaddr_bytes(addr, room, &framed[..written])?;
    user_write_u32(addrlen, full as u32)
}

/// write a sockaddr into `recvmsg`'s inline `msg_name`/`msg_namelen` fields.
fn write_addr_to_msg(
    msg: u64,
    name: u64,
    namelen: u32,
    value: &crate::socket::SockAddr,
) -> Result<(), i64> {
    if name == 0 {
        return Ok(());
    }
    let mut framed = [0u8; 2 + SA_PATH_MAX];
    let written = render_addr(value, &mut framed);
    let full = write_sockaddr_bytes(name, namelen as usize, &framed[..written])?;
    user_write_u32(msg + msghdr::MSG_NAMELEN, full as u32)
}

fn render_addr(addr: &crate::socket::SockAddr, buf: &mut [u8]) -> usize {
    if let crate::socket::SockAddr::Netlink { pid, groups } = addr {
        // struct sockaddr_nl: 12 bytes, no trailing name.
        buf[..2].copy_from_slice(&(crate::netlink::AF_NETLINK as u16).to_le_bytes());
        buf[2..4].fill(0);
        buf[4..8].copy_from_slice(&pid.to_le_bytes());
        buf[8..12].copy_from_slice(&groups.to_le_bytes());
        return 12;
    }
    buf[..2].copy_from_slice(&(AF_UNIX as u16).to_le_bytes());
    let n = match addr {
        crate::socket::SockAddr::UnixPath(p) => {
            let bytes = p.as_bytes();
            // one byte of the budget is the terminator
            let n = bytes.len().min(SA_PATH_MAX - 1);
            buf[2..2 + n].copy_from_slice(&bytes[..n]);
            buf[2 + n] = 0;
            n + 1
        }
        crate::socket::SockAddr::UnixAbstract(name) => {
            let n = name.len().min(SA_PATH_MAX);
            buf[2] = 0;
            buf[3..3 + n].copy_from_slice(&name[..n]);
            n + 1
        }
        // handled before the family byte is rendered.
        crate::socket::SockAddr::Netlink { .. } => 0,
    };
    2 + n
}

fn user_write_u32(ptr: u64, value: u32) -> Result<(), i64> {
    let bytes = unsafe { user_bytes(ptr, 4) }.ok_or(errno::EFAULT)?;
    bytes[..4].copy_from_slice(&value.to_le_bytes());
    Ok(())
}

const AF_INET: u64 = 2;

/// read a `struct sockaddr_in` from user memory.
fn read_inet_addr(ptr: u64, addrlen: u64) -> Result<tcpd::Addr, i64> {
    if addrlen < 16 {
        return Err(errno::EINVAL);
    }
    let bytes = match unsafe { user_bytes(ptr, 16) } {
        Some(b) => b,
        None => return Err(errno::EFAULT),
    };
    let family = u16::from_le_bytes([bytes[0], bytes[1]]);
    if family as u64 != AF_INET {
        return Err(errno::EAFNOSUPPORT);
    }
    let port = u16::from_be_bytes([bytes[2], bytes[3]]);
    let ip = tcpd::Ipv4Addr::new(bytes[4], bytes[5], bytes[6], bytes[7]);
    Ok(tcpd::Addr::new(ip, port))
}

fn render_inet_addr(value: tcpd::Addr, buf: &mut [u8; 16]) -> usize {
    buf[..2].copy_from_slice(&(AF_INET as u16).to_le_bytes());
    buf[2..4].copy_from_slice(&value.port.to_be_bytes());
    buf[4..8].copy_from_slice(&value.ip.octets());
    buf[8..16].fill(0);
    16
}

/// write a `struct sockaddr_in` and its length to a `socklen_t *addrlen`.
fn write_inet_addr(ptr: u64, addrlen: u64, value: tcpd::Addr) -> Result<(), i64> {
    if ptr == 0 || addrlen == 0 {
        return Err(errno::EFAULT);
    }
    let room = match user_read_u32(addrlen) {
        Some(n) => n as usize,
        None => return Err(errno::EFAULT),
    };
    let mut framed = [0u8; 16];
    render_inet_addr(value, &mut framed);
    write_sockaddr_bytes(ptr, room, &framed)?;
    user_write_u32(addrlen, 16)
}

/// write a `struct sockaddr_in` into `recvmsg`'s inline name fields.
fn write_inet_addr_to_msg(
    msg: u64,
    ptr: u64,
    namelen: u32,
    value: tcpd::Addr,
) -> Result<(), i64> {
    if ptr == 0 {
        return Ok(());
    }
    let mut framed = [0u8; 16];
    render_inet_addr(value, &mut framed);
    write_sockaddr_bytes(ptr, namelen as usize, &framed)?;
    user_write_u32(msg + msghdr::MSG_NAMELEN, 16)
}

fn socket_status(flags: u64) -> u32 {
    if flags & SOCK_NONBLOCK != 0 {
        crate::vfs::O_NONBLOCK
    } else {
        0
    }
}

fn sys_socket(domain: u64, ty: u64, _protocol: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    // type carries SOCK_* flags in the high bits; strip them before comparing.
    let base = ty & !(SOCK_NONBLOCK | SOCK_CLOEXEC);
    if domain == crate::netlink::AF_NETLINK {
        if _protocol != crate::netlink::NETLINK_KOBJECT_UEVENT {
            return errno::EPROTONOSUPPORT;
        }
        if base != crate::netlink::SOCK_RAW {
            return errno::EPROTOTYPE;
        }
        let node = crate::netlink::create();
        return crate::vfs::fdtab::install_full_cloexec(
            task,
            node,
            crate::vfs::O_RDWR,
            socket_status(ty),
            ty & SOCK_CLOEXEC != 0,
        ) as i64;
    }
    if domain == AF_INET {
        // 0 lets the family choose; 6, 17 and 1 name the protocols it has.
        let kind = match (base, _protocol) {
            (SOCK_STREAM, 0 | 6) => tcpd::SockType::Stream,
            (2, 0 | 17) => tcpd::SockType::Dgram, // SOCK_DGRAM
            (SOCK_RAW, 1) => tcpd::SockType::Icmp,
            (SOCK_RAW, _) => return errno::EPROTONOSUPPORT,
            _ => return errno::EPROTOTYPE,
        };
        let (node, _id) = match crate::inet::create(kind) {
            Ok(v) => v,
            Err(e) => return e.into(),
        };
        return crate::vfs::fdtab::install_full_cloexec(
            task,
            node,
            crate::vfs::O_RDWR,
            socket_status(ty),
            ty & SOCK_CLOEXEC != 0,
        ) as i64;
    }
    if domain != AF_UNIX {
        return errno::EAFNOSUPPORT;
    }
    if base != SOCK_STREAM && base != SOCK_DGRAM && base != SOCK_SEQPACKET {
        // family understood, type not.
        return errno::EPROTOTYPE;
    }
    let (node, core) = crate::socket::create_type(base as u32);
    crate::vfs::fdtab::install_socket_cloexec(
        task,
        node,
        socket_status(ty),
        core,
        ty & SOCK_CLOEXEC != 0,
    ) as i64
}

fn sys_socketpair(domain: u64, ty: u64, _protocol: u64, fds: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let base = ty & !(SOCK_NONBLOCK | SOCK_CLOEXEC);
    if domain != AF_UNIX {
        return errno::EAFNOSUPPORT;
    }
    if base != SOCK_STREAM && base != SOCK_DGRAM && base != SOCK_SEQPACKET {
        return errno::EPROTOTYPE;
    }
    if fds == 0 {
        return errno::EINVAL;
    }
    let cloexec = ty & SOCK_CLOEXEC != 0;
    let (first, second) = crate::socket::create_pair_type(base as u32);
    let a = crate::vfs::fdtab::install_socket_cloexec(task, first.0, socket_status(ty), first.1, cloexec);
    let b = crate::vfs::fdtab::install_socket_cloexec(task, second.0, socket_status(ty), second.1, cloexec);
    let out = match unsafe { user_bytes(fds, 8) } {
        Some(b) => b,
        None => return errno::EFAULT,
    };
    out[..4].copy_from_slice(&(a as u32).to_le_bytes());
    out[4..].copy_from_slice(&(b as u32).to_le_bytes());
    0
}

fn sys_bind(fd: u64, addr: u64, addrlen: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if let Some(id) = crate::inet::id_of(&node) {
        let target = match read_inet_addr(addr, addrlen) {
            Ok(a) => a,
            Err(e) => return e,
        };
        return match tcpd::bind(id, target) {
            Ok(()) => 0,
            Err(e) => -(e.errno() as i64),
        };
    }
    let raw = match AbiSockAddr::read(addr, addrlen) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let target = match raw.decode() {
        Ok(a) => a,
        Err(e) => return e,
    };
    if matches!(target, crate::socket::SockAddr::Netlink { .. }) {
        if !crate::netlink::is_netlink(&node) {
            return errno::ENOTSOCK;
        }
        return match crate::netlink::bind(&node, &target) {
            Ok(()) => 0,
            Err(e) => e.into(),
        };
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    let reuse = crate::socket::reuse_requested(&core);

    match &target {
        // filesystem name: the directory entry is the record; this only names the endpoint.
        crate::socket::SockAddr::UnixPath(path) => {
            if let Err(e) = crate::socket::bind_path(&core, target.clone()) {
                return e.into();
            }
            let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
                Ok(n) => n,
                Err(e) => return e.into(),
            };
            // created the way mknod would, umask included.
            let cred = crate::cred::get(task);
            let mode = 0o777 & !crate::cred::umask_of(task);
            let _ = node.set_mode(mode);
            let _ = node.set_owner(cred.euid, cred.egid);
            if let Err(e) = crate::vfs::bind_checked(&task_abs_path(path), node, reuse, &cred) {
                // no directory entry was made, so the socket keeps no name.
                crate::socket::unbind(&core);
                return e.into();
            }
        }
        // no filesystem entry exists, so the endpoint owns the name.
        crate::socket::SockAddr::UnixAbstract(_) => {
            if let Err(e) = crate::socket::bind_abstract(&core, target.clone()) {
                return e.into();
            }
        }
        // netlink was dispatched above; this arm keeps the match exhaustive.
        crate::socket::SockAddr::Netlink { .. } => return errno::ENOTSOCK,
    }
    0
}

fn sys_listen(fd: u64, backlog: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if let Some(id) = crate::inet::id_of(&node) {
        return match tcpd::listen(id, backlog as usize) {
            Ok(()) => 0,
            Err(e) => -(e.errno() as i64),
        };
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    // a backlog is a hint, not a hard rule.
    let backlog = backlog.min(i32::MAX as u64) as i32;
    match crate::socket::listen(&core, backlog) {
        Ok(()) => 0,
        Err(e) => e.into(),
    }
}

fn sys_accept(fd: u64, addr: u64, addrlen: u64, flags: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if let Some(id) = crate::inet::id_of(&node) {
        if flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
            return errno::EINVAL;
        }
        let nonblock = crate::vfs::fdtab::fd_nonblock(task, fd as usize)
            .unwrap_or(false)
            || flags & SOCK_NONBLOCK != 0;
        let (child, peer) = match crate::inet::accept(id, nonblock) {
            Ok(Some(v)) => v,
            Ok(None) => return errno::EAGAIN,
            Err(e) => return e,
        };
        let cnode = crate::inet::wrap(child);
        let new_fd = crate::vfs::fdtab::install_full_cloexec(
            task,
            cnode,
            crate::vfs::O_RDWR,
            socket_status(flags),
            flags & SOCK_CLOEXEC != 0,
        );
        if addr != 0 {
            if let Err(e) = write_inet_addr(addr, addrlen, peer) {
                let _ = crate::vfs::fdtab::close(task, new_fd);
                return e;
            }
        }
        return new_fd as i64;
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    if flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
        return errno::EINVAL;
    }
    let nonblock = crate::vfs::fdtab::fd_nonblock(task, fd as usize)
        .unwrap_or(false)
        || flags & SOCK_NONBLOCK != 0;
    let (node, handle) = match with_restart(|| crate::socket::accept(&core, nonblock)) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let peer = crate::socket::peername_of(&handle);
    let new_fd = crate::vfs::fdtab::install_socket_cloexec(
        task,
        node,
        socket_status(flags),
        handle,
        flags & SOCK_CLOEXEC != 0,
    );

    // the peer's name is optional; null addr skips it.
    if addr != 0 {
        if let Err(e) = write_addr(addr, addrlen, &peer) {
            // the fd is already installed; close it if the address write fails.
            let _ = crate::vfs::fdtab::close(task, new_fd);
            return e;
        }
    }
    new_fd as i64
}

fn sys_connect(fd: u64, addr: u64, addrlen: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if let Some(id) = crate::inet::id_of(&node) {
        let target = match read_inet_addr(addr, addrlen) {
            Ok(a) => a,
            Err(e) => return e,
        };
        let nonblock = crate::vfs::fdtab::fd_nonblock(task, fd as usize).unwrap_or(false);
        return match crate::inet::connect(id, target, nonblock) {
            Ok(()) => 0,
            Err(e) => e,
        };
    }
    let raw = match AbiSockAddr::read(addr, addrlen) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let target = match raw.decode() {
        Ok(a) => a,
        Err(e) => return e,
    };
    if matches!(target, crate::socket::SockAddr::Netlink { .. }) {
        if !crate::netlink::is_netlink(&node) {
            return errno::ENOTSOCK;
        }
        return match crate::netlink::connect(&node, &target) {
            Ok(()) => 0,
            Err(e) => e.into(),
        };
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    let cred = crate::cred::get(task);

    let server = match &target {
        crate::socket::SockAddr::UnixPath(path) => {
            // resolved with the caller's credentials, so traversal permission is checked.
            let abs = task_abs_path(path);
            let node = match crate::vfs::resolve_checked(&abs, &cred) {
                Ok(n) => n,
                Err(e) => return e.into(),
            };
            if node.kind() != crate::vfs::NodeKind::Socket {
                return errno::ENOTSOCK;
            }
            // connecting counts as a write on the socket's own permissions.
            if !crate::cred::may_access(
                &cred,
                node.uid(),
                node.gid(),
                node.mode(),
                crate::cred::Access::Write,
            ) {
                return errno::EACCES;
            }
            match crate::socket::handle_of(&node) {
                Ok(c) => c,
                Err(e) => return e.into(),
            }
        }
        crate::socket::SockAddr::UnixAbstract(name) => match crate::socket::abstract_lookup(name) {
            Some(c) => c,
            // nothing bound there: the peer is absent, not the address malformed.
            None => return errno::ECONNREFUSED,
        },
        // netlink was dispatched above; keep the match exhaustive.
        crate::socket::SockAddr::Netlink { .. } => return errno::ENOTSOCK,
    };

    match with_restart(|| crate::socket::connect(&core, &server)) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_sendto(fd: u64, buf: u64, len: u64, flags: u64, addr: u64, _addrlen: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if let Some(id) = crate::inet::id_of(&node) {
        if len > 65507 {
            return errno::EMSGSIZE;
        }
        let dest = if addr != 0 {
            match read_inet_addr(addr, _addrlen) {
                Ok(a) => Some(a),
                Err(e) => return e,
            }
        } else {
            None
        };
        let src = match unsafe { user_bytes(buf, len) } {
            Some(b) => b,
            None => return errno::EFAULT,
        };
        let nonblock = crate::vfs::fdtab::fd_nonblock(task, fd as usize).unwrap_or(false);
        return match crate::inet::sendto(id, src, dest, nonblock) {
            Ok(n) => n as i64,
            Err(e) => e,
        };
    }
    if crate::netlink::is_netlink(&node) {
        let dest = if addr != 0 {
            let raw = match AbiSockAddr::read(addr, _addrlen) {
                Ok(a) => a,
                Err(e) => return e,
            };
            match raw.decode() {
                Ok(a) => Some(a),
                Err(e) => return e,
            }
        } else {
            None
        };
        if len > (1 << 20) {
            return errno::EMSGSIZE;
        }
        let src = match unsafe { user_bytes(buf, len) } {
            Some(b) => b,
            None => return errno::EFAULT,
        };
        return match crate::netlink::send(&node, dest.as_ref(), src) {
            Ok(n) => n as i64,
            Err(e) => e.into(),
        };
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    if addr != 0 {
        return errno::EISCONN;
    }
    let nonblock = match crate::vfs::fdtab::fd_nonblock(task, fd as usize) {
        Ok(b) => b,
        Err(e) => return e.into(),
    };
    if len > (1 << 20) {
        // no ring holds this much in one call.
        return errno::EMSGSIZE;
    }
    let src = match unsafe { user_bytes(buf, len) } {
        Some(b) => b,
        None => return errno::EFAULT,
    };
    match with_restart(|| crate::socket::send(&core, src, flags as u32, nonblock)) {
        Ok(n) => n as i64,
        Err(e) => e,
    }
}

fn sys_recvfrom(fd: u64, buf: u64, len: u64, flags: u64, addr: u64, addrlen: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if crate::netlink::is_netlink(&node) {
        let dst = match unsafe { user_bytes_mut(buf, len) } {
            Some(b) => b,
            None => return errno::EFAULT,
        };
        let (n, meta) = match crate::netlink::recv(&node, dst, flags as u32 & MSG_PEEK != 0) {
            Ok(v) => v,
            Err(e) => return e.into(),
        };
        if addr != 0 {
            let from = crate::socket::SockAddr::Netlink {
                pid: meta.from_pid,
                groups: meta.from_groups,
            };
            if let Err(e) = write_addr(addr, addrlen, &from) {
                return e;
            }
        }
        return n as i64;
    }
    if let Some(id) = crate::inet::id_of(&node) {
        let dst = match unsafe { user_bytes_mut(buf, len) } {
            Some(b) => b,
            None => return errno::EFAULT,
        };
        let nonblock = crate::vfs::fdtab::fd_nonblock(task, fd as usize).unwrap_or(false);
        return match crate::inet::recvfrom(id, dst, nonblock) {
            Ok(Some((n, from))) => {
                if addr != 0 {
                    if let Err(e) = write_inet_addr(addr, addrlen, from) {
                        return e;
                    }
                }
                n as i64
            }
            Ok(None) => errno::EAGAIN,
            Err(e) => e,
        };
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    let nonblock = match crate::vfs::fdtab::fd_nonblock(task, fd as usize) {
        Ok(b) => b,
        Err(e) => return e.into(),
    };
    let dst = match unsafe { user_bytes_mut(buf, len) } {
        Some(b) => b,
        None => return errno::EFAULT,
    };
    let n = match with_restart(|| crate::socket::recv(&core, dst, flags as u32, nonblock)) {
        Ok(n) => n,
        Err(e) => return e,
    };

    // a stream's source is always the peer; null addr skips it.
    if addr != 0 {
        if let Ok(peer) = crate::socket::peername(&core) {
            // best effort: the bytes are already read; failing now would waste them.
            let _ = write_addr(addr, addrlen, &peer);
        }
    }
    n as i64
}

#[derive(Clone, Copy)]
struct MsgHdrIn {
    msg_name: u64,
    msg_namelen: u32,
    msg_iov: u64,
    msg_iovlen: i32,
    msg_control: u64,
    msg_controllen: u64,
    msg_flags: u32,
}

/// byte offsets into `struct msghdr`, 64-bit little-endian.
mod msghdr {
    pub const MSG_NAME: u64 = 0;
    pub const MSG_NAMELEN: u64 = 8;
    pub const MSG_IOV: u64 = 16;
    pub const MSG_IOVLEN: u64 = 24;
    pub const MSG_CONTROL: u64 = 32;
    pub const MSG_CONTROLLEN: u64 = 40;
    pub const MSG_FLAGS: u64 = 48;
}

// ancillary data

/// `SOL_SOCKET`, the level `SCM_RIGHTS` rides in.
const SOL_SOCKET: i32 = 1;
/// `SCM_RIGHTS`, the control message that carries descriptors.
const SCM_RIGHTS: i32 = 1;
/// `MSG_CTRUNC`: part of the control data did not fit and was discarded.
const MSG_CTRUNC: u32 = 0x8;
/// `MSG_CMSG_CLOEXEC`: received descriptors get `FD_CLOEXEC`.
const MSG_CMSG_CLOEXEC: u32 = 0x4000_0000;

/// byte offsets into `struct cmsghdr`. `HEADER` is also the offset of the descriptor array that follows
mod cmsghdr {
    pub const LEN: u64 = 0;
    pub const LEVEL: u64 = 8;
    pub const TYPE: u64 = 12;
    pub const HEADER: u64 = 16;
}

unsafe fn read_msghdr(ptr: u64) -> Result<MsgHdrIn, i64> {
    if ptr == 0 {
        return Err(errno::EFAULT);
    }
    let msg_name = user_read_ptr(ptr + msghdr::MSG_NAME).ok_or(errno::EFAULT)?;
    let msg_namelen = user_read_u32(ptr + msghdr::MSG_NAMELEN).ok_or(errno::EFAULT)?;
    let msg_iov = user_read_ptr(ptr + msghdr::MSG_IOV).ok_or(errno::EFAULT)?;
    let msg_iovlen = user_read_u32(ptr + msghdr::MSG_IOVLEN).ok_or(errno::EFAULT)? as i32;
    let msg_control = user_read_ptr(ptr + msghdr::MSG_CONTROL).ok_or(errno::EFAULT)?;
    let msg_controllen = user_read_u32(ptr + msghdr::MSG_CONTROLLEN).ok_or(errno::EFAULT)? as u64;
    let msg_flags = user_read_u32(ptr + msghdr::MSG_FLAGS).ok_or(errno::EFAULT)?;
    Ok(MsgHdrIn {
        msg_name,
        msg_namelen,
        msg_iov,
        msg_iovlen,
        msg_control,
        msg_controllen,
        msg_flags,
    })
}

/// how many descriptors a `recvmsg` control buffer has room for.
fn scm_rights_capacity(control: u64, controllen: u64) -> usize {
    if control == 0 || controllen < cmsghdr::HEADER {
        return 0;
    }
    ((controllen - cmsghdr::HEADER) / 4) as usize
}

/// the descriptors a `sendmsg` attaches, as vnode references in caller order.
fn read_scm_rights(
    task: usize,
    control: u64,
    controllen: u64,
) -> Result<Vec<crate::socket::PassedFd>, i64> {
    if control == 0 || controllen < cmsghdr::HEADER {
        return Ok(Vec::new());
    }
    let bytes = match unsafe { user_bytes(control, controllen) } {
        Some(b) => b,
        None => return Err(errno::EFAULT),
    };
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + cmsghdr::HEADER as usize <= bytes.len() {
        let len = u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize;
        let level = i32::from_le_bytes(bytes[at + 8..at + 12].try_into().unwrap());
        let kind = i32::from_le_bytes(bytes[at + 12..at + 16].try_into().unwrap());
        if len < cmsghdr::HEADER as usize || at + len > bytes.len() {
            break;
        }
        if level == SOL_SOCKET && kind == SCM_RIGHTS {
            let mut off = cmsghdr::HEADER as usize;
            while off + 4 <= len {
                let fd = i32::from_le_bytes(bytes[at + off..at + off + 4].try_into().unwrap());
                if fd >= 0 {
                    let passed = crate::vfs::fdtab::node_of(task, fd as usize).and_then(|node| {
                        let (_, status) = crate::vfs::fdtab::fd_flags(task, fd as usize)?;
                        // a passed socket has to stay a socket at the other end.
                        let socket = crate::vfs::fdtab::socket_of(task, fd as usize).ok();
                        Ok((node, status, socket))
                    });
                    match passed {
                        Ok(passed) => out.push(passed),
                        // a descriptor the caller does not hold fails the call.
                        Err(e) => return Err(e.into()),
                    }
                }
                off += 4;
            }
        }
        let step = (len + 7) & !7;
        if step == 0 {
            break;
        }
        at += step;
    }
    Ok(out)
}

/// write one `SCM_RIGHTS` message holding `fds` into the control buffer.
fn write_scm_rights(control: u64, controllen: u64, fds: &[i32]) -> Option<u64> {
    let need = cmsghdr::HEADER + 4 * fds.len() as u64;
    if control == 0 || controllen < need {
        return None;
    }
    let bytes = unsafe { user_bytes(control, need) }?;
    let len = need as usize;
    bytes[0..8].copy_from_slice(&(len as u64).to_le_bytes());
    bytes[8..12].copy_from_slice(&SOL_SOCKET.to_le_bytes());
    bytes[12..16].copy_from_slice(&SCM_RIGHTS.to_le_bytes());
    let mut off = cmsghdr::HEADER as usize;
    for fd in fds {
        bytes[off..off + 4].copy_from_slice(&fd.to_le_bytes());
        off += 4;
    }
    Some(need)
}

const MSG_PEEK: u32 = 0x2;

fn read_msghdr_iov(hdr: &MsgHdrIn) -> Result<Vec<(u64, u64)>, i64> {
    let mut out = Vec::new();
    for i in 0..hdr.msg_iovlen.max(0) as u64 {
        let ent = hdr.msg_iov + i * 16;
        let (Some(base), Some(len)) = (user_read_ptr(ent), user_read_u64(ent + 8)) else {
            return Err(errno::EFAULT);
        };
        out.push((base, len));
    }
    Ok(out)
}

fn sys_sendmsg(fd: u64, msg: u64, flags: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if let Some(id) = crate::inet::id_of(&node) {
        let hdr = match unsafe { read_msghdr(msg) } {
            Ok(h) => h,
            Err(e) => return e,
        };
        if hdr.msg_iovlen < 0 {
            return errno::EINVAL;
        }
        let iov = match read_msghdr_iov(&hdr) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let dest = if hdr.msg_name != 0 {
            match read_inet_addr(hdr.msg_name, hdr.msg_namelen as u64) {
                Ok(a) => Some(a),
                Err(e) => return e,
            }
        } else {
            None
        };
        let nonblock = crate::vfs::fdtab::fd_nonblock(task, fd as usize).unwrap_or(false);
        return match crate::inet::send_iov(id, &iov, dest, nonblock) {
            Ok(n) => n as i64,
            Err(e) => e,
        };
    }
    if crate::netlink::is_netlink(&node) {
        let hdr = match unsafe { read_msghdr(msg) } {
            Ok(h) => h,
            Err(e) => return e,
        };
        if hdr.msg_iovlen < 0 {
            return errno::EINVAL;
        }
        let dest = if hdr.msg_name != 0 {
            let raw = match AbiSockAddr::read(hdr.msg_name, hdr.msg_namelen as u64) {
                Ok(a) => a,
                Err(e) => return e,
            };
            match raw.decode() {
                Ok(a) => Some(a),
                Err(e) => return e,
            }
        } else {
            None
        };
        let mut payload: Vec<u8> = Vec::new();
        for i in 0..hdr.msg_iovlen as u64 {
            let ent = hdr.msg_iov + i * 16;
            let (Some(base), Some(len)) = (user_read_ptr(ent), user_read_u64(ent + 8)) else {
                return errno::EFAULT;
            };
            if payload.len().saturating_add(len as usize) > (1 << 20) {
                return errno::EMSGSIZE;
            }
            let mut at = base;
            let mut left = len;
            while left > 0 {
                let chunk = left.min(1 << 20);
                let bytes = match unsafe { user_bytes(at, chunk) } {
                    Some(b) => b,
                    None => return errno::EFAULT,
                };
                payload.extend_from_slice(bytes);
                at += chunk;
                left -= chunk;
            }
        }
        return match crate::netlink::send(&node, dest.as_ref(), &payload) {
            Ok(n) => n as i64,
            Err(e) => e.into(),
        };
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    let nonblock = match crate::vfs::fdtab::fd_nonblock(task, fd as usize) {
        Ok(b) => b,
        Err(e) => return e.into(),
    };
    let hdr = match unsafe { read_msghdr(msg) } {
        Ok(h) => h,
        Err(e) => return e,
    };
    // a negative iovlen is a caller bug; zero is a legal empty message.
    if hdr.msg_iovlen < 0 {
        return errno::EINVAL;
    }
    // the descriptors ride with the first bytes queued, not with the last.
    let attached = match read_scm_rights(task, hdr.msg_control, hdr.msg_controllen) {
        Ok(fds) => fds,
        Err(e) => return e,
    };
    if hdr.msg_iovlen == 0 {
        // a message whose whole payload is a descriptor set
        if attached.is_empty() {
            return 0;
        }
        // MSG_NOSIGNAL rides in the flags, not the header.
        return match with_restart(|| {
            crate::socket::send_with_fds(&core, &[], flags as u32, nonblock, attached.clone())
        }) {
            Ok(_) => 0,
            Err(e) => e,
        };
    }
    if crate::socket::is_seqpacket(&core) {
        // One sendmsg is one record
        let mut payload: Vec<u8> = Vec::new();
        for i in 0..hdr.msg_iovlen as u64 {
            let ent = hdr.msg_iov + i * 16;
            let (Some(base), Some(len)) = (user_read_ptr(ent), user_read_u64(ent + 8)) else {
                return errno::EFAULT;
            };
            let want = payload.len().saturating_add(len as usize);
            if want > crate::socket::MAX_SEQPACKET_MESSAGE {
                return errno::EMSGSIZE;
            }
            let mut at = base;
            let mut left = len;
            while left > 0 {
                let chunk = left.min(1 << 20);
                let bytes = match unsafe { user_bytes(at, chunk) } {
                    Some(b) => b,
                    None => return errno::EFAULT,
                };
                payload.extend_from_slice(bytes);
                at += chunk;
                left -= chunk;
            }
        }
        return match with_restart(|| {
            crate::socket::send_with_fds(
                &core,
                &payload,
                flags as u32,
                nonblock,
                attached.clone(),
            )
        }) {
            Ok(n) => n as i64,
            Err(e) => e,
        };
    }
    let mut pending = Some(attached);
    // MSG_NOSIGNAL rides in the flags, not the header.
    let mut sent = 0usize;
    for i in 0..hdr.msg_iovlen as u64 {
        let ent = hdr.msg_iov + i * 16;
        let (Some(base), Some(len)) = (user_read_ptr(ent), user_read_u64(ent + 8)) else {
            return if sent > 0 { sent as i64 } else { errno::EFAULT };
        };
        let mut left = len;
        let mut at = base;
        while left > 0 {
            // user_bytes caps a mapping at a megabyte; large segments go in pieces.
            let chunk = left.min(1 << 20) as u64;
            let bytes = match unsafe { user_bytes(at, chunk) } {
                Some(b) => b,
                None => return if sent > 0 { sent as i64 } else { errno::EFAULT },
            };
            let carry = pending.take().unwrap_or_default();
            let n = match with_restart(|| {
                crate::socket::send_with_fds(&core, bytes, flags as u32, nonblock, carry.clone())
            }) {
                Ok(n) => n,
                Err(e) => return if sent > 0 { sent as i64 } else { e },
            };
            if n == 0 {
                return sent as i64;
            }
            sent += n;
            at += n as u64;
            left -= n as u64;
            if (n as u64) < chunk {
                // a short send means the socket is full.
                return sent as i64;
            }
        }
    }
    sent as i64
}

fn sys_recvmsg(fd: u64, msg: u64, flags: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if crate::netlink::is_netlink(&node) {
        let hdr = match unsafe { read_msghdr(msg) } {
            Ok(h) => h,
            Err(e) => return e,
        };
        if hdr.msg_iovlen < 0 {
            return errno::EINVAL;
        }
        let iov = match read_msghdr_iov(&hdr) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let mut got = 0usize;
        let mut meta = None;
        for &(base, len) in &iov {
            if len == 0 {
                continue;
            }
            let dst = match unsafe { user_bytes(base, len.min(1 << 20)) } {
                Some(b) => b,
                None => return errno::EFAULT,
            };
            let (n, m) = match crate::netlink::recv(
                &node,
                dst,
                flags as u32 & MSG_PEEK != 0,
            ) {
                Ok(v) => v,
                Err(e) => {
                    if got > 0 {
                        break;
                    }
                    return e.into();
                }
            };
            got = n;
            meta = Some(m);
            break;
        }
        let meta = match meta {
            Some(m) => m,
            None => {
                // zero-length receive still reports readiness/errors
                let mut empty = [0u8; 0];
                match crate::netlink::recv(&node, &mut empty, flags as u32 & MSG_PEEK != 0) {
                    Ok((_, m)) => m,
                    Err(e) => return e.into(),
                }
            }
        };
        if hdr.msg_name != 0 {
            let from = crate::socket::SockAddr::Netlink {
                pid: meta.from_pid,
                groups: meta.from_groups,
            };
            if let Err(e) = write_addr_to_msg(msg, hdr.msg_name, hdr.msg_namelen, &from) {
                return e;
            }
        }
        let mut msg_flags = hdr.msg_flags;
        if meta.truncated {
            msg_flags |= 0x20; // MSG_TRUNC
        }
        let mut control_written = 0u64;
        if crate::netlink::passcred(&node) {
            const SCM_CREDENTIALS: i32 = 2;
            let need = cmsghdr::HEADER + 12;
            if hdr.msg_control != 0 && hdr.msg_controllen >= need {
                if let Some(bytes) = unsafe { user_bytes(hdr.msg_control, need) } {
                    bytes[0..8].copy_from_slice(&(need as u64).to_le_bytes());
                    bytes[8..12].copy_from_slice(&SOL_SOCKET.to_le_bytes());
                    bytes[12..16].copy_from_slice(&SCM_CREDENTIALS.to_le_bytes());
                    bytes[16..20].copy_from_slice(&meta.cred_pid.to_le_bytes());
                    bytes[20..24].copy_from_slice(&meta.cred_uid.to_le_bytes());
                    bytes[24..28].copy_from_slice(&meta.cred_gid.to_le_bytes());
                    control_written = (need + 7 & !7) as u64;
                }
            } else {
                msg_flags |= MSG_CTRUNC;
            }
        }
        set_msg_controllen(msg, control_written);
        if let Some(bytes) = unsafe { user_bytes(msg + msghdr::MSG_FLAGS, 4) } {
            bytes.copy_from_slice(&msg_flags.to_le_bytes());
        }
        return got as i64;
    }
    if let Some(id) = crate::inet::id_of(&node) {
        let hdr = match unsafe { read_msghdr(msg) } {
            Ok(h) => h,
            Err(e) => return e,
        };
        if hdr.msg_iovlen < 0 {
            return errno::EINVAL;
        }
        let iov = match read_msghdr_iov(&hdr) {
            Ok(v) => v,
            Err(e) => return e,
        };
        // inet sockets never carry descriptors
        set_msg_controllen(msg, 0);
        let nonblock = crate::vfs::fdtab::fd_nonblock(task, fd as usize).unwrap_or(false);
        let (n, from) = match crate::inet::recv_iov_from(id, &iov, nonblock) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if hdr.msg_name != 0 {
            if let Some(from) = from {
                // `msg_namelen` is the field itself, not a pointer to it.
                if let Err(e) = write_inet_addr_to_msg(
                    msg,
                    hdr.msg_name,
                    hdr.msg_namelen,
                    from,
                ) {
                    return e;
                }
            }
        }
        return n as i64;
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    let nonblock = match crate::vfs::fdtab::fd_nonblock(task, fd as usize) {
        Ok(b) => b,
        Err(e) => return e.into(),
    };
    let hdr = match unsafe { read_msghdr(msg) } {
        Ok(h) => h,
        Err(e) => return e,
    };
    if hdr.msg_iovlen < 0 {
        return errno::EINVAL;
    }
    // recvmsg's control buffer is an out-parameter.
    set_msg_controllen(msg, 0);
    // peer name written back before the data, so a caller has it even at EOF.
    if hdr.msg_name != 0 {
        if let Ok(peer) = crate::socket::peername(&core) {
            let _ = write_addr_to_msg(msg, hdr.msg_name, hdr.msg_namelen, &peer);
        }
    }
    // room for the descriptors a message may carry
    let capacity = scm_rights_capacity(hdr.msg_control, hdr.msg_controllen);
    let seqpacket = crate::socket::is_seqpacket(&core);
    // One `recvmsg` can span several iovecs -- libwayland's read ring wraps mid-transfer
    let (ret, scm, cred) = 'done: {
        let mut got = 0usize;
        let mut scm: Vec<crate::socket::PassedFd> = Vec::new();
        let mut cred: Option<crate::socket::PeerCred> = None;
        // A zero-length iovec still receives one message on a datagram socket:
        // eudev's workers signal completion with an empty SOCK_DGRAM packet and
        // the main daemon reads it with a zero-length iovec to get the sender's
        // credentials. An empty receive must consume that packet, not fabricate
        // an immediate EOF.
        let total_len: u64 = read_msghdr_iov(&hdr)
            .map(|iov| iov.iter().map(|&(_, len)| len).sum())
            .unwrap_or(0);
        if total_len == 0 {
            match with_restart(|| {
                crate::socket::recv_with_fds_cred(
                    &core,
                    &mut [],
                    flags as u32,
                    nonblock,
                    capacity,
                )
            }) {
                Ok((n, fds, msg_cred)) => {
                    scm = fds;
                    cred = msg_cred;
                    break 'done (n as i64, scm, cred);
                }
                Err(e) => break 'done (e, Vec::new(), None),
            }
        }
        for i in 0..hdr.msg_iovlen as u64 {
            let ent = hdr.msg_iov + i * 16;
            let (Some(base), Some(len)) = (user_read_ptr(ent), user_read_u64(ent + 8)) else {
                break 'done (if got > 0 { got as i64 } else { errno::EFAULT }, scm, cred);
            };
            let mut left = len;
            let mut at = base;
            // only the first segment may block.
            let may_block = got == 0;
            while left > 0 {
                let chunk = left.min(1 << 20) as u64;
                let bytes = match unsafe { user_bytes(at, chunk) } {
                    Some(b) => b,
                    None => break 'done (if got > 0 { got as i64 } else { errno::EFAULT }, scm, cred),
                };
                let (r, fds, msg_cred) = match with_restart(|| {
                    crate::socket::recv_with_fds_cred(
                        &core,
                        bytes,
                        flags as u32,
                        // a non-peeking read past the first segment must not park.
                        if may_block { nonblock } else { true },
                        capacity.saturating_sub(scm.len()),
                    )
                }) {
                    Ok(v) => v,
                    Err(e) => {
                        // EAGAIN partway through ends the transfer.
                        break 'done (if got > 0 { got as i64 } else { e }, scm, cred);
                    }
                };
                if msg_cred.is_some() {
                    cred = msg_cred;
                }
                scm.extend(fds);
                if r == 0 {
                    break 'done (got as i64, scm, cred);
                }
                got += r;
                at += r as u64;
                left -= r as u64;
                // A seqpacket recvmsg consumes exactly one record
                if (r as u64) < chunk || seqpacket || flags as u32 & MSG_PEEK != 0 {
                    break 'done (got as i64, scm, cred);
                }
            }
            if flags as u32 & MSG_PEEK != 0 {
                // peeking past one segment would repeat the same bytes.
                break 'done (got as i64, scm, cred);
            }
        }
        (got as i64, scm, cred)
    };
    if !scm.is_empty() {
        deliver_scm_rights(task, msg, &hdr, scm, flags as u32 & MSG_CMSG_CLOEXEC != 0);
    } else if let Some(cred) = cred {
        if crate::socket::passcred(&core) {
            const SCM_CREDENTIALS: i32 = 2;
            let need = cmsghdr::HEADER + 12;
            let space = (need + 7) & !7;
            if hdr.msg_control != 0 && hdr.msg_controllen >= space {
                if let Some(bytes) = unsafe { user_bytes(hdr.msg_control, space) } {
                    bytes[0..8].copy_from_slice(&(need as u64).to_le_bytes());
                    bytes[8..12].copy_from_slice(&SOL_SOCKET.to_le_bytes());
                    bytes[12..16].copy_from_slice(&SCM_CREDENTIALS.to_le_bytes());
                    bytes[16..20].copy_from_slice(&cred.pid.to_le_bytes());
                    bytes[20..24].copy_from_slice(&cred.uid.to_le_bytes());
                    bytes[24..28].copy_from_slice(&cred.gid.to_le_bytes());
                    bytes[28..32].fill(0);
                    set_msg_controllen(msg, space as u64);
                }
            } else {
                let flags_out = hdr.msg_flags | MSG_CTRUNC;
                if let Some(bytes) = unsafe { user_bytes(msg + msghdr::MSG_FLAGS, 4) } {
                    bytes.copy_from_slice(&flags_out.to_le_bytes());
                }
            }
        }
    }
    ret
}

/// install the descriptors a `recvmsg` carried into `task`
fn deliver_scm_rights(
    task: usize,
    msg: u64,
    hdr: &MsgHdrIn,
    fds: Vec<crate::socket::PassedFd>,
    cloexec: bool,
) {
    let mut numbers: Vec<i32> = Vec::new();
    for (node, status, socket) in fds {
        let fd = match socket {
            Some(socket) => crate::vfs::fdtab::install_socket_cloexec(
                task,
                node.clone(),
                status,
                socket,
                cloexec,
            ),
            None => crate::vfs::fdtab::install_full_cloexec(
                task,
                node.clone(),
                crate::vfs::O_RDWR,
                status,
                cloexec,
            ),
        };
        // The installed descriptor holds its own reference
        node.on_close();
        numbers.push(fd as i32);
    }
    if let Some(written) = write_scm_rights(hdr.msg_control, hdr.msg_controllen, &numbers) {
        set_msg_controllen(msg, written);
    } else {
        // the caller has no room to report them, so linux closes them and flags the truncation.
        for fd in &numbers {
            let _ = crate::vfs::fdtab::close(task, *fd as usize);
        }
        if let Some(bytes) = unsafe { user_bytes(msg + msghdr::MSG_FLAGS, 4) } {
            let flags_out = hdr.msg_flags | MSG_CTRUNC;
            bytes.copy_from_slice(&flags_out.to_le_bytes());
        }
    }
}

/// write the control-message length `recvmsg` reports back to the caller.
fn set_msg_controllen(msg: u64, written: u64) {
    if let Some(bytes) = unsafe { user_bytes(msg + msghdr::MSG_CONTROLLEN, 8) } {
        bytes.copy_from_slice(&written.to_le_bytes());
    }
}

const RLIMIT_NOFILE_CEILING: u64 = 4096;

fn sys_getrlimit(resource: u64, rlim: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    if rlim == 0 {
        return errno::EFAULT;
    }
    // linux's resource numbers.
    const RLIMIT_NOFILE: u64 = 7;
    const RLIM_INFINITY: u64 = u64::MAX;
    const RLIMIT_STACK: u64 = 3;
    // glibc sizes the main thread's stack from this; "unlimited" gives it nonsense bounds
    let v = match resource {
        RLIMIT_NOFILE => RLIMIT_NOFILE_CEILING,
        RLIMIT_STACK => crate::user::USER_STACK_SIZE as u64,
        _ => RLIM_INFINITY,
    };
    // struct rlimit is two 64-bit words on this ABI.
    let bytes = match unsafe { user_bytes(rlim, 16) } {
        Some(b) => b,
        None => return errno::EFAULT,
    };
    bytes[..8].copy_from_slice(&v.to_le_bytes());
    bytes[8..].copy_from_slice(&v.to_le_bytes());
    0
}

fn sys_setrlimit(resource: u64, rlim: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    if rlim == 0 {
        return errno::EFAULT;
    }
    let bytes = match unsafe { user_bytes(rlim, 16) } {
        Some(b) => b,
        None => return errno::EFAULT,
    };
    let mut cur = [0u8; 8];
    let mut max = [0u8; 8];
    cur.copy_from_slice(&bytes[..8]);
    max.copy_from_slice(&bytes[8..]);
    let (cur, max) = (u64::from_le_bytes(cur), u64::from_le_bytes(max));
    // a soft limit above its hard limit is EINVAL, like linux.
    if cur > max {
        return errno::EINVAL;
    }
    const RLIMIT_NOFILE: u64 = 7;
    if resource == RLIMIT_NOFILE && max > RLIMIT_NOFILE_CEILING {
        return errno::EPERM;
    }
    // accepted and dropped: nothing stores it.
    0
}

fn sys_getsockname(fd: u64, addr: u64, addrlen: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if crate::netlink::is_netlink(&node) {
        return match crate::netlink::sockname(&node) {
            Ok(name) => match write_addr(addr, addrlen, &name) {
                Ok(()) => 0,
                Err(e) => e,
            },
            Err(e) => e.into(),
        };
    }
    if let Some(id) = crate::inet::id_of(&node) {
        let name = match tcpd::local_addr(id) {
            Ok(a) => a,
            Err(e) => return -(e.errno() as i64),
        };
        return match write_inet_addr(addr, addrlen, name) {
            Ok(()) => 0,
            Err(e) => e,
        };
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    match crate::socket::sockname(&core) {
        Ok(name) => match write_addr(addr, addrlen, &name) {
            Ok(()) => 0,
            Err(e) => e,
        },
        Err(e) => e.into(),
    }
}

fn sys_getpeername(fd: u64, addr: u64, addrlen: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if crate::netlink::is_netlink(&node) {
        return match crate::netlink::peername(&node) {
            Ok(name) => match write_addr(addr, addrlen, &name) {
                Ok(()) => 0,
                Err(e) => e,
            },
            Err(e) => e.into(),
        };
    }
    if let Some(id) = crate::inet::id_of(&node) {
        let name = match tcpd::peer_addr(id) {
            Ok(a) => a,
            Err(e) => return -(e.errno() as i64),
        };
        return match write_inet_addr(addr, addrlen, name) {
            Ok(()) => 0,
            Err(e) => e,
        };
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    match crate::socket::peername(&core) {
        Ok(name) => match write_addr(addr, addrlen, &name) {
            Ok(()) => 0,
            Err(e) => e,
        },
        Err(e) => e.into(),
    }
}

fn sys_setsockopt(fd: u64, level: u64, name: u64, val: u64, len: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if crate::netlink::is_netlink(&node) {
        if len > 1024 {
            return errno::EINVAL;
        }
        let value = match unsafe { user_bytes(val, len) } {
            Some(b) => b,
            None => return errno::EFAULT,
        };
        return match crate::netlink::setopt(&node, level as u32, name as u32, value) {
            Ok(()) => 0,
            Err(e) => e.into(),
        };
    }
    if let Some(id) = crate::inet::id_of(&node) {
        if len > 1024 {
            return errno::EINVAL;
        }
        let value = match unsafe { user_bytes(val, len) } {
            Some(b) => b,
            None => return errno::EFAULT,
        };
        return match crate::inet::setopt(id, level as i32, name as i32, value) {
            Ok(()) => 0,
            Err(e) => e,
        };
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    if len > 1024 {
        return errno::EINVAL;
    }
    let value = match unsafe { user_bytes(val, len) } {
        Some(b) => b,
        None => return errno::EFAULT,
    };
    match crate::socket::setopt(&core, level as u32, name as u32, value) {
        Ok(()) => 0,
        Err(crate::vfs::FsError::OperationNotSupported) => errno::ENOPROTOOPT,
        Err(e) => e.into(),
    }
}

fn sys_getsockopt(fd: u64, level: u64, name: u64, val: u64, len: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if crate::netlink::is_netlink(&node) {
        return netlink_getsockopt(&node, level, name, val, len);
    }
    if let Some(id) = crate::inet::id_of(&node) {
        return inet_getsockopt(id, level, name, val, len);
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    if val == 0 {
        return errno::EFAULT;
    }
    // len points at the caller's socklen_t, it is not the length.
    let want = if len == 0 {
        1024
    } else {
        match user_read_u32(len) {
            Some(n) => n as usize,
            None => return errno::EFAULT,
        }
    };
    // the kernel's own buffer is the ceiling.
    let want = want.min(1024);
    if want < 4 {
        return errno::EINVAL;
    }
    // staged in a kernel buffer, copied out after the option settles.
    let mut buf = [0u8; 1024];
    let written = match crate::socket::getopt(&core, level as u32, name as u32, &mut buf[..want])
    {
        Ok(n) => n,
        // An option we do not carry is ENOPROTOOPT, as on Linux. Callers probe for newer
        // ones (zbus asks for SO_PEERPIDFD) and treat any other error as fatal.
        Err(crate::vfs::FsError::OperationNotSupported) => return errno::ENOPROTOOPT,
        Err(e) => return e.into(),
    };
    let dst = match unsafe { user_bytes(val, written as u64) } {
        Some(b) => b,
        None => return errno::EFAULT,
    };
    dst[..written].copy_from_slice(&buf[..written]);
    if len == 0 {
        return 0;
    }
    match user_write_u32(len, written as u32) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn inet_getsockopt(id: u32, level: u64, name: u64, val: u64, len: u64) -> i64 {
    if val == 0 {
        return errno::EFAULT;
    }
    let want = if len == 0 {
        1024
    } else {
        match user_read_u32(len) {
            Some(n) => n as usize,
            None => return errno::EFAULT,
        }
    };
    let want = want.min(1024);
    if want < 4 {
        return errno::EINVAL;
    }
    let mut buf = [0u8; 1024];
    let written = match crate::inet::getopt(id, level as i32, name as i32, &mut buf[..want]) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let dst = match unsafe { user_bytes(val, written as u64) } {
        Some(b) => b,
        None => return errno::EFAULT,
    };
    dst[..written].copy_from_slice(&buf[..written]);
    if len == 0 {
        return 0;
    }
    match user_write_u32(len, written as u32) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn netlink_getsockopt(node: &crate::vfs::VnodeRef, level: u64, name: u64, val: u64, len: u64) -> i64 {
    if val == 0 {
        return errno::EFAULT;
    }
    let want = if len == 0 {
        1024
    } else {
        match user_read_u32(len) {
            Some(n) => n as usize,
            None => return errno::EFAULT,
        }
    };
    let want = want.min(1024);
    if want < 4 {
        return errno::EINVAL;
    }
    let mut buf = [0u8; 1024];
    let written = match crate::netlink::getopt(node, level as u32, name as u32, &mut buf[..want]) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    let dst = match unsafe { user_bytes(val, written as u64) } {
        Some(b) => b,
        None => return errno::EFAULT,
    };
    dst[..written].copy_from_slice(&buf[..written]);
    if len == 0 {
        return 0;
    }
    match user_write_u32(len, written as u32) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_fcntl(fd: u64, request: u64, arg: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    const F_GETFL: u64 = 3;
    const F_SETFL: u64 = 4;
    // linux's FD_CLOEXEC; F_GETFD/F_SETFD read and write it.
    const FD_CLOEXEC: u32 = 1;
    const F_GETFD: u64 = 1;
    const F_SETFD: u64 = 2;
    match request {
        // the access mode comes back too, because that is what F_GETFL means.
        F_GETFL => match crate::vfs::fdtab::fd_flags(task, fd as usize) {
            Ok((access, status)) => (access | status) as i64,
            Err(e) => e.into(),
        },
        // only the bits in the mask are stored.
        F_SETFL => match crate::vfs::fdtab::set_fd_status(task, fd as usize, arg as u32) {
            Ok(()) => 0,
            Err(e) => e.into(),
        },
        // the descriptor's own flags, where FD_CLOEXEC lives.
        F_GETFD => match crate::vfs::fdtab::fd_cloexec(task, fd as usize) {
            Ok(cloexec) => (if cloexec { FD_CLOEXEC } else { 0 }) as i64,
            Err(e) => e.into(),
        },
        F_SETFD => match crate::vfs::fdtab::set_fd_cloexec(
            task,
            fd as usize,
            arg as u32 & FD_CLOEXEC != 0,
        ) {
            Ok(()) => 0,
            Err(e) => e.into(),
        },
        _ => errno::ENOSYS,
    }
}

fn sys_shutdown(fd: u64, how: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if let Some(id) = crate::inet::id_of(&node) {
        return match crate::inet::shutdown(id, how as u32) {
            Ok(()) => 0,
            Err(e) => e,
        };
    }
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    match crate::socket::shutdown(&core, how as u32) {
        Ok(()) => 0,
        Err(e) => e.into(),
    }
}


fn sys_link(
    oldfd: u64,
    old: u64,
    old_len: u64,
    newfd: u64,
    new: u64,
    new_len: u64,
) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    const AT_FDCWD: i64 = -100;
    for f in [oldfd as i32 as i64, newfd as i32 as i64] {
        if f != AT_FDCWD && f < 0 {
            return errno::EBADF;
        }
    }
    let old_path = match user_str(old, old_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let new_path = match user_str(new, new_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let cred = crate::cred::get(task);
    let old_abs = task_abs_path(&old_path);
    let new_abs = task_abs_path(&new_path);
    let node = match crate::vfs::resolve_checked(&old_abs, &cred) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    // a hard link to a directory would create a second route into the tree: EPERM.
    if node.kind() == crate::vfs::NodeKind::Dir {
        return errno::EPERM;
    }
    match crate::vfs::link_checked(&old_abs, &new_abs, &cred) {
        Ok(_) => 0,
        Err(e) => {
                    e.into()
        }
    }
}

fn sys_set_console_terminal(pid: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let euid = crate::cred::get(task).euid;
    if euid != 0 {
        return errno::EPERM as i64;
    }
    crate::framebuffer::set_console_terminal(pid as usize);
    0
}

fn sys_pwrite(fd: u64, buf: u64, len: u64, offset: u64, _a5: u64, _a6: u64) -> i64 {    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mem = match unsafe { user_bytes(buf, len) } {
        Some(m) => m,
        None => return crate::abi::errno::EINVAL,
    };
    // offset is signed on the wire.
    match crate::vfs::fdtab::write_offset(task, fd as usize, mem, offset as i64) {
        Ok(n) => n as i64,
        Err(e) => e.into(),
    }
}

fn sys_pread(fd: u64, buf: u64, len: u64, offset: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mem = match unsafe { user_bytes(buf, len) } {
        Some(m) => m,
        None => return crate::abi::errno::EINVAL,
    };
    match crate::vfs::fdtab::read_offset(task, fd as usize, mem, offset as i64) {
        Ok(n) => n as i64,
        Err(e) => e.into(),
    }
}

fn sys_lseek(fd: u64, offset: u64, whence: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    // offset is signed on the wire; negatives arrive as large u64.
    let offset = offset as i64;
    match crate::vfs::fdtab::seek(task, fd as usize, offset, whence as u32) {
        Ok(pos) => pos as i64,
        Err(e) => e.into(),
    }
}

fn sys_clock_realtime_ms(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // read the RTC fresh per call, not a tick counter.
    crate::rtc::epoch_millis()
}

fn sys_set_time(secs: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // setting the clock is privileged.
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    if !crate::cred::get(task).is_privileged() {
        return errno::EPERM;
    }
    crate::rtc::set_epoch(secs as i64);
    0
}

fn sys_mkdir(path: u64, path_len: u64, mode: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path = match user_str(path, path_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let abs = task_abs_path(&path);
    sys_mkdir_abs(task, &abs, mode)
}

/// Create a directory at an already-absolute path.
pub(super) fn sys_mkdir_abs(task: usize, abs: &str, mode: u64) -> i64 {
    let cred = crate::cred::get(task);
    // mkdir fails when the target exists (no recursion).
    match crate::vfs::resolve_checked(abs, &cred) {
        Ok(_) => return errno::EEXIST,
        Err(crate::vfs::FsError::NotFound) => {}
        Err(e) => return e.into(),
    }
    let want = ((mode as u32) & driver_common::S_PERM_MASK) & !crate::cred::umask_of(task);
    match crate::vfs::create_checked(
        abs,
        crate::vfs::NodeKind::Dir,
        cred.fsuid,
        cred.fsgid,
        want,
        &cred,
    ) {
        Ok(_) => 0,
        Err(e) => e.into(),
    }
}

fn sys_port_allow(lo: u64, hi: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    if lo > hi || hi > 1023 {
        return errno::EINVAL;
    }
    let mut ok = false;
    crate::task::sched::with_current(|t| {
        t.grant_io_ports(lo as u16, hi as u16);
        ok = true;
    });
    if ok {
        crate::task::sched::refresh_io_bitmap();
    }
    0
}

fn sys_irq_bind(irq: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    if irq >= 16 {
        return errno::EINVAL;
    }
    let ep = match crate::task::sched::current_endpoint() {
        Some(e) => e,
        None => return errno::EPERM,
    };
    match crate::interrupts::idt::bind_irq(irq as u8, ep) {
        Ok(()) => 0,
        Err(_) => errno::EPERM,
    }
}

fn sys_irq_unbind(irq: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    crate::interrupts::idt::unbind_irq(irq as u8);
    0
}

fn sys_map_anon(frames: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::map_anon(frames as usize) {
        Some(va) => va as i64,
        // The map is implemented; a failure here means the allocator is out of frames
        None => errno::ENOMEM,
    }
}

fn sys_map_anon_at(frames: u64, va: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::map_anon_at_lazy(frames as usize, va as usize) {
        Ok(placed) => placed as i64,
        Err(e) => e,
    }
}

fn sys_map_phys(phys: u64, frames: u64, flags: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::map_phys(phys, frames as usize, flags) {
        Some(va) => va as i64,
        None => crate::abi::errno::EPERM,
    }
}

fn sys_shm_create(frames: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::shm_create(frames as usize) {
        Ok(handle) => handle as i64,
        Err(e) => e,
    }
}

fn sys_shm_map(handle: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::shm_map(handle) {
        Ok(va) => va as i64,
        Err(e) => e,
    }
}

fn sys_shm_destroy(handle: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::shm_destroy(handle) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

/// sysv `shmget(key, size, flags)`. the key is signed like the abi presents it
fn sys_shmget(key: u64, size: u64, flags: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::sysv_shmget(key as i64, size, flags) {
        Ok(h) => h as i64,
        Err(e) => e,
    }
}

/// sysv `shmat(shmid, addr, shmflg)`. `addr` must be zero
fn sys_shmat(shmid: u64, addr: u64, _shmflg: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::sysv_shmat(shmid, addr) {
        Ok(va) => va as i64,
        Err(e) => e,
    }
}

/// sysv `shmdt(shmaddr)`: the address is the base `shmat` returned.
fn sys_shmdt(va: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::sysv_shmdt(va as usize) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

/// sysv `shmctl(shmid, cmd, buf)`. only `IPC_RMID` (0) is implemented
fn sys_shmctl_r(shmid: u64, cmd: u64, _buf: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    const IPC_RMID: u64 = 0;
    if cmd != IPC_RMID {
        return crate::abi::errno::ENOSYS;
    }
    match crate::memory::user_map::sysv_shmctl_rmid(shmid) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn sys_pselect6(
    nfds: u64,
    rfds: u64,
    wfds: u64,
    efds: u64,
    timeout: u64,
    sigmask: u64,
) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    // with a caller mask, pselect is a SIG_SETMASK swap, wait, restore.
    let mut prev = 0u64;
    if sigmask != 0 {
        let mut want = 0u64;
        if !unsafe { read_u64(sigmask, &mut want) } {
            return crate::abi::errno::EFAULT;
        }
        if crate::sig::sigprocmask(
            task,
            crate::sig::SIG_SETMASK,
            Some(want),
            Some(&mut prev),
        ) < 0
        {
            return crate::abi::errno::EINVAL;
        }
    }

    // one fd_set is 128 bytes of bitmap.
    const FD_SETSIZE: usize = 1024;
    if nfds as usize > FD_SETSIZE {
        return crate::abi::errno::EINVAL;
    }
    let setsz = FD_SETSIZE / 8;

    // the three sets are inputs; readiness is reported by clearing bits.
    let mut sets: [Option<alloc::vec::Vec<u8>>; 3] = [None, None, None];
    for (i, addr) in [rfds, wfds, efds].iter().enumerate() {
        if *addr == 0 {
            continue;
        }
        match unsafe { user_bytes(*addr, setsz as u64) } {
            Some(m) => sets[i] = Some(m.to_vec()),
            None => return crate::abi::errno::EINVAL,
        }
    }

    // milliseconds, or -1 for forever.
    let tmo: i64 = if timeout == 0 {
        -1
    } else {
        let sz = 2 * core::mem::size_of::<u64>();
        let mem = match unsafe { user_bytes(timeout, sz as u64) } {
            Some(m) => m,
            None => return crate::abi::errno::EINVAL,
        };
        let sec = i64::from_ne_bytes([mem[0], mem[1], mem[2], mem[3], mem[4], mem[5], mem[6], mem[7]]);
        let nsec = i64::from_ne_bytes([
            mem[8], mem[9], mem[10], mem[11], mem[12], mem[13], mem[14], mem[15],
        ]);
        if sec < 0 || nsec < 0 {
            return crate::abi::errno::EINVAL;
        }
        let ms = sec.saturating_mul(1000) + (nsec + 999_999) / 1_000_000;
        ms.clamp(0, i64::from(u32::MAX)) as i64
    };

    // fold the three bitmaps into one pollfd array.
    let mut polls: alloc::vec::Vec<PollFd> = alloc::vec::Vec::new();
    for fd in 0..nfds as usize {
        let mut events = 0u16;
        for (i, set) in sets.iter().enumerate() {
            if let Some(bits) = set {
                if bits[fd / 8] & (1 << (fd % 8)) != 0 {
                    events |= match i {
                        0 => driver_common::POLLIN,
                        1 => driver_common::POLLOUT,
                        _ => 0, // exceptional: never requested
                    };
                }
            }
        }
        if events != 0 {
            polls.push(PollFd {
                fd: fd as i32,
                events,
                revents: 0,
            });
        }
    }

    let ret = wait_on_polls(task, &mut polls, tmo);

    // restore the caller's mask first, whatever the wait said.
    if sigmask != 0 {
        crate::sig::sigprocmask(task, crate::sig::SIG_SETMASK, Some(prev), None);
    }
    if ret < 0 {
        return ret;
    }

    // report by clearing every set, then keeping the fired bits.
    for (i, set) in sets.iter_mut().enumerate() {
        let Some(bits) = set.as_mut() else { continue };
        let ready_on_this = match i {
            0 => driver_common::POLLIN,
            1 => driver_common::POLLOUT,
            _ => 0,
        };
        for fd in 0..nfds as usize {
            let bit = 1u8 << (fd % 8);
            if bits[fd / 8] & bit == 0 {
                continue;
            }
            let fired = polls
                .iter()
                .any(|p| p.fd as usize == fd && p.revents & ready_on_this != 0);
            if !fired {
                bits[fd / 8] &= !bit;
            }
        }
        if let Some(bits) = set.as_ref() {
            let addr = [rfds, wfds, efds][i];
            // safety: addr and setsz were validated when the set was read.
            if let Some(dst) = unsafe { user_bytes(addr, setsz as u64) } {
                dst.copy_from_slice(bits.as_slice());
            }
        }
    }

    ret
}

fn sys_dup(oldfd: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    match crate::vfs::fdtab::dup(task, oldfd as usize) {
        Ok(fd) => fd as i64,
        Err(e) => e.into(),
    }
}

fn sys_dupfd(oldfd: u64, floor: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    // a floor this large is not a real request and walks the table forever.
    if floor > 1 << 20 {
        return errno::EINVAL;
    }
    match crate::vfs::fdtab::dup_at_least(task, oldfd as usize, floor as usize) {
        Ok(fd) => fd as i64,
        Err(e) => e.into(),
    }
}

fn sys_dup2(oldfd: u64, newfd: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    match crate::vfs::fdtab::dup2(task, oldfd as usize, newfd as usize) {
        Ok(fd) => fd as i64,
        Err(e) => e.into(),
    }
}

fn sys_ttyname(fd: u64, buf: u64, len: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    if len == 0 {
        return errno::EINVAL;
    }
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    // not a terminal.
    if !node.is_terminal() {
        return errno::ENOTTY;
    }
    // a terminal devfs never published.
    let Some(path) = crate::vfs::devfs::path_of(&node) else {
        return errno::ENOENT;
    };
    // +1 for the NUL, which counts in the reported length.
    let needed = path.len() as u64 + 1;
    if needed > len {
        return errno::ERANGE;
    }
    if !crate::memory::user_map::ensure_user_write(buf as usize, needed as usize) {
        return errno::EFAULT;
    }
    let dst = buf as *mut u8;
    // safety: validate_range proved the bytes at buf are mapped and writable.
    unsafe {
        core::ptr::copy_nonoverlapping(path.as_ptr(), dst, path.len());
        *dst.add(path.len()) = 0;
    }
    needed as i64
}

fn sys_fb_info(buf: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let sz = core::mem::size_of::<FbInfo>();
    if !crate::memory::user_map::ensure_user_write(buf as usize, sz) {
        return errno::EINVAL;
    }
    let Some(fb) = crate::framebuffer::get() else {
        return errno::ENOSYS;
    };
    let g = fb.geometry();
    let info = FbInfo {
        phys: g.phys as u64,
        size: g.size as u64,
        offset: g.offset as u32,
        width: g.width as u32,
        height: g.height as u32,
        pitch: g.pitch as u32,
        bpp: g.bpp as u32,
        red_pos: g.red_pos as u32,
        red_size: g.red_size as u32,
        green_pos: g.green_pos as u32,
        green_size: g.green_size as u32,
        blue_pos: g.blue_pos as u32,
        blue_size: g.blue_size as u32,
    };
    // safety: [buf, buf+size) validated as mapped user memory above.
    unsafe {
        core::ptr::write_unaligned(buf as *mut FbInfo, info);
    }
    0
}

fn sys_console_detach(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    crate::console::detach();
    0
}

fn sys_console_attach(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    crate::console::init();
    0
}

fn sys_dma_alloc(frames: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::dma_alloc(frames as usize) {
        Some(va) => va as i64,
        None => errno::ENOSYS,
    }
}

fn sys_dma_free(va: u64, frames: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    match crate::memory::user_map::dma_free(va as usize, frames as usize) {
        Ok(()) => 0,
        Err(_) => errno::EINVAL,
    }
}

// msr setup + assembly entry stub

const MSR_EFER: u32 = 0xC000_0080;
const EFER_SCE: u64 = 1 << 0;
const MSR_LSTAR: u32 = 0xC000_0082;
const MSR_SFMASK: u32 = 0xC000_0084;
const MSR_STAR: u32 = 0xC000_0081;

const SYSCALL_RFLAGS_MASK: u64 = (1 << 9) | (1 << 8) | (1 << 10) | (1 << 14);

unsafe fn wrmsr(msr: u32, value: u64) {
    asm!(
        "wrmsr",
        in("ecx") msr,
        in("eax") value as u32,
        in("edx") (value >> 32) as u32,
        options(nostack)
    );
}

pub(crate) unsafe fn arm_syscall_cpu(cpu: usize) {
    let entry = match cpu {
        0 => syscall_entry_0 as usize,
        1 => syscall_entry_1 as usize,
        2 => syscall_entry_2 as usize,
        3 => syscall_entry_3 as usize,
        4 => syscall_entry_4 as usize,
        5 => syscall_entry_5 as usize,
        6 => syscall_entry_6 as usize,
        7 => syscall_entry_7 as usize,
        _ => panic!("cpu {} beyond MAX_CPUS cannot take syscalls", cpu),
    };

    let kcode_sel = super::interrupts::gdt::KERNEL_CODE as u64;
    // SYSRET: CS = STAR[63:48]+16, SS = STAR[63:48]+8.
    let sysret_base = (super::interrupts::gdt::USER_DATA - 8) as u64 & 0xFFFF;

    let star = (sysret_base << 48) | (kcode_sel << 32);

    // read-modify-write EFER to set SCE without disturbing long mode bits.
    let efer_lo: u32;
    let efer_hi: u32;
    asm!("rdmsr", in("ecx") MSR_EFER, out("eax") efer_lo, out("edx") efer_hi, options(nostack));
    let efer = ((efer_hi as u64) << 32) | efer_lo as u64;
    wrmsr(MSR_EFER, efer | EFER_SCE);

    wrmsr(MSR_STAR, star);
    wrmsr(MSR_LSTAR, entry as u64);
    wrmsr(MSR_SFMASK, SYSCALL_RFLAGS_MASK);
}


core::arch::global_asm!(
    ".section .text",
    // per-cpu syscall entry.
    ".globl syscall_entry_0",
    ".globl syscall_entry_1",
    ".globl syscall_entry_2",
    ".globl syscall_entry_3",
    ".globl syscall_entry_4",
    ".globl syscall_entry_5",
    ".globl syscall_entry_6",
    ".globl syscall_entry_7",
    ".type syscall_entry_0, @function",
        "syscall_entry_0:",
    "mov [rip + {pcpu} + 8], rsp",
    "mov rsp, [rip + {pcpu} + 0]",
    "push qword ptr 0",
    "push qword ptr [rip + {pcpu} + 8]",
    "jmp syscall_common",
        "syscall_entry_1:",
    "mov [rip + {pcpu} + 24], rsp",
    "mov rsp, [rip + {pcpu} + 16]",
    "push qword ptr 0",
    "push qword ptr [rip + {pcpu} + 24]",
    "jmp syscall_common",
        "syscall_entry_2:",
    "mov [rip + {pcpu} + 40], rsp",
    "mov rsp, [rip + {pcpu} + 32]",
    "push qword ptr 0",
    "push qword ptr [rip + {pcpu} + 40]",
    "jmp syscall_common",
        "syscall_entry_3:",
    "mov [rip + {pcpu} + 56], rsp",
    "mov rsp, [rip + {pcpu} + 48]",
    "push qword ptr 0",
    "push qword ptr [rip + {pcpu} + 56]",
    "jmp syscall_common",
        "syscall_entry_4:",
    "mov [rip + {pcpu} + 72], rsp",
    "mov rsp, [rip + {pcpu} + 64]",
    "push qword ptr 0",
    "push qword ptr [rip + {pcpu} + 72]",
    "jmp syscall_common",
        "syscall_entry_5:",
    "mov [rip + {pcpu} + 88], rsp",
    "mov rsp, [rip + {pcpu} + 80]",
    "push qword ptr 0",
    "push qword ptr [rip + {pcpu} + 88]",
    "jmp syscall_common",
        "syscall_entry_6:",
    "mov [rip + {pcpu} + 104], rsp",
    "mov rsp, [rip + {pcpu} + 96]",
    "push qword ptr 0",
    "push qword ptr [rip + {pcpu} + 104]",
    "jmp syscall_common",
        "syscall_entry_7:",
    "mov [rip + {pcpu} + 120], rsp",
    "mov rsp, [rip + {pcpu} + 112]",
    "push qword ptr 0",
    "push qword ptr [rip + {pcpu} + 120]",
    "jmp syscall_common",
    "syscall_common:",
    // entry state: rax = nr, rcx = user rip, r11 = user rflags.
    "push r11",                              // user rflags
    "push qword ptr 0x18",                       // user cs placeholder
    "push rcx",                              // user rip
    "push rax",                              // syscall nr
    "push rbp",
    "push rbx",
    "push r15",
    "push r14",
    "push r13",
    "push r12",
    "push r10",
    "push r9",
    "push r8",
    "push rdi",
    "push rsi",
    "push rdx",
    "push rcx",
    "push rax",
    // samsara_dispatch(nr, a1..a6): rdi rsi rdx rcx r8 r9 [stack]
    "mov rdi, [rsp + 112]",                  // nr
    "mov rsi, [rsp + 32]",                   // a1 = user rdi
    "mov rdx, [rsp + 24]",                   // a2 = user rsi
    "mov rcx, [rsp + 16]",                   // a3 = user rdx
    "mov r8,  [rsp + 56]",                   // a4 = user r10
    "mov r9,  [rsp + 40]",                   // a5 = user r8
    "push qword ptr [rsp + 48]",                 // a6 = user r9
    "call {dispatch}",
    // after the ret, rsp points at a6; the original-rax slot is at [rsp+8].
    "mov [rsp + 8], rax",					// stash result in original-rax slot
    "add rsp, 8",							// drop 7th argument
    // signal delivery hook: hand samsara_post_syscall the trap frame base.
    "mov rdi, rsp",
    "call {post}",
    "mov [rsp], rax",
    "pop rax",
    "pop rcx",
    "pop rdx",
    "pop rsi",
    "pop rdi",
    "pop r8",
    "pop r9",
    "pop r10",
    "pop r12",
    "pop r13",
    "pop r14",
    "pop r15",
    "pop rbx",
    "pop rbp",
    "add rsp, 8",                            // discard syscall nr
    "pop rcx",                               // user rip
    "add rsp, 8",                            // discard user cs placeholder
    "pop r11",                               // user rflags
    "pop rsp",                               // back to the user stack
    "sysretq",
    ".size syscall_entry, . - syscall_entry",
    pcpu = sym crate::task::sched::PCPU,
    dispatch = sym samsara_dispatch,
    post = sym samsara_post_syscall,
);

// the multi-cpu stubs use per-cpu scratch slots in crate::task::sched::PCPU.
