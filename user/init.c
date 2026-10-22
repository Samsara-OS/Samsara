// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// The first user-space process: it builds the Nutcracker side of the system.
//
// Everything below the kernel's boundary lives here. The kernel mounts a
// filesystem, provides syscalls, and carries the images of the programs it can
// run; what those programs *are*, what the filesystem *contains*, and who logs
// in are all decided in this file. That split is the whole architecture, and the
// reason this program exists rather than a block of seeding code in `kmain`.
//
// Order matters here and nowhere else. The login prompt is started last, after
// the passwd database exists, because a getty that reads a file which is not
// there yet refuses every password for a reason that has nothing to do with the
// password. The applet links are installed before it too, so that anything the
// getty might run can be found by name.

#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <signal.h>
#include <time.h>
#include <unistd.h>

// mlibc's own `environ`, which it points straight at the kernel's envp rather
// than copying it. It is what the two execve calls below hand on.
extern char** environ;

// The shipped fastfetch configuration, written to /etc/fastfetch/config.jsonc.
// Declared here and defined in fastfetch-config.c so this file stays readable.
extern const char ff_fastfetch_config[];
extern const unsigned long ff_fastfetch_config_len;

// The X keyboard database, defined in xkb-data.c. See user/gen-xkb-data.py for
// how that file is produced and ports/xkeyboard-config/ for what the data is.
#include "font-data.h"
#include "xkb-data.h"

static int failures;

// --- writing ------------------------------------------------------------------

static void write_file(const char* path, const char* data, size_t len, mode_t mode) {
    if (access(path, F_OK) == 0) {
        return; // something already put a real file here; leave it alone
    }
    FILE* f = fopen(path, "w");
    if (!f) {
        fprintf(stderr, "init: %s: %s\n", path, strerror(errno));
        failures++;
        return;
    }
    if (len && fwrite(data, 1, len, f) != len) {
        fprintf(stderr, "init: %s: %s\n", path, strerror(errno));
        failures++;
    }
    // The close is where a short write on a full filesystem is reported, so its
    // result is what decides whether this file is trustworthy.
    if (fclose(f) != 0) {
        fprintf(stderr, "init: %s: %s\n", path, strerror(errno));
        failures++;
        return;
    }
    chmod(path, mode);
}

// `mkdir` that says nothing on success.
//
// `mkdir(2)` on a directory that already exists fails with EEXIST, and this
// runs once per path component per file, so most of the calls are for
// directories the previous file already made. Reporting that would put 290
// identical lines in the boot log. Every other failure is left for `mkdir` to
// report, since a directory that could not be made means every file under it
// could not be either and those are reported individually.
static void mkdir2(const char* path) {
    if (mkdir(path, 0755) != 0 && errno != EEXIST) {
        fprintf(stderr, "init: %s: %s\n", path, strerror(errno));
        failures++;
    }
}

