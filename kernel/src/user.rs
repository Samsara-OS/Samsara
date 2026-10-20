// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! User-space process loader.
//!
//! A program is a file in the filesystem, and starting one means reading that
//! file and handing it to [`crate::elf`], which maps the `PT_LOAD` segments,
//! acts as the dynamic linker (resolving `.rela.dyn`/`.rela.plt`) and stages
//! the initial stack. The images themselves are not here: they are built into
//! `target/user-*.elf` and the ports' outputs, packed into `target/rootfs.tar`
//! by `tools/gen-rootfs.py`, and GRUB delivers that archive as a Multiboot2
//! module which the boot unpacks into the ramfs. The one thing this file still
//! carries is the *boot-spawn list* -- the handful of programs the kernel
//! starts before there is a user to ask for them, with the two facts the spawn
//! needs (pinned IPC endpoint and privilege).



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
/// Index of `socktest`, the socket self-test run at boot while the device
/// nodes are the only filesystem there is.
pub(crate) const BOOT_SOCKTEST: usize = 2;
/// Index of `init`, which builds the rest of the filesystem and execs the
/// getty: the first program the kernel starts that is not a device server.
pub(crate) const BOOT_INIT: usize = 3;
/// Index of `fbterm`, the terminal emulator, drawn on the console pty after
/// the login prompt is on it.
pub(crate) const BOOT_FBTERM: usize = 4;
/// Index of the temporary ext2 boot-verification program. Removed with its
/// table row once the mount path is proven.
pub(crate) const BOOT_FSTEST: usize = 5;

/// A program the kernel starts at boot, named by the path it is installed at.
///
/// The old `PROGRAMS` table carried the *images* -- one `include_bytes!` per
/// program, thirty-four of them -- which made the kernel binary the
/// distribution medium: a port could not add a program without relinking the
/// kernel, and every binary in the root filesystem existed twice. The table is
/// now five rows of bookkeeping. What each row names is a file the rootfs
/// module put in the ramfs, and starting one reads the file exactly the way
/// `execve` always read a program from disk.
///
/// The paths have to agree with `tools/gen-rootfs.py`, which is the one place
/// that decides where a program image is installed. A mismatch fails here at
/// boot with an ENOENT naming the path, not somewhere subtler.
pub(crate) struct BootProgram {
    /// Where the program lives in the root filesystem.
    path: &'static str,
    /// Endpoint pinned for boot servers (nothing else in the list has one).
    endpoint: Option<crate::ipc::EndpointId>,
    /// Spawn with the root identity instead of the default user.
    root: bool,
}

pub(crate) const BOOT_PROGRAMS: [BootProgram; 6] = [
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
    // socktest, the socket self-test. Root, because it runs before a session
    // exists and has to create the directory its filesystem cases bind into:
    // the root directory is writable only by root, and those cases were
    // written for the boot-order nothing-else-exists-yet machine.
    BootProgram {
        path: "/test/socktest",
        endpoint: None,
        root: true,
    },
    // init, the first program to run. Root, because it creates every
    // directory and writes every configuration file, and because the getty it
    // execs has to be privileged to admit anyone.
    BootProgram {
        path: "/bin/init",
        endpoint: None,
        root: true,
    },
    // fbterm, the terminal emulator. Not privileged: it draws to the
    // framebuffer the console hands it and reads the pty pair.
    BootProgram {
        path: "/usr/bin/fbterm",
        endpoint: None,
        root: false,
    },
    // TEMPORARY boot-test row: the ext2 verification program. Spawned too
    // early to have a console attached; it writes its verdicts to serial
    // through stdout. Remove before final commit.
    // TEMPORARY test row: the ext2 verification program. Runs from the ext2
    // mount itself, so a successful spawn already proves the new filesystem
    // mounted and its read path serves program images. Root, because it
    // creates and removes its directory directly on the mounted ext2 root,
    // whose directories are root-owned.
    BootProgram {
        path: "/test/fstest",
        endpoint: None,
        root: true,
    },
];


/// Default search path for spawned programs. The userland and the shell both
/// live in `/bin`; `/usr/bin` is included so a later port has somewhere
/// obvious to install.
pub const DEFAULT_PATH: &str = "/bin:/usr/bin";

