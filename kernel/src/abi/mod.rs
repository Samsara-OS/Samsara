// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Samsara's system call ABI.

use crate::sig::samsara_post_syscall;
use alloc::boxed::Box;
use alloc::string::String;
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
    pub const EEXIST: i64 = -17;
    pub const ENOTDIR: i64 = -20;
    pub const EISDIR: i64 = -21;
    pub const ENOTEMPTY: i64 = -39;
    pub const EPIPE: i64 = -32;
    pub const ENOSYS: i64 = -38;
    pub const EIO: i64 = -5;
    pub const EAGAIN: i64 = -11;
    pub const EBADF: i64 = -9;
    pub const EFAULT: i64 = -14;
    pub const ENODEV: i64 = -19;
    pub const ERANGE: i64 = -34;
    pub const ELOOP: i64 = -40;
    pub const ENXIO: i64 = -6;
    pub const ENAMETOOLONG: i64 = -36;

    // Socket errors, matching `driver_common::FsError`.
    pub const ENOTSOCK: i64 = -88;
    pub const EDESTADDRREQ: i64 = -89;
    pub const EMSGSIZE: i64 = -90;
    /// Protocol does not match the socket type (POSIX `EPROTOTYPE`).
    pub const EPROTOTYPE: i64 = -91;
    pub const EOPNOTSUPP: i64 = -95;
    pub const EAFNOSUPPORT: i64 = -97;
    pub const EADDRINUSE: i64 = -98;
    pub const EISCONN: i64 = -106;
    pub const ENOTCONN: i64 = -107;
    pub const ECONNREFUSED: i64 = -111;
    pub const EALREADY: i64 = -114;
    pub const EINPROGRESS: i64 = -115;
}

/// Stable system call numbers. Never renumber; only append.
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
    /// Map a physical device-memory range into this process (MMIO for drivers).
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
    /// `execve(2)`: `(path, path_len, argv) -> never` on success.
    pub const EXECVE: u64 = 94;
    pub const DUPFD: u64 = 95;
    pub const RMDIR: u64 = 96;
    pub const RENAME: u64 = 97;
    pub const LINK: u64 = 98;

    // ---- sockets ------------------------------------------------------------

    /// Create a socket: `(domain, type, protocol) -> fd`.
    pub const SOCKET: u64 = 99;
    /// Create a connected pair: `(domain, type, protocol, fds: ptr<[i32; 2]>) -> 0`.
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

/// Maximum stable syscall number reserved by the ABI.
pub const NR_MAX: usize = 4096;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MsgFrame {
    pub tag: u32,
    pub from: u32,
    pub call_id: u64,
    /// Twelve argument words; protocol-defined meaning.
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
    if nr >= NR_MAX as u64 {
        return errno::ENOSYS;
    }
    match unsafe { SYSCALL_TABLE[nr as usize] } {
        Some(f) => f(a1, a2, a3, a4, a5, a6),
        None => errno::ENOSYS,
    }
}

pub const KERNEL_VERSION_STRING: &[u8] =
    b"Samsara/Nutcracker 0.1.0; (C) 2026 Harsh Nikarsa; GPLv3+\n";

// Default syscall implementations