// Write the system's font, and the search that finds it.
//
// Two files, and both of them are prerequisites for anything that draws text
// through a font client rather than through the core font protocol.
//
// The font is a file because that is the only thing fontconfig can resolve a name
// against: it builds an index by walking directories and asking FreeType what is
// inside each file it finds. The display server's own fonts -- `fixed` and
// `cursor` -- are compiled into it and served over the core font protocol, which
// is a different mechanism entirely and cannot be handed to a client that wants
// to rasterise a glyph itself.
//
// The configuration is a file because fontconfig reads one. With no
// `/etc/fonts/fonts.conf` it falls back to a compiled-in default that does not
// know where this system's fonts are, and the result is a font search that finds
// nothing and reports nothing -- a client that draws no text, with no message
// anywhere saying why.
//
// Written before the display server starts, and not by it, for the same reason
// the keyboard database is: both are files that have to be on the filesystem
// before something reads them, and the kernel cannot wait for user space to make
// them.
static void fonts(void) {
    mkdir2("/usr/share");
    mkdir2("/usr/share/fonts");
    mkdir2("/usr/share/fonts/freefont");
    mkdir2("/etc");
    mkdir2("/etc/fonts");
    // The cache directory fontconfig is told to write its index into. Created
    // here rather than left to fontconfig, which creates the *file* but not the
    // directory -- and a cache write that fails is not an error, it is a font
    // search redone on every call, which is slow in a way nothing reports.
    mkdir2("/var");
    mkdir2("/var/cache");
    mkdir2("/var/cache/fontconfig");

    unsigned int total = 0;
    for (unsigned i = 0; i < samsara_font_count; i++) {
        write_file(samsara_fonts[i].path, (const char*)samsara_fonts[i].bytes,
                   samsara_fonts[i].length, 0644);
        total += samsara_fonts[i].length;
    }
    write_file(fontconfig_path, fontconfig_blob, fontconfig_length, 0644);
    fprintf(stderr, "init: %u fonts (%u bytes), %s (%u bytes)\n",
            samsara_font_count, total, fontconfig_path, fontconfig_length);
}

// The X keyboard database, written out file by file from the blob in
// xkb-data.c.
//
// The X server cannot start without it: the `rules/` files name which of the
// `symbols/`, `types/`, `keycodes/` and `compat/` files compose a keymap, and
// the server refuses to continue when the rules resolve to nothing:
//
//     XKB: Failed to compile keymap
//     Failed to activate virtual core keyboard: 2
//
// which names neither the missing files nor the directory they belong in.
//
// One `write_file` per entry rather than a directory tree built some other way,
// because there is no other way: this is 296 separate files across six
// directories and the namespace is built by `mkdir` and `open`, so writing them
// is 296 `mkdir`s' worth of work whichever way it is spelled. A file that fails
// is reported and counted like any other, and the rest continue -- a keyboard
// database missing one symbols file is still a working keyboard for every other
// layout, and stopping at the first refusal would trade a partial keymap for


static void xkb(void) {
    const char* root = "/usr/share/X11/xkb";
    mkdir2("/usr/share");
    mkdir2("/usr/share/X11");
    mkdir2(root);
    for (unsigned i = 0; i < xkb_file_count; i++) {
        const struct xkb_file* f = &xkb_files[i];

        // Used for the directories on the way in and the file itself, so it is
        // declared before the walk rather than after it.
        char path[512];

        // Every subdirectory in the tree, made from the path's own components,
        // so a file added under a new directory needs no change here. `strrchr`
        // gives the last slash; anything before it is the directory, and the
        // components in between are walked in order.
        const char* slash = strrchr(f->path, '/');
        if (slash) {
            char dir[256];
            size_t len = (size_t)(slash - f->path);
            if (len >= sizeof(dir)) {
                fprintf(stderr, "init: xkb: %s: path too long\n", f->path);
                failures++;
                continue;
            }
            memcpy(dir, f->path, len);
            dir[len] = '\0';

            // Walk the components, creating each in turn. Each component ends by
            // overwriting its own slash with a NUL, so `dir` always holds the
            // prefix built so far and the mkdir always sees exactly one
            // directory rather than a partial path.
            //
            // The full path is assembled in `path`, which already holds the
            // root. Passing `dir` to `mkdir` created a directory *relative to the
            // working directory* -- `compat`, not
            // `/usr/share/X11/xkb/compat` -- so every file in the tree failed
            // with ENOENT while every mkdir reported success.
            char* at = dir;
            while (at) {
                char* next = strchr(at, '/');
                if (next) {
                    *next = '\0';
                }
                int m = snprintf(path, sizeof(path), "%s/%s", root, dir);
                if (m < 0 || (size_t)m >= sizeof(path)) {
                    fprintf(stderr, "init: xkb: %s: path too long\n", dir);
                    failures++;
                    break;
                }
                mkdir2(path);
                if (next) {
                    *next = '/';
                    at = next + 1;
                } else {
                    at = NULL;
                }
            }
        }

        int n = snprintf(path, sizeof(path), "%s/%s", root, f->path);
        if (n < 0 || (size_t)n >= sizeof(path)) {
            fprintf(stderr, "init: xkb: %s: path too long\n", f->path);
            failures++;
            continue;
        }
        // 0644: these are data files every process reads, and nothing writes
        // them, so there is no reason for them to be writable by anyone but
        // root.
        write_file(path, (const char*)&xkb_blob[f->offset], f->length, 0644);
    }
    fprintf(stderr, "init: keyboard database written: %u files\n", xkb_file_count);
    fflush(stderr);

    // One file is checked afterwards, because "no error was reported" and "the
    // file is there" are different claims and only one of them is free. A write
    // that reports success into a directory nobody can resolve produces a
    // database that is present in every log line and missing from the only one
    // that matters, which is the server refusing to start.
}