/// The environment every newly spawned process starts with, before any
/// inherited entries are layered on top.
///
/// `TERM` matters more than it looks: a libc-based program uses it to decide
/// whether to emit ANSI escapes, and getting it wrong makes output unreadable
/// in a terminal that could have rendered it. `PATH` is what lets a program
/// find its sibling applets by name instead of by absolute path.
///
/// The kernel has no filesystem-backed `/etc/environment` reader, so this is a
/// fixed base rather than a parsed file. A process may still override entries
/// for itself; nothing here is authoritative.
pub fn default_env(cwd: &str) -> Vec<String> {
    vec![
        String::from("PATH=") + DEFAULT_PATH,
        String::from("PWD=") + cwd,
        String::from("TERM=xterm-256color"),
        String::from("LANG=C"),
        String::from("SHLVL=1"),
        // HOME, USER, LOGNAME and SHELL are deliberately absent.
        //
        // They were here, and set to root's values, which is three separate
        // problems. They are per-user facts: the kernel does not know who is
        // logging in, so it was asserting an identity for every process it
        // started. And `SHELL=/bin/sh` in particular was *load-bearing* in the
        // wrong direction -- a terminal emulator consults `$SHELL` before the
        // passwd database when it picks a login shell, so this one line is what
        // made every session a bare shell no matter what the passwd database
        // said, and the login prompt never appeared.
        //
        // Whoever knows the user sets them: the getty from the passwd entry it
        // authenticated, and fbterm likewise. A program that starts before
        // either of those has no user yet, and inventing one for it is how a
        // program ends up writing to root's home directory.
    ]
}

/// The bytes of the program at `path`, read the way `execve` reads a program.
///
/// The whole file, in one vector: `elf::load` wants a slice, and a program is
/// not going to be executed while it is being rewritten. Mirrors the execve
/// body in `abi` -- resolve, refuse a directory with `EACCES`, refuse an empty
/// file with `ENOEXEC`, read until the file says it is done -- so a spawn and
/// an exec of the same path cannot disagree about what that path means.
fn read_program_image(path: &str) -> Result<alloc::vec::Vec<u8>, i64> {
    crate::log::kdebug!("user: reading {}", path);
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
            Err(e) => {
                crate::log::kdebug!(
                    "user: {} read failed at {} of {}: {:?}",
                    path,
                    filled,
                    size,
                    e
                );
                return Err(i64::from(e));
            }
        }
    }
    crate::log::kdebug!("user: {} read complete ({} bytes)", path, filled);
    image.truncate(filled);
    if image.is_empty() {
        return Err(crate::abi::errno::ENOEXEC as i64);
    }
    Ok(image)
}

/// Build a fresh address space for boot program `index`: the file named by its
/// [`BootProgram::path`] is read out of the filesystem and loaded like any
/// other ELF -- mapped and linked by [`crate::elf`], which stages the initial
/// stack and thread block.
///
/// The boot path and `execve` now speak the same language: a path into the
/// filesystem. The historical split -- the boot named programs by index into a
/// table of embedded bytes and must not reach the filesystem, while `execve`
/// named one by path and must not reach the table -- dissolved when the table
/// stopped carrying images: there is one program record left (the boot-spawn
/// list, above) and one way to load a program (a path).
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
///
/// The loader backend for both callers: [`build_boot_image`] (a boot spawn,
/// which read its file out of the rootfs module) and `exec_path` (an execve,
/// whose file came from the same filesystem). `name` is only for the log line;
/// a path is already in the log from the call that got here.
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
///
/// For the boot-time setup steps, which write into directories the session user
/// has no business writing: `/bin` is root-owned and mode 0755, so a program
/// running as uid 1000 cannot create a link in it.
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
/// the console. For the login prompt, which has to be on the display a person is
/// looking at.
pub fn spawn_program_on_terminal(
    index: usize,
    tty: crate::vfs::VnodeRef,
) -> Result<crate::task::TaskId, i32> {
    spawn_program_args(index, alloc::vec::Vec::new(), Some(tty))
}

