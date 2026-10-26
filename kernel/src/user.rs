// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! User-space process loader.



use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// High end of the user stack region (we map downward from here).
pub const USER_STACK_END: usize = 0x0000_0080_0000_0000;
/// Size of the user stack region.
pub const USER_STACK_SIZE: usize = 1 * 1024 * 1024;

/// Index into [`BOOT_PROGRAMS`] of the console server, which owns the master
/// of pty pair 0 and turns keystrokes into the console stream.
pub(crate) const BOOT_CONSOLED: usize = 0;
/// Index of the input server, which feeds the console pty from the keyboard
/// and mouse hardware.
pub(crate) const BOOT_INPUTD: usize = 1;
/// Index of `init`, which builds the rest of the filesystem and supervises
pub(crate) const BOOT_INIT: usize = 2;

/// A program the kernel starts at boot, named by the path it is installed at.
pub(crate) struct BootProgram {
    /// Where the program lives in the root filesystem.
    path: &'static str,
    /// Endpoint pinned for boot servers (nothing else in the list has one).
    endpoint: Option<crate::ipc::EndpointId>,
    /// Spawn with the root identity instead of the default user.
    root: bool,
}

pub(crate) const BOOT_PROGRAMS: [BootProgram; 3] = [
    BootProgram {
        path: "/bin/consoled",
        endpoint: Some(crate::ipc::EP_CONSOLED),
        root: false,
    },
    BootProgram {
        path: "/bin/inputd",
        endpoint: Some(crate::ipc::EP_INPUTD),
        root: false,
    },
    // init, the first program to run.
    BootProgram {
        path: "/bin/init",
        endpoint: None,
        root: true,
    },
];

// fbterm, the terminal emulator, is no longer in this table, and neither is


/// Default search path for spawned programs.
pub const DEFAULT_PATH: &str = "/bin:/usr/bin";

/// The environment every newly spawned process starts with, before any
pub fn default_env(cwd: &str) -> Vec<String> {
    vec![
        String::from("PATH=") + DEFAULT_PATH,
        String::from("PWD=") + cwd,
        String::from("TERM=xterm-256color"),
        String::from("LANG=C"),
        String::from("SHLVL=1"),
        // HOME, USER, LOGNAME and SHELL are deliberately absent.
    ]
}

/// The bytes of the program at `path`, read the way `execve` reads a program.
fn read_program_image(path: &str) -> Result<alloc::vec::Vec<u8>, i64> {
    let node = crate::vfs::resolve(path).map_err(i64::from)?;
    if node.kind() == crate::vfs::NodeKind::Dir {
        crate::log::kdebug!("user: {} is a directory", path);
        return Err(crate::abi::errno::EACCES as i64);
    }
    let size = node.size_hint() as usize;
    if size == 0 {
        crate::log::kdebug!("user: {} is empty", path);
        return Err(crate::abi::errno::ENOEXEC as i64);
    }
    let mut image = alloc::vec![0u8; size];
    let mut filled = 0usize;
    while filled < size {
        match node.read_at(filled as u64, &mut image[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) => return Err(i64::from(e)),
        }
    }
    image.truncate(filled);
    if image.is_empty() {
        return Err(crate::abi::errno::ENOEXEC as i64);
    }
    Ok(image)
}

/// Build a fresh address space for boot program `index`: the file named by its
pub(crate) fn build_boot_image(
    index: usize,
    args: &[String],
    env: &[String],
) -> Result<crate::elf::Loaded, i64> {
    let p = BOOT_PROGRAMS
        .get(index)
        .ok_or(crate::abi::errno::ENOENT as i64)?;
    let image = read_program_image(p.path)?;
    build_image_bytes(&image, p.path, args, env)
}