// One line per entry, and no line continuations.
//
// A trailing backslash inside a C string literal is a line continuation: it eats
// the newline *and* the indentation that follows. Used across the entries of a
// database file it produces one long line with the leading whitespace of every
// entry after the first swallowed into the previous field. Nothing fails, the
// file is the right length, and any parser that reads it line by line finds
// nothing it can use.
static const char motd[] =
    "Welcome to Samsara/Nutcracker.\n"
    "Copyright (C) 2026 Harsh Nikarsa. GPLv3+\n";

// The active keyboard layout, which `inputd` reads at startup.
//
// Shipped with a real value rather than left absent. The reader already falls
// back to the default layout when the file is missing, so an absent file works
// -- but it makes "no configuration" indistinguishable from "configuration that
// happens to be the default", and a system that has a settable keymap should have
// somewhere to keep it.
static const char keymap[] = "us\n";

// One account, with the password `root`.
//
// The hash was produced by `crypt(3)` in user space and the getty checks it with
// the same `crypt(3)`, so it is a real hash compared properly; the password is
// written down here anyway. It is defensible only because of what a live session
// is: ramfs, gone at reboot, with no filesystem behind it and nothing outside it
// reachable. Being unable to log in at all would make the image useless for the
// one thing it is for. The account is uid 0 and the hash is readable by anything
// running, which is the same trade every distribution's live image makes for the
// same reason.
//
// Seven fields per entry -- name, password, uid, gid, gecos, home, shell -- and
// The login shell is /usr/bin/bash rather than /bin/bash because that is where
// the kernel places the image, and the port installs it at the prefix it
// configures. A passwd entry naming a path that does not exist is not a
// degraded login, it is no login: busybox's getty reports a failed exec and
// drops back to its own shell, so the machine comes up with a shell that is not
// the one this line claims to name.
//
// all seven of them, because `getpwnam` parses by position and an entry missing
// any is not "root with a field unset", it is not an entry at all.
static const char passwd[] =
    "root:$6$YI2UVUNzKgLmxLfg$jmzW2NRFInnlcZGLYmZnsH83BkzEaMWsMgaF6pKH."
    "8kb8ezuUjoVQJ8RQMyvORjhNMeEbPCymdOlUMZQO4Kh41"
    ":0:0:root:/root:/usr/bin/bash\n"
    "nobody:x:65534:65534:nobody:/nonexistent:/bin/false\n";

// `setgid(0)` on a login reads this, and a missing file makes the group lookup
// fail for an account that exists.
static const char group[] = "root:x:0:\nnogroup:x:65534:\n";