/// Spawn boot program `index` (a [`BOOT_PROGRAMS`] row, named by its
/// filesystem path) with an argument vector. The newborn inherits the caller's
/// working directory (or `/`, when spawned from kernel boot where there is no
/// current user task) and the caller's environment; a boot-spawned process
/// gets [`default_env`].
pub fn spawn_program_args(
    index: usize,
    args: Vec<String>,
    stdio: Option<crate::vfs::VnodeRef>,
) -> Result<crate::task::TaskId, i32> {
    spawn_program_args_split(index, args, stdio.clone(), stdio)
}

/// As [`spawn_program_args`], but with descriptor 0 and descriptors 1 and 2 on
/// different devices.
///
/// The split exists for the terminal. A terminal emulator reads the terminal it
/// draws and writes its screen straight to the framebuffer, so nothing it does
/// needs a standard *output* at all -- and its diagnostics have to go somewhere
/// a person can read them. Putting all three on the pty slave sends them into a
/// buffer the emulator is itself responsible for draining, so "can't open
/// frame buffer device!" is printed into the void, which is a fault with no
/// symptom anywhere. Putting all three on `/dev/console` sends them to the
/// serial line, where they are visible -- and costs the emulator its standard
/// input, which then is not a terminal at all.
///
/// Neither node is optional on the boot path, so this takes them by value; a
/// caller with nothing to say passes the same one twice. Parented spawns are
/// untouched either way: a child inherits its spawner's whole table and never
/// reaches the descriptor code below.
pub fn spawn_program_args_split(
    index: usize,
    args: Vec<String>,
    stdin: Option<crate::vfs::VnodeRef>,
    stdio: Option<crate::vfs::VnodeRef>,
) -> Result<crate::task::TaskId, i32> {
    // The env has to exist before the image is built, because it goes onto the
    // newborn's initial stack. A parent's env is inherited verbatim; `PWD` is
    // refreshed to match the inherited cwd so the two never disagree.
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
    // Substituted here as well as in the exec paths because this is the path
    // the boot servers take, and the file name of the program is the argv[0]
    // convention works from: applet dispatch is entirely argv[0].
    let args = if args.is_empty() {
        vec![String::from(BOOT_PROGRAMS[index].path)]
    } else {
        args
    };
    let loaded = build_boot_image(index, &args, &env).map_err(|e| e as i32)?;
    let p = &BOOT_PROGRAMS[index];
    // Whether there is a parent decides the descriptor table, and it has to be
    // read *before* the spawn: `spawn_user_ep` copies the caller's table when
    // there is one, and the question of what to do about descriptors 0-2 is
    // answered differently in the two cases.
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
        // anything the caller did to it.
        //
        // This has to be explicit. `spawn_user_ep` copies the process group,
        // session and endpoint from the parent but deliberately does not touch
        // descriptors, so without this the child starts with an empty table:
        // every read and write fails with EBADF, `isatty(0)` is false, and a
        // program that checks its standard descriptors before doing anything
        // else gives up silently. Installing /dev/console unconditionally, which
        // is what happened before, is the opposite mistake -- it threw away the
        // caller's arrangement, so a caller could not hand a child a terminal,
        // a file, or a deliberately closed descriptor.
        Some(parent) => crate::vfs::fdtab::copy_table(parent.0, tid.0),
        // Kernel boot: no caller to inherit from, so the newborn needs a set of
        // standard descriptors of its own or every write to fd 1 fails with
        // EBADF and the program's output is lost.
        //
        // `stdio` is what it should be. It is set when the program belongs on
        // the terminal rather than the console -- the login prompt, which has to
        // read keystrokes and write its prompt where the terminal draws them.
        // Changing the descriptors afterwards does not work: the task has
        // already been created and may already have run, and displacing
        // `/dev/console` takes away the very thing every diagnostic is printed
        // through, so the failure is one that cannot be reported.
        None => {
            let out = match stdio {
                Some(n) => n,
                None => match crate::vfs::devfs::console_node() {
                    Ok(n) => n,
                    Err(_) => return Err(-9),
                },
            };
            // Descriptor 0 only diverges from 1 and 2 where the caller asked for
            // that split; see `spawn_program_args_split`. Resolving the fallback
            // separately rather than reusing `out` keeps "no node named" meaning
            // "the console" on both sides instead of inheriting one from the
            // other.
            let input = match stdin {
                Some(n) => n,
                None => match crate::vfs::devfs::console_node() {
                    Ok(n) => n,
                    Err(_) => return Err(-9),
                },
            };
            crate::vfs::fdtab::install(tid.0, input);
            // Only two more, not three: `install_standard_fds` installs the same
            // node on 0, 1 and 2, and descriptor 0 already belongs to `input`.
            // Calling it anyway would put `out` on 1, 2 *and* 3, and shift every
            // descriptor a caller installs afterwards -- which for fbterm is the
            // pty master its `--attach-fd=3` names, silently moved to 4.
            crate::vfs::fdtab::install(tid.0, out.clone());
            crate::vfs::fdtab::install(tid.0, out);
        }
    }
    // A process spawned from user space (via `PROC_SPAWN`) becomes a child of
    // its spawner so the caller can reap it with `waitpid` — the installer
    // relies on this to supervise the boot tests it launches. During kernel
    // boot there is no current user task, so no parent is recorded.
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

