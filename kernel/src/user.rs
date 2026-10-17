// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

//! User-space process loader.
//!
//! Every ring-3 server is a static-position-independent ELF64 binary produced
//! by the `user/` workspace and embedded here. Each runs in its own address
//! space; [`crate::elf`] maps the `PT_LOAD` segments, acts as the dynamic
//! linker (resolving `.rela.dyn`/`.rela.plt`) and stages the initial stack.
//! this file's only purpose is to hook with the userspace. I have spent alot of time on the comments so its readable and maintainable for the future.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// High end of the user stack region (we map downward from here).
pub const USER_STACK_END: usize = 0x0000_0080_0000_0000;
/// Size of the user stack region.
pub const USER_STACK_SIZE: usize = 1 * 1024 * 1024;

/// Index of the hello-world example process.
pub const PROG_HELLO: usize = 0;
/// Index of the ring-3 console server (endpoint [`crate::ipc::EP_CONSOLED`]).
pub const PROG_CONSOLED: usize = 1;
/// Index of the ring-3 PS/2 keyboard driver (endpoint [`crate::ipc::EP_INPUTD`]).
pub const PROG_INPUTD: usize = 2;
/// Index of the fork/exec/waitpid example process.
pub const PROG_FORKX: usize = 3;
/// Index of the pipe exercise process.
pub const PROG_PIPETEST: usize = 4;
/// Index of the credential/permission exercise process (spawned as root).
pub const PROG_CREDTST: usize = 5;
/// Index of the signal-delivery exercise process.
pub const PROG_SIGNALTST: usize = 6;
/// Index of the PTY termios ABI exercise process.
pub const PROG_TERMIOS_TST: usize = 7;
/// Index of the `poll` multiplexing exercise process.
pub const PROG_POLLTEST: usize = 8;
/// Index of the standalone shell, run directly on the console PTY.
pub const PROG_SHELL: usize = 9;
/// Index of the bounded exec target (reached via `exec()` from `forkx`).
pub const PROG_EXECTST: usize = 10;
/// Index of `chello`, the C program linked against the mlibc port. It is the
/// only non-Rust user image, so it is what proves the libc port runs rather
/// than merely links; the installer runs it as a boot self-test.
pub const PROG_CHELLO: usize = 11;
/// Index of `fbterm`, the ported Linux terminal emulator. Present in the table
/// unconditionally so the index is stable whether or not the port has been
/// built; see the table entry for how the image is gated.
pub const PROG_FBTERM: usize = 12;
/// Index of `busybox`, the ported multi-call binary and the system userland.
/// One image; the applet is chosen by `argv[0]`, which is why every name under
/// `/bin` is a symlink to it rather than a copy.
pub const PROG_BUSYBOX: usize = 15;
/// Index of `mkpasswd`, the helper that turns a password into a `crypt(3)` hash.
///
/// A separate program rather than part of the installer because the installer is
/// Rust and the Rust programs here do not link mlibc, so it cannot call `crypt(3)`
/// itself. Hashing stays in user space, in a program that can be checked against
/// a reference implementation, rather than in the kernel.
pub const PROG_MKPASSWD: usize = 13;
/// Index of `getty`, the program that fronts a terminal and runs a login.
pub const PROG_GETTY: usize = 14;
/// Index of `fastfetch`, the ported system information tool.
pub const PROG_FASTFETCH: usize = 16;
/// Index of `init`, the first program to run: it builds the filesystem and then
/// becomes the login prompt.
pub const PROG_INIT: usize = 17;
/// Index of `socktest`, the C program that exercises the socket syscalls.
///
/// Appended last, as every index here is: the numbers are part of the ABI,
/// because `proc_spawn` takes one.
pub const PROG_SOCKTEST: usize = 18;
/// Index of the X server, from ports/xserver.
///
/// Root, for two reasons that are separate but both necessary. It creates
/// `/tmp/.X11-unix` and binds a socket into it, and the root directory is the
/// only writable one at that point. And it checks its effective uid and refuses
/// to start if it has one, because a display server that others log into must
/// not be something an unprivileged process can open -- that check is the
/// whole of its privilege-separation mechanism, and there is no other one.
pub const PROG_XSERVER: usize = 19;
/// Index of `xkbcomp`, the keymap compiler the display server shells out to.
///
/// Root because it runs before a session exists, and because it writes the
/// compiled keymap into `/usr/share/X11/xkb/compiled`, which is root-owned.
pub const PROG_XKBCOMP: usize = 20;
/// Index of `xrootblue`, the X client that paints the root window.
pub const PROG_XROOTBLUE: usize = 21;
/// Index of `mousetest`, the program that reads the pointing device's event
/// stream.
pub const PROG_MOUSETEST: usize = 22;
/// Index of `twm`, the window manager.
pub const PROG_TWM: usize = 23;
/// Index of `st`, the terminal.
pub const PROG_ST: usize = 24;
/// Index of `fonttest`, which walks the font stack and says where it got to.
///
/// Appended last, like every index here.
pub const PROG_FONTTEST: usize = 25;
/// Index of `xclock`, the clock.
///
/// Appended last, like every index here.
pub const PROG_XCLOCK: usize = 27;
/// Index of `xeyes`, the pair of eyes that follows the pointer.
///
/// Appended last, like every index here.
pub const PROG_XEYES: usize = 28;
/// Index of `fontdraw`, the drawing test for the terminal's font path.
///
/// Appended last, like every index here.
pub const PROG_FONTDRAW: usize = 26;
/// Index of `bash`, the system shell.
///
/// Appended last, like every index here.
pub const PROG_BASH: usize = 30;
/// Index of `ptyprobe`, the pseudo-terminal test for shells.
///
/// Appended last, like every index here.
pub const PROG_PTYPROBE: usize = 29;
/// Index of `xprobe`, the X client library test for the display server.
///
/// Appended last, like every index here.
pub const PROG_XPROBE: usize = 31;
/// Index of `xinit`, which starts an X11 session from a login shell.
///
/// Appended last, like every index here.
pub const PROG_XINIT: usize = 32;