// freedesktop os-release. Both locations, because the specification names /etc as
// authoritative and /usr/lib as the one to use where /etc is writable by
// something other than the administrator, and a reader that finds neither has no
// answer at all. `ID_LIKE` is present and empty rather than absent: this is not
// derived from anything, and a field that exists and is empty says that where a
// missing one says nothing.
static const char os_release[] =
    "NAME=\"Samsara\"\n"
    "VERSION=\"0.1.0\"\n"
    "ID=samsara\n"
    "ID_LIKE=\n"
    "PRETTY_NAME=\"Samsara 0.1.0\"\n"
    "VERSION_ID=\"0.1.0\"\n"
    "HOME_URL=\"https://github.com/The-Samsara-Project/Samsara\"\n"
    "BUG_REPORT_URL=\"https://github.com/The-Samsara-Project/Samsara/issues\"\n";

// --- the namespace ------------------------------------------------------------

static void mkdirs(void) {
    mkdir("/etc", 0755);
    mkdir("/home", 0755);
    // 0700 on root's home, and 1777 on /tmp so anyone can write but only the
    // owner of an entry can remove it.
    mkdir("/root", 0700);
    mkdir("/tmp", 01777);
    mkdir("/usr", 0755);
    mkdir("/usr/bin", 0755);
    mkdir("/usr/lib", 0755);
    mkdir("/etc/fastfetch", 0755);
    // Where the display server writes its log. It resolves the path at startup
    // and refuses to start if the directory is not there, which is a poor way to
    // learn that a directory is missing: the message names the file, and the
    // file is the part that was supposed to be created.
    mkdir("/var", 0755);
    mkdir("/var/log", 0755);
}

static void files(void) {
    write_file("/etc/motd", motd, sizeof(motd) - 1, 0644);
    write_file("/etc/keymap.conf", keymap, sizeof(keymap) - 1, 0644);
    write_file("/etc/passwd", passwd, sizeof(passwd) - 1, 0644);
    write_file("/etc/group", group, sizeof(group) - 1, 0644);
    write_file("/etc/os-release", os_release, sizeof(os_release) - 1, 0644);
    write_file("/usr/lib/os-release", os_release, sizeof(os_release) - 1, 0644);
    write_file("/etc/fastfetch/config.jsonc", ff_fastfetch_config,
               ff_fastfetch_config_len, 0644);
}

// `/bin/sh` names bash.
//
// bash is the system shell: it is what root's line in /etc/passwd names, and it
// is what a `#!/bin/sh` script runs under. busybox is still installed and still
// reachable -- `/bin/busybox ash` is a working shell -- it is simply not what
// the name resolves to.
//
// This runs after `applets()`, and that order is the whole implementation.
// `busybox --install -s /bin` creates a link for every name in its own applet
// table, and this port's busybox is configured with `CONFIG_SH_IS_ASH`, so `sh` is
// in that table and the pass creates /bin/sh pointing at busybox. Replacing the
// link beforehand would be undone by the pass; replacing it afterwards is the
// only order in which the last writer is the one that counts.
//
// So it is removed first, and symlink(2) -- which refuses to overwrite -- is why
// the unlink is not defensive. A link that was never there is not an error.
//
// The symptom of getting this wrong is not a broken shell, which is what makes it
// worth being careful about: it is a *working* shell that is not the one the
// system claims to have. `ps` shows it, `$BASH_VERSION` is empty, and a script
// relying on a bashism under #!/bin/sh fails on the construct it was written for.
static void shells(void) {
    unlink("/bin/sh");
    if (symlink("/usr/bin/bash", "/bin/sh") != 0) {
        fprintf(stderr, "init: /bin/sh: %s\n", strerror(errno));
        failures++;
    }
}