/// Give a freshly spawned process its three standard descriptors.
///
/// POSIX gives an inherited process whatever its parent had, but a process the
/// kernel starts has no parent to inherit from, so descriptors 0, 1 and 2 would
/// otherwise be invalid. A libc-based program's very first act is usually to
/// write to stdout, and `write(2)` on a bad descriptor fails with `EBADF` --
/// output is lost with no error anywhere the program can see.
///
/// All three point at `/dev/console`. A fresh descriptor table hands out the
/// lowest free slot, so installing three times yields 0, 1, 2 in order.
///
/// Only called for a process with no parent. A process spawned by another
/// inherits that process's descriptor table wholesale, because a caller that
/// has gone to the trouble of arranging a child's descriptors -- a terminal on
/// stdin, an output file on stdout -- means it. Overwriting them here is what
/// used to make that impossible.
fn install_standard_fds(task: usize, node: crate::vfs::VnodeRef) {
    for _ in 0..3 {
        crate::vfs::fdtab::install(task, node.clone());
    }
}

/// Spawn the boot-time user environment: the console server, the keyboard
/// driver, then a login prompt and the terminal that draws it.
///
/// There is no installer between the keyboard and the login prompt. It was a
/// wizard for setting a machine up, and on a system that boots into ramfs there
/// is nothing to set up: no disk was found, so there is no filesystem to write,
/// no account to create, and no configuration to collect. The only thing a
/// person at the keyboard wants is to be let in.
///
/// The order matters and is not interchangeable. `consoled` owns the master of
/// pair 0 and copies keystrokes into it, so it has to be running before
/// anything reads that end. `inputd` is what feeds it, and has to be running
/// before anything types. The getty is started before the terminal because it
/// must be privileged -- it becomes whoever logs in, and nothing unprivileged
/// can start one -- while the terminal is an unprivileged drawing program that
/// has no business holding that privilege even briefly.
/// Start `index`, reporting a refusal rather than discarding it.
///
/// A spawn that fails is otherwise silent: `start_first_user` is the only
/// caller, it has nothing to return an error to, and the result is a system
/// missing one of its programs with nothing in the log to say so. That is not a
/// cosmetic gap -- a self-test that cannot start is the whole reason to notice,
/// and the failure looks exactly like a self-test that hung.
fn spawn_or_warn(index: usize) {
    let name = match BOOT_PROGRAMS.get(index) {
        Some(p) => p.path,
        None => "?",
    };
    if let Err(e) = spawn_program(index) {
        crate::log::kwarn!("user: could not start \"{}\": {}", name, errno_name(e));
    }
}

