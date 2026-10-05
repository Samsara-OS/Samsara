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
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

// mlibc's own `environ`, which it points straight at the kernel's envp rather
// than copying it. It is what the two execve calls below hand on.
extern char** environ;

// The shipped fastfetch configuration, written to /etc/fastfetch/config.jsonc.
// Declared here and defined in fastfetch-config.c so this file stays readable.
extern const char ff_fastfetch_config[];
extern const unsigned long ff_fastfetch_config_len;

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
// all seven of them, because `getpwnam` parses by position and an entry missing
// any is not "root with a field unset", it is not an entry at all.
static const char passwd[] =
    "root:$6$YI2UVUNzKgLmxLfg$jmzW2NRFInnlcZGLYmZnsH83BkzEaMWsMgaF6pKH."
    "8kb8ezuUjoVQJ8RQMyvORjhNMeEbPCymdOlUMZQO4Kh41"
    ":0:0:root:/root:/bin/sh\n"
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

// `/bin/sh` is a link into the one busybox image.
//
// The kernel used to make this. It is here because the list of names is busybox's
// own and not the kernel's: this port's busybox is configured with
// `CONFIG_SH_IS_ASH`, so the shell's name in the applet table is `ash` and it is
// not reported by `--list` -- which is why no amount of asking the binary
// produces `sh`. Every system expects /bin/sh to exist, and a login shell named in
// the passwd database that is not there fails with ENOENT from inside `execve`.
//
// The symptom of getting it wrong is a login that authenticates and then goes
// nowhere, which reads as a broken login rather than a missing file.
static void shells(void) {
    if (access("/bin/sh", F_OK) != 0) {
        if (symlink("/bin/busybox", "/bin/sh") != 0 && errno != EEXIST) {
            fprintf(stderr, "init: /bin/sh: %s\n", strerror(errno));
            failures++;
        }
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

// The login prompt, by replacing this process with it.
//
// `execve` rather than a spawn-and-wait, so the terminal's descriptors -- the
// kernel started init with the console pty slave on 0, 1 and 2 -- are still the
// ones the getty finds. Inheriting them is the point: a getty on the wrong end of
// the pair writes its prompt where nobody is looking.
static void login(void) {
    char* argv[] = {(char*)"/bin/getty", NULL};
    execve("/bin/getty", argv, environ);
    fprintf(stderr, "init: /bin/getty: %s\n", strerror(errno));
}

int main(void) {
    mkdirs();
    files();
    shells();
    applets();
    login();

    // Only reached if execve failed, which the message above has already said.
    return 1;
}