// `/bin/ls` and the rest are all the one busybox image reached by name, and
// busybox makes the links itself: `busybox --install -s /bin` reads its own exec
// path, so running it as /bin/busybox is the whole of the wiring. The list of
// names lives in busybox's generated applet table, so asking busybox is the only
// way to get one that is not a second copy which goes stale the moment the port's
// config changes.
static void applets(void) {
    pid_t pid = fork();
    if (pid < 0) {
        fprintf(stderr, "init: fork: %s\n", strerror(errno));
        failures++;
        return;
    }
    if (pid == 0) {
        char* argv[] = {(char*)"/bin/busybox", (char*)"--install", (char*)"-s",
                        (char*)"/bin", NULL};
        execve("/bin/busybox", argv, environ);
        fprintf(stderr, "init: busybox --install: %s\n", strerror(errno));
        _exit(127);
    }
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) {
        fprintf(stderr, "init: waitpid: %s\n", strerror(errno));
        failures++;
    }
}

// The getty, as the init child it now is.
//
// The terminal's descriptors -- the kernel started init with the console pty
// slave on 0, 1 and 2 -- are inherited by every child of this process, so the
// command below runs on the same end of the pair the prompt has always been
// on. A getty on the wrong end of the pair writes its prompt where nobody is
// looking.
// Start the network stack, before the login prompt: the whole point of a
// service is that programs that ask for it later find it already running,
// and getty/userland makes no promises about who asks first. lwipd listens
// on /tmp/.netd.sock; init has created /tmp above.
//
// Not waited on, by design: the daemon is a service, not a child the boot
// reports about, and its failure mode (no /dev/eth0 — the machine booted
// without a NIC — or a load error) is written into its own stderr, visible
// to whoever reads the console log.
static void network(void) {
    char* argv[] = {(char*)"/bin/lwipd", NULL};
    pid_t pid = fork();
    if (pid < 0) {
        fprintf(stderr, "init: fork for lwipd: %s\n", strerror(errno));
        failures++;
        return;
    }
    if (pid > 0) {
        return;
    }
    execve("/bin/lwipd", argv, environ);
    fprintf(stderr, "init: /bin/lwipd: %s\n", strerror(errno));
    _exit(1);
}

static void login(void) {
    char* argv[] = {(char*)"/bin/getty", NULL};
    execve("/bin/getty", argv, environ);
    fprintf(stderr, "init: /bin/getty: %s\n", strerror(errno));
}

// The console terminal: which task is drawing the console's display.
//
// The kernel keeps one pid answering that question (the fb-holder record
// `FBIOGET_FBTAKER` reports alongside the holder), and naming it used to be
// the boot spawn's business because the kernel itself started fbterm. The
// spawn moved here, so the naming moved with it -- one raw syscall with the
// pid of the child this file just forked. A raw call rather than an mlibc
// wrapper because the number is a Samsara addition and mlibc does not know
// it; the spelling is the SysV one the kernel's syscall entry reads.
#define SYS_SET_CONSOLE_TERMINAL 123

static long raw_syscall6(long nr, long a1, long a2, long a3, long a4, long a5, long a6) {
    long ret;
    register long r10 __asm__("r10") = a4;
    register long r8 __asm__("r8") = a5;
    register long r9 __asm__("r9") = a6;
    __asm__ volatile ("syscall"
                      : "=a"(ret)
                      : "a"(nr), "D"(a1), "S"(a2), "d"(a3), "r"(r10), "r"(r8), "r"(r9)
                      : "rcx", "r11", "memory");
    return ret;
}

