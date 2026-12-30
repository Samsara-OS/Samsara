// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! Linux x86-64 syscall compatibility for dynamically linked Alpine binaries.

use alloc::string::String;
use super::errno;

const AT_FDCWD: i32 = -100;
const PAGE: usize = crate::memory::pmm::FRAME_SIZE;

pub(super) fn dispatch(
    nr: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
) -> i64 {
    match nr {
        0 => super::sys_read(a1, a2, a3, 0, 0, 0),
        1 => super::sys_write(a1, a2, a3, 0, 0, 0),
        2 => linux_openat(AT_FDCWD as u64, a1, a2, a3),
        3 => super::sys_close(a1, 0, 0, 0, 0, 0),
        4 => linux_stat(a1, a2, true),
        5 => linux_fstat(a1, a2),
        6 => linux_stat(a1, a2, false),
        7 => super::sys_poll(a1, a2, a3, 0, 0, 0),
        8 => super::sys_lseek(a1, a2, a3, 0, 0, 0),
        9 => linux_mmap(a1, a2, a3, a4, a5, a6),
        10 => linux_mprotect(a1, a2, a3),
        11 => linux_munmap(a1, a2),
        12 => linux_brk(a1),
        13 => linux_sigaction(a1, a2, a3, a4),
        14 => linux_sigprocmask(a1, a2, a3, a4),
        130 => linux_rt_sigsuspend(a1, a2),
        15 => super::sys_sigreturn(a1, 0, 0, 0, 0, 0),
        16 => super::sys_ioctl(a1, a2, a3, 0, 0, 0),
        17 => super::sys_pread(a1, a2, a3, a4, 0, 0),
        18 => super::sys_pwrite(a1, a2, a3, a4, 0, 0),
        19 => super::sys_readv(a1, a2, a3, 0, 0, 0),
        20 => super::sys_writev(a1, a2, a3, 0, 0, 0),
        21 => linux_access(a1, a2),
        22 => linux_pipe2(a1, 0),
        23 => errno::ENOSYS,
        24 => super::sys_yield(0, 0, 0, 0, 0, 0),
        25 => linux_mremap(a1, a2, a3, a4),
        27 => linux_mincore(a1, a2, a3),
        26 => 0, // VFS writes reach the medium synchronously; nothing is dirty.
        309 => linux_getcpu(a1, a2),
        28 => linux_madvise(a1, a2, a3),
        32 => super::sys_dup(a1, 0, 0, 0, 0, 0),
        33 => super::sys_dup2(a1, a2, 0, 0, 0, 0),
        35 => linux_nanosleep(a1, a2),
        36 => linux_getitimer(a1, a2),
        37 => linux_alarm(a1),
        38 => linux_setitimer(a1, a2, a3),
        39 => super::sys_get_pid(0, 0, 0, 0, 0, 0),
        56 => linux_clone(a1, a2, a3, a4, a5),
        57 | 58 => super::sys_fork(0, 0, 0, 0, 0, 0),
        59 => linux_execve(a1, a2, a3),
        60 => super::sys_exit_thread(a1, 0, 0, 0, 0, 0),
        231 => super::sys_exit_group(a1, 0, 0, 0, 0, 0),
        61 => super::sys_waitpid(sign_int(a1), a2, a3, 0, 0, 0),
        62 => super::sys_kill(sign_int(a1), a2, 0, 0, 0, 0),
        247 => linux_waitid(a1, a2, a3, a4),
        157 => linux_prctl(a1, a2, a3, a4, a5),
        133 => linux_mknodat(AT_FDCWD as u64, a1, a2, a3, 0),
        132 => linux_utime(a1, a2),
        137 => linux_path_call(a1, |path, _len| linux_statfs(path, a2)),
        138 => linux_fstatfs(a1, a2),
        82 => linux_rename(a1, a2),
        // creat(2) is open(O_CREAT | O_WRONLY | O_TRUNC)
        85 => linux_openat(AT_FDCWD as u64, a1, 0o1101, a2),
        201 => linux_time(a1),
        83 => linux_path_call(a1, |path, len| super::sys_mkdir(path, len, a2, 0, 0, 0)),
        63 => linux_uname(a1),
        87 => linux_path_call(a1, |path, len| {
            super::sys_unlink(AT_FDCWD as u64, path, len, 0, 0, 0)
        }),
        111 => super::sys_getpgrp(0, 0, 0, 0, 0, 0),
        118 => super::sys_getresuid(a1, a2, a3, 0, 0, 0),
        120 => super::sys_getresgid(a1, a2, a3, 0, 0, 0),
        121 => super::sys_getpgid(a1, 0, 0, 0, 0, 0),
        72 => linux_fcntl(a1, a2, a3),
        73 => linux_flock(a1, a2),
        74 => linux_fsync(a1),
        // fdatasync: the same, since writes are already in the backing file
        34 => linux_pause(),
        230 => linux_clock_nanosleep(a1, a2, a3, a4),
        75 => linux_fsync(a1),
        77 => linux_ftruncate(a1, a2),
        79 => linux_getcwd(a1, a2),
        80 => linux_path_call(a1, |ptr, len| super::sys_chdir(ptr, len, 0, 0, 0, 0)),
        161 => linux_path_call(a1, |ptr, len| super::sys_chroot(ptr, len, 0, 0, 0, 0)),
        81 => linux_fchdir(a1),
        84 => linux_path_call(a1, |path, len| {
            super::sys_rmdir(AT_FDCWD as u64, path, len, 0, 0, 0)
        }),
        86 => linux_link(a1, a2),
        88 => linux_symlink(a1, a2),
        89 => linux_path_call(a1, |ptr, len| {
            super::sys_readlink(ptr, len, a2, a3, 0, 0)
        }),
        90 => linux_path_call(a1, |ptr, len| super::sys_chmod(ptr, len, a2, 0, 0, 0)),
        91 => linux_fchmod(a1, a2),
        92 => linux_path_call(a1, |ptr, len| super::sys_chown(ptr, len, a2, a3, 0, 0)),
        93 => super::sys_fchown(a1, a2, a3, 0, 0, 0),
        94 => linux_path_call(a1, |ptr, len| super::sys_chown(ptr, len, a2, a3, 0, 0)),
        95 => super::sys_umask(a1, 0, 0, 0, 0, 0),
        96 => linux_gettimeofday(a1, a2),
        97 => super::sys_getrlimit(a1, a2, 0, 0, 0, 0),
        140 => linux_getpriority(a1, a2),
        141 => linux_setpriority(a1, a2, a3),
        102 => super::sys_getuid(0, 0, 0, 0, 0, 0),
        104 => super::sys_getgid(0, 0, 0, 0, 0, 0),
        105 => super::sys_setuid(a1, 0, 0, 0, 0, 0),
        106 => super::sys_setgid(a1, 0, 0, 0, 0, 0),
        107 => super::sys_geteuid(0, 0, 0, 0, 0, 0),
        108 => super::sys_getegid(0, 0, 0, 0, 0, 0),
        109 => super::sys_setpgid(a1, a2, 0, 0, 0, 0),
        110 => linux_getppid(),
        112 => super::sys_setsid(0, 0, 0, 0, 0, 0),
        113 => super::sys_setreuid(a1, a2, 0, 0, 0, 0),
        114 => super::sys_setregid(a1, a2, 0, 0, 0, 0),
        115 => super::sys_getgroups(a1, a2, 0, 0, 0, 0),
        116 => super::sys_setgroups(a1, a2, 0, 0, 0, 0),
        117 => super::sys_setresuid(a1, a2, a3, 0, 0, 0),
        118 => super::sys_getresuid(a1, a2, a3, 0, 0, 0),
        119 => super::sys_setresgid(a1, a2, a3, 0, 0, 0),
        124 => super::sys_getsid(a1, 0, 0, 0, 0, 0),
        158 => linux_arch_prctl(a1, a2),
        165 => linux_mount(a1, a2, a3, a4, a5),
        166 => linux_umount2(a1, a2),
        169 => linux_reboot(a1, a2, a3),
        186 => super::sys_get_tid(0, 0, 0, 0, 0, 0),
        202 => super::sys_futex(a1, a2, a3, a4, a5, a6),
        204 => linux_sched_getaffinity(a1, a2, a3),
        217 => linux_getdents64(a1, a2, a3),
        218 => linux_set_tid_address(a1),
        228 => linux_clock_gettime(a1, a2),
        229 => linux_clock_getres(a1, a2),
        99 => linux_sysinfo(a1),
        221 => linux_fadvise64(a1, a2, a3, a4),
        213 => linux_epoll_create(a1),
        232 => linux_epoll_wait(a1, a2, a3, a4),
        233 => linux_epoll_ctl(a1, a2, a3, a4),
        280 => linux_utimensat(a1, a2, a3, a4),
        281 => linux_epoll_wait(a1, a2, a3, a4),
        291 => linux_epoll_create1(a1),
        290 => super::sys_eventfd2(a1, a2, 0, 0, 0, 0),
        282 => linux_signalfd(a1, a2, a3),
        289 => linux_signalfd4(a1, a2, a3, a4),
        283 => linux_timerfd_create(a1, a2),
        285 => linux_fallocate(a1, a2, a3, a4),
        286 => linux_timerfd_settime(a1, a2, a3, a4),
        287 => linux_timerfd_gettime(a1, a2),
        441 => linux_epoll_pwait2(a1, a2, a3, a4),
        200 => super::sys_kill(a1, a2, 0, 0, 0, 0), // tkill(tid, sig)
        234 => super::sys_kill(a2, a3, 0, 0, 0, 0),
        235 => linux_utimes(a1, a2),
        257 => linux_openat(a1, a2, a3, a4),
        258 => linux_mkdirat(a1, a2, a3),
        259 => linux_mknodat(a1, a2, a3, a4, 0),
        260 => linux_fchownat(a1, a2, a3, a4, a5),
        261 => linux_futimesat(a1, a2, a3),
        262 => linux_newfstatat(a1, a2, a3, a4),
        332 => linux_statx(a1, a2, a3, a4, a5),
        263 => linux_unlinkat(a1, a2, a3),
        264 => linux_renameat(a1, a2, a3, a4),
        265 => linux_linkat(a1, a2, a3, a4, a5),
        266 => linux_symlinkat(a1, a2, a3),
        267 => linux_readlinkat(a1, a2, a3, a4, a5),
        268 => linux_fchmodat(a1, a2, a3, a4),
        269 => linux_faccessat(a1, a2, a3, a4),
        270 => super::sys_pselect6(a1, a2, a3, a4, a5, a6),
        271 => linux_ppoll(a1, a2, a3),
        273 => 0, // robust-list bookkeeping is unused by this single-threaded init.
        253 => linux_inotify_init(),
        254 => linux_inotify_add_watch(a1, a2, a3),
        255 => linux_inotify_rm_watch(a1, a2),
        293 => linux_pipe2(a1, a2),
        294 => linux_inotify_init1(a1),
        303 => errno::EOPNOTSUPP,
        302 => linux_prlimit64(a1, a2, a3, a4),
        428 | 430 => errno::ENOSYS,
        316 => linux_renameat2(a1, a2, a3, a4, a5),
        318 => super::sys_getrandom(a1, a2, a3, 0, 0, 0),
        319 => linux_memfd_create(a1, a2),
        324 => 0, // membarrier query: no optional commands are advertised.
        436 => linux_close_range(a1, a2, a3),
        437 => linux_openat2(a1, a2, a3, a4),
        439 => linux_faccessat(a1, a2, a3, a4),
        424 => linux_pidfd_send_signal(a1, a2, a3, a4),
        434 => linux_pidfd_open(a1, a2),
        41 => super::sys_socket(a1, a2, a3, 0, 0, 0),
        42 => super::sys_connect(a1, a2, a3, 0, 0, 0),
        43 => super::sys_accept(a1, a2, a3, 0, 0, 0),
        44 => super::sys_sendto(a1, a2, a3, a4, a5, a6),
        45 => super::sys_recvfrom(a1, a2, a3, a4, a5, a6),
        46 => super::sys_sendmsg(a1, a2, a3, 0, 0, 0),
        47 => super::sys_recvmsg(a1, a2, a3, 0, 0, 0),
        48 => super::sys_shutdown(a1, a2, 0, 0, 0, 0),
        49 => super::sys_bind(a1, a2, a3, 0, 0, 0),
        50 => super::sys_listen(a1, a2, 0, 0, 0, 0),
        51 => super::sys_getsockname(a1, a2, a3, 0, 0, 0),
        52 => super::sys_getpeername(a1, a2, a3, 0, 0, 0),
        53 => super::sys_socketpair(a1, a2, a3, a4, 0, 0),
        54 => super::sys_setsockopt(a1, a2, a3, a4, a5, 0),
        55 => super::sys_getsockopt(a1, a2, a3, a4, a5, 0),
        288 => super::sys_accept(a1, a2, a3, a4, 0, 0),
        334 => errno::ENOSYS, // rseq is optional; musl falls back without it.
        _ => {
            crate::log::kwarn!("linux abi: syscall {} is not implemented", nr);
            errno::ENOSYS
        }
    }
}

fn linux_openat(dirfd: u64, path: u64, flags: u64, mode: u64) -> i64 {
    let path_text = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let abs = match super::dirfd_abs_path(task, dirfd, &path_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    super::sys_open_abs(task, &abs, flags, mode)
}

fn linux_execve(path: u64, argv: u64, envp: u64) -> i64 {
    let path_text = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    super::sys_execve(
        path,
        path_text.len() as u64,
        argv,
        envp,
        0,
        0,
    )
}

fn linux_fcntl(fd: u64, request: u64, arg: u64) -> i64 {
    const F_DUPFD: u64 = 0;
    const F_DUPFD_CLOEXEC: u64 = 1030;
    const F_ADD_SEALS: u64 = 1033;
    const F_GET_SEALS: u64 = 1034;
    if request == F_DUPFD || request == F_DUPFD_CLOEXEC {
        if arg > 1 << 20 {
            return errno::EINVAL;
        }
        let task = match super::current_task() {
            Ok(task) => task,
            Err(error) => return error,
        };
        return match crate::vfs::fdtab::dup_at_least_with_cloexec(
            task,
            fd as usize,
            arg as usize,
            request == F_DUPFD_CLOEXEC,
        ) {
            Ok(new_fd) => new_fd as i64,
            Err(error) => error.into(),
        };
    }
    if matches!(request, 5..=7) {
        return linux_record_lock(fd, request, arg);
    }
    if request == F_ADD_SEALS || request == F_GET_SEALS {
        let task = match super::current_task() {
            Ok(task) => task,
            Err(error) => return error,
        };
        let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
            Ok(node) => node,
            Err(error) => return error.into(),
        };
        if request == F_GET_SEALS {
            return match node.seals() {
                Some(seals) => seals as i64,
                None => errno::EINVAL,
            };
        }
        if arg > u32::MAX as u64 {
            return errno::EINVAL;
        }
        return match node.add_seals(arg as u32) {
            Ok(()) => 0,
            Err(error) => error.into(),
        };
    }
    super::sys_fcntl(fd, request, arg, 0, 0, 0)
}

