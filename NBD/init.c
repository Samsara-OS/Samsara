// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Harsh Nikarsa

// The first user-space process: it builds the NBD side of the system.
//
// Everything a system wants to set -- the message of the day, the keymap, the
// login shell, the console terminal, the daemons started at boot -- comes from
// /etc/init.conf, which the rootfs packer ships from NBD/init.conf. A missing
// file or a missing key falls back to the built-in defaults below, and the
// shipped file says exactly what those defaults are, so the file is the whole
// configuration interface: edit it and reboot, no rebuild.

#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <signal.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <unistd.h>

// mlibc's own `environ`, which it points straight at the kernel's envp rather
// than copying it. It is what the execve calls below hand on.
extern char** environ;

static int failures;

// Setup gate: a disk without the installer's /etc/setup-done marker is an
// unconfigured disk. No default account is written on one, and the installer
// owns the terminal before the first login prompt (see supervise). Once the
// marker is on the disk, boots go straight to the login.
static int setup_mode;

// --- configuration --------------------------------------------------------------

#define MAX_SERVICES 8
#define CONF_PATH "/etc/init.conf"

struct config {
    const char* motd;
    const char* keymap;
    const char* shell;
    const char* terminal;
    const char* service[MAX_SERVICES];
    unsigned services;
};

// The defaults. They are the same values the shipped NBD/init.conf carries:
// the file exists to be edited, the defaults exist so a machine without the
// file still boots to a login prompt.
static struct config cfg = {
    .motd = "Welcome to Samsara (NBD).\n"
            "Copyright (C) 2026 Harsh Nikarsa. GPLv3+\n",
    .keymap = "us\n",
    .shell = "/bin/bash",
    .terminal = "/bin/fbterm",
    .service = { "/bin/lwipd" },
    .services = 1,
};

// "\n" becomes a newline; any other backslash pair becomes its second
// character. In place, because the result is never longer.
static void unescape(char* s) {
    char* out = s;
    for (char* in = s; *in; in++) {
        if (in[0] == '\\' && in[1] == 'n') {
            *out++ = '\n';
            in++;
        } else if (in[0] == '\\' && in[1]) {
            *out++ = *++in;
        } else {
            *out++ = *in;
        }
    }
    *out = '\0';
}

// One "key value" pair per line; '#' comments and blank lines skipped; the
// value is everything after the key's whitespace, trailing newline trimmed.
// Unknown keys are ignored -- a configuration that names a future init's key
// must not make this init refuse to boot.
static void read_config(const char* path) {
    FILE* f = fopen(path, "r");
    if (!f) {
        // The shipped file is part of the userland, but a machine assembled by
        // hand may not carry it; the defaults are complete, so this is a note
        // rather than a failure.
        fprintf(stderr, "init: %s: %s (using built-in defaults)\n",
                path, strerror(errno));
        return;
    }

    char line[1024];
    while (fgets(line, sizeof(line), f)) {
        char* at = line;
        while (*at == ' ' || *at == '\t') at++;
        if (*at == '#' || *at == '\n' || *at == '\0') continue;

        char* key = at;
        while (*at && *at != ' ' && *at != '\t' && *at != '\n') at++;
        if (!*at || *at == '\n') continue;  // a key with no value: ignored
        *at++ = '\0';
        while (*at == ' ' || *at == '\t') at++;
        char* value = at;
        size_t len = strlen(value);
        while (len && (value[len - 1] == '\n' || value[len - 1] == ' '
                       || value[len - 1] == '\t'))
            value[--len] = '\0';
        if (!len) continue;

        if (strcmp(key, "motd") == 0) {
            unescape(value);
            cfg.motd = strdup(value);
        } else if (strcmp(key, "keymap") == 0) {
            cfg.keymap = strdup(value);
        } else if (strcmp(key, "shell") == 0) {
            cfg.shell = strdup(value);
        } else if (strcmp(key, "terminal") == 0) {
            cfg.terminal = strdup(value);
        } else if (strcmp(key, "service") == 0) {
            if (cfg.services >= MAX_SERVICES) {
                fprintf(stderr, "init: %s: more than %d services, ignoring '%s'\n",
                        path, MAX_SERVICES, value);
                failures++;
                continue;
            }
            cfg.service[cfg.services++] = strdup(value);
        }
        // else: an unknown key is not an error; see the comment above.
    }
    fclose(f);
}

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

// One account, with the password `root`, whose login shell is the configured
// one. Assembled at run time for exactly that one field.
static void passwd_file(void) {
    static const char hash[] =
        "root:$6$YI2UVUNzKgLmxLfg$jmzW2NRFInnlcZGLYmZnsH83BkzEaMWsMgaF6pKH."
        "8kb8ezuUjoVQJ8RQMyvORjhNMeEbPCymdOlUMZQO4Kh41";
    char buf[512];
    int n = snprintf(buf, sizeof(buf),
                     "root:%s:0:0:root:/root:%s\n"
                     "nobody:x:65534:65534:nobody:/nonexistent:/bin/false\n",
                     hash, cfg.shell);
    if (n < 0 || (size_t)n >= sizeof(buf)) {
        fprintf(stderr, "init: /etc/passwd: line too long\n");
        failures++;
        return;
    }
    write_file("/etc/passwd", buf, (size_t)n, 0644);
}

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
    // Where the network daemon and anything else that logs writes its state.
    mkdir("/var", 0755);
    mkdir("/var/log", 0755);
}

