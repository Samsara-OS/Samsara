/* SPDX-License-Identifier: GPL-3.0-or-later */
/* Copyright (C) 2026 Harsh Nikarsa */

/*
 * xinit -- start an X11 session from a terminal, and clean it up on the way out.
 *
 * Why this exists, and why the graphical session is not simply started by init:
 *
 * A session that the system starts for you and hands you a shell inside is
 * convenient to use and impossible to test. There is no point at which you can
 * ask what happened, because by the time you have a prompt the display server,
 * the window manager and the terminal have all been started or failed
 * independently, and the boot log is the only place any of it was said -- on a
 * console that mirrors, interleaves and truncates what is written to it.
 *
 * Starting the session from a login shell inverts that. The terminal is already
 * working, so it is the session that is under test rather than the terminal,
 * and every program in the session has something to say to a terminal that
 * reports it faithfully. When the display does not come up, the reason is on
 * the screen that asked for it.
 *
 * It is the small program of the same name, and it is small on purpose. It
 * starts the display server, waits for it to be answerable, starts a window
 * manager, runs one client, and takes the whole thing down again when that
 * client exits. It does not read configuration, retry, or fall back: a session
 * that cannot start is a session with a reason, and this program exists to give
 * the reason.
 *
 * The order is not incidental. The window manager has to exist before the
 * client, because a client whose window is mapped while a manager is already
 * watching the root is managed -- it is redirected a MapRequest, and it waits
 * for the manager to map it -- and the manager cannot start before the display
 * is there, because it exits with "Can't open display" and takes nothing with
 * it. Both of those are the ordinary order, and both are orders this program
 * enforces rather than assumes.
 *
 * Written in C against the same libc as everything else, for the reason
 * user/getty.c gives: the login path and the session path should share one
 * implementation of everything they share.
 */

#define _GNU_SOURCE

#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

/* Where the display server binds. A path and not `unix:0`: the X client
 * library here has no unix *transport*, so `unix:0` resolves to nothing and
 * fails as ENOENT -- the same answer as a server that is not running. */
static const char* const display = "/tmp/.X11-unix/X0";

/* The programs, in the order they have to start in. Written out rather than
 * configured: a session is three programs, and a configuration file for three
 * programs is a way to arrive at a different session each time without noticing
 * that anything changed. */
static const char* const server_path = "/usr/bin/Xfbdev";
static const char* const wm_path = "/usr/bin/twm";
static const char* const client_path = "/usr/bin/st";

/* Pids, so the session can be taken down in the reverse of the order it was
 * built up. The window manager first: it is the program that talks to the
 * server on the client's behalf, and killing it while a client is still up
 * leaves that client waiting on a request nobody will answer. */
static pid_t client_pid = -1;
static pid_t wm_pid = -1;
static pid_t server_pid = -1;

/* Ask the kernel for a tenth of a second, so every wait below is a loop of
 * these rather than one long sleep that cannot be given up on. */
static void nap(void) {
    struct timespec pause = {0, 100 * 1000 * 1000};
    nanosleep(&pause, NULL);
}

static void say(const char* what) {
    fprintf(stderr, "xinit: %s\n", what);
    fflush(stderr);
}

static void fail(const char* what) {
    fprintf(stderr, "xinit: %s: %s\n", what, strerror(errno));
    fflush(stderr);
}

/*
 * Start a program, and say whether it started.
 *
 * Forked rather than run with `system`, so the child can be a session leader
 * later and so a failure here is this program's failure rather than a shell's.
 * The child's stderr is left alone: the point of starting a session from a
 * terminal is that what the programs have to say arrives on the terminal that
 * asked for them.
 */
static pid_t spawn(char* const argv[]) {
    pid_t pid = fork();

    if (pid < 0) {
        fail("fork");
        return -1;
    }
    if (pid == 0) {
        execv(argv[0], argv);
        fprintf(stderr, "xinit: %s: %s\n", argv[0], strerror(errno));
        fflush(stderr);
        _exit(127);
    }
    return pid;
}

/*
 * Wait for the display to be answerable.
 *
 * By the socket, which is what a client will actually connect to, and not by
 * the server's pid: a server that has been exec'd has a pid but may not have
 * bound anything, and a client that starts against it fails in a way that
 * looks like a client bug.
 */
static int wait_for_display(int tenths) {
    int waited = 0;

    while (access(display, F_OK) != 0) {
        if (waited >= tenths) {
            fprintf(stderr, "xinit: no display socket at %s after %d ms\n",
                    display, waited);
            fflush(stderr);
            return 0;
        }
        nap();
        waited += 100;
    }
    return 1;
}

/* Is this program still running? */
static int alive(pid_t pid) {
    return pid > 0 && kill(pid, 0) == 0;
}