fn linux_memfd_create(name: u64, flags: u64) -> i64 {
    const MFD_CLOEXEC: u64 = 0x1;
    let name_text = match read_cstring(name) {
        Ok(name) => name,
        Err(error) => return error,
    };
    if flags > u32::MAX as u64 {
        return errno::EINVAL;
    }
    let handle = match crate::memory::user_map::memfd_create(flags as u32) {
        Ok(handle) => handle,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node: crate::vfs::VnodeRef =
        alloc::sync::Arc::new(crate::vfs::memfd::MemFd::new(handle, name_text));
    crate::vfs::fdtab::install_full_cloexec(
        task,
        node,
        crate::vfs::O_RDWR,
        0,
        flags & MFD_CLOEXEC != 0,
    ) as i64
}

/// `fsync(2)`. Writes in the VFS are synchronous and land in the backing file before `write(2)` returns
fn linux_fsync(fd: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(_) => 0,
        Err(error) => error.into(),
    }
}

fn linux_ftruncate(fd: u64, length: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    match node.set_size(length) {
        Ok(()) => 0,
        Err(error) => error.into(),
    }
}

fn linux_fallocate(fd: u64, mode: u64, offset: u64, len: u64) -> i64 {
    // memfd has no backing store to run out of, so keeping the size is a no-op
    const FALLOC_FL_KEEP_SIZE: u64 = 0x1;
    if mode & !FALLOC_FL_KEEP_SIZE != 0 {
        return errno::EOPNOTSUPP;
    }
    if len == 0 {
        return errno::EINVAL;
    }
    let end = match offset.checked_add(len) {
        Some(end) => end,
        None => return errno::EINVAL,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    if mode & FALLOC_FL_KEEP_SIZE != 0 {
        return 0;
    }
    // Without KEEP_SIZE the file grows to cover the range
    match node.set_size(end) {
        Ok(()) => 0,
        Err(error) => error.into(),
    }
}

fn linux_flock(fd: u64, _operation: u64) -> i64 {
    // Advisory locks are not tracked
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(_) => 0,
        Err(error) => error.into(),
    }
}

fn linux_fchmod(fd: u64, mode: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    let cred = crate::cred::get(task);
    super::chmod_node(&cred, node.as_ref(), mode as u32)
}

fn linux_waitid(which: u64, id: u64, infop: u64, options: u64) -> i64 {
    const P_ALL: u32 = 0;
    const P_PID: u32 = 1;
    const P_PGID: u32 = 2;
    const P_PIDFD: u32 = 3;
    const WNOHANG: u64 = 1;
    const WSTOPPED: u64 = 2;
    const WEXITED: u64 = 4;
    const WCONTINUED: u64 = 8;
    const WNOWAIT: u64 = 0x0100_0000;
    const __WNOTHREAD: u64 = 0x2000_0000;
    const __WALL: u64 = 0x4000_0000;
    let which = which as u32;
    let options = options as u32 as u64;
    let id = id as u32 as i32;
    if options & !(WNOHANG | WSTOPPED | WEXITED | WCONTINUED | WNOWAIT | __WNOTHREAD | __WALL) != 0
        || options & (WEXITED | WSTOPPED | WCONTINUED) == 0
    {
        return errno::EINVAL;
    }
    let resolved = match which {
        P_ALL => 0usize,
        P_PID => {
            if id <= 0 {
                return errno::EINVAL;
            }
            id as usize
        }
        P_PGID => {
            if id < 0 {
                return errno::EINVAL;
            }
            id as usize
        }
        P_PIDFD => {
            if id < 0 {
                return errno::EBADF;
            }
            let task = match super::current_task() {
                Ok(task) => task,
                Err(error) => return error,
            };
            match crate::pidfd::lookup_fd(task, id as usize) {
                Ok((target, _)) => target,
                Err(error) => return i64::from(error),
            }
        }
        _ => return errno::EINVAL,
    };
    // A pidfd selects one child, just like P_PID with that descriptor's process.
    let wait_which = if which == P_PIDFD { P_PID as u64 } else { which as u64 };
    if infop != 0 {
        match unsafe { super::user_ptr_bytes(infop, 128) } {
            Some(bytes) => bytes.fill(0),
            None => return errno::EFAULT,
        }
    }
    loop {
        if crate::sig::deliverable_now() {
            if crate::sig::should_restart() {
                crate::sig::defer_pending();
            } else {
                return errno::EINTR;
            }
        }
        match crate::task::sched::waitid(wait_which, resolved, options) {
            crate::task::sched::WaitIdResult::Event { pid, uid, status } => {
                if infop != 0 {
                    let bytes = match unsafe { super::user_ptr_bytes(infop, 128) } {
                        Some(bytes) => bytes,
                        None => return errno::EFAULT,
                    };
                    bytes.fill(0);
                    let lower = status & 0x7f;
                    let (code, value) = if lower == 0 {
                        (1i32, ((status >> 8) & 0xff) as i32) // CLD_EXITED
                    } else {
                        (2i32, lower) // CLD_KILLED
                    };
                    bytes[0..4].copy_from_slice(&17i32.to_le_bytes()); // SIGCHLD
                    bytes[8..12].copy_from_slice(&code.to_le_bytes());
                    bytes[16..20].copy_from_slice(&(pid as i32).to_le_bytes());
                    bytes[20..24].copy_from_slice(&uid.to_le_bytes());
                    bytes[24..28].copy_from_slice(&value.to_le_bytes());
                }
                return 0;
            }
            crate::task::sched::WaitIdResult::StillRunning => return 0,
            crate::task::sched::WaitIdResult::Wait => continue,
            crate::task::sched::WaitIdResult::Err(e) => return e,
        }
    }
}

fn linux_pidfd_open(pid: u64, flags: u64) -> i64 {
    // The only flag currently defined is PIDFD_NONBLOCK (== O_NONBLOCK).
    const PIDFD_NONBLOCK: u64 = 0x800;
    if flags & !PIDFD_NONBLOCK != 0 {
        return errno::EINVAL;
    }
    let pid = pid as u32 as i32;
    if pid <= 0 {
        return errno::EINVAL;
    }
    let target = pid as usize;
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let zombie = crate::task::sched::is_zombie(target);
    let alive = crate::task::sched::task_alive(target)
        || !crate::task::sched::thread_group(target).is_empty();
    if !alive && !zombie {
        return errno::ESRCH;
    }
    let node = crate::pidfd::create(target, zombie);
    let status = if flags & PIDFD_NONBLOCK != 0 {
        crate::vfs::O_NONBLOCK
    } else {
        0
    };
    let fd = crate::vfs::fdtab::install_full_cloexec(
        task,
        node,
        crate::vfs::O_RDONLY,
        status,
        true,
    );
    // The target may have exited between the check above and registration.
    if !crate::task::sched::task_alive(target)
        && crate::task::sched::thread_group(target).is_empty()
    {
        crate::pidfd::notify_exit(target);
    }
    fd as i64
}