/// Index of `feh`, the image viewer.
///
/// Appended last, like every index here.
pub const PROG_FEH: usize = 33;

/// A boot-time user-space program.
pub(crate) struct Program {
    name: &'static str,
    /// Endpoint pinned for boot servers (spawned dynamically for the rest).
    endpoint: Option<crate::ipc::EndpointId>,
    /// Spawn with the root identity instead of the default user.
    root: bool,
    /// Embedded static-PIE ELF image.
    pub(crate) image: &'static [u8],
}

pub(crate) const PROGRAMS: [Program; 34] = [
    Program {
        name: "hello",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-hello.elf"),
    },
    Program {
        name: "consoled",
        endpoint: Some(crate::ipc::EP_CONSOLED),
        root: false,
        image: include_bytes!("../../target/user-consoled.elf"),
    },
    Program {
        name: "inputd",
        endpoint: Some(crate::ipc::EP_INPUTD),
        root: false,
        image: include_bytes!("../../target/user-inputd.elf"),
    },
    Program {
        name: "forkx",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-forkx.elf"),
    },
    Program {
        name: "pipetest",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-pipetest.elf"),
    },
    Program {
        name: "credtst",
        endpoint: None,
        root: true,
        image: include_bytes!("../../target/user-credtst.elf"),
    },
    Program {
        name: "signaltst",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-signaltst.elf"),
    },
    Program {
        name: "termiostst",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-termiostst.elf"),
    },
    Program {
        name: "polltest",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-polltest.elf"),
    },
    Program {
        name: "sh",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-sh.elf"),
    },
    Program {
        name: "exectst",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-exectst.elf"),
    },
    // The C smoke test. Not a boot server and not spawned at boot: the
    // installer launches it with the rest of the self-tests, which is where a
    // pass/fail result is actually collected and shown.
    Program {
        name: "chello",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-chello.elf"),
    },
    // The ported Linux terminal emulator, from ports/fbterm. Feature-gated
    // because it is not a cargo target: it is built by ports/fbterm/build.sh
    // against the mlibc sysroot, and making `make` depend on that would force
    // a libc port on anyone building the tree. `make fbterm` builds it and
    // `make fbterm-run` rebuilds the kernel with the feature so the image is
    // actually present.
    //
    // Without the feature the image is empty rather than absent, which keeps
    // this array a fixed size and keeps every other index stable. Spawning an
    // empty image fails in the ELF loader, which is the honest outcome: the
    // program is not there, and nothing pretends otherwise.
    Program {
        name: "fbterm",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-fbterm.elf"),
    },
    // busybox, the ported multi-call binary from ports/busybox. This is the
    // system userland: `/bin/ls`, `/bin/cat` and the rest are all this one image,
    // reached by name through symlinks, and busybox selects the applet from
    // argv[0]. A copy per applet would be 106 copies of a 1 MB binary and a
    // package manager to keep them in step.
    //
    // Like fbterm it is not a cargo target, so it is built by its port's own
    // script and copied into place by the Makefile. The image is embedded
    // unconditionally, which is what makes `make` fail loudly rather than boot a
    // kernel whose userland is missing.
    Program {
        name: "mkpasswd",
        endpoint: None,
        // Run as root: it is fed a password and asked for a hash, and there is
        // no reason for it to hold the session user's identity while it does.
        root: true,
        image: include_bytes!("../../target/user-mkpasswd.elf"),
    },
    Program {
        name: "getty",
        endpoint: None,
        // Root, because a getty has to be able to become any user it admits:
        // it reads the passwd database, authenticates, and drops privileges with
        // setuid. A getty that started unprivileged could never log anyone in.
        root: true,
        image: include_bytes!("../../target/user-getty.elf"),
    },
    Program {
        name: "busybox",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-busybox.elf"),
    },
    // fastfetch, the ported system information tool from ports/fastfetch. Embedded
    // unconditionally, like busybox and for the same reason: a port whose image is
    // missing should fail the build, not produce a kernel whose /bin is one program
    // short.
    Program {
        name: "fastfetch",
        endpoint: None,
        // Not root: it reads world-readable files and is run by whoever is logged
        // in, and its whole output is a description of the machine.
        root: false,
        image: include_bytes!("../../target/fastfetch.elf"),
    },
    // init, the first program to run. It creates every directory and writes every
    // configuration file, installs the applet links, and then execs the getty, so
    // the namespace is a user space decision from end to end.
    //
    // Root, because all of that is writing system state under /etc, /root and
    // /usr, and because the getty it becomes has to be privileged to admit anyone.
    Program {
        name: "init",
        endpoint: None,
        root: true,
        image: include_bytes!("../../target/user-init.elf"),
    },
    // socktest, the socket self-test. Not spawned at boot by the normal path: it
    // forks, binds names and waits on peers, so its result is read by whoever
    // ran it.
    //
    // Root, because it runs before a session exists and has to create the
    // directory its filesystem cases bind into. The root directory is writable
    // only by root, so an unprivileged socktest would report EACCES for a
    // directory that is simply not there yet.
    Program {
        name: "socktest",
        endpoint: None,
        root: true,
        image: include_bytes!("../../target/user-socktest.elf"),
    },
    // The X server, from ports/xserver. Embedded unconditionally, like busybox
    // and fastfetch: a port whose image is missing should fail the build rather
    // than produce a kernel that boots to a login prompt and silently has no
    // display server in it.
    Program {
        name: "Xfbdev",
        endpoint: None,
        root: true,
        image: include_bytes!("../../target/user-xserver.elf"),
    },
    // xkbcomp, the keymap compiler. Not a boot program: `init` runs it once, to
    // turn the keyboard database into the keymap the server then loads.
    //
    // It is a separate program because the server *shells out* to it rather than
    // linking it -- `XkbRunXkbComp` in Xext/xkeyboard/ddxLoad.c writes the
    // keymap source into a pipe and runs `/usr/bin/xkbcomp` -- so it has to be on
    // the filesystem under the name the server looks for, and a server started
    // without it stops with "XKB: Failed to compile keymap".
    Program {
        name: "xkbcomp",
        endpoint: None,
        root: true,
        image: include_bytes!("../../target/user-xkbcomp.elf"),
    },
    // xrootblue, the client that fills the root window with blue. It is the
    // other half of the display server's existence: the server listening proves
    // it bound a socket, and this proves a client can connect over it and that
    // what it draws reaches the screen.
    Program {
        name: "xrootblue",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-xrootblue.elf"),
    },
    // mousetest, which reads `/dev/mouse0` and `/dev/input/event0` and prints
    // what arrives. Spawned at boot like socktest, and for the same reason: the
    // driver can decode every packet correctly and still be unreachable from
    // user space, and only a program that opens the node can tell those apart.
    //
    // Root, because it reads the controller's devices before a session exists
    // and the input nodes are only reachable before the filesystem is built.
    Program {
        name: "mousetest",
        endpoint: None,
        root: true,
        image: include_bytes!("../../target/user-mousetest.elf"),
    },
    // twm, the window manager. The first program here that exists to make the
    // display usable rather than to prove it works: everything above it draws
    // directly onto the framebuffer through the protocol, and this one asks the
    // server to place, decorate and manage windows on its behalf.
    //
    // Not a boot server, so no pinned endpoint: `init` spawns it once the display
    // socket exists, and a window manager that starts before the server has bound
    // that socket exits with "Can't open display" and takes the whole desktop
    // with it.
    Program {
        name: "twm",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-twm.elf"),
    },
    // st, the terminal. The one program in this list that runs a shell and keeps
    // a grid of characters, which makes it the only place the keyboard, the
    // pointer, a window manager and a font all have to work at once: a keystroke
    // goes in as an event, comes out as a cell, the cell is rasterised from a font
    // file the server has never seen, and the result is drawn into a window some
    // other program is deciding where to put.
    //
    // Not started by the kernel, for the same reason twm is not: it opens a
    // display, and the display takes about twenty seconds to bind one.
    Program {
        name: "st",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-st.elf"),
    },
    // fonttest, which performs the steps a font client performs in the order it
    // performs them and reports which one it is in.
    //
    // Not decoration. A font client that hangs reports nothing -- there is no
    // return, so there is no message -- and the symptom is a window that never
    // appears and a process that is still there. Which of the steps it is stuck in
    // decides what to look at, and this is what says.
    Program {
        name: "fonttest",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-fonttest.elf"),
    },
    // xclock and xeyes, the two demonstration clients the window manager's menu
    // offers.
    //
    // Neither is started at boot. They are started by a menu entry, which is a
    // different thing: a program that opens a display is spawned on demand and
    // killed with its window, and one that is started at boot and never used
    // would be a window on the desktop nobody asked for.
    //
    // They are here rather than left to the shell for the same reason twm is.
    // All three are ports: static executables linked against mlibc, not cargo
    // targets, and the only difference between them and a program in this list
    // that is hand-written is where the source came from.
    // fontdraw, which draws the same string twice on the terminal's cell grid --
    // once from the regular face and once from the bold one -- and reports the
    // cell it derived. Not decoration: the two faces rasterise correctly in
    // isolation, so anything visible in a terminal that is not visible here is in
    // the code that draws them rather than in the faces, and this is the only
    // way to see that code's output.
    Program {
        name: "fontdraw",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-fontdraw.elf"),
    },
    Program {
        name: "xclock",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-xclock.elf"),
    },
    Program {
        name: "xeyes",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-xeyes.elf"),
    },
    // ptyprobe, which runs a shell on a real pseudo-terminal and reports what
    // came back. A shell that works under `bash -c` and dies on a terminal has
    // a fault in the terminal, not in the script, and the difference is a
    // controlling tty, a window size, a TERM and a readable stdin.
    Program {
        name: "ptyprobe",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-ptyprobe.elf"),
    },
    // bash, the system shell.
    Program {
        name: "bash",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-bash.elf"),
    },
    // xprobe, which asks the display server a series of questions that each need
    // an answer and each writes a line naming the call that returned. A client
    // that hangs is hanging on a reply that does not arrive, and this says
    // which request is the one.
    Program {
        name: "xprobe",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-xprobe.elf"),
    },
    // xinit, which starts a display server, a window manager and one client
    // from a login shell, and stops all three when the client exits. It is how
    // a graphical session is started here: not by init, which would put the
    // session ahead of the login prompt and leave nowhere to ask what happened
    // if it did not come up.
    //
    // Not a cargo target -- it is C, linking the same libc as everything else.
    Program {
        name: "xinit",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-xinit.elf"),
    },
    // feh, the image viewer -- and the wallpaper-setter -- at the end of the
    // codec chain this tree staged: libpng and libjpeg decode, imlib2 renders,
    // and this one owns the window and the event loop. Browsing is a window;
    // the wallpaper is a root-window blit, which is the other thing the
    // viewer's menu entry and the session start both ask it for.
    //
    // Not started by the kernel, for the same reasons twm and st are not: it
    // opens a display, and a display takes about twenty seconds to bind one.
    // The session starts it with a file argument, or the shell points it at
    // whatever file the person sitting there wants to see.
    Program {
        name: "feh",
        endpoint: None,
        root: false,
        image: include_bytes!("../../target/user-feh.elf"),
    },
];