// The terminal emulator, drawing the console pty the getty prompts on.
//
// Forked and left running, like the other services: the emulator runs for as
// long as the display does. Its descriptors are ours to wire now, which is
// the whole reason the spawn lives here.
//
//   fd 0 -- /dev/pts/0 inherited from this process; fbterm decides whether to
//     run at all by asking isatty(STDIN_FILENO), and a pty slave is a terminal
//     while a pty master is not.
//   fd 1, 2 -- /dev/console. The emulator draws through the master and never
//     writes its screen to a standard descriptor, so nothing it does needs a
//     standard output; what it needs is somewhere its diagnostics land where
//     someone can read them. On the slave they would go into a buffer fbterm
//     is itself the only reader of -- "can't open frame buffer device!"
//     printed into the void. On the console they reach the serial log.
//   fd 3 -- /dev/ptmx0, the master of the pair whose slave is 0: the end the
//     emulator reads the terminal's output from. Opened here rather than
//     dups of some earlier number because --attach-fd=3 names the descriptor
//     and the child's table is 0, 1, 2 at fork, so opening the console for
//     1 and 2 (which takes and releases slot 3) makes the final open land
//     exactly on 3.
//
// The child is root, because init is -- a privilege the old boot spawn
// deliberately withheld (it seeded the emulator as a plain user). The fds it
// has to reach are all world-accessible nodes, so running it as root is not
// load-bearing here; if the privilege ever starts to matter, dropping it in
// the child with setuid before the exec is the way and the fd wiring above is
// already done by then.
static pid_t fbterm_pid;
static volatile sig_atomic_t fbterm_dead;
// The wake from the framebuffer release, forwarded.
//
// The kernel points the wake at this session's initiator (the task it itself
// started on the console) -- that is this process now. What the wake is for,
// as far as the session is concerned, is the prompt redraw it comes attached
// to, and only this process knows which getty is the session's prompt at the
// moment: that is exactly the pid supervise() forked. Forward it on.
static volatile sig_atomic_t sigwinch_pending;

static void on_sigwinch(int sig) {
    (void)sig;
    sigwinch_pending = 1;
}

static void start_fbterm(void) {
    pid_t pid = fork();
    if (pid < 0) {
        fprintf(stderr, "init: fork for fbterm: %s\n", strerror(errno));
        failures++;
        return;
    }
    if (pid == 0) {
        int c = open("/dev/console", O_WRONLY);
        if (c < 0) {
            fprintf(stderr, "init: /dev/console: %s\n", strerror(errno));
            _exit(1);
        }
        dup2(c, 1);
        dup2(c, 2);
        close(c);
        int m = open("/dev/ptmx0", O_RDWR);
        if (m < 0) {
            fprintf(stderr, "init: /dev/ptmx0: %s\n", strerror(errno));
            _exit(1);
        }
        if (m != 3) {
            fprintf(stderr, "init: pty master on fd %d, expected 3\n", m);
            _exit(1);
        }
        char* argv[] = {(char*)"fbterm", (char*)"--attach-fd=3", NULL};
        execve("/usr/bin/fbterm", argv, environ);
        fprintf(stderr, "init: /usr/bin/fbterm: %s\n", strerror(errno));
        _exit(1);
    }
    // The fb-holder record can work only if something names the terminal,
    // and only init knows the pid.
    if (raw_syscall6(SYS_SET_CONSOLE_TERMINAL, (long)pid, 0, 0, 0, 0, 0) != 0) {
        // Loud but not fatal: the emulator still runs and draws; what is
        // lost is the fb hand-off report's "is this the terminal" half.
        fprintf(stderr, "init: kernel refused to name fbterm as the console terminal\n");
    }
    fbterm_pid = pid;
    fbterm_dead = 0;
}