/// As [`spawn_or_warn`], for a program that needs the console attached.
fn spawn_on_terminal_or_warn(index: usize, slave: crate::vfs::VnodeRef) -> bool {
    let name = match BOOT_PROGRAMS.get(index) {
        Some(p) => p.path,
        None => "?",
    };
    match spawn_program_on_terminal(index, slave) {
        Ok(tid) => {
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
///
/// Handed to the log as a number it is a small integer with no meaning to
/// whoever is reading the boot output; handed over as `EINVAL` it says that the
/// kernel did not like something, which is the difference between a diagnosis
/// and a puzzle.
fn errno_name(e: i32) -> &'static str {
    use crate::abi::errno;
    // The errno constants are `i64` and the value being named arrives as `i32`,
    // because that is what the spawn path carries. Both are negative, so the
    // comparison is done in the wider type rather than by casting: casting
    // `i32` to `u32` first would make every errno a value no constant has, and
    // the match would silently never hit.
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

/// Start the programs that make up the first user session, in the order they
/// depend on each other.
pub fn start_first_user() {
    spawn_or_warn(BOOT_CONSOLED);
    spawn_or_warn(BOOT_INPUTD);

    // socktest, the socket self-test. Run here rather than on demand because
    // there is currently no way to ask for one: a program in this table is
    // reached by index through `proc_spawn`, and no libc sysdep exists for that,
    // so a user program cannot start any of them. Spawned as the first user so
    // its result lands on the console before anything else writes there.
    spawn_or_warn(BOOT_SOCKTEST);

    // TEMPORARY: the ext2 verification program. Runs from the ext2 mount
    // itself, so a successful spawn already proves the new filesystem mounted
    // and its read path serves program images. It used to spawn here, between
    // socktest and init, but a self-test running *while the boot thread is
    // still setting up the console pty and the rest of the session starved the
    // boot thread of its steps: some of those boots never started init at
    // all. The test says nothing about the console, so it runs last, after
    // `init` and `fbterm` are up and the boot thread is done with the
    // filesystem. It stays until `fstest` can be started by hand.
    // Spawned. It opens the same input node the display server opens, which used
    // to be the reason not to: two readers of one stream means whichever arrives
    // first is the only one that sees anything. Both descriptors are readable
    // here, so neither starves the other and both see every event -- and two
    // readers of the same node at once is the only way to show that they agree.
    // Not spawned. It reads the same event queue the display server reads, and
    // that queue has one consumer: whoever reads first takes the events, and the
    // display server never sees them. A machine with a mouse and a display
    // server has exactly one reader of that queue, and this is not it.
    //
    // It stays in the program table and runs when asked.

    // The console pty's two ends. `consoled` writes keystrokes into the master
    // and the terminal reads the master's output; the getty reads and writes the
    // slave.
    crate::log::kdebug!("user: boot: fstest spawned, resolving pty");
    // Both nodes are the ones already published as `/dev/pts/0` and
    // `/dev/ptmx0`. Resolving the registered names rather than building fresh
    // wrappers is what makes this the same pair the console server is using:
    // two nodes for one pair would be two sets of buffers, and a login prompt on
    // one of them would show nothing on the other.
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

    // Stop the kernel console painting over the display.
    //
    // The installer used to do this as it handed the framebuffer over. Without
    // it the text console keeps drawing the boot log over the whole screen for
    // as long as the kernel is up, and a terminal emulator painting the same
    // pixels has it erased underneath itself a line at a time. What a person
    // sees is the boot log, which reads exactly like a terminal that never
    // started.
    //
    // It happens after the console and keyboard drivers are up, because both
    // report through the console, and their startup messages are the last thing
    // worth seeing there.
    crate::console::detach();
    crate::log::kdebug!("user: boot: console detached, spawning init");

    // init, on the console pty slave, and the only program the kernel starts that
    // is not a device server.
    //
    // It builds the filesystem and then execs the getty, so it has to start on the
    // slave: the getty inherits these descriptors, and a getty on the wrong end of
    // the pair writes its prompt where nobody is looking. That is also why it is
    // root -- it writes system state, and the getty it becomes has to be
    // privileged to admit anyone.
    //
    // On the *slave*, and this is what `spawn_on_terminal_or_warn` is for.
    // `spawn_or_warn` gives the program descriptors that are still pointed at the
    // kernel console, and after the detach above that is the serial line and
    // nothing else -- so init ran, and the getty it became prompted, on the
    // serial line. fbterm was spawned on the pty, drew it, and found nothing
    // on it: there was a login prompt at a serial port and a terminal emulator
    // painting an empty screen, which is exactly a system with no visible
    // terminal and no fault anywhere to explain it.
    // The first public login prompt line and the terminal, already painted,
    // are what a person at the keyboard sees from here on. The spawn also
    // records which task is the console tenant (`note_console_tenant`), so
    // its ending is knowable and the scheduler can put a fresh prompt back
    // when the person logs out.
    spawn_on_terminal_or_warn(BOOT_INIT, slave.clone());

    // The terminal, drawing the master.
    //
    // `argv[0]` is the program's own name and the option parser starts after it,
    // so a vector of just the option would make that string the program name and
    // leave the parser with no arguments at all -- and the terminal then quietly
    // falls back to making its own pty, which is the arrangement that cannot
    // work.
    // Built after the spawn, because the descriptor it names is a fact about the
    // spawn: three standard descriptors are already taken, so the master lands
    // on 3. Hardcoding the number before the spawn means guessing at where the
    // allocator puts it, and a wrong guess is the same silent failure as no
    // terminal at all.
    let attach = alloc::string::String::from("--attach-fd=3");
    let args = alloc::vec![alloc::string::String::from("fbterm"), attach];
    // The *slave* on descriptor 0, the master on the descriptor --attach-fd
    // names, and `/dev/console` on 1 and 2.
    //
    // Not the master on 0, which is what this did first. fbterm decides whether
    // to run at all by asking `isatty(STDIN_FILENO)`, and a pty master is not a
    // terminal -- it has no line discipline and no termios -- so with the master
    // on stdin the check fails, `TtyInput` comes back null, and the terminal
    // exits with status 0 before printing anything. That is why it "started and
    // did nothing": it did not start.
    //
    // Not `/dev/console` on 0 either, which is what this did next. A console is
    // a terminal as far as `isatty` is concerned, so the check passes -- and
    // then the emulator describes itself as "terminal: /dev/console" while
    // driving a completely different pty, takes its termios settings from a
    // device the console server also owns, and has no end of its own that the
    // keyboard writes to. Everything it does to configure "the terminal it was
    // given" lands on the console instead. Descriptor 0 has to be the end the
    // keyboard writes to.
    //
    // Descriptors 1 and 2 are `/dev/console` rather than the slave, and this is
    // the part that looks like a contradiction of the line above. It is not:
    // fbterm draws through the master and never writes its screen to a standard
    // descriptor, so nothing it does needs a standard output. What it does need
    // is somewhere its diagnostics land where someone can read them. On the
    // slave they go into a buffer fbterm is itself the only reader of, so a
    // terminal that cannot open the framebuffer says "can't open frame buffer
    // device!" into the void -- a fault with no symptom anywhere, which is
    // precisely what made the bug above take as long as it did to find.
    //
    // On the console they reach the serial line, which is where a fault in
    // something that paints the screen has to be reported.
    let console = crate::vfs::devfs::console_node().ok();
    let spawned = spawn_program_args_split(
        BOOT_FBTERM,
        args,
        Some(slave.clone()),
        console,
    );
    if let Ok(tid) = spawned {
        // The master, on the descriptor the option names. This is the end the
        // program on the far side of the pair writes to and the end the terminal
        // reads, so it is what has to be drawn from.
        //
        // Installed after the spawn, and before the newborn can run: this is all
        // still boot context, so no user instruction has been executed yet and
        // there is no window for the terminal to find descriptor 3 closed. That
        // is why the option is built here and not left to a wait loop in fbterm.
        let m = crate::vfs::fdtab::install(tid.0, master);
        if m != 3 {
            crate::log::kwarn!("user: fbterm's terminal is on fd {}, not 3", m);
        }
        // The console terminal now has a name. See `CONSOLE_TERMINAL` in
        // `framebuffer` for why the kernel keeps the task id: the fb-holder
        // record answers "is this the console terminal" off this number, and
        // the console server asks that question for every keystroke.
        crate::framebuffer::set_console_terminal(tid.0);
    }

    // The ext2 self-test, last so its loop never races the boot thread inside
    // the pty setup above. Its output goes to the kernel console, which after
    // `detach` is the serial line -- exactly where a boot self-test belongs.
    spawn_or_warn(BOOT_FSTEST);

}

/// The console tenant: the task running the getty chain.
///
/// The chain is one task, not several: `init` *execs* the getty, the getty
/// execs the login, the login execs the shell. One TaskId carries all of
/// them, and when it ends -- the person typed `exit`, the shell hit EOF, a
/// signal took the image -- the console pty's slave closes and there is
/// nothing on the terminal the person is looking at. Nothing re-asks them to
/// log in, and no keystroke has a process to reach again.
///
/// Without a record of that task id there was nothing that COULD know the
/// terminal had empties: a dead shell indistinguishable from a shell doing
/// nothing -- an absence with no error anywhere, which is what made "the
/// console stops taking input" so hard to chase down. With the id recorded,
/// the ending of the tenant is a fact the exit paths can see and report.
/// The console tenant: the task running the getty chain.
///
/// The chain is one task, not several: `init` *execs* the getty, the getty
/// execs the login, the login execs the shell. One TaskId carries all of
/// them, and when it ends -- the person typed `exit`, the shell hit EOF, a
/// signal took the image -- the console pty's slave closes and there is
/// nothing on the terminal the person is looking at. Nothing re-asked them to
/// log in, and no keystroke had a process to reach again.
///
/// Without a record of that task id there was nothing that COULD know the
/// terminal had gone quiet: a dead shell is indistinguishable from a shell
/// doing nothing -- an absence with no error anywhere, which is what made
/// "the console stops taking input" so hard to chase down. With the id
/// recorded, the ending of the tenant is a fact the exit paths can see, and
/// the scheduler picks up the respawn ([`console_tenant_exit_pending`]) from
/// its own context, which is the only context that can spawn a boot-spawn
/// with no parent.
pub static CONSOLE_TENANT: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

/// A tenant task has ended and a respawn has not been handled yet. Set at
/// exit only for a task whose id *is* the recorded tenant, so an unrelated
/// process ending cannot make the console respawn gettys on its behalf.
/// Cleared by the respawn, which runs in the one window a spawn has the
/// boot-spawn shape: inside `exit_current`, after the dying task has left
/// the scheduler tables and before the CPU is handed on. The scheduler's own
/// loop is boot context only and is never re-entered, so that window is the
/// last place that can spawn with no caller, no parent and its own
/// descriptors.
pub static console_tenant_exit_pending: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Record who the console tenant is, at its spawn.
fn note_console_tenant(tid: crate::task::TaskId) {
    CONSOLE_TENANT.store(tid.0, core::sync::atomic::Ordering::Relaxed);
}

/// A task has ended: if it was the console tenant, ask for a respawn.
///
/// Called from both exit paths (a clean `exit` and a `kill`) while the
/// scheduler state already says the task has gone. It does nothing but two
/// atomic reads on the common path, so every other process's demise pays
/// nothing for it.
pub fn record_console_tenant_exit(pid: usize) {
    if CONSOLE_TENANT.load(core::sync::atomic::Ordering::Relaxed) == pid {
        console_tenant_exit_pending.store(true, core::sync::atomic::Ordering::Release);
    }
}

/// Bring the login prompt back onto the console pty.
///
/// Run from `exit_current`'s "no one owns the CPU" window: the dying task is
/// already off the scheduler's tables, so every lookup a spawn makes for its
/// caller -- credentials, directory, process group, parent -- reads "nothing"
/// exactly the way it did on the boot path the first getty took. Spawning it
/// anywhere else would make the newborn a child of some live process,
/// inheriting that caller's descriptors and dying with it -- a login prompt
/// that lives and dies with the bookkeeping of a process that had nothing to
/// do with it.
pub fn respawn_console_tenant() {
    console_tenant_exit_pending.store(false, core::sync::atomic::Ordering::Release);
    let slave = match crate::vfs::resolve(PTS_SLAVE_NODE) {
        Ok(n) => n,
        Err(e) => {
            crate::log::kwarn!("user: console tenant ended; no pty slave: {:?}", e);
            return;
        }
    };
    let Ok(tid) = spawn_program_on_terminal(BOOT_INIT, slave) else {
        crate::log::kwarn!("user: console tenant ended; respawn failed");
        return;
    };
    note_console_tenant(tid);
    crate::log::kdebug!("user: console tenant respawned as pid {}", tid.0);
}

/// Which node the console pty's slave is published at.
pub const PTS_SLAVE_NODE: &str = "/dev/pts/0";