/// Build a fresh address space for an ELF image held in memory.
pub(crate) fn build_image_bytes(
    image: &[u8],
    name: &str,
    args: &[String],
    env: &[String],
) -> Result<crate::elf::Loaded, i64> {
    let stack_base = USER_STACK_END - USER_STACK_SIZE;
    let loaded = crate::elf::load(image, stack_base, USER_STACK_END, args, env, name)?;
    crate::log::kdebug!(
        "user: staged \"{}\" ({} bytes) at {:#x}, cr3={:#x}, fs={:#x}",
        name,
        image.len(),
        loaded.entry,
        loaded.cr3,
        loaded.fs_base
    );
    Ok(loaded)
}

/// Spawn a program from the boot list. Returns its task id.
pub fn spawn_program(index: usize) -> Result<crate::task::TaskId, i32> {
    spawn_program_args(index, alloc::vec::Vec::new(), None)
}

/// Spawn a program as uid 0 rather than as the default session user.
pub fn spawn_program_args_as_root(
    index: usize,
    args: Vec<String>,
) -> Result<crate::task::TaskId, i32> {
    let task = match spawn_program_args(index, args, None) {
        Ok(t) => t,
        Err(e) => return Err(e),
    };
    crate::cred::seed_root(task.0);
    Ok(task)
}

/// Spawn a program whose three standard descriptors are a terminal rather than
pub fn spawn_program_on_terminal(
    index: usize,
    tty: crate::vfs::VnodeRef,
) -> Result<crate::task::TaskId, i32> {
    spawn_program_args(index, alloc::vec::Vec::new(), Some(tty))
}

/// Spawn boot program `index` (a [`BOOT_PROGRAMS`] row, named by its
pub fn spawn_program_args(
    index: usize,
    args: Vec<String>,
    stdio: Option<crate::vfs::VnodeRef>,
) -> Result<crate::task::TaskId, i32> {
    // The env has to exist before the image is built, because it goes onto the
    let (cwd, mut env) = match crate::task::sched::current_task_id() {
        Some(_) => (
            crate::task::sched::current_cwd(),
            crate::task::sched::current_env(),
        ),
        None => (alloc::string::String::from("/"), Vec::new()),
    };
    if env.is_empty() {
        env = default_env(&cwd);
    } else if let Some(pwd) = env.iter_mut().find(|e| e.starts_with("PWD=")) {
        *pwd = String::from("PWD=") + &cwd;
    }
    // A process cannot have argc == 0; see `sched::with_program_name`.
    let args = if args.is_empty() {
        vec![String::from(BOOT_PROGRAMS[index].path)]
    } else {
        args
    };
    let loaded = build_boot_image(index, &args, &env).map_err(|e| e as i32)?;
    let p = &BOOT_PROGRAMS[index];
    // Whether there is a parent decides the descriptor table, and it has to be
    let parent = crate::task::sched::current_task_id();
    let tid = crate::task::sched::spawn_user_ep(
        p.path,
        loaded.cr3,
        loaded.entry,
        loaded.rsp,
        Some(loaded.fs_base),
        p.endpoint,
        args,
        env,
        cwd,
    );
    match parent {
        // A user-space spawn inherits the caller's descriptor table, including
        Some(parent) => crate::vfs::fdtab::copy_table(parent.0, tid.0),
        // Kernel boot: no caller to inherit from, so the newborn needs a set of
        None => {
            let (input, out) = match stdio {
                Some(n) => (n.clone(), n),
                // No caller asks for anything else on the boot path any more
                None => match crate::vfs::devfs::console_node() {
                    Ok(n) => (n.clone(), n),
                    Err(_) => return Err(-9),
                },
            };
            crate::vfs::fdtab::install(tid.0, input);
            // Only two more, not three: three installs on a fresh table yield
            // descriptors 0, 1 and 2 in order.
            crate::vfs::fdtab::install(tid.0, out.clone());
            crate::vfs::fdtab::install(tid.0, out);
        }
    }
    // A process spawned from user space (via `PROC_SPAWN`) becomes a child of
    if let Some(parent) = parent {
        crate::task::sched::set_parent(tid, parent);
    }
    // Give the newborn process its identity before it can ever run.
    if p.root {
        crate::cred::seed_root(tid.0);
    } else {
        crate::cred::seed(
            tid.0,
            crate::cred::Credentials::user(
                crate::cred::DEFAULT_UID,
                crate::cred::DEFAULT_GID,
            ),
            crate::cred::DEFAULT_UMASK,
        );
    }
    crate::sig::seed(tid.0);
    Ok(tid)
}