/// Check that every `PROG_*` constant is the index of the entry it names.
///
/// These constants are plain integers indexing a plain array, and nothing in the
/// type system connects an index to the entry it refers to. Two programs were
/// once added to the table ahead of `busybox` rather than after it, and every
/// index from there on silently pointed one or two entries off. The symptoms
/// were two unrelated-looking failures with nothing in common: `/bin/getty` was
/// seeded with the busybox image, so a terminal reported "applet not found", and
/// spawning `mkpasswd` ran the getty image instead, which read the keyboard
/// where the password should have been and so reported that no password could be
/// hashed at all. Neither pointed at an index.
///
/// This is the check that turns that class of mistake into a compile error.
const _: () = {
    // Compared as bytes rather than as `&str`: matching on a string is not
    // const-stable, and a const `PartialEq` on `str` is not either. The
    // table's names are literals, so this is comparing constant data to
    // constant data and the compiler folds all of it away.
    macro_rules! same {
        ($name:expr, $s:literal) => {{
            let a = $name.as_bytes();
            let b = $s.as_bytes();
            a.len() == b.len() && {
                let mut k = 0;
                let mut eq = true;
                while k < a.len() {
                    if a[k] != b[k] {
                        eq = false;
                    }
                    k += 1;
                }
                eq
            }
        }};
    }
    let mut i = 0;
    while i < PROGRAMS.len() {
        let n = PROGRAMS[i].name;
        let expected = if same!(n, "hello") { PROG_HELLO }
        else if same!(n, "consoled") { PROG_CONSOLED }
        else if same!(n, "inputd") { PROG_INPUTD }
        else if same!(n, "forkx") { PROG_FORKX }
        else if same!(n, "pipetest") { PROG_PIPETEST }
        else if same!(n, "credtst") { PROG_CREDTST }
        else if same!(n, "signaltst") { PROG_SIGNALTST }
        else if same!(n, "termiostst") { PROG_TERMIOS_TST }
        else if same!(n, "polltest") { PROG_POLLTEST }
        else if same!(n, "sh") { PROG_SHELL }
        else if same!(n, "exectst") { PROG_EXECTST }
        else if same!(n, "chello") { PROG_CHELLO }
        else if same!(n, "fbterm") { PROG_FBTERM }
        else if same!(n, "mkpasswd") { PROG_MKPASSWD }
        else if same!(n, "getty") { PROG_GETTY }
        else if same!(n, "busybox") { PROG_BUSYBOX }
        else if same!(n, "fastfetch") { PROG_FASTFETCH }
        else if same!(n, "init") { PROG_INIT }
        else if same!(n, "socktest") { PROG_SOCKTEST }
        else if same!(n, "Xfbdev") { PROG_XSERVER }
        else if same!(n, "xkbcomp") { PROG_XKBCOMP }
        else if same!(n, "xrootblue") { PROG_XROOTBLUE }
        else if same!(n, "mousetest") { PROG_MOUSETEST }
        else if same!(n, "twm") { PROG_TWM }
        else if same!(n, "st") { PROG_ST }
        else if same!(n, "fonttest") { PROG_FONTTEST }
        else if same!(n, "xclock") { PROG_XCLOCK }
        else if same!(n, "xeyes") { PROG_XEYES }
        else if same!(n, "bash") { PROG_BASH }
        else if same!(n, "ptyprobe") { PROG_PTYPROBE }
        else if same!(n, "xprobe") { PROG_XPROBE }
        else if same!(n, "fontdraw") { PROG_FONTDRAW }
        else if same!(n, "xinit") { PROG_XINIT }
        else if same!(n, "feh") { PROG_FEH }
                else { i };
        assert!(
            i == expected,
            "a PROG_* constant does not match its entry in PROGRAMS"
        );
        i += 1;
    }
};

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

