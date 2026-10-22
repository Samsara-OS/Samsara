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
/// Index of `socktest`, the socket self-test. Spawned by init, after the
/// network daemon is up; the row stays here so the boot table remains the
/// one list of where boot-relevant programs live.
#[allow(dead_code)]
pub(crate) const BOOT_SOCKTEST: usize = 2;
/// Index of `init`, which builds the rest of the filesystem and supervises
/// the login prompt: the only program the kernel starts that is not a device
/// server. Everything after it -- the terminal emulator, the getty, the
/// services init keeps alive -- is started by init itself, the way a kernel
/// that hands off to `/sbin/init` hands off and stops.
pub(crate) const BOOT_INIT: usize = 3;
/// Index of `fstest`, the ext2 self-test. Not boot-spawned any more.
#[allow(dead_code)]
pub(crate) const BOOT_FSTEST: usize = 4;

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

pub(crate) const BOOT_PROGRAMS: [BootProgram; 5] = [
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
    // directory and writes every configuration file, and because the getty
    // it starts has to be privileged to admit anyone.
    BootProgram {
        path: "/bin/init",
        endpoint: None,
        root: true,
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

// fbterm, the terminal emulator, is no longer in this table, and neither is
// anything else started after init.
//
// The kernel used to spawn fbterm itself, with the option string, the
// descriptor wiring and which end of which pty goes where all decided here --
// and kept a record of the task so the login prompt could be put back when
// it ended. That is policy: which emulator runs, what arguments it takes,
// which descriptors it reads, and who gets restarted on logout are decisions
// about the shape of a session, and a kernel carrying them had to be
// rebuilt to change the shell. init knows them instead. The kernel starts
// init on the console pty and stops; init starts the terminal, wires its
// descriptors -- the master end it draws from included -- and supervises
// the prompt, the way init has always supervised the rest of the system.
// The emulator names itself to the kernel through SYS_SET_CONSOLE_TERMINAL
// (init does, on its behalf), which is all the fb-holder record ever
// actually needed: a pid, from whoever knows which program is the console's
// display.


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
            let (input, out) = match stdio {
                Some(n) => (n.clone(), n),
                // No caller asks for anything else on the boot path any more
                // (the terminal emulator and its descriptor wiring are init's
                // business), so the console is the fallback on both sides.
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
    // its spawner so the caller can reap it with `waitpid` -- init relies on
    // this to supervise the services and the login prompt it starts. During
    // kernel boot there is no current user task, so no parent is recorded.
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
///
/// Kept as one fact about the kernel's own spawn, not as policy. There was a
/// time this record named the login prompt the kernel kept putting back --
/// a respawn path in the exit machinery, deciding which programs a session is
/// made of and who answers when one ends, which was the kernel doing init's
/// work. That work is init's again: it supervises the prompt, the terminal,
/// and everything else a session keeps alive.
///
/// What stays is the one thing only the kernel can answer, and only because it
/// made the spawn: which task arrived on the console pty first. The framebuffer
/// release asks it -- when the display's holder goes away, the wake that comes
/// with a redraw already attached is pointed at that task (see
/// `fb_taker_release`), and init forwards it to whoever in the session is
/// drawing a prompt at the time. An unnamed session makes the answer "none",
/// and nobody is signalled.
pub static CONSOLE_TENANT: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

/// Record the task the kernel started on the console pty, at that spawn.
fn note_console_tenant(tid: crate::task::TaskId) {
    CONSOLE_TENANT.store(tid.0, core::sync::atomic::Ordering::Relaxed);
}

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

/// Start the boot-time device servers, and init.
///
/// The console and input servers are the kernel's to start because what they
/// serve -- input hardware, the console pty -- is the plumbing everything
/// after runs on. init, the one program here that is not a device server,
/// takes it from there: the terminal, the login prompt, and whoever replaces
/// them when they end are all started and kept running by init, not by a boot
/// table in the kernel.
pub fn start_first_user() {
    spawn_or_warn(BOOT_CONSOLED);
    spawn_or_warn(BOOT_INPUTD);

    // socktest, the socket self-test. Not spawned here any more: its AF_INET
    // cases have become real once lwipd (started by init) serves the family,
    // and a test that runs before the thing it tests exists can only pin
    // half a contract. init execs it by path once the daemon is up, which
    // keeps the boot table the same shape without letting the spawn order
    // here decide what socket() means.

    // fstest and socktest no longer boot-spawned: the tests are run by hand,
    // on a shell that already has the whole filesystem up. The fstest boot
    // spawn raced init for the disk (running "while the filesystem is quiet"
    // is exactly the quiet init was denied), and the socket tests want lwipd,
    // which only init starts. The table keeps their rows; who starts them
    // stopped being the kernel's business.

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
    // The master is not held, only checked: init opens `/dev/ptmx0` itself to
    // hand the terminal emulator the end it draws from. What the kernel owes
    // here is the refusal a missing device deserves, before init has to
    // discover it from a fork that cannot be reported to.
    drop(master);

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

    // init, on the console pty slave, and the only program the kernel starts
    // that is not a device server.
    //
    // It starts the terminal emulator and supervises the login prompt itself
    // now: the fbterm spawn that used to follow this call, with its
    // `--attach-fd` argument, descriptor wiring and tenant bookkeeping, moved
    // to init, where every other program the session is made of is already
    // decided. What is left here is exactly what a kernel that hands off to
    // init owns: the first process, on the terminal, with its own
    // descriptors.
    spawn_on_terminal_or_warn(BOOT_INIT, slave.clone());
}