/// The task the kernel itself started on the console pty: init.
pub static CONSOLE_TENANT: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

/// Record the task the kernel started on the console pty, at that spawn.
fn note_console_tenant(tid: crate::task::TaskId) {
    CONSOLE_TENANT.store(tid.0, core::sync::atomic::Ordering::Relaxed);
}

/// Start `index`, reporting a refusal rather than discarding it.
fn spawn_or_warn(index: usize) {
    let name = match BOOT_PROGRAMS.get(index) {
        Some(p) => p.path,
        None => "?",
    };
    crate::log::kdebug!("user: boot: spawning {}", name); // TEMP
    if let Err(e) = spawn_program(index) {
        crate::log::kwarn!("user: could not start \"{}\": {}", name, errno_name(e));
    }
    crate::log::kdebug!("user: boot: spawned {}", name); // TEMP
}

/// As [`spawn_or_warn`], for a program that needs the console attached.
fn spawn_on_terminal_or_warn(index: usize, slave: crate::vfs::VnodeRef) -> bool {
    let name = match BOOT_PROGRAMS.get(index) {
        Some(p) => p.path,
        None => "?",
    };
    match spawn_program_on_terminal(index, slave) {
        Ok(tid) => {
            // The kernel keeps one fact about its own spawn: which task arrived
            // on the console pty. The framebuffer release wake points there.
            note_console_tenant(tid);
            true
        }
        Err(e) => {
            crate::log::kwarn!("user: could not start \"{}\": {}", name, errno_name(e));
            false
        }
    }
}

/// The name of an errno value, so a refusal is readable in the log.
fn errno_name(e: i32) -> &'static str {
    use crate::abi::errno;
    // The errno constants are `i64` and the value being named arrives as `i32`,
    match e as i64 {
        errno::ENOENT => "ENOENT",
        errno::ENOMEM => "ENOMEM",
        errno::ENOEXEC => "ENOEXEC",
        errno::EINVAL => "EINVAL",
        errno::EFAULT => "EFAULT",
        errno::EAGAIN => "EAGAIN",
        errno::EACCES => "EACCES",
        errno::EPERM => "EPERM",
        errno::EIO => "EIO",
        errno::ERANGE => "ERANGE",
        errno::ENODEV => "ENODEV",
        errno::ENOSYS => "ENOSYS",
        _ => "an unrecognised error",
    }
}

/// Start the boot-time device servers, and init.
pub fn start_first_user() {
    spawn_or_warn(BOOT_CONSOLED);
    spawn_or_warn(BOOT_INPUTD);

    // The console pty's two ends.
    let slave = match crate::vfs::resolve("/dev/pts/0") {
        Ok(n) => n,
        Err(e) => {
            crate::log::kwarn!("user: no console pty ({:?}); there will be no login", e);
            return;
        }
    };
    let master = match crate::vfs::resolve("/dev/ptmx0") {
        Ok(n) => n,
        Err(e) => {
            crate::log::kwarn!("user: no console pty master ({:?}); no terminal", e);
            return;
        }
    };
    // The master is not held, only checked: init opens `/dev/ptmx0` itself to
    drop(master);

    // Stop the kernel console painting over the display.
    crate::console::detach();
    crate::log::kdebug!("user: boot: console detached, spawning init");

    // init, on the console pty slave, and the only program the kernel starts
    spawn_on_terminal_or_warn(BOOT_INIT, slave.clone());
}