/// The raw image bytes of embedded program `index`.
///
/// Exists for the one caller that needs the program *as a file* rather than as
/// something to run: the boot-time userland seeding, which writes `/bin/busybox`
/// into the filesystem. A spawned program gets its image from the ELF loader and
/// never reads this.
///
/// The alternative -- spawning busybox and having it ask the kernel for its own
/// image -- would need a syscall to read a program's bytes, which is a way for a
/// process to reach kernel memory layout. The kernel already has the image; a
/// process has no business asking for it.
/// The name embedded program `index` is registered under.
///
/// Used as a substitute `argv[0]` for a program spawned without arguments, since
/// a process cannot have `argc == 0` and every C runtime expects at least
/// `argv[0]`.
pub fn program_name(index: usize) -> Option<&'static str> {
    PROGRAMS.get(index).map(|p| p.name)
}

/// The raw image bytes of embedded program `index`.
///
/// Exists for the one caller that needs the program *as a file* rather than as
/// something to run: the boot-time userland seeding, which writes `/bin/busybox`
/// into the filesystem. A spawned program gets its image from the ELF loader and
/// never reads this.
///
/// The alternative -- spawning busybox and having it ask the kernel for its own
/// image -- would need a syscall to read a program's bytes, which is a way for a
/// process to reach kernel memory layout. The kernel already has the image; a
/// process has no business asking for it.
pub fn image(index: usize) -> Option<&'static [u8]> {
    PROGRAMS.get(index).map(|p| &p.image[..])
}