static void files(void) {
    write_file("/etc/motd", cfg.motd, strlen(cfg.motd), 0644);
    write_file("/etc/keymap.conf", cfg.keymap, strlen(cfg.keymap), 0644);
    // In setup mode the account is the installer's to write; a default
    // root/root line here would defeat the point of choosing one. The
    // default goes in place only if the installer ends without applying.
    if (!setup_mode)
        passwd_file();
    write_file("/etc/group", group, sizeof(group) - 1, 0644);
    write_file("/etc/os-release", os_release, sizeof(os_release) - 1, 0644);
    write_file("/usr/lib/os-release", os_release, sizeof(os_release) - 1, 0644);
}

// `/bin/sh` names the configured shell.
static void shells(void) {
    unlink("/bin/sh");
    if (symlink(cfg.shell, "/bin/sh") != 0) {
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

// The configured daemons, started once, before the prompt: services that
// programs find already running rather than ones the first program to ask has
// to race. A service that fails to exec is reported and skipped -- one daemon
// that will not start is not a machine that must not.
static void services(void) {
    for (unsigned i = 0; i < cfg.services; i++) {
        pid_t pid = fork();
        if (pid < 0) {
            fprintf(stderr, "init: fork for %s: %s\n", cfg.service[i], strerror(errno));
            failures++;
            continue;
        }
        if (pid > 0) {
            continue;
        }
        char* argv[] = {(char*)cfg.service[i], NULL};
        execve(cfg.service[i], argv, environ);
        fprintf(stderr, "init: %s: %s\n", cfg.service[i], strerror(errno));
        _exit(1);
    }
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

// The console pty is born with the driver's default window size, and the
// real geometry lives with the console device, which knows the framebuffer.
// Programs read the size from their terminal: curses centred its dialogs
// against a fraction of the screen when the pty said 24x80 and the display
// was 48x128. Copy the console's answer onto the pty before anything that
// asks runs, and fbterm's own resize later only confirms it.
static void size_console_pty(void) {
    int c = open("/dev/console", O_RDONLY);
    if (c < 0) {
        fprintf(stderr, "init: /dev/console: %s\n", strerror(errno));
        return;
    }
    struct winsize ws;
    if (ioctl(c, TIOCGWINSZ, &ws) == 0)
        ioctl(0, TIOCSWINSZ, &ws);
    else
        fprintf(stderr, "init: console winsize: %s\n", strerror(errno));
    close(c);
}

static void start_fbterm(void) {
    pid_t pid = fork();
    if (pid < 0) {
        fprintf(stderr, "init: fork for %s: %s\n", cfg.terminal, strerror(errno));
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
        // argv[0] is the program's own name, the way a login shell would have
        // spelled it; the fd-3 attachment is the convention the configured
        // terminal has to speak (see the shipped init.conf).
        const char* name = strrchr(cfg.terminal, '/');
        name = name ? name + 1 : cfg.terminal;
        char* argv[] = {(char*)name, (char*)"--attach-fd=3", NULL};
        execve(cfg.terminal, argv, environ);
        fprintf(stderr, "init: %s: %s\n", cfg.terminal, strerror(errno));
        _exit(1);
    }
    // The fb-holder record can work only if something names the terminal,
    // and only init knows the pid.
    if (raw_syscall6(SYS_SET_CONSOLE_TERMINAL, (long)pid, 0, 0, 0, 0, 0) != 0) {
        // Loud but not fatal: the emulator still runs and draws; what is
        // lost is the fb hand-off report's "is this the terminal" half.
        fprintf(stderr, "init: kernel refused to name %s as the console terminal\n",
                cfg.terminal);
    }
    fbterm_pid = pid;
    fbterm_dead = 0;
}

// The login prompt, supervised: the terminal emulator, and behind it the getty
// chain. The emulator dying restarts the emulator; a finished login chain
// starts a new prompt. That loop is the whole boot, once the configuration and
// the daemons are in place.
static void supervise(void) {
    signal(SIGWINCH, on_sigwinch);
    if (fbterm_pid == 0) {
        start_fbterm();
    }

    // Setup mode: the installer is the first program of the chain, spawned
    // exactly like the getty below -- same fds, same console pty -- so the
    // dialogs draw on fbterm just as the prompt does. When it is done, the
    // loop falls through to the getty chain for the rest of the boot.
    const char* first_program = setup_mode ? "/bin/installer" : NULL;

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
            if (first_program) {
                char* argv[] = {(char*)first_program, NULL};
                execve(first_program, argv, environ);
                fprintf(stderr, "init: %s: %s\n", first_program, strerror(errno));
                _exit(1);
            }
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
                if (first_program) {
                    // The installer had its turn. It left /etc/setup-done
                    // when it applied; without a marker the default account
                    // goes in place, so this boot still ends at a working
                    // prompt -- and the next one starts with the installer
                    // again, since setup is not done.
                    if (access("/etc/setup-done", F_OK) != 0) {
                        fprintf(stderr, "init: installer did not apply; "
                            "the default root account is in place\n");
                        passwd_file();
                    }
                    first_program = NULL;
                }
                // The getty chain ended: logout, a killed shell, EOF. A new
                // prompt is the whole answer, so the outer loop forks one.
                break;
            }
            // Any other child -- reaped, and that is all it earns.
        }
    }
}

int main(void) {
    // The configuration first: everything below writes or starts what it names.
    read_config(CONF_PATH);

    // The real screen size onto the console pty, before any program asks.
    size_console_pty();

    // The setup gate, before anything writes: the installer's marker on the
    // disk is what separates an unconfigured machine from a set-up one.
    setup_mode = (access("/etc/setup-done", F_OK) != 0);

    mkdirs();
    files();
    // Before anything that starts a program which runs another one.
    applets();
    shells();

    // The configured daemons, before the prompt.
    services();

    // The supervised session: the terminal emulator, the login prompt.
    supervise();

    return 1;
}
