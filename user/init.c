// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// The first user-space process: it builds the Nutcracker side of the system.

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
static void mkdir2(const char* path) {
    if (mkdir(path, 0755) != 0 && errno != EEXIST) {
        fprintf(stderr, "init: %s: %s\n", path, strerror(errno));
        failures++;
    }
}

// Write the system's font, and the search that finds it.
static void fonts(void) {
    mkdir2("/usr/share");
    mkdir2("/usr/share/fonts");
    mkdir2("/usr/share/fonts/freefont");
    mkdir2("/etc");
    mkdir2("/etc/fonts");
    // The cache directory fontconfig is told to write its index into.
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

            // Walk the components, creating each in turn.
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
        write_file(path, (const char*)&xkb_blob[f->offset], f->length, 0644);
    }
    fprintf(stderr, "init: keyboard database written: %u files\n", xkb_file_count);
    fflush(stderr);

    // One file is checked afterwards, because "no error was reported" and "the
}


// One line per entry, and no line continuations.
static const char motd[] =
    "Welcome to Samsara/Nutcracker.\n"
    "Copyright (C) 2026 Harsh Nikarsa. GPLv3+\n";

// The active keyboard layout, which `inputd` reads at startup.
static const char keymap[] = "us\n";

// One account, with the password `root`.
static const char passwd[] =
    "root:$6$YI2UVUNzKgLmxLfg$jmzW2NRFInnlcZGLYmZnsH83BkzEaMWsMgaF6pKH."
    "8kb8ezuUjoVQJ8RQMyvORjhNMeEbPCymdOlUMZQO4Kh41"
    ":0:0:root:/root:/usr/bin/bash\n"
    "nobody:x:65534:65534:nobody:/nonexistent:/bin/false\n";

// `setgid(0)` on a login reads this, and a missing file makes the group lookup
// fail for an account that exists.
static const char group[] = "root:x:0:\nnogroup:x:65534:\n";

// freedesktop os-release.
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
    // Where the display server writes its log.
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
}

// `/bin/sh` names bash.
static void shells(void) {
    unlink("/bin/sh");
    if (symlink("/usr/bin/bash", "/bin/sh") != 0) {
        fprintf(stderr, "init: /bin/sh: %s\n", strerror(errno));
        failures++;
    }
}

// `/bin/ls` and the rest are all the one busybox image reached by name, and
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
static pid_t fbterm_pid;
static volatile sig_atomic_t fbterm_dead;
// The wake from the framebuffer release, forwarded.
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

// TEMPORARY demo boot (GTK 3): start the X session straight from init, with
// the GTK 3 about window (ports/about) as the session client, instead of
// the fbterm/getty hand-off below -- so the bootscreen test with no login in
// the way. When the session ends, the supervised login takes back over.
// Revert both this function and its call in main() to restore the console
// boot. Kept as a marked hunk rather than a fork of init so the revert is
// one edit.
static void demo_session(void) {
    // TEMP eventfd verification: run the eventfd self-check before the X
    // session, so the serial log carries its ok/FAIL lines and exit status.
    // Revert with the rest of this boot's temporary hunk.
    pid_t tpid = fork();
    if (tpid == 0) {
        int dfd = open("/dev/console", O_WRONLY);
        if (dfd >= 0) {
            dup2(dfd, 1);
            dup2(dfd, 2);
            close(dfd);
        }
        char* const targv[] = {(char*)"/usr/bin/drmtest", NULL};
        execve(targv[0], targv, environ);
        fprintf(stderr, "init: /usr/bin/drmtest: %s\n", strerror(errno));
        _exit(127);
    }
    {
        int tst = 0;
        waitpid(tpid, &tst, 0);
        fprintf(stderr, "init: drmtest status %d\n", tst);
    }
    pid_t epid = fork();
    if (epid == 0) {
        int dfd = open("/dev/console", O_WRONLY);
        if (dfd >= 0) {
            dup2(dfd, 1);
            dup2(dfd, 2);
            close(dfd);
        }
        char* const targv[] = {(char*)"/usr/bin/eventfdtest", NULL};
        execve(targv[0], targv, environ);
        fprintf(stderr, "init: /usr/bin/eventfdtest: %s\n", strerror(errno));
        _exit(127);
    }
    {
        int tst = 0;
        waitpid(epid, &tst, 0);
        fprintf(stderr, "init: eventfdtest status %d\n", tst);
    }
    pid_t pid = fork();
    if (pid < 0) {
        fprintf(stderr, "init: fork for xinit: %s\n", strerror(errno));
        return;
    }
    if (pid == 0) {
        // TEMP freeze-debug: put the session's stdio on the console so GTK/GLib
        // fatal log text lands on the serial log (revert with the function).
        int dfd = open("/dev/console", O_WRONLY);
        if (dfd >= 0) {
            dup2(dfd, 1);
            dup2(dfd, 2);
            close(dfd);
        }
        // The session client is the XFCE session manager: it starts the
        // window manager, the panel, the desktop and the settings daemon as
        // XSMP clients of its own, so xinit is told not to start twm. The bus
        // under all of it comes from dbus-run-session -- the manager owns a
        // name on the session bus and xfconfd is activated through it -- and
        // the bus is torn down when the session exits.
        char* const argv[] = {(char*)"/usr/bin/xinit", (char*)"--no-wm",
                              (char*)"--", (char*)"/usr/bin/dbus-run-session",
                              (char*)"/usr/bin/xfce4-session", NULL};
        execve(argv[0], argv, environ);
        fprintf(stderr, "init: /usr/bin/xinit: %s\n", strerror(errno));
        _exit(1);
    }
    for (;;) {
        int status = 0;
        pid_t r = waitpid((pid_t)-1, &status, 0);
        if (r < 0 && errno != EINTR) break;
        if (r == pid) {
            fprintf(stderr, "init: the X session ended (status %d)\n", status);
            return;
        }
        // Any other child -- reaped, and that is all it earns.
    }
}

// The login prompt, supervised.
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
    mkdirs();
    files();
    // Before anything that starts a program which runs another one.
    applets();
    shells();

    // The network stack, before the prompt: a service that programs find
    // already running rather than one the first program to ask has to race.
    network();

    // The system fonts and the keyboard database, both written before anything
    fonts();
    xkb();

    // The graphical session is not started here.
    setenv("DISPLAY", "/tmp/.X11-unix/X0", 1);

    // TEMPORARY demo boot (GTK 3): see demo_session() above. The line
    // after it is what the console boot does, and takes back over when
    // the X session ends.
    demo_session(); // TEMP-BISECT: auto-launch the X demo instead of the console boot

    // The supervised session: the terminal emulator, the login prompt, and
    supervise();

    return 1;
}