/// Build a fresh address space for embedded program `index`: the loader maps
/// and links the ELF, then maps a stack and a thread block. Shared with `exec`,
/// which swaps a process onto this image in place.
pub(crate) fn build_image(
    index: usize,
    args: &[String],
    env: &[String],
) -> Result<crate::elf::Loaded, i64> {
    let p = PROGRAMS
        .get(index)
        .ok_or(crate::abi::errno::ENOENT as i64)?;
    let stack_base = USER_STACK_END - USER_STACK_SIZE;
    let loaded = crate::elf::load(p.image, stack_base, USER_STACK_END, args, env, p.name)?;
    crate::log::kdebug!(
        "user: staged \"{}\" ({} bytes) at {:#x}, cr3={:#x}, fs={:#x}",
        p.name,
        p.image.len(),
        loaded.entry,
        loaded.cr3,
        loaded.fs_base
    );
    Ok(loaded)
}

/// Build a fresh address space for an ELF image held in memory.
///
/// The counterpart to [`build_image`], for a program that came out of the
/// filesystem rather than out of this table. The split is deliberate: the boot
/// path names programs by index and must not be able to reach the filesystem,
/// while `execve` names one by path and must not be able to reach the table --
/// a program that ran "whatever the kernel happens to carry" would make the
/// filesystem a suggestion.
///
/// `name` is only for the log line. A path is already in the log from the
/// syscall that got here.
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