fn linux_pidfd_send_signal(fd: u64, sig: u64, info: u64, flags: u64) -> i64 {
    // Linux reserves both `info` and `flags` for future extensions.
    if info != 0 || flags != 0 {
        return errno::EINVAL;
    }
    if sig > crate::sig::SIG_MAX as u64 {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let (target, exited) = match crate::pidfd::lookup_fd(task, fd as i32 as usize) {
        Ok(pair) => pair,
        Err(error) => return i64::from(error),
    };
    if exited {
        return errno::ESRCH;
    }
    crate::sig::kill(target as u64, sig as u32)
}

fn linux_fchmodat(dirfd: u64, path: u64, mode: u64, flags: u64) -> i64 {
    const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
    let path_text = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let abs = match super::dirfd_abs_path(task, dirfd, &path_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    let cred = crate::cred::get(task);
    let node = match crate::vfs::resolve_with(
        &abs,
        flags & AT_SYMLINK_NOFOLLOW == 0,
        Some(&cred),
    ) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    super::chmod_node(&cred, node.as_ref(), mode as u32)
}

fn linux_fchownat(dirfd: u64, path: u64, uid: u64, gid: u64, flags: u64) -> i64 {
    const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
    let path_text = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let abs = match super::dirfd_abs_path(task, dirfd, &path_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    let cred = crate::cred::get(task);
    let node = match crate::vfs::resolve_with(
        &abs,
        flags & AT_SYMLINK_NOFOLLOW == 0,
        Some(&cred),
    ) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    super::chown_node(&cred, node.as_ref(), uid as u32, gid as u32)
}

fn linux_fchdir(fd: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    if node.kind() != crate::vfs::NodeKind::Dir {
        return errno::ENOTDIR;
    }
    let path = match crate::vfs::fdtab::path_of(task, fd as usize) {
        Ok(path) => path,
        Err(error) => return error.into(),
    };
    crate::task::sched::set_current_cwd(crate::vfs::normalize_abs(&path));
    0
}

const UTIME_NOW: i64 = 0x3fff_ffff;
const UTIME_OMIT: i64 = 0x3fff_fffe;

#[derive(Clone, Copy)]
enum TimeValue {
    Omit,
    Now,
    At(i64, u32),
}

fn decode_time(secs: i64, sub: i64, timeval: bool) -> Result<TimeValue, i64> {
    if timeval {
        if !(0..1_000_000).contains(&sub) {
            return Err(errno::EINVAL);
        }
        return Ok(TimeValue::At(secs, (sub * 1000) as u32));
    }
    if sub == UTIME_NOW {
        return Ok(TimeValue::Now);
    }
    if sub == UTIME_OMIT {
        return Ok(TimeValue::Omit);
    }
    if !(0..1_000_000_000).contains(&sub) {
        return Err(errno::EINVAL);
    }
    Ok(TimeValue::At(secs, sub as u32))
}

/// Read the two-element `times` array shared by utimensat and its older timeval-based siblings.
fn read_times(ptr: u64, timeval: bool) -> Result<(TimeValue, TimeValue), i64> {
    if ptr == 0 {
        return Ok((TimeValue::Now, TimeValue::Now));
    }
    let bytes = match unsafe { super::user_ptr_bytes(ptr, 32) } {
        Some(bytes) => bytes,
        None => return Err(errno::EFAULT),
    };
    let sec0 = i64::from_le_bytes(bytes[0..8].try_into().unwrap());
    let sub0 = i64::from_le_bytes(bytes[8..16].try_into().unwrap());
    let sec1 = i64::from_le_bytes(bytes[16..24].try_into().unwrap());
    let sub1 = i64::from_le_bytes(bytes[24..32].try_into().unwrap());
    Ok((decode_time(sec0, sub0, timeval)?, decode_time(sec1, sub1, timeval)?))
}

fn apply_times(
    task: usize,
    node: &crate::vfs::VnodeRef,
    atime: TimeValue,
    mtime: TimeValue,
) -> i64 {
    let cred = crate::cred::get(task);
    let explicit = matches!(atime, TimeValue::At(..)) || matches!(mtime, TimeValue::At(..));
    let owner = cred.is_privileged() || node.uid() == cred.fsuid;
    // Explicit timestamps need ownership
    if !owner {
        if explicit {
            return errno::EACCES;
        }
        if !crate::cred::may_access(
            &cred,
            node.uid(),
            node.gid(),
            node.mode(),
            crate::cred::Access::Write,
        ) {
            return errno::EACCES;
        }
    }
    let stamp = (crate::rtc::epoch_secs(), 0);
    let at = match atime {
        TimeValue::Omit => None,
        TimeValue::Now => Some(stamp),
        TimeValue::At(secs, nanos) => Some((secs, nanos)),
    };
    let mt = match mtime {
        TimeValue::Omit => None,
        TimeValue::Now => Some(stamp),
        TimeValue::At(secs, nanos) => Some((secs, nanos)),
    };
    match node.set_times(at, mt) {
        Ok(()) => 0,
        Err(error) => error.into(),
    }
}

fn at_node(
    task: usize,
    dirfd: u64,
    path: u64,
    follow: bool,
) -> Result<crate::vfs::VnodeRef, i64> {
    let text = read_cstring(path)?;
    let abs = super::dirfd_abs_path(task, dirfd, &text)?;
    let cred = crate::cred::get(task);
    crate::vfs::resolve_with(&abs, follow, Some(&cred)).map_err(Into::into)
}

fn linux_utimensat(dirfd: u64, path: u64, times: u64, flags: u64) -> i64 {
    const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
    const AT_EMPTY_PATH: u64 = 0x1000;
    if flags & !(AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH) != 0 {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let (atime, mtime) = match read_times(times, false) {
        Ok(pair) => pair,
        Err(error) => return error,
    };
    let empty_path = path == 0 || (flags & AT_EMPTY_PATH != 0 && read_cstring(path) == Ok(String::new()));
    let node = if empty_path {
        match crate::vfs::fdtab::node_of(task, dirfd as usize) {
            Ok(node) => node,
            Err(error) => return error.into(),
        }
    } else {
        match at_node(task, dirfd, path, flags & AT_SYMLINK_NOFOLLOW == 0) {
            Ok(node) => node,
            Err(error) => return error,
        }
    };
    apply_times(task, &node, atime, mtime)
}

fn linux_utimes(path: u64, times: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let (atime, mtime) = match read_times(times, true) {
        Ok(pair) => pair,
        Err(error) => return error,
    };
    let node = match at_node(task, AT_FDCWD as u64, path, true) {
        Ok(node) => node,
        Err(error) => return error,
    };
    apply_times(task, &node, atime, mtime)
}

fn linux_futimesat(dirfd: u64, path: u64, times: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let (atime, mtime) = match read_times(times, true) {
        Ok(pair) => pair,
        Err(error) => return error,
    };
    let node = if path == 0 {
        match crate::vfs::fdtab::node_of(task, dirfd as usize) {
            Ok(node) => node,
            Err(error) => return error.into(),
        }
    } else {
        match at_node(task, dirfd, path, true) {
            Ok(node) => node,
            Err(error) => return error,
        }
    };
    apply_times(task, &node, atime, mtime)
}

fn linux_utime(path: u64, times: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let pair = if times == 0 {
        (TimeValue::Now, TimeValue::Now)
    } else {
        let bytes = match unsafe { super::user_ptr_bytes(times, 16) } {
            Some(bytes) => bytes,
            None => return errno::EFAULT,
        };
        let at = i64::from_le_bytes(bytes[0..8].try_into().unwrap());
        let mt = i64::from_le_bytes(bytes[8..16].try_into().unwrap());
        (TimeValue::At(at, 0), TimeValue::At(mt, 0))
    };
    let node = match at_node(task, AT_FDCWD as u64, path, true) {
        Ok(node) => node,
        Err(error) => return error,
    };
    apply_times(task, &node, pair.0, pair.1)
}

/// Turn a `/proc/self/fd/N` mount target into the path descriptor N was opened on.
fn mount_target(task: usize, path: String) -> Result<String, i64> {
    let Some(fd) = path
        .strip_prefix("/proc/self/fd/")
        .and_then(|number| number.parse::<usize>().ok())
    else {
        return Ok(path);
    };
    crate::vfs::fdtab::path_of(task, fd).map_err(Into::into)
}

fn linux_mount(source: u64, target: u64, filesystem: u64, flags: u64, data: u64) -> i64 {
    let target_path = match read_cstring(target) {
        Ok(path) => path,
        Err(error) => return error,
    };
    if !target_path.starts_with('/') {
        return errno::EINVAL;
    }
    let filesystem = match read_cstring(filesystem) {
        Ok(filesystem) => filesystem,
        Err(error) => return error,
    };
    if source != 0 {
        if let Err(error) = read_cstring(source) {
            return error;
        }
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    if crate::cred::get(task).euid != 0 {
        return errno::EPERM;
    }
    let cred = crate::cred::get(task);
    match crate::vfs::resolve_checked(&target_path, &cred) {
        Ok(node) if node.kind() == crate::vfs::NodeKind::Dir => {}
        Ok(_) => return errno::ENOTDIR,
        Err(error) => return error.into(),
    }

    // elogind (and systemd) open the mountpoint and mount on "/proc/self/fd/N". The mount
    // table is keyed by path, so record the directory the descriptor names, not the link.
    let target_path = match mount_target(task, target_path) {
        Ok(path) => path,
        Err(error) => return error,
    };

    const MS_REMOUNT: u64 = 0x20;
    // The kernel mounts /proc before init starts.
    if filesystem == "proc" && target_path == "/proc" && crate::vfs::is_mounted("/proc") {
        return 0;
    }
    if filesystem == "cgroup2" && target_path == "/sys/fs/cgroup" {
        crate::vfs::set_mount_source("/sys/fs/cgroup", "cgroup2", "cgroup2");
        return 0;
    }
    if flags & MS_REMOUNT != 0 && crate::vfs::is_mounted(&target_path) {
        return 0;
    }
    let mut tmpfs_uid = 0u32;
    let mut tmpfs_gid = 0u32;
    let mut tmpfs_mode = 0o1777u32;
    if filesystem == "tmpfs" && data != 0 {
        let options = match read_cstring(data) {
            Ok(options) => options,
            Err(error) => return error,
        };
        for option in options.split(',').filter(|s| !s.is_empty()) {
            if let Some(value) = option.strip_prefix("uid=") {
                match value.parse::<u32>() {
                    Ok(value) => tmpfs_uid = value,
                    Err(_) => return errno::EINVAL,
                }
            } else if let Some(value) = option.strip_prefix("gid=") {
                match value.parse::<u32>() {
                    Ok(value) => tmpfs_gid = value,
                    Err(_) => return errno::EINVAL,
                }
            } else if let Some(value) = option.strip_prefix("mode=") {
                match u32::from_str_radix(value, 8) {
                    Ok(value) => tmpfs_mode = value & 0o7777,
                    Err(_) => return errno::EINVAL,
                }
            }
        }
    }
    let root = match filesystem.as_str() {
        "proc" => crate::vfs::procfs::new_root(),
        "tmpfs" => crate::vfs::tmpfs::new_root_with(tmpfs_uid, tmpfs_gid, tmpfs_mode),
        "ramfs" => crate::vfs::ramfs::new_root(),
        "ext2" => {
            // Mounting the target disk read-write lets the installer place GRUB's modules and boot
            let source = match read_cstring(source) {
                Ok(path) => path,
                Err(error) => return error,
            };
            let name = source.rsplit('/').next().unwrap_or("");
            let devices = crate::vfs::devfs::block_devices();
            let Some((device_name, device)) =
                devices.into_iter().find(|(candidate, _)| candidate == name)
            else {
                return errno::ENODEV;
            };
            return match crate::drivers::ext2::mount_device(
                &target_path,
                &device_name,
                device,
            ) {
                Ok(()) => 0,
                Err(_) => errno::EIO,
            };
        }
        _ => return errno::ENODEV,
    };
    let result = match crate::vfs::mount(&target_path, root) {
        Ok(()) => {
            if filesystem == "tmpfs" || filesystem == "ramfs" {
                crate::vfs::procfs::record_tmpfs_mount(&target_path);
            }
            let source_text = if source != 0 {
                read_cstring(source).unwrap_or_else(|_| String::from("none"))
            } else {
                String::from("none")
            };
            crate::vfs::set_mount_source(&target_path, &source_text, &filesystem);
            0
        }
        Err(crate::vfs::FsError::Exists) => errno::EBUSY,
        Err(error) => error.into(),
    };
    if result < 0 {
        crate::log::kwarn!(
            "linux mount: {} on {} failed with {}",
            filesystem,
            target_path,
            result
        );
    }
    result
}

/// reboot(2). The magic numbers are the kernel ABI's way of making an accidental call impossible
fn linux_reboot(magic1: u64, magic2: u64, cmd: u64) -> i64 {
    const MAGIC1: u64 = 0xfee1_dead;
    if magic1 != MAGIC1 || !matches!(magic2, 672274793 | 85072278 | 369367448 | 537993216) {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    if !crate::cred::get(task).is_privileged() {
        return errno::EPERM;
    }
    match cmd {
        0x0123_4567 | 0x89ab_cdef => {
            pm::reboot();
            0
        }
        0x4321_fedc | 0x4321_fedb => {
            pm::power_off();
            0
        }
        _ => errno::EINVAL,
    }
}

fn linux_umount2(target: u64, _flags: u64) -> i64 {
    let path = match read_cstring(target) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let path = match super::current_task().and_then(|task| mount_target(task, path)) {
        Ok(path) => path,
        Err(error) => return error,
    };
    match crate::vfs::umount(&path) {
        Ok(()) => 0,
        Err(error) => error.into(),
    }
}

fn linux_path_call(path: u64, call: impl FnOnce(u64, u64) -> i64) -> i64 {
    match read_cstring(path) {
        Ok(text) => call(path, text.len() as u64),
        Err(error) => error,
    }
}

fn read_cstring(ptr: u64) -> Result<String, i64> {
    if ptr == 0 {
        return Err(errno::EFAULT);
    }
    unsafe { super::read_user_strz(ptr) }.ok_or(errno::EFAULT)
}

#[repr(C)]
struct LinuxStat {
    dev: u64,
    ino: u64,
    nlink: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    _pad: u32,
    rdev: u64,
    size: i64,
    blksize: i64,
    blocks: i64,
    atime: i64,
    atime_nsec: i64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
    _reserved: [i64; 3],
}

fn to_linux_stat(node: &dyn crate::vfs::Vnode) -> LinuxStat {
    let stat = super::AbiStatEx::of(node);
    LinuxStat {
        dev: stat.dev as u64,
        ino: stat.ino,
        nlink: stat.nlink,
        mode: stat.mode,
        uid: stat.uid,
        gid: stat.gid,
        _pad: 0,
        rdev: stat.rdev as u64,
        size: stat.size as i64,
        blksize: stat.blksize as i64,
        blocks: stat.blocks as i64,
        atime: stat.atime,
        atime_nsec: stat.atime_nsec as i64,
        mtime: stat.mtime,
        mtime_nsec: stat.mtime_nsec as i64,
        ctime: stat.ctime,
        ctime_nsec: stat.ctime_nsec as i64,
        _reserved: [0; 3],
    }
}

fn write_linux_stat(out: u64, node: &dyn crate::vfs::Vnode) -> i64 {
    let Some(bytes) = (unsafe {
        super::user_bytes_mut(out, core::mem::size_of::<LinuxStat>() as u64)
    }) else {
        return errno::EFAULT;
    };
    // SAFETY: LinuxStat is repr(C), and the validated output is its exact size.
    unsafe {
        (bytes.as_mut_ptr() as *mut LinuxStat).write_unaligned(to_linux_stat(node));
    }
    0
}

fn linux_inotify_init() -> i64 {
    linux_inotify_init1(0)
}

fn linux_inotify_init1(flags: u64) -> i64 {
    const IN_NONBLOCK: u64 = 0x800;
    const IN_CLOEXEC: u64 = 0x80000;
    if flags & !(IN_NONBLOCK | IN_CLOEXEC) != 0 {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(t) => t,
        Err(e) => return e,
    };
    let node = crate::inotify::create();
    crate::vfs::fdtab::install_full_cloexec(
        task,
        node,
        crate::vfs::O_RDONLY,
        (flags & IN_NONBLOCK) as u32,
        flags & IN_CLOEXEC != 0,
    ) as i64
}

fn linux_inotify_rm_watch(fd: u64, wd: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    match crate::inotify::remove_watch(&node, wd as i32) {
        Ok(()) => 0,
        Err(error) => error.into(),
    }
}

fn linux_inotify_add_watch(fd: u64, path: u64, mask: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    let path_text = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let abs = crate::vfs::normalize_abs(&super::task_abs_path(&path_text));
    let cred = crate::cred::get(task);
    if let Err(error) = crate::vfs::resolve_checked(&abs, &cred) {
        return error.into();
    }
    match crate::inotify::add_watch(&node, &abs, mask as u32) {
        Ok(wd) => wd as i64,
        Err(error) => error.into(),
    }
}

fn linux_fstat(fd: u64, out: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    write_linux_stat(out, node.as_ref())
}

fn resolve_stat_path(path: u64, follow: bool) -> Result<crate::vfs::VnodeRef, i64> {
    let path = read_cstring(path)?;
    let task = super::current_task()?;
    let cred = crate::cred::get(task);
    crate::vfs::resolve_with(
        &super::task_abs_path(&path),
        follow,
        Some(&cred),
    )
    .map_err(Into::into)
}

fn linux_stat(path: u64, out: u64, follow: bool) -> i64 {
    let node = match resolve_stat_path(path, follow) {
        Ok(node) => node,
        Err(error) => return error,
    };
    write_linux_stat(out, node.as_ref())
}

fn linux_newfstatat(dirfd: u64, path: u64, out: u64, flags: u64) -> i64 {
    const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
    let path_text = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let abs = match super::dirfd_abs_path(task, dirfd, &path_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    let cred = crate::cred::get(task);
    let node = match crate::vfs::resolve_with(
        &abs,
        flags & AT_SYMLINK_NOFOLLOW == 0,
        Some(&cred),
    ) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    write_linux_stat(out, node.as_ref())
}

#[repr(C)]
struct LinuxStatxTimestamp {
    sec: i64,
    nsec: u32,
    _reserved: u32,
}

#[repr(C)]
struct LinuxStatx {
    mask: u32,
    blksize: u32,
    attributes: u64,
    nlink: u32,
    uid: u32,
    gid: u32,
    mode: u16,
    _spare0: u16,
    ino: u64,
    size: u64,
    blocks: u64,
    attributes_mask: u64,
    atime: LinuxStatxTimestamp,
    btime: LinuxStatxTimestamp,
    ctime: LinuxStatxTimestamp,
    mtime: LinuxStatxTimestamp,
    rdev_major: u32,
    rdev_minor: u32,
    dev_major: u32,
    dev_minor: u32,
    mnt_id: u64,
    dio_mem_align: u32,
    dio_offset_align: u32,
    _spare3: [u64; 12],
}

const STATX_BASIC_STATS: u32 = 0x7ff;

// Split a kernel dev_t into the major/minor pair statx reports.
fn dev_major(dev: u64) -> u32 {
    (((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff)) as u32
}

fn dev_minor(dev: u64) -> u32 {
    ((dev & 0xff) | ((dev >> 12) & !0xff)) as u32
}

fn to_linux_statx(node: &dyn crate::vfs::Vnode) -> LinuxStatx {
    let stat = super::AbiStatEx::of(node);
    let timestamp = |sec: i64, nsec: u32| LinuxStatxTimestamp {
        sec,
        nsec,
        _reserved: 0,
    };
    LinuxStatx {
        mask: STATX_BASIC_STATS,
        blksize: stat.blksize,
        attributes: 0,
        attributes_mask: 0,
        nlink: stat.nlink as u32,
        uid: stat.uid,
        gid: stat.gid,
        mode: stat.mode as u16,
        _spare0: 0,
        ino: stat.ino,
        size: stat.size,
        blocks: stat.blocks,
        atime: timestamp(stat.atime, stat.atime_nsec),
        btime: timestamp(0, 0),
        ctime: timestamp(stat.ctime, stat.ctime_nsec),
        mtime: timestamp(stat.mtime, stat.mtime_nsec),
        rdev_major: dev_major(stat.rdev as u64),
        rdev_minor: dev_minor(stat.rdev as u64),
        dev_major: dev_major(stat.dev as u64),
        dev_minor: dev_minor(stat.dev as u64),
        mnt_id: 0,
        dio_mem_align: 0,
        dio_offset_align: 0,
        _spare3: [0; 12],
    }
}

fn write_linux_statx(out: u64, node: &dyn crate::vfs::Vnode) -> i64 {
    let Some(bytes) = (unsafe {
        super::user_bytes_mut(out, core::mem::size_of::<LinuxStatx>() as u64)
    }) else {
        return errno::EFAULT;
    };
    // SAFETY: LinuxStatx is repr(C) and exactly as large as the validated range.
    unsafe {
        (bytes.as_mut_ptr() as *mut LinuxStatx).write_unaligned(to_linux_statx(node));
    }
    0
}

fn linux_statx(dirfd: u64, path: u64, flags: u64, _mask: u64, out: u64) -> i64 {
    const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
    const AT_EMPTY_PATH: u64 = 0x1000;
    let path_text = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = if path_text.is_empty() && flags & AT_EMPTY_PATH != 0 {
        match crate::vfs::fdtab::node_of(task, dirfd as usize) {
            Ok(node) => node,
            Err(error) => return error.into(),
        }
    } else {
        let abs = match super::dirfd_abs_path(task, dirfd, &path_text) {
            Ok(abs) => abs,
            Err(error) => return error,
        };
        let cred = crate::cred::get(task);
        match crate::vfs::resolve_with(
            &abs,
            flags & AT_SYMLINK_NOFOLLOW == 0,
            Some(&cred),
        ) {
            Ok(node) => node,
            Err(error) => return error.into(),
        }
    };
    write_linux_statx(out, node.as_ref())
}

fn linux_readlinkat(dirfd: u64, path: u64, buf: u64, size: u64, _flags: u64) -> i64 {
    let path_text = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let abs = match super::dirfd_abs_path(task, dirfd, &path_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    super::sys_readlink_abs(task, &abs, buf, size)
}

fn linux_unlinkat(dirfd: u64, path: u64, flags: u64) -> i64 {
    const AT_REMOVEDIR: u64 = 0x200;
    let path_text = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    if flags & !AT_REMOVEDIR != 0 {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let abs = match super::dirfd_abs_path(task, dirfd, &path_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    if flags & AT_REMOVEDIR != 0 {
        super::sys_rmdir_abs(task, &abs)
    } else {
        super::sys_unlink_abs(task, &abs)
    }
}

fn linux_rename(old_path: u64, new_path: u64) -> i64 {
    let old_text = match read_cstring(old_path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let new_text = match read_cstring(new_path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    super::sys_rename(
        AT_FDCWD as u64,
        old_path,
        old_text.len() as u64,
        AT_FDCWD as u64,
        new_path,
        new_text.len() as u64,
    )
}

fn linux_link(old_path: u64, new_path: u64) -> i64 {
    let old_text = match read_cstring(old_path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let new_text = match read_cstring(new_path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    super::sys_link(
        AT_FDCWD as u64,
        old_path,
        old_text.len() as u64,
        AT_FDCWD as u64,
        new_path,
        new_text.len() as u64,
    )
}

fn linux_linkat(
    old_dirfd: u64,
    old_path: u64,
    new_dirfd: u64,
    new_path: u64,
    flags: u64,
) -> i64 {
    const AT_SYMLINK_FOLLOW: u64 = 0x400;
    const AT_EMPTY_PATH: u64 = 0x1000;
    if flags & !(AT_SYMLINK_FOLLOW | AT_EMPTY_PATH) != 0 {
        return errno::EINVAL;
    }
    let old_text = match read_cstring(old_path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let new_text = match read_cstring(new_path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let cred = crate::cred::get(task);
    let node = if old_text.is_empty() && flags & AT_EMPTY_PATH != 0 {
        // The descriptor itself is the source
        match crate::vfs::fdtab::node_of(task, old_dirfd as usize) {
            Ok(node) => node,
            Err(error) => return error.into(),
        }
    } else if old_text.is_empty() {
        return errno::ENOENT;
    } else {
        let old_abs = match super::dirfd_abs_path(task, old_dirfd, &old_text) {
            Ok(abs) => abs,
            Err(error) => return error,
        };
        match crate::vfs::resolve_with(
            &old_abs,
            flags & AT_SYMLINK_FOLLOW != 0,
            Some(&cred),
        ) {
            Ok(node) => node,
            Err(error) => return error.into(),
        }
    };
    if node.kind() == crate::vfs::NodeKind::Dir {
        return errno::EPERM;
    }
    let new_abs = match super::dirfd_abs_path(task, new_dirfd, &new_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    match crate::vfs::link_node_checked(node, &new_abs, &cred) {
        Ok(_) => 0,
        Err(error) => error.into(),
    }
}

fn linux_symlink(target: u64, link_path: u64) -> i64 {
    linux_symlinkat(target, AT_FDCWD as u64, link_path)
}

fn linux_symlinkat(target: u64, new_dirfd: u64, link_path: u64) -> i64 {
    let target_text = match read_cstring(target) {
        Ok(target) => target,
        Err(error) => return error,
    };
    let link_text = match read_cstring(link_path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let abs = match super::dirfd_abs_path(task, new_dirfd, &link_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    let cred = crate::cred::get(task);
    match crate::vfs::symlink_as(&abs, &target_text, cred.fsuid, cred.fsgid, 0o777, &cred) {
        Ok(()) => 0,
        Err(error) => error.into(),
    }
}

fn linux_renameat2(
    old_dirfd: u64,
    old_path: u64,
    new_dirfd: u64,
    new_path: u64,
    flags: u64,
) -> i64 {
    const RENAME_NOREPLACE: u64 = 1;
    const RENAME_EXCHANGE: u64 = 2;
    if flags & !(RENAME_NOREPLACE | RENAME_EXCHANGE) != 0 {
        return errno::EINVAL;
    }
    if flags & RENAME_EXCHANGE != 0 {
        // exchanging two entries needs a filesystem primitive this vfs does not provide
        return errno::EINVAL;
    }
    if flags & RENAME_NOREPLACE != 0 {
        let new_text = match read_cstring(new_path) {
            Ok(path) => path,
            Err(error) => return error,
        };
        let task = match super::current_task() {
            Ok(task) => task,
            Err(error) => return error,
        };
        let abs = match super::dirfd_abs_path(task, new_dirfd, &new_text) {
            Ok(abs) => abs,
            Err(error) => return error,
        };
        let cred = crate::cred::get(task);
        if crate::vfs::resolve_with(&abs, true, Some(&cred)).is_ok() {
            return errno::EEXIST;
        }
    }
    linux_renameat(old_dirfd, old_path, new_dirfd, new_path)
}

/// F_GETLK (5), F_SETLK (6) and F_SETLKW (7) on a `struct flock`.
fn linux_record_lock(fd: u64, request: u64, arg: u64) -> i64 {
    use crate::vfs::{fdtab, locks};
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let fd = fd as usize;
    let node = match fdtab::node_of(task, fd) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    let Some(flock) = (unsafe { super::user_bytes_mut(arg, 32) }) else {
        return errno::EFAULT;
    };
    let kind = i16::from_le_bytes([flock[0], flock[1]]);
    let whence = i16::from_le_bytes([flock[2], flock[3]]);
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&flock[8..16]);
    let mut start = i64::from_le_bytes(raw);
    raw.copy_from_slice(&flock[16..24]);
    let len = i64::from_le_bytes(raw);
    if !(locks::F_RDLCK..=locks::F_UNLCK).contains(&kind) || !(0..=2).contains(&whence) {
        return errno::EINVAL;
    }
    if whence != 0 {
        let Ok(position) = fdtab::seek(task, fd, 0, 1) else {
            return errno::EINVAL;
        };
        let mut base = position;
        if whence == 2 {
            let Ok(end) = fdtab::seek(task, fd, 0, 2) else {
                return errno::EINVAL;
            };
            base = end;
            let _ = fdtab::seek(task, fd, position as i64, 0);
        }
        start = start.saturating_add(base as i64);
    }
    let (start, end) = match len {
        0 => (start, i64::MAX),
        l if l > 0 => (start, start.saturating_add(l)),
        l => (start.saturating_add(l), start),
    };
    if start < 0 {
        return errno::EINVAL;
    }
    let start = start as u64;
    let end = if end == i64::MAX { u64::MAX } else { end as u64 };
    let owner = fdtab::key(task);

    if request == 5 {
        match locks::conflict(&node, owner, kind, start, end) {
            None => flock[0..2].copy_from_slice(&locks::F_UNLCK.to_le_bytes()),
            Some(held) => {
                let len = if held.end == u64::MAX { 0 } else { held.end - held.start };
                flock[0..2].copy_from_slice(&held.kind.to_le_bytes());
                flock[2..4].copy_from_slice(&0i16.to_le_bytes());
                flock[8..16].copy_from_slice(&held.start.to_le_bytes());
                flock[16..24].copy_from_slice(&len.to_le_bytes());
                flock[24..28].copy_from_slice(&(held.owner as u32).to_le_bytes());
            }
        }
        return 0;
    }
    while !locks::set(&node, owner, kind, start, end) {
        if request == 6 {
            return errno::EAGAIN;
        }
        if crate::task::sched::sleep_ticks_interruptible(1) {
            return errno::EINTR;
        }
    }
    0
}

fn linux_close_range(first: u64, last: u64, flags: u64) -> i64 {
    // bit 1 is CLOSE_RANGE_UNSHARE; the arguments are unsigned int, and ~0U means "all"
    const CLOSE_RANGE_CLOEXEC: u64 = 1 << 2;
    let (first, last) = (first as u32 as u64, last as u32 as u64);
    if first > last {
        return errno::EINVAL;
    }
    if flags & !CLOSE_RANGE_CLOEXEC != 0 {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let result = if flags & CLOSE_RANGE_CLOEXEC != 0 {
        crate::vfs::fdtab::set_cloexec_range(task, first as usize, last as usize)
    } else {
        crate::vfs::fdtab::close_range(task, first as usize, last as usize)
    };
    match result {
        Ok(()) => 0,
        Err(error) => error.into(),
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct OpenHow {
    flags: u64,
    mode: u64,
    resolve: u64,
}

fn linux_openat2(dirfd: u64, path: u64, how: u64, size: u64) -> i64 {
    // OPEN_HOW_SIZE_VER0 is the only shape v1 knows about
    if size < core::mem::size_of::<OpenHow>() as u64 || size > 4096 {
        return errno::EINVAL;
    }
    let bytes = match unsafe { super::user_ptr_bytes(how, core::mem::size_of::<OpenHow>() as u64) } {
        Some(bytes) => bytes,
        None => return errno::EFAULT,
    };
    let mut raw = [0u8; 24];
    raw.copy_from_slice(&bytes[..24]);
    let open_how: OpenHow = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const OpenHow) };
    if open_how.resolve != 0 {
        // the vfs resolver has one follow/nofollow switch, not openat2's path walk flags
        return errno::EINVAL;
    }
    linux_openat(dirfd, path, open_how.flags, open_how.mode)
}

fn linux_renameat(old_dirfd: u64, old_path: u64, new_dirfd: u64, new_path: u64) -> i64 {
    let old_text = match read_cstring(old_path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let new_text = match read_cstring(new_path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let old_abs = match super::dirfd_abs_path(task, old_dirfd, &old_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    let new_abs = match super::dirfd_abs_path(task, new_dirfd, &new_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    let cred = crate::cred::get(task);
    match crate::vfs::rename_checked(&old_abs, &new_abs, &cred) {
        Ok(_) => 0,
        Err(error) => error.into(),
    }
}

fn linux_mkdirat(dirfd: u64, path: u64, mode: u64) -> i64 {
    let path_text = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let abs = match super::dirfd_abs_path(task, dirfd, &path_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    super::sys_mkdir_abs(task, &abs, mode)
}

fn linux_mknodat(dirfd: u64, path: u64, mode: u64, device: u64, _flags: u64) -> i64 {
    const S_IFMT: u32 = 0o170000;
    const S_IFIFO: u32 = 0o010000;
    const S_IFCHR: u32 = 0o020000;
    const S_IFBLK: u32 = 0o060000;
    let path_text = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let abs = match super::dirfd_abs_path(task, dirfd, &path_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    let mode = mode as u32;
    let cred = crate::cred::get(task);
    let perms = (mode & driver_common::S_PERM_MASK) & !crate::cred::umask_of(task);
    match mode & S_IFMT {
        S_IFIFO => match crate::vfs::create_checked(
            &abs,
            crate::vfs::NodeKind::Pipe,
            cred.fsuid,
            cred.fsgid,
            perms,
            &cred,
        ) {
            Ok(_) => 0,
            Err(error) => error.into(),
        },
        S_IFCHR | S_IFBLK => {
            // Linux's encoded dev_t is already the 32-bit form devfs stores.
            let rdev = device as u32;
            match crate::vfs::mknod_checked(
                &abs,
                mode & S_IFMT == S_IFBLK,
                rdev,
                cred.fsuid,
                cred.fsgid,
                perms,
                &cred,
            ) {
                Ok(_) => 0,
                Err(error) => error.into(),
            }
        }
        _ => errno::EINVAL,
    }
}

fn linux_access(path: u64, mode: u64) -> i64 {
    let path = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let abs = super::task_abs_path(&path);
    linux_access_abs(task, &abs, mode, true)
}

fn linux_faccessat(dirfd: u64, path: u64, mode: u64, flags: u64) -> i64 {
    const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
    let path_text = match read_cstring(path) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let abs = match super::dirfd_abs_path(task, dirfd, &path_text) {
        Ok(abs) => abs,
        Err(error) => return error,
    };
    linux_access_abs(task, &abs, mode, flags & AT_SYMLINK_NOFOLLOW == 0)
}

fn linux_access_abs(task: usize, abs: &str, mode: u64, follow: bool) -> i64 {
    let cred = crate::cred::get(task);
    let node = match crate::vfs::resolve_with(abs, follow, Some(&cred)) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    if mode & 4 != 0
        && !crate::cred::may_access(
            &cred,
            node.uid(),
            node.gid(),
            node.mode(),
            crate::cred::Access::Read,
        )
    {
        return errno::EACCES;
    }
    if mode & 2 != 0
        && !crate::cred::may_access(
            &cred,
            node.uid(),
            node.gid(),
            node.mode(),
            crate::cred::Access::Write,
        )
    {
        return errno::EACCES;
    }
    if mode & 1 != 0
        && !crate::cred::may_access(
            &cred,
            node.uid(),
            node.gid(),
            node.mode(),
            crate::cred::Access::Exec,
        )
    {
        return errno::EACCES;
    }
    0
}

fn linux_mmap(addr: u64, len: u64, prot: u64, flags: u64, fd: u64, offset: u64) -> i64 {
    const PROT_READ: u64 = 1;
    const PROT_WRITE: u64 = 2;
    const PROT_EXEC: u64 = 4;
    const MAP_SHARED: u64 = 1;
    const MAP_PRIVATE: u64 = 2;
    const MAP_FIXED: u64 = 0x10;
    const MAP_ANONYMOUS: u64 = 0x20;
    const MAP_FIXED_NOREPLACE: u64 = 0x100000;
    const MAP_ALLOWED: u64 = MAP_SHARED
        | MAP_PRIVATE
        | MAP_FIXED
        | MAP_ANONYMOUS
        | 0x4000 // MAP_NORESERVE
        | 0x8000 // MAP_POPULATE
        | 0x20000 // MAP_STACK
        | 0x800 // MAP_DENYWRITE, ignored as on linux (glibc passes it)
        | MAP_FIXED_NOREPLACE;
    if len == 0 || prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 || flags & !MAP_ALLOWED != 0 {
        return errno::EINVAL;
    }
    if (flags & MAP_SHARED != 0) == (flags & MAP_PRIVATE != 0) {
        return errno::EINVAL;
    }
    // Large purely-virtual reservations are normal
    let len = match usize::try_from(len) {
        Ok(len) if len <= 0x0000_7fff_f000_0000 => len,
        _ => return errno::ENOMEM,
    };
    let rounded = match len.checked_add(PAGE - 1) {
        Some(len) => len & !(PAGE - 1),
        None => return errno::ENOMEM,
    };
    if offset as usize & (PAGE - 1) != 0 {
        return errno::EINVAL;
    }
    let fixed = flags & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0;
    if fixed && (addr as usize & (PAGE - 1) != 0 || addr == 0) {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };

    // Very large mappings are rare enough to log, and a looping one is worth seeing.
    if rounded >= 512 * 1024 * 1024 {
        crate::log::kinfo!(
            "mmap: pid {} (\"{}\") asks for {} MiB",
            task,
            crate::task::sched::current_name(),
            rounded / (1024 * 1024)
        );
    }

    let mut file_path: Option<String> = None;
    let node = if flags & MAP_ANONYMOUS == 0 {
        match crate::vfs::fdtab::node_of(task, fd as usize) {
            Ok(node) => {
                if node.mmap_phys_for(task, offset).is_some()
                    || node.mmap_phys_at(task, offset, len as u64).is_some()
                {
                    if fixed {
                        return errno::EOPNOTSUPP;
                    }
                    return super::sys_device_mmap(fd, offset, len as u64, prot, 0, 0);
                }
                if node.kind() != crate::vfs::NodeKind::File {
                    return errno::ENODEV;
                }
                file_path = Some(
                    crate::vfs::fdtab::path_of(task, fd as usize)
                        .unwrap_or_else(|_| alloc::format!("fd:{}", fd)),
                );
                Some(node)
            }
            Err(error) => return error.into(),
        }
    } else {
        None
    };

    if flags & MAP_SHARED != 0 {
        // A shared-memory vnode aliases the same frames in every process
        if let Some(node) = node.as_ref() {
            if let Some(handle) = node.shared_handle() {
                if fixed {
                    return errno::EOPNOTSUPP;
                }
                return match crate::memory::user_map::memfd_map(
                    handle,
                    offset,
                    len as u64,
                    prot as u32,
                ) {
                    Ok(va) => {
                        if let Some(root) = crate::task::sched::current_as_root() {
                            crate::memory::user_map::record_file_region(
                                root,
                                va,
                                va + rounded,
                                offset,
                                file_path.as_deref().unwrap_or("memfd"),
                            );
                        }
                        va as i64
                    }
                    Err(error) => error,
                };
            }
        }
    }

    if flags & MAP_SHARED != 0 && prot & PROT_WRITE != 0 && node.is_some() {
        return errno::EOPNOTSUPP;
    }

    let base = if fixed {
        addr as usize
    } else if addr != 0 && range_is_free(addr as usize, rounded) {
        addr as usize
    } else {
        match crate::memory::user_map::reserve_image_va(rounded / PAGE) {
            Some(va) => va,
            None => return errno::ENOMEM,
        }
    };
    if flags & MAP_FIXED_NOREPLACE != 0 && !range_is_free(base, rounded) {
        return errno::EEXIST;
    }
    if flags & MAP_FIXED != 0 {
        if let Err(error) = crate::memory::user_map::unmap_range(base, rounded) {
            return error;
        }
    }
    // regular files are paged in on demand: copying every library into every process
    // up front ran the machine out of memory.
    if let Some(file) = node.as_ref().filter(|n| n.kind() == crate::vfs::NodeKind::File) {
        if let Err(error) = crate::memory::user_map::map_file_lazy(
            rounded / PAGE,
            base,
            prot as u32,
            file.clone(),
            offset,
        ) {
            return error;
        }
        if let Some(root) = crate::task::sched::current_as_root() {
            crate::memory::user_map::record_file_region(
                root,
                base,
                base + rounded,
                offset,
                file_path.as_deref().unwrap_or("file"),
            );
        }
        return base as i64;
    }
    let has_node = node.is_some();
    let mapped = if has_node {
        // File-backed private mappings are still populated eagerly
        crate::memory::user_map::map_anon_at(rounded / PAGE, base)
    } else {
        // Anonymous mappings reserve address space and fault pages in on first touch
        crate::memory::user_map::map_anon_at_lazy_prot(rounded / PAGE, base, prot as u32)
    };
    if let Err(error) = mapped {
        return error;
    }
    if let Some(node) = node {
        let file_size = node.size_hint();
        let mut copied = 0usize;
        let wanted = (len as u64).min(file_size.saturating_sub(offset)) as usize;
        let root = match crate::task::sched::current_as_root() {
            Some(root) => root,
            None => {
                let _ = crate::memory::user_map::unmap_range(base, rounded);
                return errno::EPERM;
            }
        };
        let aspace = crate::memory::vmm::AddressSpace::from_root(root);
        let mut page_buffer = [0u8; PAGE];
        while copied < wanted {
            let count = (wanted - copied).min(PAGE);
            let read = match node.read_at(offset + copied as u64, &mut page_buffer[..count]) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) => {
                    let _ = crate::memory::user_map::unmap_range(base, rounded);
                    return error.into();
                }
            };
            if let Err(error) = copy_into_user_mapping(&aspace, base + copied, &page_buffer[..read]) {
                let _ = crate::memory::user_map::unmap_range(base, rounded);
                return error;
            }
            copied += read;
        }
    }
    if has_node {
        if let Err(error) = crate::memory::user_map::protect_range(base, rounded, prot as u32) {
            let _ = crate::memory::user_map::unmap_range(base, rounded);
            return error;
        }
        if let Some(root) = crate::task::sched::current_as_root() {
            crate::memory::user_map::record_file_region(
                root,
                base,
                base + rounded,
                offset,
                file_path.as_deref().unwrap_or("file"),
            );
        }
    }
    base as i64
}

fn range_is_free(base: usize, len: usize) -> bool {
    crate::memory::user_map::range_is_free(base, len.div_ceil(PAGE))
}

fn copy_into_user_mapping(
    aspace: &crate::memory::vmm::AddressSpace,
    dest: usize,
    bytes: &[u8],
) -> Result<(), i64> {
    let mut copied = 0usize;
    while copied < bytes.len() {
        let address = dest.checked_add(copied).ok_or(errno::EFAULT)?;
        let (phys, _) = aspace.translate(address).ok_or(errno::EFAULT)?;
        let in_page = address & (PAGE - 1);
        let count = (PAGE - in_page).min(bytes.len() - copied);
        // SAFETY: the translation is a fresh, writable mmap frame owned by this process
        unsafe {
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr().add(copied),
                (crate::memory::phys_to_virt(phys) as *mut u8),
                count,
            );
        }
        copied += count;
    }
    Ok(())
}

fn linux_mprotect(addr: u64, len: u64, prot: u64) -> i64 {
    if prot > u32::MAX as u64 {
        return errno::EINVAL;
    }
    match crate::memory::user_map::protect_range(addr as usize, len as usize, prot as u32) {
        Ok(()) => 0,
        Err(error) => error,
    }
}

fn linux_mremap(addr: u64, old_size: u64, new_size: u64, flags: u64) -> i64 {
    if flags > u32::MAX as u64
        || old_size > usize::MAX as u64
        || new_size > usize::MAX as u64
    {
        return errno::EINVAL;
    }
    match crate::memory::user_map::mremap_range(
        addr as usize,
        old_size as usize,
        new_size as usize,
        flags as u32,
    ) {
        Ok(va) => va as i64,
        Err(error) => error,
    }
}

/// `pause(2)`: sleep until a signal arrives.
fn linux_pause() -> i64 {
    while !crate::task::sched::sleep_ticks_interruptible(100) {}
    errno::EINTR
}

/// A c `int` argument such as a pid: the upper half of the register is undefined.
fn sign_int(value: u64) -> u64 {
    value as i32 as i64 as u64
}

/// `clock_nanosleep(2)`: relative or absolute sleep on the realtime or monotonic clocks.
fn linux_clock_nanosleep(clock: u64, flags: u64, req: u64, rem: u64) -> i64 {
    const TIMER_ABSTIME: u64 = 1;
    // realtime, monotonic and boottime
    if flags & !TIMER_ABSTIME != 0 || !matches!(clock, 0 | 1 | 7) {
        return errno::EINVAL;
    }
    let Some(bytes) = (unsafe { super::user_ptr_bytes(req, 16) }) else {
        return errno::EFAULT;
    };
    let sec = i64::from_le_bytes(bytes[0..8].try_into().unwrap());
    let nsec = i64::from_le_bytes(bytes[8..16].try_into().unwrap());
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return errno::EINVAL;
    }
    let absolute = flags & TIMER_ABSTIME != 0;
    let now = if clock == 0 {
        crate::rtc::epoch_millis().max(0) as i128 * 1_000_000
    } else {
        crate::time::millis() as i128 * 1_000_000
    };
    let target = sec as i128 * 1_000_000_000 + nsec as i128 + if absolute { 0 } else { now };
    let tick_ns = 1_000_000_000 / crate::time::TIMER_HZ as i128;
    let left = target - now;
    if left <= 0 {
        return 0;
    }
    let ticks = ((left + tick_ns - 1) / tick_ns).min(u32::MAX as i128) as u64;
    if crate::task::sched::sleep_ticks_interruptible(ticks) {
        if !absolute && rem != 0 {
            let used = if clock == 0 {
                crate::rtc::epoch_millis().max(0) as i128 * 1_000_000
            } else {
                crate::time::millis() as i128 * 1_000_000
            };
            write_timespec(rem, (target - used).max(0) as u64);
        }
        return errno::EINTR;
    }
    0
}

fn linux_munmap(addr: u64, len: u64) -> i64 {
    match crate::memory::user_map::unmap_range(addr as usize, len as usize) {
        Ok(()) => 0,
        Err(error) => error,
    }
}

fn linux_brk(requested: u64) -> i64 {
    let Some((start, current)) = crate::task::sched::current_brk() else {
        return errno::ENOMEM;
    };
    if requested == 0 {
        return current as i64;
    }
    let requested = requested as usize;
    if requested < start || requested >= 0x0000_8000_0000_0000 {
        return current as i64;
    }
    let old_page = current.div_ceil(PAGE) * PAGE;
    let new_page = requested.div_ceil(PAGE) * PAGE;
    if new_page > old_page {
        // Growing must never replace a mapping that already sits above the heap: the
        // loader's TLS block or a library can be there. Linux refuses; so do we.
        if !range_is_free(old_page, new_page - old_page)
            || crate::memory::user_map::map_anon_at_lazy((new_page - old_page) / PAGE, old_page)
                .is_err()
        {
            return current as i64;
        }
    } else if new_page < old_page {
        if crate::memory::user_map::unmap_range(new_page, old_page - new_page).is_err() {
            return current as i64;
        }
    }
    if crate::task::sched::set_current_brk(requested) {
        requested as i64
    } else {
        current as i64
    }
}

fn linux_sigaction(sig: u64, act: u64, oldact: u64, sigsetsize: u64) -> i64 {
    if sigsetsize != 8 {
        return errno::EINVAL;
    }
    super::sys_sigaction(sig, act, oldact, 0, 0, 0)
}

fn linux_sigprocmask(how: u64, set: u64, oldset: u64, sigsetsize: u64) -> i64 {
    if sigsetsize != 8 {
        return errno::EINVAL;
    }
    super::sys_sigprocmask(how, set, oldset, 0, 0, 0)
}

/// `rt_sigsuspend(2)`
fn linux_rt_sigsuspend(mask: u64, sigsetsize: u64) -> i64 {
    if sigsetsize != 8 {
        return errno::EINVAL;
    }
    let mut value = 0u64;
    if mask == 0 || !unsafe { super::read_u64(mask, &mut value) } {
        return errno::EFAULT;
    }
    super::sys_sigsuspend(value, 0, 0, 0, 0, 0)
}

fn linux_clone(flags: u64, child_stack: u64, ptid: u64, ctid: u64, tls: u64) -> i64 {
    const CLONE_THREAD: u64 = 0x0001_0000;
    const CLONE_SETTLS: u64 = 0x0008_0000;

    // A process clone (`posix_spawn` uses CLONE_VM|CLONE_VFORK|SIGCHLD) is served
    if flags & CLONE_THREAD == 0 && flags & CLONE_SETTLS == 0 {
        let stack = (child_stack != 0).then_some(child_stack as usize);
        return match crate::task::sched::fork_current_with_stack(stack) {
            Ok(pid) => pid.0 as i64,
            Err(error) => error,
        };
    }
    super::sys_clone(flags, child_stack, ptid, ctid, tls, 0)
}

/// `madvise(2)`: DONTNEED drops lazily backed anonymous pages, WILLNEED prefaults them
fn linux_madvise(addr: u64, len: u64, advice: u64) -> i64 {
    const MADV_WILLNEED: u64 = 3;
    const MADV_DONTNEED: u64 = 4;
    let va = addr as usize;
    let size = match usize::try_from(len) {
        Ok(size) => size,
        Err(_) => return errno::EINVAL,
    };
    if va & (PAGE - 1) != 0 || size == 0 {
        return errno::EINVAL;
    }
    match advice {
        MADV_WILLNEED => {
            if crate::memory::user_map::ensure_user_range(va, size) {
                0
            } else {
                errno::ENOMEM
            }
        }
        MADV_DONTNEED => match crate::memory::user_map::madvise_dontneed(va, size) {
            Ok(()) => 0,
            Err(error) => error,
        },
        // MADV_FREE and the rest stay no-ops. Freeing immediately would discard bytes the caller
        _ => 0,
    }
}

/// `mincore(2)`: report which pages of a range are resident.
fn linux_mincore(addr: u64, length: u64, vec: u64) -> i64 {
    let start = addr as usize;
    let len = match usize::try_from(length) {
        Ok(len) if len > 0 => len,
        _ => return errno::EINVAL,
    };
    if start & (PAGE - 1) != 0 {
        return errno::EINVAL;
    }
    let end = match start.checked_add(len) {
        Some(end) => end,
        None => return errno::ENOMEM,
    };
    let pages = (len + PAGE - 1) / PAGE;
    let Some (vec_bytes) = (unsafe { super::user_bytes(vec, pages as u64) }) else {
        return errno::EFAULT;
    };
    let Some(root) = crate::task::sched::current_as_root() else {
        return errno::EPERM;
    };
    let aspace = crate::memory::vmm::AddressSpace::from_root(root);
    let mut at = start;
    let mut i = 0;
    while at < end {
        if aspace.translate(at).is_some() {
            vec_bytes[i] = 1;
        } else if crate::memory::user_map::range_has_mapping(at, 1) {
            // reserved but not faulted in yet
            vec_bytes[i] = 0;
        } else {
            return errno::ENOMEM;
        }
        at += PAGE;
        i += 1;
    }
    0
}

/// `getcpu(2)`: the CPU this thread is running on, one NUMA node.
fn linux_getcpu(cpu: u64, node: u64) -> i64 {
    for (ptr, value) in [(cpu, crate::smp::this_cpu() as u32), (node, 0u32)] {
        if ptr == 0 {
            continue;
        }
        let Some(bytes) = (unsafe { super::user_ptr_bytes(ptr, 4) }) else {
            return errno::EFAULT;
        };
        bytes.copy_from_slice(&value.to_le_bytes());
    }
    0
}

fn linux_nanosleep(req: u64, rem: u64) -> i64 {
    let Some(bytes) = (unsafe { super::user_ptr_bytes(req, 16) }) else {
        return errno::EFAULT;
    };
    let sec = i64::from_le_bytes(bytes[..8].try_into().unwrap());
    let nsec = i64::from_le_bytes(bytes[8..16].try_into().unwrap());
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return errno::EINVAL;
    }
    let ns = (sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(nsec as u64);
    let ms = ns.saturating_add(999_999) / 1_000_000;
    let result = super::sys_nanosleep(ms, 0, 0, 0, 0, 0);
    if result == errno::EINTR && rem != 0 {
        if let Some(bytes) = unsafe { super::user_ptr_bytes(rem, 16) } {
            bytes.fill(0);
        }
    }
    result
}

/// `ITIMER_REAL`: wall-clock timer that raises `SIGALRM`.
const ITIMER_REAL: u64 = 0;

/// convert a user `timeval` (seconds + microseconds) to milliseconds
fn timeval_to_ms(sec: u64, usec: u64) -> u64 {
    sec.saturating_mul(1000)
        .saturating_add((usec + 999) / 1000)
}

/// write a millisecond count as a user `timeval`.
fn write_timeval(dst: &mut [u8], ms: u64) {
    dst[..8].copy_from_slice(&(ms / 1000).to_le_bytes());
    dst[8..16].copy_from_slice(&((ms % 1000) * 1000).to_le_bytes());
}

/// write a user `struct itimerval` (interval, then value).
fn write_itimerval(out: u64, value_ms: u64, interval_ms: u64) -> i64 {
    let Some(bytes) = (unsafe { super::user_ptr_bytes(out, 32) }) else {
        return errno::EFAULT;
    };
    write_timeval(&mut bytes[0..16], interval_ms);
    write_timeval(&mut bytes[16..32], value_ms);
    0
}

fn linux_getitimer(which: u64, out: u64) -> i64 {
    if which != ITIMER_REAL {
        return errno::EINVAL;
    }
    let pid = match super::current_task() {
        Ok(pid) => pid,
        Err(error) => return error,
    };
    let (value_ms, interval_ms) = crate::itimer::current(pid);
    write_itimerval(out, value_ms, interval_ms)
}

fn linux_setitimer(which: u64, new: u64, old: u64) -> i64 {
    if which != ITIMER_REAL {
        return errno::EINVAL;
    }
    let pid = match super::current_task() {
        Ok(pid) => pid,
        Err(error) => return error,
    };
    if new == 0 {
        return errno::EFAULT;
    }
    let Some(bytes) = (unsafe { super::user_ptr_bytes(new, 32) }) else {
        return errno::EFAULT;
    };
    let interval_sec = i64::from_le_bytes(bytes[0..8].try_into().unwrap());
    let interval_usec = i64::from_le_bytes(bytes[8..16].try_into().unwrap());
    let value_sec = i64::from_le_bytes(bytes[16..24].try_into().unwrap());
    let value_usec = i64::from_le_bytes(bytes[24..32].try_into().unwrap());
    if interval_sec < 0
        || value_sec < 0
        || !(0..1_000_000).contains(&interval_usec)
        || !(0..1_000_000).contains(&value_usec)
    {
        return errno::EINVAL;
    }
    let interval_ms = timeval_to_ms(interval_sec as u64, interval_usec as u64);
    let value_ms = timeval_to_ms(value_sec as u64, value_usec as u64);
    let (old_value, old_interval) = crate::itimer::set(pid, value_ms, interval_ms);
    if old != 0 {
        let result = write_itimerval(old, old_value, old_interval);
        if result < 0 {
            return result;
        }
    }
    0
}

fn linux_alarm(seconds: u64) -> i64 {
    let pid = match super::current_task() {
        Ok(pid) => pid,
        Err(error) => return error,
    };
    let (old_ms, _) = crate::itimer::set(pid, seconds.saturating_mul(1000), 0);
    // `alarm` reports whole seconds, rounding a partial second up.
    ((old_ms + 999) / 1000) as i64
}

fn linux_uname(out: u64) -> i64 {
    let Some(bytes) = (unsafe { super::user_ptr_bytes(out, 390) }) else {
        return errno::EFAULT;
    };
    bytes.fill(0);
    for (index, value) in [
        "Samsara",
        "samsara",
        "0.1.0",
        "Samsara/Nutcracker",
        "x86_64",
        "(none)",
    ]
    .iter()
    .enumerate()
    {
        let start = index * 65;
        let count = value.len().min(64);
        bytes[start..start + count].copy_from_slice(&value.as_bytes()[..count]);
    }
    0
}

fn linux_getcwd(buf: u64, size: u64) -> i64 {
    if buf == 0 || size == 0 {
        return errno::EINVAL;
    }
    let cwd = super::visible_path(
        &crate::task::sched::current_root(),
        &crate::task::sched::current_cwd(),
    );
    let needed = cwd.len() + 1;
    if size < needed as u64 {
        return errno::ERANGE;
    }
    let Some(bytes) = (unsafe { super::user_ptr_bytes(buf, needed as u64) }) else {
        return errno::EFAULT;
    };
    bytes[..cwd.len()].copy_from_slice(cwd.as_bytes());
    bytes[cwd.len()] = 0;
    buf as i64
}

fn linux_getppid() -> i64 {
    crate::task::sched::current_parent()
        .map_or(0, |parent| crate::task::sched::tgid_of(parent.0) as i64)
}

fn linux_set_tid_address(tidptr: u64) -> i64 {
    // Linux records `tidptr` as the word to clear on exit and returns the calling thread's tid
    let Some(cur) = crate::task::sched::current_task_id() else {
        return errno::EPERM;
    };
    crate::task::sched::set_clear_child_tid(cur, tidptr as usize);
    cur.0 as i64
}

fn linux_arch_prctl(code: u64, addr: u64) -> i64 {
    const ARCH_SET_GS: u64 = 0x1001;
    const ARCH_SET_FS: u64 = 0x1002;
    const ARCH_GET_FS: u64 = 0x1003;
    const ARCH_GET_GS: u64 = 0x1004;
    match code {
        ARCH_SET_FS if addr < 0x0000_8000_0000_0000 => {
            super::sys_set_fs_base(addr, 0, 0, 0, 0, 0)
        }
        ARCH_GET_FS => {
            let Some(bytes) = (unsafe { super::user_ptr_bytes(addr, 8) }) else {
                return errno::EFAULT;
            };
            let base = crate::task::sched::current_fs_base().unwrap_or(0) as u64;
            bytes[..8].copy_from_slice(&base.to_le_bytes());
            0
        }
        ARCH_SET_GS if addr == 0 => 0,
        ARCH_GET_GS => {
            let Some(bytes) = (unsafe { super::user_ptr_bytes(addr, 8) }) else {
                return errno::EFAULT;
            };
            bytes[..8].fill(0);
            0
        }
        ARCH_SET_GS => errno::ENOSYS,
        _ => errno::EINVAL,
    }
}

fn linux_prctl(option: u64, arg2: u64, arg3: u64, arg4: u64, arg5: u64) -> i64 {
    const PR_SET_PDEATHSIG: u64 = 1;
    const PR_GET_PDEATHSIG: u64 = 2;
    const PR_GET_DUMPABLE: u64 = 3;
    const PR_SET_DUMPABLE: u64 = 4;
    const PR_GET_KEEPCAPS: u64 = 7;
    const PR_SET_KEEPCAPS: u64 = 8;
    const PR_SET_NAME: u64 = 15;
    const PR_GET_NAME: u64 = 16;
    const PR_GET_SECCOMP: u64 = 21;
    const PR_SET_SECCOMP: u64 = 22;
    const PR_CAPBSET_READ: u64 = 23;
    const PR_CAPBSET_DROP: u64 = 24;
    const PR_GET_SECUREBITS: u64 = 27;
    const PR_SET_SECUREBITS: u64 = 28;
    const PR_GET_TIMERSLACK: u64 = 30;
    const PR_SET_TIMERSLACK: u64 = 29;
    const PR_SET_CHILD_SUBREAPER: u64 = 36;
    const PR_GET_CHILD_SUBREAPER: u64 = 37;
    const PR_SET_NO_NEW_PRIVS: u64 = 38;
    const PR_GET_NO_NEW_PRIVS: u64 = 39;
    const PR_SET_VMA: u64 = 0x5356_4d41;
    const PR_SET_VMA_ANON_NAME: u64 = 0;

    match option {
        PR_SET_NAME => {
            let name = match read_cstring(arg2) {
                Ok(name) => name,
                Err(error) => return error,
            };
            // The kernel stores at most 15 bytes of comm plus a terminator.
            let name: String = name.chars().take(15).collect();
            crate::task::sched::with_current(|task| task.name = name);
            0
        }
        PR_GET_NAME => {
            let Some(bytes) = (unsafe { super::user_ptr_bytes(arg2, 16) }) else {
                return errno::EFAULT;
            };
            bytes.fill(0);
            let name = crate::task::sched::current_name();
            let count = name.len().min(15);
            bytes[..count].copy_from_slice(&name.as_bytes()[..count]);
            0
        }
        PR_SET_PDEATHSIG => {
            // Signal numbers are validated even though parent-death delivery is not implemented
            if arg2 > 64 {
                return errno::EINVAL;
            }
            0
        }
        PR_GET_PDEATHSIG => write_user_u32(arg2, 0),
        // These getters return their value as the syscall result
        PR_GET_DUMPABLE => 1,
        PR_SET_DUMPABLE => {
            if !matches!(arg2, 0 | 1 | 2) {
                return errno::EINVAL;
            }
            0
        }
        PR_GET_KEEPCAPS => 0,
        PR_SET_KEEPCAPS => {
            if arg2 > 1 {
                return errno::EINVAL;
            }
            0
        }
        PR_GET_SECCOMP => 0,
        PR_SET_SECCOMP => errno::EINVAL,
        PR_CAPBSET_READ => {
            // Root's bounding set contains every capability ABI 0..=40.
            if arg2 > 40 {
                return errno::EINVAL;
            }
            1
        }
        PR_CAPBSET_DROP => {
            if arg2 > 40 {
                return errno::EINVAL;
            }
            0
        }
        PR_GET_SECUREBITS => 0,
        PR_SET_SECUREBITS => 0,
        PR_GET_TIMERSLACK => 50_000,
        PR_SET_TIMERSLACK => {
            if arg2 == 0 {
                return errno::EINVAL;
            }
            0
        }
        PR_SET_CHILD_SUBREAPER => {
            if arg2 > 1 {
                return errno::EINVAL;
            }
            0
        }
        PR_GET_CHILD_SUBREAPER => write_user_u32(arg2, 0),
        PR_SET_NO_NEW_PRIVS => {
            if arg2 != 1 || arg3 != 0 || arg4 != 0 || arg5 != 0 {
                return errno::EINVAL;
            }
            0
        }
        PR_GET_NO_NEW_PRIVS => 0,
        PR_SET_VMA => {
            if arg2 != PR_SET_VMA_ANON_NAME
                || arg3 as usize & (PAGE - 1) != 0
                || arg4 == 0
            {
                return errno::EINVAL;
            }
            if arg5 != 0 {
                if let Err(error) = read_cstring(arg5) {
                    return error;
                }
            }
            0
        }
        _ => errno::EINVAL,
    }
}

fn write_user_u32(ptr: u64, value: u32) -> i64 {
    let Some(bytes) = (unsafe { super::user_bytes_mut(ptr, 4) }) else {
        return errno::EFAULT;
    };
    bytes[..4].copy_from_slice(&value.to_le_bytes());
    0
}

fn write_user_u64(ptr: u64, value: u64) -> i64 {
    let Some(bytes) = (unsafe { super::user_bytes_mut(ptr, 8) }) else {
        return errno::EFAULT;
    };
    bytes[..8].copy_from_slice(&value.to_le_bytes());
    0
}

fn linux_fadvise64(fd: u64, offset: u64, len: u64, advice: u64) -> i64 {
    const POSIX_FADV_NOREUSE: u64 = 5;
    if advice > POSIX_FADV_NOREUSE {
        return errno::EINVAL;
    }
    if offset.checked_add(len).is_none() {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(_) => {
            0
        }
        Err(error) => error.into(),
    }
}

fn linux_time(out: u64) -> i64 {
    let secs = crate::rtc::epoch_millis().max(0) / 1000;
    if out != 0 {
        match unsafe { super::user_bytes_mut(out, 8) } {
            Some(bytes) => bytes.copy_from_slice(&secs.to_le_bytes()),
            None => return errno::EFAULT,
        }
    }
    secs
}

fn linux_clock_gettime(clock: u64, out: u64) -> i64 {
    const CLOCK_REALTIME: u64 = 0;
    const CLOCK_MONOTONIC: u64 = 1;
    const CLOCK_PROCESS_CPUTIME: u64 = 2;
    const CLOCK_THREAD_CPUTIME: u64 = 3;
    const CLOCK_MONOTONIC_RAW: u64 = 4;
    const CLOCK_REALTIME_COARSE: u64 = 5;
    const CLOCK_MONOTONIC_COARSE: u64 = 6;
    const CLOCK_BOOTTIME: u64 = 7;
    // only one CPU rate and one clock source exist here
    let millis = match clock {
        CLOCK_REALTIME | CLOCK_REALTIME_COARSE => crate::rtc::epoch_millis(),
        CLOCK_MONOTONIC
        | CLOCK_MONOTONIC_RAW
        | CLOCK_MONOTONIC_COARSE
        | CLOCK_BOOTTIME
        | CLOCK_PROCESS_CPUTIME
        | CLOCK_THREAD_CPUTIME => crate::time::millis() as i64,
        _ => return errno::EINVAL,
    };
    write_timespec(out, millis.max(0) as u64 * 1_000_000)
}

/// `clock_getres(2)`: the tick-derived clock ticks at 100 Hz
fn linux_clock_getres(clock: u64, res: u64) -> i64 {
    const CLOCK_REALTIME: u64 = 0;
    const CLOCK_MONOTONIC: u64 = 1;
    const CLOCK_PROCESS_CPUTIME: u64 = 2;
    const CLOCK_THREAD_CPUTIME: u64 = 3;
    const CLOCK_MONOTONIC_RAW: u64 = 4;
    const CLOCK_REALTIME_COARSE: u64 = 5;
    const CLOCK_MONOTONIC_COARSE: u64 = 6;
    const CLOCK_BOOTTIME: u64 = 7;
    if !matches!(
        clock,
        CLOCK_REALTIME
            | CLOCK_MONOTONIC
            | CLOCK_PROCESS_CPUTIME
            | CLOCK_THREAD_CPUTIME
            | CLOCK_MONOTONIC_RAW
            | CLOCK_REALTIME_COARSE
            | CLOCK_MONOTONIC_COARSE
            | CLOCK_BOOTTIME
    ) {
        return errno::EINVAL;
    }
    if res == 0 {
        return 0;
    }
    write_timespec(res, 1)
}

/// `sysinfo(2)`. musl answers `sysconf(_SC_PHYS_PAGES)` and `_SC_AVPHYS_PAGES)` out
fn linux_sysinfo(out: u64) -> i64 {
    const SYSINFO_BYTES: u64 = 112;
    let Some(bytes) = (unsafe { super::user_ptr_bytes(out, SYSINFO_BYTES) }) else {
        return errno::EFAULT;
    };
    bytes.fill(0);
    let (total_frames, used_frames) = crate::memory::pmm::stats();
    let frame = crate::memory::pmm::FRAME_SIZE as u64;
    let total = (total_frames as u64).saturating_mul(frame);
    let free = ((total_frames.saturating_sub(used_frames)) as u64).saturating_mul(frame);
    let mut put = |at: usize, value: u64| {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    };
    put(0, crate::time::millis() / 1000); // uptime
    put(32, total); // totalram
    put(40, free); // freeram
    // procs is a 16-bit field at offset 80; there is at least this task.
    bytes[80..82].copy_from_slice(&1u16.to_le_bytes());
    bytes[104..108].copy_from_slice(&1u32.to_le_bytes()); // mem_unit
    0
}

fn write_timespec(out: u64, ns: u64) -> i64 {
    let Some(bytes) = (unsafe { super::user_ptr_bytes(out, 16) }) else {
        return errno::EFAULT;
    };
    bytes[..8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
    bytes[8..16].copy_from_slice(&(ns % 1_000_000_000).to_le_bytes());
    0
}

fn linux_gettimeofday(tv: u64, _tz: u64) -> i64 {
    if tv == 0 {
        return 0;
    }
    let millis = crate::rtc::epoch_millis().max(0) as u64;
    let Some(bytes) = (unsafe { super::user_ptr_bytes(tv, 16) }) else {
        return errno::EFAULT;
    };
    bytes[..8].copy_from_slice(&(millis / 1000).to_le_bytes());
    bytes[8..16].copy_from_slice(&((millis % 1000) * 1000).to_le_bytes());
    0
}

fn linux_pipe2(out: u64, flags: u64) -> i64 {
    const O_CLOEXEC: u64 = 0x80000;
    const O_NONBLOCK: u64 = 0x800;
    if flags & !(O_CLOEXEC | O_NONBLOCK) != 0 {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let Some(bytes) = (unsafe { super::user_ptr_bytes(out, 8) }) else {
        return errno::EFAULT;
    };
    let (read, write) = crate::pipe::create();
    let status = if flags & O_NONBLOCK != 0 {
        crate::vfs::O_NONBLOCK
    } else {
        0
    };
    let cloexec = flags & O_CLOEXEC != 0;
    let read_fd = crate::vfs::fdtab::install_full_cloexec(
        task,
        read,
        crate::vfs::O_RDONLY,
        status,
        cloexec,
    );
    let write_fd = crate::vfs::fdtab::install_full_cloexec(
        task,
        write,
        crate::vfs::O_WRONLY,
        status,
        cloexec,
    );
    bytes[..4].copy_from_slice(&(read_fd as u32).to_le_bytes());
    bytes[4..8].copy_from_slice(&(write_fd as u32).to_le_bytes());
    0
}

fn linux_ppoll(fds: u64, count: u64, timeout: u64) -> i64 {
    let timeout_ms = if timeout == 0 {
        u64::MAX
    } else {
        let Some(bytes) = (unsafe { super::user_ptr_bytes(timeout, 16) }) else {
            return errno::EFAULT;
        };
        let sec = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        let ns = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        if ns >= 1_000_000_000 {
            return errno::EINVAL;
        }
        sec.saturating_mul(1000)
            .saturating_add(ns.saturating_add(999_999) / 1_000_000)
    };
    super::sys_poll(fds, count, timeout_ms, 0, 0, 0)
}

// epoll

const EPOLL_CTL_ADD: u64 = 1;
const EPOLL_CTL_DEL: u64 = 2;
const EPOLL_CTL_MOD: u64 = 3;

const EPOLLIN: u32 = 0x001;
const EPOLLPRI: u32 = 0x002;
const EPOLLOUT: u32 = 0x004;
const EPOLLERR: u32 = 0x008;
const EPOLLHUP: u32 = 0x010;
const EPOLL_CLOEXEC: u64 = 0x80000;

/// x86-64's `struct epoll_event` is packed: `u32 events` then `u64 data`.
const EPOLL_EVENT_SIZE: usize = 12;
const MAX_EPOLL_EVENTS: usize = 1024;

/// Resolve an epoll descriptor to the instance state behind it.
fn epoll_state(
    task: usize,
    epfd: u64,
) -> Result<alloc::sync::Arc<crate::epoll::EpollState>, i64> {
    let node = crate::vfs::fdtab::node_of(task, epfd as usize).map_err(i64::from)?;
    let id = node.special_id().ok_or(errno::EINVAL)?;
    crate::epoll::state(id).ok_or(errno::EINVAL)
}

/// Translate an epoll interest mask into the poll bits the wait machinery understands.
fn epoll_poll_interest(events: u32) -> u16 {
    let mut poll = 0u16;
    if events & EPOLLIN != 0 {
        poll |= driver_common::POLLIN;
    }
    if events & EPOLLPRI != 0 {
        poll |= driver_common::POLLPRI;
    }
    if events & EPOLLOUT != 0 {
        poll |= driver_common::POLLOUT;
    }
    poll
}

/// Translate the poll result bits back into an epoll event mask.
fn epoll_from_poll(revents: u16) -> u32 {
    let mut events = 0u32;
    if revents & driver_common::POLLIN != 0 {
        events |= EPOLLIN;
    }
    if revents & driver_common::POLLPRI != 0 {
        events |= EPOLLPRI;
    }
    if revents & driver_common::POLLOUT != 0 {
        events |= EPOLLOUT;
    }
    if revents & driver_common::POLLERR != 0 {
        events |= EPOLLERR;
    }
    if revents & driver_common::POLLHUP != 0 {
        events |= EPOLLHUP;
    }
    events
}

fn linux_signalfd(fd: u64, mask: u64, size: u64) -> i64 {
    linux_signalfd4(fd, mask, size, 0)
}

fn linux_signalfd4(fd: u64, mask: u64, size: u64, flags: u64) -> i64 {
    // `sigset_t` is one 64-bit word on x86-64.
    if size != 8 {
        return errno::EINVAL;
    }
    let allowed = crate::vfs::O_NONBLOCK as u64 | crate::vfs::O_CLOEXEC as u64;
    if flags & !allowed != 0 {
        return errno::EINVAL;
    }
    let mut value = 0u64;
    if !unsafe { super::read_u64(mask, &mut value) } {
        return errno::EFAULT;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };

    if fd as i32 == -1 {
        let node = crate::signalfd::create(value);
        let status = if flags & crate::vfs::O_NONBLOCK as u64 != 0 {
            crate::vfs::O_NONBLOCK
        } else {
            0
        };
        return crate::vfs::fdtab::install_full_cloexec(
            task,
            node,
            crate::vfs::O_RDONLY,
            status,
            flags & crate::vfs::O_CLOEXEC as u64 != 0,
        ) as i64;
    }

    // replacing the mask of an existing signalfd is linux's `signalfd(-1)` counterpart
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    let Some(id) = node.special_id() else {
        return errno::EINVAL;
    };
    if !crate::signalfd::set_mask(id, value) {
        return errno::EINVAL;
    }
    fd as i64
}

fn linux_timerfd_create(clockid: u64, flags: u64) -> i64 {
    if !matches!(
        clockid,
        crate::timerfd::CLOCK_REALTIME
            | crate::timerfd::CLOCK_MONOTONIC
            | crate::timerfd::CLOCK_BOOTTIME
    ) {
        return errno::EINVAL;
    }
    let allowed = crate::vfs::O_NONBLOCK as u64 | crate::vfs::O_CLOEXEC as u64;
    if flags & !allowed != 0 {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = crate::timerfd::create(clockid);
    let status = if flags & crate::vfs::O_NONBLOCK as u64 != 0 {
        crate::vfs::O_NONBLOCK
    } else {
        0
    };
    crate::vfs::fdtab::install_full_cloexec(
        task,
        node,
        crate::vfs::O_RDONLY,
        status,
        flags & crate::vfs::O_CLOEXEC as u64 != 0,
    ) as i64
}

fn timespec_at(bytes: &[u8], at: usize) -> Result<(i64, i64), i64> {
    let sec = i64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let nsec = i64::from_le_bytes(bytes[at + 8..at + 16].try_into().unwrap());
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return Err(errno::EINVAL);
    }
    Ok((sec, nsec))
}

fn timespec_millis(sec: i64, nsec: i64) -> u64 {
    (sec as u64)
        .saturating_mul(1000)
        .saturating_add(((nsec as u64) + 999_999) / 1_000_000)
}

fn write_itimerspec(bytes: &mut [u8], at: usize, millis: u64) {
    bytes[at..at + 8].copy_from_slice(&((millis / 1000) as i64).to_le_bytes());
    bytes[at + 8..at + 16]
        .copy_from_slice(&(((millis % 1000) * 1_000_000) as i64).to_le_bytes());
}

fn linux_timerfd_settime(fd: u64, flags: u64, new_value: u64, old_value: u64) -> i64 {
    const CANCEL_ON_SET: u64 = 2;
    if flags & !(crate::timerfd::TFD_TIMER_ABSTIME | CANCEL_ON_SET) != 0 {
        return errno::EINVAL;
    }
    if flags & CANCEL_ON_SET != 0 && flags & crate::timerfd::TFD_TIMER_ABSTIME == 0 {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let Some((id, clock)) = crate::timerfd::handle_of_fd(task, fd as usize) else {
        return errno::EINVAL;
    };
    let Some(bytes) = (unsafe { super::user_bytes(new_value, 32) }) else {
        return errno::EFAULT;
    };
    let interval = match timespec_at(bytes, 0) {
        Ok((sec, nsec)) => timespec_millis(sec, nsec),
        Err(error) => return error,
    };
    let value = match timespec_at(bytes, 16) {
        Ok((sec, nsec)) => (sec, nsec),
        Err(error) => return error,
    };

    let now = crate::timerfd::clock_now(clock);
    let expiry = if value.0 == 0 && value.1 == 0 {
        None
    } else {
        let millis = timespec_millis(value.0, value.1);
        Some(if flags & crate::timerfd::TFD_TIMER_ABSTIME != 0 {
            millis
        } else {
            now.saturating_add(millis)
        })
    };

    if old_value != 0 {
        let Some(old_bytes) = (unsafe { super::user_ptr_bytes(old_value, 32) }) else {
            return errno::EFAULT;
        };
        let (old_remaining, old_interval) = crate::timerfd::current(id, now).unwrap_or((0, 0));
        write_itimerspec(old_bytes, 0, old_interval);
        write_itimerspec(old_bytes, 16, old_remaining);
    }
    crate::timerfd::setup(id, now, expiry, interval);
    0
}

fn linux_timerfd_gettime(fd: u64, curr_value: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let Some((id, clock)) = crate::timerfd::handle_of_fd(task, fd as usize) else {
        return errno::EINVAL;
    };
    let now = crate::timerfd::clock_now(clock);
    let (remaining, interval) = crate::timerfd::current(id, now).unwrap_or((0, 0));
    let Some(bytes) = (unsafe { super::user_ptr_bytes(curr_value, 32) }) else {
        return errno::EFAULT;
    };
    write_itimerspec(bytes, 0, interval);
    write_itimerspec(bytes, 16, remaining);
    0
}

fn linux_epoll_create(size: u64) -> i64 {
    if (size as i64) <= 0 {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = crate::epoll::create();
    crate::vfs::fdtab::install_full_cloexec(task, node, crate::vfs::O_RDWR, 0, false) as i64
}

fn linux_epoll_create1(flags: u64) -> i64 {
    if flags & !EPOLL_CLOEXEC != 0 {
        return errno::EINVAL;
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = crate::epoll::create();
    crate::vfs::fdtab::install_full_cloexec(
        task,
        node,
        crate::vfs::O_RDWR,
        0,
        flags & EPOLL_CLOEXEC != 0,
    ) as i64
}

fn linux_epoll_ctl(epfd: u64, op: u64, fd: u64, event: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let state = match epoll_state(task, epfd) {
        Ok(state) => state,
        Err(error) => return error,
    };
    let target = fd as i32;
    if target < 0 {
        return errno::EBADF;
    }
    if epfd as usize == target as usize {
        return errno::EINVAL;
    }
    // The target must be an open descriptor at registration time.
    let node = match crate::vfs::fdtab::node_of(task, target as usize) {
        Ok(node) => node,
        Err(error) => return i64::from(error),
    };

    match op {
        EPOLL_CTL_DEL => match state.delete(target) {
            Ok(()) => 0,
            Err(error) => error.into(),
        },
        EPOLL_CTL_ADD | EPOLL_CTL_MOD => {
            // Linux refuses descriptors without a poll method
            if !node.pollable() {
                return errno::EPERM;
            }
            let bytes = match unsafe { super::user_bytes(event, EPOLL_EVENT_SIZE as u64) } {
                Some(bytes) => bytes,
                None => return errno::EFAULT,
            };
            let events = u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let data = u64::from_ne_bytes([
                bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9], bytes[10],
                bytes[11],
            ]);
            let entry = crate::epoll::Entry {
                fd: target,
                events,
                data,
            };
            let result = if op == EPOLL_CTL_ADD {
                state.add(entry)
            } else {
                state.modify(entry)
            };
            match result {
                Ok(()) => 0,
                Err(error) => error.into(),
            }
        }
        _ => errno::EINVAL,
    }
}

fn linux_epoll_wait(epfd: u64, events: u64, maxevents: u64, timeout: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let state = match epoll_state(task, epfd) {
        Ok(state) => state,
        Err(error) => return error,
    };

    let max = maxevents as i64;
    if max <= 0 {
        return errno::EINVAL;
    }
    let max = (max as usize).min(MAX_EPOLL_EVENTS);
    let size = max * EPOLL_EVENT_SIZE;
    // Validate the output buffer before parking.
    if unsafe { super::user_bytes(events, size as u64) }.is_none() {
        return errno::EFAULT;
    }

    let timeout = (timeout as i32) as i64;
    let ms_per_tick = 1000 / crate::time::TIMER_HZ as i64;
    let deadline = (timeout > 0).then(|| {
        crate::time::ticks() as i64 + (timeout + ms_per_tick - 1) / ms_per_tick
    });

    // one round per registration change: `epoll_ctl` from another thread restarts it.
    let (snapshot, polls) = loop {
        let remaining = match deadline {
            Some(at) => (at - crate::time::ticks() as i64).max(0) * ms_per_tick,
            None => timeout,
        };
        state.watch(task);
        let generation = state.generation();
        // Snapshot the registrations so the wait can park without the state lock.
        let snapshot = state.snapshot();
        let mut polls: alloc::vec::Vec<super::PollFd> =
            alloc::vec::Vec::with_capacity(snapshot.len());
        for entry in &snapshot {
            polls.push(super::PollFd {
                fd: entry.fd,
                events: epoll_poll_interest(entry.events),
                revents: 0,
            });
        }

        let ret = super::wait_on_polls_until(task, &mut polls, remaining, &|| {
            state.generation() != generation
        });
        state.unwatch(task);
        if ret == 0 && state.generation() != generation && remaining != 0 {
            continue;
        }
        if ret <= 0 {
            return ret;
        }
        break (snapshot, polls);
    };

    let mem = match unsafe { super::user_bytes(events, size as u64) } {
        Some(mem) => mem,
        None => return errno::EFAULT,
    };

    let mut written = 0usize;
    let mut invalid: alloc::vec::Vec<i32> = alloc::vec::Vec::new();
    for (i, poll) in polls.iter().enumerate() {
        if poll.revents == 0 {
            continue;
        }
        if poll.revents & driver_common::POLLNVAL != 0 {
            invalid.push(poll.fd);
            continue;
        }
        if written >= max {
            break;
        }
        let mask = epoll_from_poll(poll.revents);
        if mask == 0 {
            continue;
        }
        let off = written * EPOLL_EVENT_SIZE;
        mem[off..off + 4].copy_from_slice(&mask.to_ne_bytes());
        mem[off + 4..off + EPOLL_EVENT_SIZE].copy_from_slice(&snapshot[i].data.to_ne_bytes());
        state.disarm(poll.fd);
        written += 1;
    }

    // A closed descriptor is implicitly removed from an epoll set.
    for fd in invalid {
        let _ = state.delete(fd);
    }

    written as i64
}

fn linux_epoll_pwait2(epfd: u64, events: u64, maxevents: u64, timeout: u64) -> i64 {
    let timeout_ms = if timeout == 0 {
        u64::MAX
    } else {
        let Some(bytes) = (unsafe { super::user_ptr_bytes(timeout, 16) }) else {
            return errno::EFAULT;
        };
        let sec = i64::from_le_bytes(bytes[..8].try_into().unwrap());
        let ns = i64::from_le_bytes(bytes[8..16].try_into().unwrap());
        if sec < 0 || ns < 0 || ns >= 1_000_000_000 {
            return errno::EINVAL;
        }
        (sec as u64)
            .saturating_mul(1000)
            .saturating_add((ns as u64).saturating_add(999_999) / 1_000_000)
    };
    linux_epoll_wait(epfd, events, maxevents, timeout_ms)
}

const PRIO_PROCESS: i32 = 0;
const PRIO_PGRP: i32 = 1;
const PRIO_USER: i32 = 2;
const MIN_NICE: i32 = -20;
const MAX_NICE: i32 = 19;

/// The raw kernel getpriority value: 20 - nice, so it stays positive.
fn nice_to_rlimit(nice: i32) -> i64 {
    (20 - nice) as i64
}

fn priority_targets(which: i32, who: i32, caller: usize) -> Result<alloc::vec::Vec<usize>, i64> {
    match which {
        PRIO_PROCESS => {
            if who < 0 {
                return Err(errno::ESRCH);
            }
            if who == 0 {
                Ok(alloc::vec![caller])
            } else {
                Ok(alloc::vec![who as usize])
            }
        }
        PRIO_PGRP => {
            if who < 0 {
                return Err(errno::ESRCH);
            }
            let pgid = if who == 0 {
                crate::task::sched::current_pgid()
            } else {
                who as u32
            };
            Ok(crate::task::sched::tasks_in_group(pgid))
        }
        PRIO_USER => {
            if who < 0 {
                return Err(errno::ESRCH);
            }
            let uid = if who == 0 {
                crate::cred::get(caller).uid
            } else {
                who as u32
            };
            Ok(crate::task::sched::proc_task_pids()
                .into_iter()
                .filter(|&id| crate::cred::get(id).uid == uid)
                .collect())
        }
        _ => Err(errno::EINVAL),
    }
}

fn linux_getpriority(which: u64, who: u64) -> i64 {
    let which = which as i32;
    let who = who as i32;
    if !(PRIO_PROCESS..=PRIO_USER).contains(&which) {
        return errno::EINVAL;
    }
    let caller = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let targets = match priority_targets(which, who, caller) {
        Ok(targets) => targets,
        Err(error) => return error,
    };
    let mut best: Option<i64> = None;
    for id in targets {
        if let Some(nice) = crate::task::sched::task_nice(id) {
            let value = nice_to_rlimit(nice);
            best = Some(best.map_or(value, |current| current.max(value)));
        }
    }
    best.unwrap_or(errno::ESRCH)
}

fn linux_setpriority(which: u64, who: u64, niceval: u64) -> i64 {
    let which = which as i32;
    let who = who as i32;
    let niceval = (niceval as i32).clamp(MIN_NICE, MAX_NICE);
    if !(PRIO_PROCESS..=PRIO_USER).contains(&which) {
        return errno::EINVAL;
    }
    let caller = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let caller_cred = crate::cred::get(caller);
    let targets = match priority_targets(which, who, caller) {
        Ok(targets) => targets,
        Err(error) => return error,
    };
    let mut error = errno::ESRCH;
    for id in targets {
        let Some(old_nice) = crate::task::sched::task_nice(id) else {
            continue;
        };
        let target = crate::cred::get(id);
        // CAP_SYS_NICE is modelled as euid 0; otherwise only the same user
        // may change a task's nice value, and may only lower its priority.
        if !(caller_cred.is_privileged()
            || caller_cred.euid == target.uid
            || caller_cred.euid == target.euid)
        {
            error = errno::EPERM;
            continue;
        }
        if niceval < old_nice && !caller_cred.is_privileged() {
            error = errno::EACCES;
            continue;
        }
        if crate::task::sched::set_task_nice(id, niceval) && error == errno::ESRCH {
            error = 0;
        }
    }
    error
}

fn linux_prlimit64(pid: u64, resource: u64, new_limit: u64, old_limit: u64) -> i64 {
    if pid != 0
        && crate::task::sched::current_task_id().is_some_and(|current| current.0 as u64 != pid)
    {
        return errno::ESRCH;
    }
    if new_limit != 0 {
        let result = super::sys_setrlimit(resource, new_limit, 0, 0, 0, 0);
        if result < 0 {
            return result;
        }
    }
    if old_limit != 0 {
        return super::sys_getrlimit(resource, old_limit, 0, 0, 0, 0);
    }
    0
}

fn linux_sched_getaffinity(pid: u64, size: u64, mask: u64) -> i64 {
    if pid != 0 {
        let Some(current) = crate::task::sched::current_task_id() else {
            return errno::ESRCH;
        };
        // getpid in a worker returns the thread-group id, not the tid this call is running
        let tgid = crate::task::sched::tgid_of(current.0);
        if pid != current.0 as u64 && pid != tgid as u64 {
            return errno::ESRCH;
        }
    }
    let size = (size as usize).min(128);
    let Some(bytes) = (unsafe { super::user_ptr_bytes(mask, size as u64) }) else {
        return errno::EFAULT;
    };
    bytes.fill(0);
    // every online CPU is fair game: libc and Mesa size their worker pools from this mask
    let cpus = crate::smp::cpu_count().max(1).min(size * 8);
    for cpu in 0..cpus {
        bytes[cpu / 8] |= 1 << (cpu % 8);
    }
    size as i64
}

/// `struct statfs` on x86_64: six 64-bit counters in the front, an 8-byte fsid, then name length
#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxStatFs {
    f_type: i64,
    f_bsize: i64,
    f_blocks: u64,
    f_bfree: u64,
    f_bavail: u64,
    f_files: u64,
    f_ffree: u64,
    f_fsid: [i32; 2],
    f_namelen: i64,
    f_frsize: i64,
    f_flags: i64,
    f_spare: [i64; 4],
}
const _: () = assert!(core::mem::size_of::<LinuxStatFs>() == 120);

/// `TMPFS_MAGIC`, the magic of the ramfs the root filesystem is built on.
const TMPFS_MAGIC: u64 = 0x0102_1994;

fn statfs_for(node: &dyn crate::vfs::Vnode) -> LinuxStatFs {
    let f_type = node.fs_type();
    LinuxStatFs {
        f_type: (if f_type == 0 { TMPFS_MAGIC } else { f_type }) as i64,
        f_bsize: 4096,
        f_blocks: 0,
        f_bfree: 0,
        f_bavail: 0,
        f_files: 0,
        f_ffree: 0,
        f_fsid: [0, 0],
        f_namelen: 255,
        f_frsize: 4096,
        f_flags: 0,
        f_spare: [0; 4],
    }
}

fn write_statfs(out: u64, node: &dyn crate::vfs::Vnode) -> i64 {
    let Some(bytes) = (unsafe {
        super::user_ptr_bytes(out, core::mem::size_of::<LinuxStatFs>() as u64)
    }) else {
        return errno::EFAULT;
    };
    let value = statfs_for(node);
    let src = unsafe {
        core::slice::from_raw_parts(
            &value as *const LinuxStatFs as *const u8,
            core::mem::size_of::<LinuxStatFs>(),
        )
    };
    bytes.copy_from_slice(src);
    0
}

fn linux_statfs(path: u64, out: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let text = match read_cstring(path) {
        Ok(text) => text,
        Err(error) => return error,
    };
    let abs = super::task_abs_path(&text);
    let cred = crate::cred::get(task);
    let node = match crate::vfs::resolve_checked(&abs, &cred) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    write_statfs(out, node.as_ref())
}

fn linux_fstatfs(fd: u64, out: u64) -> i64 {
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    write_statfs(out, node.as_ref())
}

fn linux_getdents64(fd: u64, out: u64, count: u64) -> i64 {
    // `d_type` values from linux's dirent.h.
    const DT_FIFO: u8 = 1;
    const DT_CHR: u8 = 2;
    const DT_DIR: u8 = 4;
    const DT_BLK: u8 = 6;
    const DT_REG: u8 = 8;
    const DT_LNK: u8 = 10;
    const DT_SOCK: u8 = 12;
    fn dtype(directory: &dyn crate::vfs::Vnode, name: &str, kind: crate::vfs::NodeKind) -> u8 {
        match kind {
            crate::vfs::NodeKind::File => {
                if directory.lookup(name).is_ok_and(|entry| entry.is_block()) {
                    DT_BLK
                } else {
                    DT_REG
                }
            }
            crate::vfs::NodeKind::Dir => DT_DIR,
            crate::vfs::NodeKind::CharDevice => DT_CHR,
            crate::vfs::NodeKind::Pipe => DT_FIFO,
            crate::vfs::NodeKind::Symlink => DT_LNK,
            crate::vfs::NodeKind::Socket => DT_SOCK,
        }
    }
    let task = match super::current_task() {
        Ok(task) => task,
        Err(error) => return error,
    };
    let node = match crate::vfs::fdtab::node_of(task, fd as usize) {
        Ok(node) => node,
        Err(error) => return error.into(),
    };
    if node.kind() != crate::vfs::NodeKind::Dir {
        return errno::ENOTDIR;
    }
    let entries = match node.list() {
        Ok(entries) => entries,
        Err(error) => return error.into(),
    };
    let cursor = match crate::vfs::fdtab::seek(task, fd as usize, 0, 1) {
        Ok(cursor) => cursor as usize,
        Err(error) => return error.into(),
    };
    let count = (count as usize).min(1 << 20);
    let Some(out) = (unsafe { super::user_bytes_mut(out, count as u64) }) else {
        return errno::EFAULT;
    };
    let mut written = 0usize;
    let mut next_cursor = cursor;
    for (index, (name, kind)) in entries.iter().enumerate().skip(cursor) {
        let reclen = (19 + name.len() + 1 + 7) & !7;
        if written + reclen > count {
            break;
        }
        let start = written;
        out[start..start + reclen].fill(0);
        out[start..start + 8].copy_from_slice(&node.inode().to_le_bytes());
        out[start + 8..start + 16]
            .copy_from_slice(&((index + 1) as i64).to_le_bytes());
        out[start + 16..start + 18].copy_from_slice(&(reclen as u16).to_le_bytes());
        out[start + 18] = dtype(node.as_ref(), name, *kind);
        out[start + 19..start + 19 + name.len()].copy_from_slice(name.as_bytes());
        written += reclen;
        next_cursor = index + 1;
    }
    if written > 0 {
        let _ = crate::vfs::fdtab::seek(task, fd as usize, next_cursor as i64, 0);
    }
    written as i64
}