fn validate_range(ptr: usize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let first = ptr & !0xFFF;
    let last = (ptr + len - 1) & !0xFFF;
    for page in (first..=last).step_by(0x1000) {
        if crate::memory::vmm::translate_current(page).is_none() {
            return page.saturating_sub(ptr).min(len);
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
    crate::io::uart::write(bytes);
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
    if safe == 0 {
        return 0;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(KERNEL_VERSION_STRING.as_ptr(), buf as *mut u8, safe);
    }
    safe as i64
}

fn sys_gethostname(buf: u64, len: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    const NAME: &[u8] = b"localhost";
    // Linux truncates rather than failing when the buffer is too small, and
    let want = if len == 0 {
        0
    } else {
        (len as usize).min(NAME.len() + 1)
    };
    let safe = validate_range(buf as usize, want);
    if safe == 0 {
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
    // A thread returning from its entry point arrives here, and it is a thread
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

    // File metadata + credentials / permissions surface.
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
    // The credential getters.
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

    // Signal surface.
    register(nr::NANOSLEEP, sys_nanosleep);
    register(nr::SIGACTION, sys_sigaction);
    register(nr::SIGPROCMASK, sys_sigprocmask);
    register(nr::SIGSUSPEND, sys_sigsuspend);
    register(nr::SIGALTSTACK, sys_sigaltstack);
    register(nr::SIGRETURN, sys_sigreturn);
    register(nr::SIGPENDING, sys_sigpending);
    register(nr::GET_PID, sys_get_pid);

    // Microkernel surface: IPC, processes, interrupts and memory grants.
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
    // Counted from the table rather than written down, because a hand-maintained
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

// File descriptor syscall implementations

/// # Safety
unsafe fn user_bytes(buf: u64, len: u64) -> Option<&'static mut [u8]> {
    let len = len.min(1 << 20) as usize;
    // A zero-length buffer is a real case -- `ioctl(fd, TIOCSCTTY, 0)` and
    if len == 0 {
        return Some(&mut []);
    }
    let ptr = buf as usize;
    // Validate every page in range through the current address space.
    let first = ptr & !0xFFF;
    let last = (ptr + len - 1) & !0xFFF;
    for page in (first..=last).step_by(0x1000) {
        crate::memory::vmm::translate_current(page)?;
    }
    Some(core::slice::from_raw_parts_mut(buf as *mut u8, len))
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

fn task_abs_path(path: &str) -> alloc::string::String {
    if path.starts_with('/') || path.is_empty() {
        alloc::string::String::from(path)
    } else {
        alloc::format!("{}/{}", crate::task::sched::current_cwd(), path)
    }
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
    let flags = flags as u32;
    let accmode = flags & crate::vfs::O_ACCMODE;
    let bytes = match unsafe { user_bytes(path, path_len) } {
        Some(b) => b,
        None => return crate::abi::errno::EINVAL,
    };
    let path_str = match core::str::from_utf8(bytes) {
        Ok(s) => s.trim_end_matches('\0'),
        Err(_) => return crate::abi::errno::EINVAL,
    };
    let cred = crate::cred::get(task);

    // Resolve (the final component is *not* access-checked by the resolver).
    // Relative paths resolve against the calling process's working directory.
    let abs = task_abs_path(path_str);

    // The pty multiplexer allocates on open, so it is intercepted before the
    // ordinary path walk: there is no node to resolve to a terminal.
    if abs == "/dev/ptmx" {
        return match open_ptmx(task, accmode, flags & crate::vfs::F_SETFL_MASK, flags & crate::vfs::O_CLOEXEC != 0) {
            Some(fd) => fd,
            None => errno::ENOMEM,
        };
    }

    // `/dev/tty` names the calling session's controlling terminal, so which node
    if abs == "/dev/tty" {
        return open_ctty(task, accmode, flags & crate::vfs::F_SETFL_MASK, flags & crate::vfs::O_CLOEXEC != 0);
    }

    // Whether `O_CREAT` just made this file, which decides what `O_EXCL` means
    let mut just_created = false;

    let node = match crate::vfs::resolve_checked(&abs, &cred) {
        Ok(n) => n,
        Err(crate::vfs::FsError::NotFound) if flags & crate::vfs::O_CREAT != 0 => {
            let want = ((mode as u32) & driver_common::S_PERM_MASK) & !crate::cred::umask_of(task);
            match crate::vfs::create_checked(
                &abs,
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

    // O_CREAT|O_EXCL: the file must not already exist.
    if !just_created
        && flags & (crate::vfs::O_CREAT | crate::vfs::O_EXCL)
            == crate::vfs::O_CREAT | crate::vfs::O_EXCL
    {
        return crate::abi::errno::EEXIST;
    }

    // Check the requested access modes against the resolved file.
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

    if flags & crate::vfs::O_TRUNC != 0 {
        if node.kind() == crate::vfs::NodeKind::File {
            if let Err(e) = node.truncate() {
                return e.into();
            }
        }
    }

    acquire_controlling_tty(task, &node);

    crate::vfs::fdtab::install_full_cloexec(
        task,
        node,
        accmode,
        flags & crate::vfs::F_SETFL_MASK,
        flags & crate::vfs::O_CLOEXEC != 0,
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
    // The session's own terminal first, then the descriptor fallback.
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
    // Published as `/dev/pts/<n>`, which is the path `ptsname(3)` reports.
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
    // Bounded so a caller cannot make this walk the whole descriptor space, and
    const MAX_IOV: u64 = 1024;
    if iovcnt > MAX_IOV {
        return errno::EINVAL;
    }
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    // Decoded first, so a bad descriptor is not discovered halfway through and
    // the buffers of the first few are consumed with nothing to show for it.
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
        // One page at a time: a segment larger than a megabyte is read in
        let mut done = 0u64;
        while done < len {
            let chunk = (len - done).min(1 << 20);
            let dst = match unsafe { user_bytes(base + done, chunk) } {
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
                // End of file. What has been read is the answer; the rest of the
                // vector is left alone, exactly as `read` would.
                return total as i64;
            }
            total += n as u64;
            done += n as u64;
            if (n as u64) < chunk {
                // A short read means there is nothing more right now.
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
    let mem = match unsafe { user_bytes(buf, len) } {
        Some(m) => m,
        None => {
            return crate::abi::errno::EINVAL;
        }
    };
    loop {
        match crate::vfs::fdtab::read(task, fd as usize, mem) {
            Ok(n) => {
                return n as i64;
            }
            Err(e) if e.is_interrupted() => {
                // `EINTR`: retry transparently when every deliverable signal
                // requested `SA_RESTART`, otherwise surface it.
                if crate::sig::should_restart() {
                    crate::sig::defer_pending();
                    continue;
                }
                return crate::abi::errno::EINTR;
            }
            Err(e) => {
                return e.into();
            }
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
    // Nothing here loops on a short count, and for a terminal that is correct:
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

    // The two blocks below are handed to programs compiled against a real
    const _FB_FIX_LEN: () = assert!(core::mem::size_of::<FbFixScreeninfo>() == 80);
    const _FB_VAR_LEN: () = assert!(core::mem::size_of::<FbVarScreeninfo>() == 160);
    // And the offsets that the offset-based arithmetic in the fbdev video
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
        /// Acceleration flags. Zero: no hardware acceleration.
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
        /// Physical base of an MMIO region. Zero: this is memory, not registers.
        pub mmio_start: usize,
        /// Length of the MMIO region. Zero: none.
        pub mmio_len: u32,
        pub accel: u32,
        pub capabilities: u16,
        pub reserved: [u16; 2],
    }

    impl FbFixScreeninfo {
        pub fn from_geometry(g: &FbGeometry) -> Self {
            FbFixScreeninfo {
                id: [0; 16],
                // The physical base, page-aligned by construction.
                smem_start: g.phys,
                smem_len: g.map_len as u32,
                type_: FB_TYPE_PACKED_PIXELS,
                type_aux: 0,
                visual: FB_VISUAL_TRUECOLOR,
                // Zero on all three, and that is the true answer rather than a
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
            // The virtual resolution equals the visible one: there is no
            FbVarScreeninfo {
                xres: g.width as u32,
                yres: g.height as u32,
                xres_virtual: g.width as u32,
                yres_virtual: g.height as u32,
                xoffset: 0,
                yoffset: 0,
                bits_per_pixel: g.bpp as u32,
                // The colour channel placement is not optional.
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
                // Zeroed is correct for every remaining field: no greyscale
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

/// Return the ABI argument size for an ioctl request.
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
        // These all take or return a single `int`/`pid_t`.
        TIOCGPGRP | TIOCSPGRP | TIOCGSID | FIONREAD | TCXONC | TCFLSH | TIOCGPTN => Some(4),
        // `TIOCSPTLCK` unlocks a pty slave so it can be opened.
        TIOCSPTLCK => Some(4),
        TCSBRK => Some(4),
        // `TIOCSCTTY` is the one request whose argument is a *pointer* rather than
        TIOCSCTTY => Some(0),
        FBIOGET_VSCREENINFO | FBIOPUT_VSCREENINFO | FBIOPAN_DISPLAY => {
            Some(core::mem::size_of::<FbVarScreeninfo>())
        }
        FBIOGET_FSCREENINFO => Some(core::mem::size_of::<FbFixScreeninfo>()),
        FBIOGET_FBTAKER => Some(8),
        // lwipd's one device probe, `_IO('N','i')` (see `vfs::nic`): eight
        NIC_GET_INFO => Some(8),
        // Linux input devices, `_IO*('E', ...)`.
        _ if cmd >> IOC_TYPE_SHIFT & IOC_TYPE_MASK == EVDEV_IOCTL_TYPE => {
            // Bounded like every other length here, and for the same reason: this
            // is how many bytes get copied between the caller and the driver.
            Some(((cmd >> IOC_SIZE_SHIFT) & IOC_SIZE_MASK).min(4096) as usize)
        }
        _ => None,
    }
}

fn ioctl_arg_is_value(cmd: u32) -> bool {
    if cmd >> IOC_TYPE_SHIFT & IOC_TYPE_MASK != EVDEV_IOCTL_TYPE {
        return false;
    }
    let nr = cmd & 0xff;
    (0x90..=0x9f).contains(&nr)
}

fn dispatch_value_ioctl(task: usize, fd: u64, cmd: u32, arg: u64) -> i64 {
    let width = ((cmd >> IOC_SIZE_SHIFT) & IOC_SIZE_MASK) as u64;
    let width = width.clamp(1, 8) as usize;
    let mut data = alloc::vec![0u8; width];
    data[..width].copy_from_slice(&arg.to_le_bytes()[..width]);
    let node = match crate::vfs::fdtab::get(task, fd as usize) {
        Ok(node) => node,
        Err(e) => return e.into(),
    };
    match node.ioctl(cmd, &mut data) {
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

fn sys_ioctl(fd: u64, request: u64, arg: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(task) => task,
        Err(e) => return e,
    };
    let cmd = request as u32;
    if request != cmd as u64 {
        return errno::EINVAL;
    }
    let len = match ioctl_arg_len(cmd) {
        Some(len) => len,
        None => return errno::ENOTTY,
    };
    // Some requests carry their argument *in* the word rather than behind it.
    if ioctl_arg_is_value(cmd) {
        return dispatch_value_ioctl(task, fd, cmd, arg);
    }
    // Stash the raw argument for `TIOCSCTTY`, the one request that takes a
    IOCTL_ARG.store(arg, core::sync::atomic::Ordering::Relaxed);
    let user = match unsafe { user_bytes(arg, len as u64) } {
        Some(user) => user,
        None => return errno::EINVAL,
    };
    // Drivers operate only on a bounded kernel-side copy; this prevents a
    // driver from retaining or racing a userspace pointer.
    let mut data = alloc::vec::Vec::from(&*user);
    let node = match crate::vfs::fdtab::get(task, fd as usize) {
        Ok(node) => node,
        Err(e) => return e.into(),
    };
    match node.ioctl(cmd, &mut data) {
        Ok(()) => {
            user.copy_from_slice(&data);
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

#[repr(C)]
struct PollFd {
    fd: i32,
    events: u16,
    revents: u16,
}

const MAX_POLLFDS: usize = 128;

fn ms_to_ticks(ms: u64) -> u64 {
    ms.saturating_add(9) / 10
}

const POLL_MAX_SPINS: u32 = 4;

fn sys_poll(fds: u64, nfds: u64, timeout_ms: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // TEMP trace: the freeze the GTK/X session hits. The per-call entry line
    // plus the heartbeat in on_timer_tick put the last syscall class before a
    // stall on the serial log. Remove the whole temporary block with it.
    crate::log::kdebug!(
        "TR poll nfds={} tmo={} pid={} {}",
        nfds,
        timeout_ms as i64,
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        crate::task::sched::current_name()
    );
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    // `timeout_ms` is interpreted as signed: -1 = wait indefinitely.
    let tmo = timeout_ms as i64;
    let n = nfds as usize;
    if n > MAX_POLLFDS {
        return crate::abi::errno::EINVAL;
    }

    // No descriptors: never ready; honor the timeout as a plain sleep.
    if n == 0 {
        if tmo < 0 {
            loop {
                crate::task::sched::block_until(None);
                if crate::sig::deliverable_now() {
                    return if crate::sig::should_restart() {
                        crate::sig::defer_pending();
                        0
                    } else {
                        crate::abi::errno::EINTR
                    };
                }
            }
        }
        if tmo > 0 && crate::task::sched::sleep_ticks_interruptible(ms_to_ticks(tmo as u64)) {
            return crate::abi::errno::EINTR;
        }
        return 0;
    }

    let sz = n * core::mem::size_of::<PollFd>();
    let mem = match unsafe { user_bytes(fds, sz as u64) } {
        Some(m) => m,
        None => return crate::abi::errno::EINVAL,
    };

    // Kernel-side snapshot; `revents` starts zeroed so nothing stale is ever
    // reported back to the caller.
    let mut polls: alloc::vec::Vec<PollFd> = alloc::vec::Vec::with_capacity(n);
    let pfsize = core::mem::size_of::<PollFd>();
    for i in 0..n {
        let off = i * pfsize;
        polls.push(PollFd {
            fd: i32::from_ne_bytes([mem[off], mem[off + 1], mem[off + 2], mem[off + 3]]),
            events: u16::from_ne_bytes([mem[off + 4], mem[off + 5]]),
            revents: 0,
        });
    }

    let ret = wait_on_polls(task, &mut polls, tmo);

    // Write the results back before reporting the count, so a caller that sees
    // a non-zero return always finds revents populated.
    for (i, p) in polls.iter().enumerate() {
        let off = i * pfsize + 6;
        mem[off..off + 2].copy_from_slice(&p.revents.to_ne_bytes());
    }
    ret
}

fn wait_on_polls(task: usize, polls: &mut alloc::vec::Vec<PollFd>, tmo: i64) -> i64 {
    let n = polls.len();

    let deadline: Option<u64> = if tmo > 0 {
        Some(crate::time::ticks() + ms_to_ticks(tmo as u64))
    } else {
        None
    };

    // Consecutive rounds in which a node claimed to be ready while parking.
    let mut spins = 0u32;

    loop {
        // A deliverable signal interrupts the wait (`EINTR`), or restarts it
        // transparently when every deliverable handler asked for `SA_RESTART`.
        if crate::sig::deliverable_now() {
            if crate::sig::should_restart() {
                crate::sig::defer_pending();
            } else {
                return crate::abi::errno::EINTR;
            }
        }

        // Snapshot the target vnodes so a descriptor closed mid-poll is stable
        // across the whole iteration.
        let mut nodes: alloc::vec::Vec<Option<(crate::vfs::VnodeRef, u32)>> =
            alloc::vec::Vec::with_capacity(n);
        for p in polls.iter() {
            if p.fd < 0 {
                nodes.push(None);
                continue;
            }
            nodes.push(crate::vfs::fdtab::get_with_access(task, p.fd as usize).ok());
        }

        // Compute readiness; `POLLNVAL` for bad descriptors, and a descriptor
        // opened without read/write access can never satisfy the masked side.
        let mut ready = 0usize;
        for (i, p) in polls.iter_mut().enumerate() {
            let rev = match &nodes[i] {
                None => driver_common::POLLNVAL,
                Some((node, access)) => {
                    let full = node.poll_events(p.events);
                    let mut r = full & p.events;
                    // EOF / error are always reported, requested or not.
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
        if tmo == 0 {
            return 0;
        }
        if let Some(dl) = deadline {
            if crate::time::ticks() >= dl {
                return 0;
            }
        }

        // Park on every pollable that is still not ready.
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
            // A node reported ready while parking: drop the registrations we
            // just made and re-probe from the top.
            for slot in &nodes {
                if let Some((node, _)) = slot {
                    node.poll_cancel(task);
                }
            }
            spins += 1;
            if spins < POLL_MAX_SPINS {
                continue;
            }
            // The node keeps reporting ready while parking, and the probe keeps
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

        // Block until a registered waiter fires or the timeout deadline passes.
        crate::task::sched::clear_timeout();
        crate::task::sched::block_until(deadline);
        crate::task::sched::clear_timeout();

        // Drop our registrations; the loop re-probes readiness from scratch.
        for slot in &nodes {
            if let Some((node, _)) = slot {
                node.poll_cancel(task);
            }
        }
    }
}

// Stat / permission / credential syscalls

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
    _pad: u32,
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
    node.mode() | node.kind().s_ifmt()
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
            dev: node.device(),
            _pad: 0,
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
    // Linux's PROT_* bits, unmodified, so a program computing them from its own
    // <sys/mman.h> agrees with us.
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
    // Only a node that declares a physical range can be mapped this way.
    let (base_phys, base_len) = match node.mmap_phys() {
        Some(r) => r,
        None => return errno::ENODEV,
    };
    // Reject a request that runs off the end of the device rather than
    let end = match offset.checked_add(len) {
        Some(e) if e <= base_len => e,
        _ => return errno::EINVAL,
    };
    // Map a device range as uncached and write-through.
    let mut flags = crate::memory::vmm::USER_ACCESSIBLE
        | crate::memory::vmm::NO_EXECUTE
        | crate::memory::vmm::CACHE_DISABLE
        | crate::memory::vmm::WRITE_THROUGH;
    if prot & PROT_WRITE != 0 {
        flags |= crate::memory::vmm::WRITABLE;
    }
    // `map_phys` takes a frame count; round up so the final partial frame is
    let frames = (len as usize).div_ceil(crate::memory::pmm::FRAME_SIZE);

    // The framebuffer is the one device whose map is a claim on the display.
    if let Ok(fbnode) = crate::vfs::resolve("/dev/fb0") {
        if alloc::sync::Arc::ptr_eq(&node, &fbnode) {
            crate::framebuffer::fb_taker_take(task);
        }
    }

    match crate::memory::user_map::map_phys(base_phys + offset, frames, flags) {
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
    // Bound the request.
    const MAX_RANDOM: u64 = 1 << 20;
    if len > MAX_RANDOM {
        return errno::EINVAL;
    }
    let mem = match unsafe { user_bytes(buf, len) } {
        Some(m) => m,
        None => return errno::EFAULT,
    };
    // Any entropy instruction can report failure transiently; `fill` retries and
    if !crate::entropy::fill(mem) {
        return errno::ENOSYS;
    }
    len as i64
}

fn sys_fstat(fd: u64, out: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // Log the layout once.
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
    // Look the descriptor up rather than resolving a path: this is the whole
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    let st = AbiStatEx::of(node.as_ref());
    let mem = match unsafe { user_bytes(out, core::mem::size_of::<AbiStatEx>() as u64) } {
        Some(m) => m,
        None => return errno::EINVAL,
    };
    // SAFETY: `AbiStatEx` is `repr(C)` with no padding holes the compiler
    // chose (every gap is explicit), and `mem` is exactly its size.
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
    if unsafe { user_bytes(out, sz as u64) }.is_none() {
        return errno::EINVAL;
    }
    // SAFETY: [out, out+sz) was validated by `user_bytes` above.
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
    // Both arguments are counted, so an embedded NUL is a caller bug rather than
    if target_str.contains('\0') || link_path.contains('\0') {
        return errno::EINVAL;
    }
    if target_str.is_empty() {
        // A link to nowhere is a mistake, and an invisible one: every later
        // operation on it fails with ENOENT pointing at a path nobody wrote.
        return errno::EINVAL;
    }
    // A path component longer than the kernel can name is ENAMETOOLONG, which is
    // the one error that tells a caller what to change.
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
    let cred = crate::cred::get(task);
    let abs = task_abs_path(&path_str);
    // No-follow: readlink describes the link.
    let node = match crate::vfs::resolve_checked_nofollow(&abs, &cred) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    let target = match node.symlink_target() {
        Some(t) => t,
        // Not a link. EINVAL, not ENOENT: the file is right there, the request is
        // what does not apply to it.
        None => return errno::EINVAL,
    };
    // ERANGE rather than a truncated copy.
    if (target.len() as u64) > buflen {
        return errno::ERANGE;
    }
    let dst = match unsafe { user_bytes(buf, target.len() as u64) } {
        Some(b) => b,
        None => return errno::EFAULT,
    };
    // SAFETY: [buf, buf+target.len()) was validated by `user_bytes` above.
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
    // Only the owner (or a privileged process) may chmod.
    if cred.fsuid != node.uid() && !cred.is_privileged() {
        return errno::EPERM;
    }
    let mut m = (mode as u32) & driver_common::S_PERM_MASK;
    // Unprivileged chmod clears the setuid/setgid bits.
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
    let uid_changed = uid != u32::MAX;
    let gid_changed = gid != u32::MAX;
    let priv_ = cred.is_privileged();
    let owner = cred.fsuid == node.uid();

    // Changing the owner requires privilege; the owner may change the group
    // only to a group the caller belongs to.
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
    // Ownership changes clear the setuid/setgid bits for unprivileged callers.
    if !priv_ {
        let _ = node.set_mode(node.mode() & !(driver_common::S_ISUID | driver_common::S_ISGID));
    }
    0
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

fn sys_getresuid(out: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let c = match current_cred() {
        Ok(c) => c,
        Err(e) => return e,
    };
    write_u32s(out, &[c.uid, c.euid, c.suid])
}

fn sys_getresgid(out: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let c = match current_cred() {
        Ok(c) => c,
        Err(e) => return e,
    };
    write_u32s(out, &[c.gid, c.egid, c.sgid])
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

// Signal syscalls

/// # Safety
unsafe fn read_sigaction(ptr: u64, out: &mut crate::sig::SigAction) -> bool {
    let sz = core::mem::size_of::<crate::sig::SigAction>() as u64;
    match unsafe { user_bytes(ptr, sz) } {
        Some(buf) => {
            // SAFETY: buffer is validated, `out` is `u64`-aligned kernel stack.
            unsafe {
                *out = (buf.as_ptr() as *const crate::sig::SigAction).read_unaligned();
            }
            true
        }
        None => false,
    }
}

/// # Safety
unsafe fn write_sigaction(ptr: u64, a: &crate::sig::SigAction) -> bool {
    let sz = core::mem::size_of::<crate::sig::SigAction>() as u64;
    match unsafe { user_bytes(ptr, sz) } {
        Some(buf) => {
            // SAFETY: buffer is validated, `a` is a kernel-owned struct.
            unsafe {
                (buf.as_mut_ptr() as *mut crate::sig::SigAction).write_unaligned(*a);
            }
            true
        }
        None => false,
    }
}

/// # Safety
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

/// # Safety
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
    // 100 Hz timer tick = 10 ms.
    let ticks = ms.saturating_add(9) / 10;
    if crate::task::sched::sleep_ticks_interruptible(ticks) {
        errno::EINTR // never restarted (POSIX)
    } else {
        0
    }
}

fn sys_get_pid(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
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
    if sig == 0 {
        // Signal 0 is the POSIX existence probe: "may I signal this?". It is
        // not a signal that can be installed, so `EINVAL` is the honest answer.
        return errno::EINVAL;
    }
    if sig > crate::sig::SIG_MAX as u64 {
        // A signal number this kernel does not implement -- glibc's `SIGCANCEL`
        return errno::ENOSYS;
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
        match unsafe { user_bytes(old_ss, sz) } {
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

// IPC / process syscalls (the microkernel surface)

fn read_msg_frame(ptr: u64) -> Result<Box<MsgFrame>, i64> {
    let sz = core::mem::size_of::<MsgFrame>();
    if validate_range(ptr as usize, sz) < sz {
        return Err(errno::EINVAL);
    }
    let m = Box::new(MsgFrame::new());
    // SAFETY: the whole range [ptr, ptr+sz) is validated above, and `m` is a
    // kernel-owned buffer we may write freely.
    unsafe {
        core::ptr::copy_nonoverlapping(ptr as *const u8, (&*m as *const MsgFrame) as *mut u8, sz);
    }
    Ok(m)
}

fn write_msg_frame(ptr: u64, f: &MsgFrame) -> Result<(), i64> {
    let sz = core::mem::size_of::<MsgFrame>();
    if validate_range(ptr as usize, sz) < sz {
        return Err(errno::EINVAL);
    }
    // SAFETY: the whole range is validated above.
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
    // Non-blocking, when asked: take a message if there is one, say there is not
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
    // Block until a message is delivered to this endpoint.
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
    // Wait for the matching Reply; requeue anything else we wake up for.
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
    // With the name *and* the id.
    crate::log::kinfo!(
        "proc: {} pid {} exiting (status {})",
        crate::task::sched::current_name(),
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        code as i32
    );
    crate::task::sched::exit_current(code as i32)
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
    _ptid: u64,
    _ctid: u64,
    tls: u64,
    _a6: u64,
) -> i64 {
    // Linux's `CLONE_*` bits. Only the ones this kernel can honour are named;
    // everything else in the argument is refused below.
    const CLONE_THREAD: u64 = 0x0001_0000;
    const CLONE_SETTLS: u64 = 0x0008_0000;
    const CLONE_PARENT_SETTID: u64 = 0x0010_0000;
    const CLONE_CHILD_CLEARTID: u64 = 0x0020_0000;

    const CLONE_VM: u64 = 0x0000_0100;
    const CLONE_FILES: u64 = 0x0000_0400;
    let known = CLONE_VM
        | CLONE_FILES
        | CLONE_THREAD
        | CLONE_SETTLS
        | CLONE_PARENT_SETTID
        | CLONE_CHILD_CLEARTID;
    if flags & !known != 0 {
        // Named rather than refused with a bare errno, because the first caller
        // to arrive here wants to know *which* thing this kernel will not do.
        crate::log::kwarn!("clone: refused unsupported flags {:#x}", flags & !known);
        return errno::EINVAL;
    }

    // A stack the caller did not supply is a real request for the parent copy,
    if child_stack == 0 {
        crate::log::kwarn!("clone: no child stack given");
        return errno::EINVAL;
    }

    // TEMP trace (see sys_poll).
    crate::log::kdebug!(
        "TR clone flags={:#x} pid={} {}",
        flags,
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        crate::task::sched::current_name()
    );
    match crate::task::sched::clone_current(
        child_stack as usize,
        tls as usize,
        flags & CLONE_VM != 0,
        flags & CLONE_FILES != 0,
    ) {
        Ok(tid) => tid.0 as i64,
        Err(e) => e,
    }
}

fn sys_futex(
    uaddr: u64,
    op: u64,
    val: u64,
    _timeout: u64,
    _uaddr2: u64,
    _val3: u64,
) -> i64 {
    const FUTEX_WAIT: u64 = 0;
    const FUTEX_WAKE: u64 = 1;
    const FUTEX_PRIVATE_FLAG: u64 = 128;

    let base_op = op & !(FUTEX_PRIVATE_FLAG | 0x7E0);

    // Both directions need the word mapped, and it has to be a whole word
    if unsafe { user_bytes(uaddr, 4) }.is_none() {
        return errno::EFAULT;
    }
    let Some(phys) = crate::memory::vmm::AddressSpace::current_user_aspace_phys(uaddr as usize)
    else {
        return errno::EFAULT;
    };

    // TEMP trace (see sys_poll). Not per-op spammy: futex traffic is rare.
    crate::log::kdebug!(
        "TR futex op={} val={} uaddr={:#x} pid={} {}",
        base_op,
        val,
        uaddr,
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        crate::task::sched::current_name()
    );
    // TEMP storm sampler: for wake-all storms, dump the caller's user stack
    // return addresses so the mlibc/GLib call site can be resolved with host
    // `nm target/user-gtkdemo.elf`. Deduped per (tid, uaddr) to keep the log
    // one dump per object, and capped so a genuine storm cannot flood serial.
    // TEMP storm diagnostics: EAGAIN on a recheck is the spin engine that
    // freezes the guest; print the kernel-side view of the word a few times so
    // the divergence (current vs expected, and the phys key) is visible.
    if base_op == FUTEX_WAIT {
        static EG: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        // The word was already read as `current` below; capture it here too via
        // a second read so the EAGAIN branch can be placed before the match.
        // (A second volatile read races in principle; both reads sit inside the
        // same interrupt-disabled syscall on a single-CPU kernel, so the data
        // observed is the same page the recheck below examines.)
        let cur_pre = unsafe {
            (crate::memory::phys_to_virt(phys) as *const u32).read_volatile() as u64
        };
        if (cur_pre as u32) != (val as u32)
            && EG.load(core::sync::atomic::Ordering::Relaxed) < 16
        {
            EG.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            crate::log::kdebug!(
                "FUX wait-EAGAIN exp={:#x} cur={:#x} uaddr={:#x} phys={:#x} tid={}",
                val as u32,
                cur_pre as u32,
                uaddr,
                phys,
                crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0)
            );
        }
    }
    if base_op == FUTEX_WAKE && val == 0x7fff_ffff {
        static N: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if N.load(core::sync::atomic::Ordering::Relaxed) < 64 {
            N.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            if crate::task::sched::debug_saved_rsp().is_none() {
                crate::log::kdebug!("FUX sampler: no saved rsp for the calling task");
            }
            if let Some(saved) = crate::task::sched::debug_saved_rsp() {
                let rsp_w = unsafe { ((saved as *const usize).add(crate::task::context::USER_RSP_SLOT)).read_volatile() };
                if let Some(rp) =
                    crate::memory::vmm::AddressSpace::current_user_aspace_phys(rsp_w as usize)
                {
                    let urv = crate::memory::phys_to_virt(rp) as usize;
                    let mut addrs = String::new();
                    for i in 0..24usize {
                        let Some(v) = crate::memory::vmm::AddressSpace::current_user_aspace_phys(
                            urv + i * 8,
                        ) else {
                            continue;
                        };
                        let a = unsafe {
                            ((crate::memory::phys_to_virt(v)) as *const usize).read_unaligned()
                        };
                        // The image is statically linked with its symbols at
                        // absolute nm addresses; user code lives in this range.
                        if (0x110_000..0x2_000_000).contains(&a) {
                            addrs.push_str(&alloc::format!("{:#x} ", a));
                        }
                    }
                    crate::log::kdebug!(
                        "FUX storm dump uaddr={:#x} tid={} ursp={:#x} rets={}",
                        uaddr,
                        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
                        urv,
                        addrs
                    );
                }
            }
        }
    }
    match base_op {
        FUTEX_WAIT => {
            // Linux's check, and it is not optional: storing the value before
            // parking avoids a lost wake. The word is 32 bits and the kernel
            // ABI's `val` is the *sign-extended* register value (a negative
            // futex word like a locked mutex with waiters arrives as
            // 0xFFFF_FFFF_8000_000B); comparing the full 64-bit register
            // against the zero-extended word would EAGAIN forever.
            let current =
                unsafe { (crate::memory::phys_to_virt(phys) as *const u32).read_volatile() };
            if current != val as u32 {
                return errno::EAGAIN;
            }
            // Park rather than yield.
            crate::task::sched::futex_wait(phys as u64);
            0
        }
        FUTEX_WAKE => {
            let n = crate::task::sched::futex_wake(phys as u64, val as i64);
            // Linux returns the number woken, which for a one-waiter
            // implementation is always 0 or 1.
            n as i64
        }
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
    // An empty argv is not "no arguments", it is a program that cannot report its
    let args = if args.is_empty() {
        alloc::vec![task_abs_path(&path_str)]
    } else {
        args
    };

    // The caller's environment, not this task's recorded one.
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
    let node = match crate::vfs::resolve_checked(&task_abs_path(&path_str), &cred) {
        Ok(n) => n,
        Err(e) => {
            crate::log::kdebug!("EXECD bg: {}: resolve {:?}", path_str, e);
            return e.into();
        }
    };
    // A directory is a path that resolves and cannot be run.
    if node.kind() == crate::vfs::NodeKind::Dir {
        crate::log::kdebug!("EXECD bg: {} is a directory", path_str);
        return errno::EACCES;
    }

    // The whole file, then load from memory.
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
    // One line, after the read rather than before: the size the caller asked to
    crate::log::kdebug!("execve: {} -> {} bytes", path_str, image.len());

    // Descriptors marked close-on-exec die here, and only once the new image is
    crate::vfs::fdtab::close_cloexec(task);

    match crate::task::sched::exec_path_with_env(image, args, &path_str, env) {
        // exec_path only returns on failure.
        Err(e) => e,
        Ok(()) => errno::ENOENT,
    }
}

fn sys_waitpid(pid: u64, status_ptr: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    loop {
        // A deliverable signal interrupts the wait (or restarts it).
        if crate::sig::deliverable_now() {
            if crate::sig::should_restart() {
                crate::sig::defer_pending();
            } else {
                return errno::EINTR;
            }
        }
        match crate::task::sched::waitpid(pid as usize) {
            crate::task::sched::WaitResult::Reaped(child, status) => {
                let bytes = match unsafe { user_bytes(status_ptr, 8) } {
                    Some(b) => b,
                    None => return errno::EINVAL,
                };
                bytes[..4].copy_from_slice(&(status).to_le_bytes());
                // The reaped pid goes in the return register, not a bare success
                return child.0 as i64;
            }
            // We were blocked; the child died while we slept. Retry to reap.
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
    // A process spawned before the environment existed (or one that inherited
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
    // `pid == 0` addresses the caller, matching POSIX.
    let target = if pid == 0 { task } else { pid as usize };
    // `pgid == 0` means "use the target's pid", i.e. make it a group leader.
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
    // IA32_FS_BASE. A zero base is legal (it means "no TCB"), so it is not
    // rejected here; a libc that wants to tear a TCB down passes 0.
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
    // Store the normalized absolute form (collapses `.`/`..` segments).
    crate::task::sched::set_current_cwd(crate::vfs::normalize_abs(&abs));
    0
}

fn sys_getcwd(buf: u64, cap: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let cwd = crate::task::sched::current_cwd();
    if buf == 0 || cap == 0 {
        return cwd.len() as i64;
    }
    let cap = (cap as usize).min(cwd.len());
    let bytes = match unsafe { user_bytes(buf, cap as u64) } {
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
    // POSIX requires `.` and `..` in every directory listing, and plenty of
    entries.insert(0, (String::from(".."), crate::vfs::NodeKind::Dir));
    entries.insert(0, (String::from("."), crate::vfs::NodeKind::Dir));
    let need = entries.iter().map(|(n, _)| n.len() + 1).sum::<usize>();
    if buf == 0 || cap == 0 {
        return need as i64;
    }
    let cap = cap.min(need as u64) as usize;
    let bytes = match unsafe { user_bytes(buf, cap as u64) } {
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
    // A relative path is interpreted against `dirfd` when one is given, and
    const AT_FDCWD: i64 = -100;
    let fd = dirfd as i64;
    if fd != AT_FDCWD && fd < 0 {
        return errno::EBADF;
    }
    let cred = crate::cred::get(task);
    let abs = task_abs_path(&path);
    // A directory may not be unlinked -- POSIX added `rmdir` for that, and this
    if let Ok(node) = crate::vfs::resolve_checked(&abs, &cred) {
        if node.kind() == crate::vfs::NodeKind::Dir {
            return errno::EISDIR;
        }
    }
    match crate::vfs::remove_checked(&abs, &cred) {
        Ok(_) => 0,
        Err(e) => e.into(),
    }
}

fn sys_rmdir(dirfd: u64, path: u64, path_len: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    const AT_FDCWD: i64 = -100;
    let fd = dirfd as i64;
    if fd != AT_FDCWD && fd < 0 {
        return errno::EBADF;
    }
    let path = match user_str(path, path_len) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let cred = crate::cred::get(task);
    let abs = task_abs_path(&path);
    // `rmdir` on something that is not a directory is ENOTDIR, which is what
    let node = match crate::vfs::resolve_checked(&abs, &cred) {
        Ok(n) => n,
        Err(e) => return e.into(),
    };
    if node.kind() != crate::vfs::NodeKind::Dir {
        return errno::ENOTDIR;
    }
    // A directory that still has entries is not removed.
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
    match crate::vfs::remove_checked(&abs, &cred) {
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
    const AT_FDCWD: i64 = -100;
    for f in [oldfd as i64, newfd as i64] {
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
    match crate::vfs::rename_checked(&old_abs, &new_abs, &cred) {
        Ok(_) => 0,
        Err(e) => e.into(),
    }
}

// Socket syscalls

// Linux's values, so a program computing any of them from its own
const AF_UNIX: u64 = 1;
const SOCK_STREAM: u64 = 1;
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
        // Two bytes of family and nothing else is not an address.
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
        if self.family as u64 != AF_UNIX {
            return Err(errno::EAFNOSUPPORT);
        }
        let raw = &self.path[..self.len];
        if raw.is_empty() {
            return Err(errno::EDESTADDRREQ);
        }
        // Abstract namespace: the leading NUL is the marker, not part of the
        // name.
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

fn write_addr(addr: u64, addrlen: u64, value: &crate::socket::SockAddr) -> Result<(), i64> {
    if addr == 0 || addrlen < 2 {
        return Err(errno::EINVAL);
    }
    let room = (addrlen as usize).min(2 + SA_PATH_MAX);
    let bytes = unsafe { user_bytes(addr, room as u64) }.ok_or(errno::EFAULT)?;
    let mut framed = [0u8; 2 + SA_PATH_MAX];
    let written = render_addr(value, &mut framed);
    bytes[..written.min(room)].copy_from_slice(&framed[..written.min(room)]);
    user_write_u32(addrlen, written as u32)
}

fn render_addr(addr: &crate::socket::SockAddr, buf: &mut [u8]) -> usize {
    buf[..2].copy_from_slice(&(AF_UNIX as u16).to_le_bytes());
    let n = match addr {
        crate::socket::SockAddr::UnixPath(p) => {
            let bytes = p.as_bytes();
            // One byte of the budget is the terminator, so a path of exactly
            // SA_PATH_MAX bytes is truncated to fit rather than losing its NUL.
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
    };
    2 + n
}

fn user_write_u32(ptr: u64, value: u32) -> Result<(), i64> {
    let bytes = unsafe { user_bytes(ptr, 4) }.ok_or(errno::EFAULT)?;
    bytes[..4].copy_from_slice(&value.to_le_bytes());
    Ok(())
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
    // `type` carries flags in its upper bits, and they have to come off before it
    // is compared: `SOCK_STREAM | SOCK_NONBLOCK` is not a socket type.
    let base = ty & !(SOCK_NONBLOCK | SOCK_CLOEXEC);
    if domain != AF_UNIX {
        return errno::EAFNOSUPPORT;
    }
    if base != SOCK_STREAM {
        // The family was understood; the type was not.
        return errno::EPROTOTYPE;
    }
    let (node, core) = crate::socket::create();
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
    if base != SOCK_STREAM {
        return errno::EPROTOTYPE;
    }
    if fds == 0 {
        return errno::EINVAL;
    }
    let cloexec = ty & SOCK_CLOEXEC != 0;
    let (first, second) = crate::socket::create_pair();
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
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    let raw = match AbiSockAddr::read(addr, addrlen) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let target = match raw.decode() {
        Ok(a) => a,
        Err(e) => return e,
    };
    let reuse = crate::socket::reuse_requested(&core);

    match &target {
        // A filesystem name. The directory entry is the record, so the VFS
        // publishes the node and this only tells the endpoint what it is called.
        crate::socket::SockAddr::UnixPath(path) => {
            if let Err(e) = crate::socket::bind_path(&core, target.clone()) {
                return e.into();
            }
            let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
                Ok(n) => n,
                Err(e) => return e.into(),
            };
            // Created the way `mknod` would create it, umask included.
            let cred = crate::cred::get(task);
            let mode = 0o777 & !crate::cred::umask_of(task);
            let _ = node.set_mode(mode);
            let _ = node.set_owner(cred.euid, cred.egid);
            if let Err(e) = crate::vfs::bind_checked(&task_abs_path(path), node, reuse, &cred) {
                // The directory entry was not created, so the socket is not
                crate::socket::unbind(&core);
                return e.into();
            }
        }
        // No filesystem entry exists for this, so the endpoint owns the name.
        crate::socket::SockAddr::UnixAbstract(_) => {
            if let Err(e) = crate::socket::bind_abstract(&core, target.clone()) {
                return e.into();
            }
        }
    }
    0
}

fn sys_listen(fd: u64, backlog: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    // A backlog is a hint about how many unaccepted connections to hold, not a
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
    // TEMP trace (see sys_poll).
    crate::log::kdebug!(
        "TR accept fd={} pid={} {}",
        fd,
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        crate::task::sched::current_name()
    );
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    if flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
        return errno::EINVAL;
    }
    let (node, handle) = match with_restart(|| crate::socket::accept(&core)) {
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

    // The peer's name is optional: `addr` is null when the caller does not want
    // it, which is most callers.
    if addr != 0 {
        if let Err(e) = write_addr(addr, addrlen, &peer) {
            // The descriptor is installed before the address is written, so a
            let _ = crate::vfs::fdtab::close(task, new_fd);
            return e;
        }
    }
    new_fd as i64
}

fn sys_connect(fd: u64, addr: u64, addrlen: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // TEMP trace (see sys_poll).
    crate::log::kdebug!(
        "TR connect fd={} pid={} {}",
        fd,
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        crate::task::sched::current_name()
    );
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    let raw = match AbiSockAddr::read(addr, addrlen) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let target = match raw.decode() {
        Ok(a) => a,
        Err(e) => return e,
    };
    let cred = crate::cred::get(task);

    let server = match &target {
        crate::socket::SockAddr::UnixPath(path) => {
            // Resolved with the caller's credentials, so the search permission on
            let abs = task_abs_path(path);
            let node = match crate::vfs::resolve_checked(&abs, &cred) {
                Ok(n) => n,
                Err(e) => return e.into(),
            };
            if node.kind() != crate::vfs::NodeKind::Socket {
                return errno::ENOTSOCK;
            }
            // Connecting is a write on the socket's own permissions, which is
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
            // Nothing is bound to the name, which is the peer's absence rather
            // than a malformed address.
            None => return errno::ECONNREFUSED,
        },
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
        // No ring holds this, and a caller asking for it in one call is either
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
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    let nonblock = match crate::vfs::fdtab::fd_nonblock(task, fd as usize) {
        Ok(b) => b,
        Err(e) => return e.into(),
    };
    let dst = match unsafe { user_bytes(buf, len) } {
        Some(b) => b,
        None => return errno::EFAULT,
    };
    let n = match with_restart(|| crate::socket::recv(&core, dst, flags as u32, nonblock)) {
        Ok(n) => n,
        Err(e) => return e,
    };

    // The source of a stream connection is always the peer, and a caller that
    // asked for it is entitled to it. A null `addr` skips the work.
    if addr != 0 {
        if let Ok(peer) = crate::socket::peername(&core) {
            // Best effort: the bytes are already read, and refusing the whole
            // call now would discard a transfer the caller has been given.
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
    msg_flags: u32,
}

/// Byte offsets into `struct msghdr` for 64-bit little-endian, which is the
mod msghdr {
    pub const MSG_NAME: u64 = 0;
    pub const MSG_NAMELEN: u64 = 8;
    pub const MSG_IOV: u64 = 16;
    pub const MSG_IOVLEN: u64 = 24;
    pub const MSG_FLAGS: u64 = 48;
}

unsafe fn read_msghdr(ptr: u64) -> Result<MsgHdrIn, i64> {
    if ptr == 0 {
        return Err(errno::EFAULT);
    }
    let msg_name = user_read_ptr(ptr + msghdr::MSG_NAME).ok_or(errno::EFAULT)?;
    let msg_namelen = user_read_u32(ptr + msghdr::MSG_NAMELEN).ok_or(errno::EFAULT)?;
    let msg_iov = user_read_ptr(ptr + msghdr::MSG_IOV).ok_or(errno::EFAULT)?;
    let msg_iovlen = user_read_u32(ptr + msghdr::MSG_IOVLEN).ok_or(errno::EFAULT)? as i32;
    let msg_flags = user_read_u32(ptr + msghdr::MSG_FLAGS).ok_or(errno::EFAULT)?;
    Ok(MsgHdrIn {
        msg_name,
        msg_namelen,
        msg_iov,
        msg_iovlen,
        msg_flags,
    })
}

const MSG_PEEK: u32 = 0x2;
fn sys_sendmsg(fd: u64, msg: u64, flags: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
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
    // A negative count is a caller that computed it wrong; zero is a legal
    // message with no data, and is sent as such rather than refused.
    if hdr.msg_iovlen < 0 {
        return errno::EINVAL;
    }
    if hdr.msg_iovlen == 0 {
        return 0;
    }
    // `MSG_NOSIGNAL` rides in the flags rather than the header, and matters for
    let mut sent = 0usize;
    for i in 0..hdr.msg_iovlen as u64 {
        let ent = hdr.msg_iov + i * 16;
        let (Some(base), Some(len)) = (user_read_ptr(ent), user_read_u64(ent + 8)) else {
            return if sent > 0 { sent as i64 } else { errno::EFAULT };
        };
        let mut left = len;
        let mut at = base;
        while left > 0 {
            // `user_bytes` caps a single mapping at a megabyte, so a large
            // segment is sent in pieces rather than refused.
            let chunk = left.min(1 << 20) as u64;
            let bytes = match unsafe { user_bytes(at, chunk) } {
                Some(b) => b,
                None => return if sent > 0 { sent as i64 } else { errno::EFAULT },
            };
            let n = match with_restart(|| crate::socket::send(&core, bytes, flags as u32, nonblock))
            {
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
                // A short send means the socket is full.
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
    // The peer's name, written back before the data is read so that a caller
    // asking for it has it even when the read ends at end-of-file.
    if hdr.msg_name != 0 {
        if let Ok(peer) = crate::socket::peername(&core) {
            let _ = write_addr(hdr.msg_name, hdr.msg_namelen as u64, &peer);
        }
    }
    let mut got = 0usize;
    for i in 0..hdr.msg_iovlen as u64 {
        let ent = hdr.msg_iov + i * 16;
        let (Some(base), Some(len)) = (user_read_ptr(ent), user_read_u64(ent + 8)) else {
            return if got > 0 { got as i64 } else { errno::EFAULT };
        };
        let mut left = len;
        let mut at = base;
        // Only the first segment may block.
        let may_block = got == 0;
        while left > 0 {
            let chunk = left.min(1 << 20) as u64;
            let bytes = match unsafe { user_bytes(at, chunk) } {
                Some(b) => b,
                None => return if got > 0 { got as i64 } else { errno::EFAULT },
            };
            let r = match with_restart(|| {
                crate::socket::recv(
                    &core,
                    bytes,
                    flags as u32,
                    // A non-peeking read past the first segment must not park the
                    if may_block { nonblock } else { true },
                )
            }) {
                Ok(n) => n,
                Err(e) => {
                    // `EAGAIN` partway through is a normal end of what is
                    if got > 0 && e == errno::EAGAIN {
                        return got as i64;
                    }
                    return if got > 0 { got as i64 } else { e };
                }
            };
            if r == 0 {
                return got as i64;
            }
            got += r;
            at += r as u64;
            left -= r as u64;
            if (r as u64) < chunk || flags as u32 & MSG_PEEK != 0 {
                return got as i64;
            }
        }
        if flags as u32 & MSG_PEEK != 0 {
            // Peeking past one segment would report the same bytes again.
            return got as i64;
        }
    }
    got as i64
}

const RLIMIT_NOFILE_CEILING: u64 = 4096;

fn sys_getrlimit(resource: u64, rlim: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    if rlim == 0 {
        return errno::EFAULT;
    }
    // Linux's resource numbers.
    const RLIMIT_NOFILE: u64 = 7;
    const RLIM_INFINITY: u64 = u64::MAX;
    let v = if resource == RLIMIT_NOFILE {
        RLIMIT_NOFILE_CEILING
    } else {
        RLIM_INFINITY
    };
    // `struct rlimit` is two 64-bit words on this ABI.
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
    // A soft limit above its own hard limit is meaningless, and Linux reports it
    if cur > max {
        return errno::EINVAL;
    }
    const RLIMIT_NOFILE: u64 = 7;
    if resource == RLIMIT_NOFILE && max > RLIMIT_NOFILE_CEILING {
        return errno::EPERM;
    }
    // Accepted and remembered by the shape of the call rather than stored: the
    0
}

fn sys_getsockname(fd: u64, addr: u64, addrlen: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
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
        Err(e) => e.into(),
    }
}

fn sys_getsockopt(fd: u64, level: u64, name: u64, val: u64, len: u64, _a6: u64) -> i64 {
    let task = match current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let core = match crate::vfs::fdtab::socket_of(task, fd as usize) {
        Ok(c) => c,
        Err(e) => return e.into(),
    };
    if val == 0 {
        return errno::EFAULT;
    }
    // `len` is a *pointer* to the caller's `socklen_t`, not the length itself.
    let want = if len == 0 {
        1024
    } else {
        match user_read_u32(len) {
            Some(n) => n as usize,
            None => return errno::EFAULT,
        }
    };
    // The kernel's own buffer is the ceiling.
    let want = want.min(1024);
    if want < 4 {
        return errno::EINVAL;
    }
    // Staged in a kernel buffer and copied out afterwards, so the option is
    let mut buf = [0u8; 1024];
    let written = match crate::socket::getopt(&core, level as u32, name as u32, &mut buf[..want])
    {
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
    // Linux's `FD_CLOEXEC`, and `F_GETFD`/`F_SETFD` are the commands that read
    // and write it.
    const FD_CLOEXEC: u32 = 1;
    const F_GETFD: u64 = 1;
    const F_SETFD: u64 = 2;
    match request {
        // The access mode comes back too, because that is what `F_GETFL` means:
        F_GETFL => match crate::vfs::fdtab::fd_flags(task, fd as usize) {
            Ok((access, status)) => (access | status) as i64,
            Err(e) => e.into(),
        },
        // Only the bits in the mask are stored.
        F_SETFL => match crate::vfs::fdtab::set_fd_status(task, fd as usize, arg as u32) {
            Ok(()) => 0,
            Err(e) => e.into(),
        },
        // The descriptor's own flags, which is where `FD_CLOEXEC` lives.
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
    for f in [oldfd as i64, newfd as i64] {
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
    // A hard link to a directory would create a second route into the tree and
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
    // `offset` is signed on the wire, two's complement for a negative value.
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
    // `offset` is signed on the wire; the caller passes the two's complement of
    // a negative value, which arrives here as a large u64.
    let offset = offset as i64;
    match crate::vfs::fdtab::seek(task, fd as usize, offset, whence as u32) {
        Ok(pos) => pos as i64,
        Err(e) => e.into(),
    }
}

fn sys_clock_realtime_ms(_a1: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // Read the RTC fresh on every call rather than serving a tick counter: the
    crate::rtc::epoch_millis()
}

fn sys_set_time(secs: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // Setting the clock is privileged: an unprivileged process that could do it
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
    let cred = crate::cred::get(task);
    let abs = task_abs_path(&path);
    // mkdir fails when the target already exists (no recursive creation).
    match crate::vfs::resolve_checked(&abs, &cred) {
        Ok(_) => return errno::EEXIST,
        Err(crate::vfs::FsError::NotFound) => {}
        Err(e) => return e.into(),
    }
    let want = ((mode as u32) & driver_common::S_PERM_MASK) & !crate::cred::umask_of(task);
    match crate::vfs::create_checked(
        &abs,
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
        None => errno::ENOSYS,
    }
}

fn sys_map_anon_at(frames: u64, va: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // TEMP trace (see sys_poll).
    crate::log::kdebug!(
        "TR anonat frames={} va={:#x} pid={} {}",
        frames,
        va,
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        crate::task::sched::current_name()
    );
    match crate::memory::user_map::map_anon_at(frames as usize, va as usize) {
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

/// SysV `shmget(key, size, flags)`. The key is signed like the ABI presents
/// it (IPC_PRIVATE is 0; caller keys are positive).
fn sys_shmget(key: u64, size: u64, flags: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // TEMP trace (see sys_poll).
    crate::log::kdebug!(
        "TR shmget key={} size={:#x} flags={:#x} pid={} {}",
        key as i64,
        size,
        flags,
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        crate::task::sched::current_name()
    );
    match crate::memory::user_map::sysv_shmget(key as i64, size, flags) {
        Ok(h) => h as i64,
        Err(e) => e,
    }
}

/// SysV `shmat(shmid, addr, shmflg)`. `addr` must be zero; the return is the
/// virtual base the segment was mapped at.
fn sys_shmat(shmid: u64, addr: u64, _shmflg: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // TEMP trace (see sys_poll).
    crate::log::kdebug!(
        "TR shmat id={} pid={} {}",
        shmid as i64,
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        crate::task::sched::current_name()
    );
    match crate::memory::user_map::sysv_shmat(shmid, addr) {
        Ok(va) => va as i64,
        Err(e) => e,
    }
}

/// SysV `shmdt(shmaddr)`: the address is the base `shmat` returned.
fn sys_shmdt(va: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    // TEMP trace (see sys_poll).
    crate::log::kdebug!(
        "TR shmdt va={:#x} pid={} {}",
        va,
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        crate::task::sched::current_name()
    );
    match crate::memory::user_map::sysv_shmdt(va as usize) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

/// SysV `shmctl(shmid, cmd, buf)`. Only `IPC_RMID` (0) is implemented: it is
/// the one command MIT-SHM clients and the X server need. Other commands
/// return ENOSYS rather than accept a buf they will not fill.
fn sys_shmctl_r(shmid: u64, cmd: u64, _buf: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    const IPC_RMID: u64 = 0;
    if cmd != IPC_RMID {
        return crate::abi::errno::ENOSYS;
    }
    // TEMP trace (see sys_poll).
    crate::log::kdebug!(
        "TR shmctl rmid id={} pid={} {}",
        shmid as i64,
        crate::task::sched::current_task_id().map(|t| t.0).unwrap_or(0),
        crate::task::sched::current_name()
    );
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
    // With a caller-supplied mask, `pselect` is `SIG_SETMASK`-swap, wait,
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

    // One fd_set is 128 bytes of bitmap.
    const FD_SETSIZE: usize = 1024;
    if nfds as usize > FD_SETSIZE {
        return crate::abi::errno::EINVAL;
    }
    let setsz = FD_SETSIZE / 8;

    // The three sets are read-only here; readiness is reported back by clearing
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

    // Milliseconds, or -1 for an indefinite wait.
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

    // Fold the three bitmaps into one pollfd array.
    let mut polls: alloc::vec::Vec<PollFd> = alloc::vec::Vec::new();
    for fd in 0..nfds as usize {
        let mut events = 0u16;
        for (i, set) in sets.iter().enumerate() {
            if let Some(bits) = set {
                if bits[fd / 8] & (1 << (fd % 8)) != 0 {
                    events |= match i {
                        0 => driver_common::POLLIN,
                        1 => driver_common::POLLOUT,
                        _ => 0, // exceptional conditions: never requested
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

    // Whatever the wait said, the caller's mask goes back first: a mask is
    if sigmask != 0 {
        crate::sig::sigprocmask(task, crate::sig::SIG_SETMASK, Some(prev), None);
    }
    if ret < 0 {
        return ret;
    }

    // Report back by clearing every bit of every set, then setting the ones that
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
            // SAFETY: `addr` and `setsz` were validated when the set was read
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
    // A floor this large cannot be a real request and would make the search walk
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
    // Not a terminal.
    if !node.is_terminal() {
        return errno::ENOTTY;
    }
    // A terminal that devfs did not publish -- reached through some other
    let Some(path) = crate::vfs::devfs::path_of(&node) else {
        return errno::ENOENT;
    };
    // +1 for the NUL, which is part of the reported length.
    let needed = path.len() as u64 + 1;
    if needed > len {
        return errno::ERANGE;
    }
    if validate_range(buf as usize, needed as usize) < needed as usize {
        return errno::EFAULT;
    }
    let dst = buf as *mut u8;
    // SAFETY: validate_range above proved `needed` bytes at `buf` are both
    unsafe {
        core::ptr::copy_nonoverlapping(path.as_ptr(), dst, path.len());
        *dst.add(path.len()) = 0;
    }
    needed as i64
}

fn sys_fb_info(buf: u64, _a2: u64, _a3: u64, _a4: u64, _a5: u64, _a6: u64) -> i64 {
    let sz = core::mem::size_of::<FbInfo>();
    if validate_range(buf as usize, sz) < sz {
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
    // SAFETY: `[buf, buf+size)` was validated as mapped user memory above.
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

// MSR setup + assembly entry stub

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
    // SYSRET loads CS = STAR[63:48] + 16 and SS = STAR[63:48] + 8 (RPL forced
    let sysret_base = (super::interrupts::gdt::USER_DATA - 8) as u64 & 0xFFFF;

    let star = (sysret_base << 48) | (kcode_sel << 32);

    // Read-modify-write EFER to set SCE without disturbing long mode bits.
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
    // Per-CPU syscall entry.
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
    // Entry state: rax = nr, rcx = user rip, r11 = user rflags.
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
    // Post-`ret` rsp points at the 7th arg (a6); the original-rax slot is at
    // [rsp + 8]. Stash the result there so the `pop rax` below returns it.
    "mov [rsp + 8], rax",					// stash result in original-rax slot
    "add rsp, 8",							// drop 7th argument
    // Signal delivery hook: give `samsara_post_syscall` the trap frame base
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

// (The multi-CPU stubs use per-CPU scratch slots in `crate::task::sched::PCPU`
// instead of the single global this used to be.)