/// Spawn a process from the embedded program table. Returns its task id.
pub fn spawn_program(index: usize) -> Result<crate::task::TaskId, i32> {
    spawn_program_args(index, alloc::vec::Vec::new(), None)
}

/// Spawn a program as uid 0 rather than as the default session user.
///
/// For the boot-time setup steps, which write into directories the session user
/// has no business writing: `/bin` is root-owned and mode 0755, so a program
/// running as uid 1000 cannot create a link in it. The programs used this way are
/// the embedded images the kernel chose to run at boot, not anything a session
/// asked for.
pub fn spawn_program_args_as_root(
    index: usize,
    args: Vec<String>,
) -> Result<crate::task::TaskId, i32> {
    let as_root = match index {
        // A table entry that is already privileged needs nothing done to it.
        i if PROGRAMS[i].root => i,
        _ => {
            let Ok(task) = spawn_program_args(index, args, None) else {
                return Err(-9);
            };
            crate::cred::seed_root(task.0);
            return Ok(task);
        }
    };
    spawn_program_args(as_root, args, None)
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

/// Spawn a process from the embedded program table with an argument vector.
/// The newborn inherits the caller's working directory (or `/`, when spawned
/// from kernel boot where there is no current user task) and the caller's
/// environment; a boot-spawned process gets [`default_env`].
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
    // The env has to exist before `build_image`, because it goes onto the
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
    // A process cannot have argc == 0; see `sched::with_program_name`. Substituted
    // here as well as in `exec_current` because this is the path the boot servers
    // and the self-tests take, and they are C-free only by accident of what they
    // happen to use.
    let args = if args.is_empty() {
        match program_name(index) {
            Some(n) => vec![String::from(n)],
            None => args,
        }
    } else {
        args
    };
    let loaded = build_image(index, &args, &env).map_err(|e| e as i32)?;
    let p = &PROGRAMS[index];
    // Whether there is a parent decides the descriptor table, and it has to be
    // read *before* the spawn: `spawn_user_ep` copies the caller's table when
    // there is one, and the question of what to do about descriptors 0-2 is
    // answered differently in the two cases.
    let parent = crate::task::sched::current_task_id();
    let tid = crate::task::sched::spawn_user_ep(
        p.name,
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
    if let Err(e) = spawn_program(index) {
        let name = PROGRAMS.get(index).map(|p| p.name).unwrap_or("?");
        crate::log::kwarn!("user: could not start \"{}\": {}", name, errno_name(e));
    }
}

/// As [`spawn_or_warn`], for a program that needs the console attached.
fn spawn_on_terminal_or_warn(index: usize, slave: crate::vfs::VnodeRef) -> bool {
    match spawn_program_on_terminal(index, slave) {
        Ok(tid) => {
            note_console_tenant(tid);
            true
        }
        Err(e) => {
            let name = PROGRAMS.get(index).map(|p| p.name).unwrap_or("?");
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
    spawn_or_warn(PROG_CONSOLED);
    spawn_or_warn(PROG_INPUTD);

    // socktest, the socket self-test. Run here rather than on demand because
    // there is currently no way to ask for one: a program in this table is
    // reached by index through `proc_spawn`, and no libc sysdep exists for that,
    // so a user program cannot start any of them. Spawned as the first user so
    // its result lands on the console before anything else writes there.
    spawn_or_warn(PROG_SOCKTEST);

    // mousetest, which opens the pointing device's node and reports what comes
    // out. Same reasoning as socktest: a driver can be correct and unreachable,
    // and the only thing that tells those apart is a program opening the node.
    // It runs before `init` builds the filesystem, while the device nodes are
    // the only input path there is.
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
    //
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
    spawn_on_terminal_or_warn(PROG_INIT, slave.clone());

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
        PROG_FBTERM,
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
    let Ok(tid) = spawn_program_on_terminal(PROG_INIT, slave) else {
        crate::log::kwarn!("user: console tenant ended; respawn failed");
        return;
    };
    note_console_tenant(tid);
    crate::log::kdebug!("user: console tenant respawned as pid {}", tid.0);
}

/// Which node the console pty's slave is published at.
pub const PTS_SLAVE_NODE: &str = "/dev/pts/0";