/*
 * Take the session down.
 *
 * In the reverse of the order it was built up, and each one waited for before
 * the next is signalled: a window manager that is still talking to the server
 * while the server goes away writes its complaint to a terminal this program is
 * about to stop reading, and the complaint outlives the session in the log.
 */
static void teardown(void) {
    int gone = 0;

    if (client_pid > 0) kill(client_pid, SIGTERM);
    if (wm_pid > 0) kill(wm_pid, SIGTERM);
    if (server_pid > 0) kill(server_pid, SIGTERM);

    /* Bounded: a program that ignores SIGTERM must not leave the terminal with
     * a session it cannot get out of. Five seconds is long enough for a client
     * that is exiting cleanly and short enough to be worth the wait. */
    while (gone < 50 && (alive(client_pid) || alive(wm_pid) ||
                         alive(server_pid))) {
        nap();
        gone++;
    }
    if (alive(client_pid)) kill(client_pid, SIGKILL);
    if (alive(wm_pid)) kill(wm_pid, SIGKILL);
    if (alive(server_pid)) kill(server_pid, SIGKILL);

    /* Reap, so none of them are left as zombies belonging to a shell that is
     * now sitting at a prompt. */
    while (waitpid(-1, NULL, WNOHANG) > 0)
        ;

    say("session ended");
}

int main(int argc, char** argv) {
    /* `--display` is accepted and ignored, because it is how this program is
     * most often invoked by something that does not know it does not have
     * anywhere else to point. Saying so is better than failing on it. */
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--display") && i + 1 < argc) {
            fprintf(stderr, "xinit: only %s is available here; using it\n",
                    display);
            fflush(stderr);
            i++;
        } else if (!strcmp(argv[i], "--help")) {
            fprintf(stderr,
                    "usage: xinit [--display :0] [-- command [args...]]\n"
                    "starts %s, %s and one client, and stops all three when the\n"
                    "client exits.\n",
                    server_path, client_path);
            fflush(stderr);
            return 0;
        } else if (!strcmp(argv[i], "--")) {
            /* The client, given explicitly. Everything after this is its
             * argv, so `xinit -- bash` runs a shell in the session and
             * `xinit -- st -f somefont` runs a terminal with that font. */
            argc -= i + 1;
            argv += i + 1;
            break;
        }
    }

    /* The directory the server binds into. It would create this itself, and
     * choose 0777, which on every configuration is a missing sticky bit and a
     * warning about it -- and without the bit any process may remove another
     * process's socket, and the server then refuses new connections. */
    mkdir(display, 01777);

    /* The window manager's configuration. Written here rather than left to the
     * window manager because the manager reads it at startup and has nothing
     * else to read: a manager with no configuration is a manager with every
     * default, including none at all. */
    {
        char* const wmargv[] = {(char*)wm_path, (char*)"-display",
                                 (char*)display, NULL};

        say("starting the display server");
        server_pid = spawn((char* const[]){(char*)server_path, (char*)":0",
                                           (char*)"-fb", (char*)"/dev/fb0",
                                           (char*)"-nolisten", (char*)"tcp",
                                           (char*)"-noreset",
                                           (char*)"-3button",
                                           (char*)"-mouse",
                                           (char*)"evdev,noemulatemiddle,device=/dev/input/event0",
                                           (char*)"-keybd",
                                           (char*)"evdev,noemulatemiddle,device=/dev/input/event1",
                                           NULL});
        if (server_pid < 0) return 1;

        if (!wait_for_display(1200)) {
            say("the display server did not bind; stopping it");
            teardown();
            return 1;
        }
        say("the display is up");

        say("starting the window manager");
        wm_pid = spawn(wmargv);
        if (wm_pid < 0) {
            teardown();
            return 1;
        }

        if (argc > 0) {
            client_pid = spawn(argv);
        } else {
            char* const default_client[] = {
                (char*)client_path, (char*)"-f",
                (char*)"monospace:pixelsize=16:antialias=true:hinting=true:autohint=false",
                NULL};
            client_pid = spawn(default_client);
        }
        if (client_pid < 0) {
            teardown();
            return 1;
        }

        /* The client is the session. This program waits for it and nothing
         * else, because a session is over when its window is closed -- not when
         * the window manager happens to notice, and not when this program next
         * gets scheduled. */
        say("session running; close the client window to end it");
        for (;;) {
            int status = 0;
            pid_t done = waitpid(client_pid, &status, 0);

            if (done == client_pid) {
                if (WIFEXITED(status))
                    fprintf(stderr, "xinit: client exited with %d\n",
                            WEXITSTATUS(status));
                else if (WIFSIGNALED(status))
                    fprintf(stderr, "xinit: client killed by signal %d\n",
                            WTERMSIG(status));
                fflush(stderr);
                break;
            }
            if (done < 0) {
                if (errno == EINTR) continue;
                fail("waitpid");
                break;
            }
            nap();
        }
    }

    teardown();
    return 0;
}