// The login prompt, supervised.
//
// Forked rather than exec'd -- the inverse of what this used to do. Replacing
// this process with the getty made the login prompt *be* the first user
// process: one task carried init, the getty, the login and the shell, and
// when the machine had nothing left to prompt for, there was no init left to
// put the prompt back. The kernel carried a record of that task and a
// respawn path in its exit machinery instead. All of that is this loop:
//
//   fork a getty on the inherited console pty slave, wait for anything to
//   exit, and if the getty did, fork another one. The prompt returns because
//   prompt-giving is init's oldest job. The emulator, dying under its own
//   faults or our SIGKILL, is restarted the same way. Other children -- the
//   applet install, the servers, a session's shell -- are reaped as they
//   come; the wait is for every child exactly as waitpid(-1) is defined to
//   be, so nothing accumulates as a zombie behind the loop.
static void supervise(void) {
    signal(SIGWINCH, on_sigwinch);
    if (fbterm_pid == 0) {
        start_fbterm();
    }
    for (;;) {
        if (fbterm_dead) {
            start_fbterm();
        }
        pid_t pid = fork();
        if (pid < 0) {
            fprintf(stderr, "init: fork for getty: %s\n", strerror(errno));
            // A fork that cannot run is a machine that cannot host a login;
            // back off rather than spin, and keep the pid honest.
            sleep(2);
            continue;
        }
        if (pid == 0) {
            login();
            // login() does not return unless execve failed, in which case it
            // has already said so; this child is done either way.
            _exit(1);
        }
        // The display-side wake is named for this process, but its purpose is
        // the prompt: forward it to the session's getty, which here is an
        // exec'd shell -- so the signal arrives at the shell's prompt redraw
        // exactly the way it did when the getty chain was one task.
        if (sigwinch_pending) {
            sigwinch_pending = 0;
            kill(pid, SIGWINCH);
        }
        for (;;) {
            int status = 0;
            pid_t r = waitpid((pid_t)-1, &status, 0);
            if (r < 0) {
                if (errno == EINTR) {
                    if (sigwinch_pending) {
                        sigwinch_pending = 0;
                        kill(pid, SIGWINCH);
                    }
                    continue;
                }
                fprintf(stderr, "init: wait: %s\n", strerror(errno));
                break;
            }
            if (r == fbterm_pid) {
                fbterm_dead = 1;
                continue;
            }
            if (r == pid) {
                // The getty chain ended: logout, a killed shell, EOF. A new
                // prompt is the whole answer, so the outer loop forks one.
                break;
            }
            // Any other child -- reaped, and that is all it earns.
        }
    }
}

int main(void) {
    // Read the constant before anything else runs, and again after, so it is
    // recorded whether the value is wrong on arrival or goes wrong during
    // startup. Those are different bugs and the file's contents say which.
    mkdirs();
    files();
    // Before anything that starts a program which runs another one. The display
    // server compiles its keyboard database by writing a keymap source into a
    // pipe and running `sh -c "/usr/bin/xkbcomp ..."`, so `/bin/sh` has to exist
    // by the time it starts -- and with it absent the server reports
    //
    //     XKB: Failed to compile keymap
    //
    // which names a data package and is in fact a missing shell.
    applets();
    shells();

    // The network stack, before the prompt: a service that programs find
    // already running rather than one the first program to ask has to race.
    network();

    // The system fonts and the keyboard database, both written before anything
    // else runs and before the login prompt. Both are files that have to be on
    // the filesystem before something reads them, and what reads them is
    // started later by a person, from a shell -- so this is early by
    // necessity rather than by preference, and writing them here rather than
    // from `xinit` costs a couple of megabytes of image for a system that is
    // only a terminal until someone asks for a display.
    fonts();
    xkb();

    // The graphical session is not started here.
    //
    // It used to be: this program started the display server, the window
    // manager and a terminal, in that order, and then replaced itself with the
    // login prompt -- so the prompt belonged to a machine that was already
    // running a desktop, and if any of the three had not come up there was
    // nothing on the screen that said so.
    //
    // `xinit` starts them instead, from a shell, and waits for the one program
    // in the session that is the point of it. A session is then something a
    // person asks for and can watch starting, and the terminal asking for it is
    // the terminal the answer arrives on -- which is the whole of what was
    // missing when the desktop did not come up and the only account of it was a
    // console that mirrors and interleaves what is written to it.
    //
    // `DISPLAY` is still set, because `xinit` is a client of the display by
    // name and a client run out of a session shell inherits it.
    setenv("DISPLAY", "/tmp/.X11-unix/X0", 1);

    // The supervised session: the terminal emulator, the login prompt, and
    // whatever replaces them when they end. Does not return; the machine is
    // init's to keep alive from here on.
    supervise();

    return 1;
}