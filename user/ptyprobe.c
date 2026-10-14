// SPDX-License-Identifier: MIT
// Copyright (C) 2026 Harsh Nikarsa

// Runs a shell on a pseudo-terminal and reports what came back.
//
// Why this exists: a shell that runs correctly under `bash -c` and crashes on a
// terminal is a shell whose fault is in the terminal, not in the shell script.
// The difference between the two is a controlling terminal, a window size, a
// TERM that names one, and stdin being something a person would type at. None of
// that can be reproduced by running the same command again.
//
// So this builds the same terminal the terminal program builds -- the same
// `posix_openpt`/`grantpt`/`unlockpt`/`ptsname` sequence, `setsid()` before the
// slave becomes controlling, `TIOCSCTTY`, and `TIOCSWINSZ` on the slave -- and
// hands it to a shell.
//
// What it prints is the shell's own output, read back off the master, plus how
// the child ended. A child that dies on a signal is reported as a signal rather
// than an exit status, because that is the difference between "the shell said
// no" and "the shell never finished saying anything".
//
// It exists to be run by hand, from a shell on the machine, and from init during
// bring-up when the terminal program itself is what is being suspected.

// `ptyprobe st-256color /usr/bin/bash`   -- run bash on a pty, TERM as given.
// `PROBE_RESTORER=1 ptyprobe`           -- only test that a handler can return.
//
// The first form is what found the bug this program exists for. The second is
// the question underneath it, kept because it is the smaller one: if returning
// from a handler does not work, nothing the first form reports means anything.

#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <poll.h>
#include <sys/ioctl.h>
#include <sys/wait.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

// The script the shell is asked to run. Deliberately ordinary: a loop, a
// variable, a builtin, an expansion that only bash has. Anything that fails here
// fails on a terminal too, and anything that passes here and fails in a terminal
// is a difference this program did not reproduce.
static const char kScript[] =
    // Each question answers with letters, because the console this reports over
    // eats digits and a number that comes back wrong is worse than no number.
    // `MARK-x` means the answer was yes.
    "case $- in *i*) echo MARK-i ;; *) echo MARK-n ;; esac\n"
    "case $- in *m*) echo MARK-m ;; *) echo MARK-M ;; esac\n"
    "test -n \"$PS1\" && echo MARK-p || echo MARK-P\n"
    "test -t 0 && echo MARK-t || echo MARK-T\n"
    "echo MARK-d\n"
    "exit\n";

// Counts what a handler is asked to do. File-scope because a nested function is
// not C, and this is the whole of the test.
static int handler_ran;
static void count_handler(int sig) {
    (void) sig;
    handler_ran++;
}

int
main(int argc, char** argv) {
    const char* term = (argc > 1 && argv[1][0]) ? argv[1] : "st-256color";
    const char* shell = (argc > 2 && argv[2][0]) ? argv[2] : "/usr/bin/bash";
    int m, s, status = 0;
    const char* name;
    struct winsize ws;

    // Everything the shell said, kept whole as well as streamed: a verdict is
    // worth more than a transcript on a console that drops what it is sent.
    static char buf_all[65536];
    size_t got_all = 0;

    /*
     * First: does returning from a handler work at all?
     *
     * Everything else this program does involves a shell, and a shell has a
     * thousand ways to die. This is the smallest question with a yes/no answer:
     * install a handler with signal(3), raise the signal at this process, and
     * come back. If the handler returns, the return path through the kernel's
     * restorer works; if it does not, nothing else measured here means anything.
     */
    if (getenv("PROBE_RESTORER") != NULL) {
        if (signal(SIGWINCH, count_handler) == SIG_ERR) {
            printf("PROBE signal() failed: %s\n", strerror(errno));
            return 1;
        }
        raise(SIGWINCH);
        printf("PROBE returned from handler, ran %d time(s)\n", handler_ran);
        fflush(stdout);
        return handler_ran == 1 ? 0 : 1;
    }

    m = posix_openpt(O_RDWR | O_NOCTTY);
    if (m < 0) {
        printf("PROBE posix_openpt failed\n");
        return 1;
    }
    if (grantpt(m) < 0 || unlockpt(m) < 0 || !(name = ptsname(m))) {
        printf("PROBE grantpt/unlockpt/ptsname failed\n");
        close(m);
        return 1;
    }
    s = open(name, O_RDWR | O_NOCTTY);
    if (s < 0) {
        printf("PROBE open(%s) failed\n", name);
        close(m);
        return 1;
    }

    // The size, because a shell reads it through TIOCGWINSZ during start-up and
    // a terminal that reports zero columns is not the same as one that reports
    // none at all.

    /* What the terminal says about itself, before anything is started on it.
     *
     * A shell reads its prompt drawing code from this, and readline refuses to
     * proceed without it: it treats `VMIN == 0 && VTIME == 0` as a terminal
     * that is flushing its output and says so on stderr, which lands where the
     * prompt should be. So it is worth reporting, and worth reporting before a
     * shell is involved rather than after. */
    {
        struct termios t;
        if (tcgetattr(s, &t) < 0) {
            printf("PROBE tcgetattr: FAILED %s\n", strerror(errno));
        } else {
            printf("PROBE tcgetattr: OK VMIN=%d VTIME=%d ICANON=%d ECHO=%d "
                   "OPOST=%d ONLCR=%d ISIG=%d\n",
                   t.c_cc[VMIN], t.c_cc[VTIME],
                   (t.c_lflag & ICANON) ? 1 : 0, (t.c_lflag & ECHO) ? 1 : 0,
                   (t.c_oflag & OPOST) ? 1 : 0, (t.c_oflag & ONLCR) ? 1 : 0,
                   (t.c_lflag & ISIG) ? 1 : 0);
        }
        if (tcsetattr(s, TCSANOW, &t) < 0)
            printf("PROBE tcsetattr: FAILED %s\n", strerror(errno));
        else
            printf("PROBE tcsetattr: OK\n");
            /* FLUSHO and IEXTEN, by name rather than by value: the installed
             * <termios.h> on this system defines neither, which is why the
             * numbers are spelled out here. readline treats a set FLUSHO as
             * "the terminal is flushing its output" and says so on stderr, in
             * the place where the prompt belongs. The two are a factor of ten
             * apart in value and a factor of two in meaning, so they are
             * reported separately rather than as one bit. */
            printf("PROBE FLUSHO is %s and IEXTEN is %s\n",
                   (t.c_lflag & 0o10000) ? "SET" : "clear",
                   (t.c_lflag & 0o100000) ? "SET" : "clear");
        fflush(stdout);
    }

    pid_t pid = fork();
    if (pid < 0) {
        printf("PROBE fork failed\n");
        close(m);
        close(s);
        return 1;
    }
    if (pid == 0) {
        // setsid() before the slave is made controlling, or TIOCSCTTY fails
        // with ENXIO because the caller is already a process group leader.
        close(m);
        setsid();
        dup2(s, 0);
        dup2(s, 1);
        dup2(s, 2);
        if (s > 2)
            close(s);
        if (ioctl(0, TIOCSCTTY, NULL) < 0) {
            // Not fatal to the probe: the shell is what is being tested, and a
            // missing controlling terminal is a difference worth reporting
            // rather than one worth hiding.
            printf("PROBE TIOCSCTTY: %s\n", strerror(errno));
        }
        setenv("TERM", term, 1);
        setenv("PS1", "probe$ ", 1);
        setenv("HOME", "/root", 1);
        // Extra arguments after the shell are passed through, so a run can
        // add -x and watch which command it is executing when it dies.
        char* args[8];
        int n = 0;
        args[n++] = (char*) shell;
        args[n++] = (char*) "-i";
        for (int i = 3; i < argc && n < 7; i++)
            args[n++] = argv[i];
        args[n] = NULL;
        execve(shell, args, environ);
        printf("PROBE execve %s: %s\n", shell, strerror(errno));
        _exit(127);
    }

    close(s);

    /*
     * The window size, on the master, after the fork.
     *
     * A terminal emulator does it this way and it matters. st sizes the slave
     * when it opens the pty, and then resizes through the master every time the
     * window changes -- which is the only way a shell, which never holds the
     * master, can be told. So the size is set here the same way, on the same
     * descriptor, after the shell is already running on the other end.
     */
    memset(&ws, 0, sizeof ws);
    ws.ws_col = 80;
    ws.ws_row = 24;
    ws.ws_xpixel = 640;
    ws.ws_ypixel = 400;
    if (ioctl(m, TIOCSWINSZ, &ws) < 0)
        printf("PROBE TIOCSWINSZ on the master: FAILED %s\n", strerror(errno));
    else
        printf("PROBE TIOCSWINSZ on the master: OK\n");
    fflush(stdout);

    /*
     * Does the shell stay, and does it say anything before it is spoken to?
     *
     * `PROBE_IDLE=1` types nothing and just watches, which is what a terminal
     * program does: it starts a shell and the person looks at it. The other
     * modes of this program all type something first, so they cannot tell a
     * shell sitting at a prompt from one that started and went away -- and
     * "no prompt appears" is exactly the symptom that is not an error message.
     *
     * It reads while it waits. An earlier version of this returned before
     * reading anything, and reported that the shell had printed nothing --
     * which was true of the reading loop and false of the shell, and is worth
     * recording because it is the same shape of mistake as the one this program
     * was written to avoid.
     */
    if (getenv("PROBE_IDLE") != NULL) {
        struct timespec tick = {0, 100 * 1000 * 1000};
        int gone = 0;
        for (int i = 0; i < 30; i++) {
            struct pollfd pfd = {.fd = m, .events = POLLIN};
            if (poll(&pfd, 1, 0) > 0 && (pfd.revents & (POLLIN | POLLHUP))) {
                char chunk[4096];
                ssize_t n = read(m, chunk, sizeof chunk);
                if (n > 0) {
                    size_t room = sizeof buf_all - got_all - 1;
                    size_t keep = (size_t) n < room ? (size_t) n : room;
                    memcpy(buf_all + got_all, chunk, keep);
                    got_all += keep;
                    buf_all[got_all] = 0;
                }
            }
            nanosleep(&tick, NULL);
            if (waitpid(pid, &status, WNOHANG) == pid) {
                gone = 1;
                break;
            }
        }
        /* One line, because the console this reports over drops output and two
         * halves of one answer is not an answer. */
        printf("PROBE idle shell is %s and said [", gone ? "GONE" : "ALIVE");
        size_t shown = got_all < 100 ? got_all : 100;
        for (size_t i = 0; i < shown; i++) {
            unsigned char c = (unsigned char) buf_all[i];
            putchar((c >= 0x20 && c < 0x7f) ? (int) c : '.');
        }
        printf("]\n");

        /* If it complained about a missing sysdep, name the one.
         *
         * mlibc prints "Library function fails due to missing sysdep" with the
         * tag named in the middle of a template-heavy line, and the line is far
         * too long for a console that eats output. The tag is the only part of
         * it that says anything, so that part is picked out. */
        static const char kTag[] = "Tag = ";
        const char* at = memmem(buf_all, got_all, kTag, sizeof kTag - 1);
        if (at != NULL) {
            const char* from = at + sizeof kTag - 1;
            size_t left = (size_t) ((buf_all + got_all) - from);
            size_t take = left < 40 ? left : 40;
            printf("PROBE the shell complained about [");
            for (size_t i = 0; i < take; i++) {
                unsigned char c = (unsigned char) from[i];
                putchar((c >= 0x20 && c < 0x7f) ? (int) c : '.');
            }
            printf("]\n");
        }
        if (!gone) {
            kill(pid, SIGKILL);
            waitpid(pid, &status, 0);
        }
        fflush(stdout);
        return 0;
    }

    /*
     * Before any input.
     *
     * A terminal driver that is not yet reading discards what arrives, and a
     * shell that is still initialising is not yet reading. Typing at a shell
     * the instant it exists is not something a person does, and the result is
     * a shell that looks like it ignored everything.
     */
    struct timespec settle = {0, 400 * 1000 * 1000};
    nanosleep(&settle, NULL);

    // The script, typed at the shell rather than passed to it, because the
    // point is to watch a shell read from a terminal. One line at a time, with
    // a gap, so the shell has read the previous line before the next arrives.
    const char* p = kScript;
    size_t left = sizeof kScript - 1;
    while (left) {
        const char* nl = memchr(p, '\n', left);
        size_t chunk = nl ? (size_t)(nl - p) + 1 : left;
        ssize_t n = write(m, p, chunk);
        if (n <= 0)
            break;
        p += n;
        left -= (size_t) n;
        struct timespec gap = {0, 60 * 1000 * 1000};
        nanosleep(&gap, NULL);
    }

    // Everything it says, until it goes quiet for long enough that it is
    // finished. A shell blocked on a terminal with nothing left to say is not a
    // shell that hangs, and the difference is worth a deadline rather than a
    // guess.
    /*
     * A deadline, and not a read-until-empty.
     *
     * An interactive shell with job control forks, and its children hold the
     * slave open. So when the shell itself dies the master does not report end
     * of file -- there is still a writer -- and a probe that reads until EOF
     * waits for a shell that is never coming back. Which is precisely the case
     * worth reporting, so the idle timeout ends the reading and the exit status
     * is collected afterwards.
     */
    char buf[4096];
    int idle_ms = 0;
    for (;;) {
        struct pollfd pfd = {.fd = m, .events = POLLIN};
        int r = poll(&pfd, 1, 2000);
        if (r > 0 && (pfd.revents & (POLLIN | POLLHUP))) {
            ssize_t n = read(m, buf, sizeof buf);
            if (n > 0) {
                size_t room = sizeof buf_all - got_all - 1;
                size_t keep = (size_t) n < room ? (size_t) n : room;
                memcpy(buf_all + got_all, buf, keep);
                got_all += keep;
                buf_all[got_all] = 0;
                fwrite(buf, 1, (size_t) n, stdout);
                fflush(stdout);
                idle_ms = 0;
                continue;
            }
            if (n < 0 && errno == EINTR)
                continue;
            break;
        }
        idle_ms += 2000;
        if (idle_ms >= 4000)
            break;
    }
    close(m);

    // What came back, as a verdict rather than as text.
    //
    // The console this runs on mirrors its output and eats digits, so a
    // question whose answer is a number comes back wrong. What happened here is
    // a yes/no question -- did the shell run the line it was given -- and that
    // survives the trip.
    /* Which answers came back, as the letters themselves.
     *
     *   i interactive   m job control   p has a prompt   t stdin is a tty
     *   n/M/P/T the opposite of each
     *   d it got to the end of the script
     *
     * A question this shell cannot answer honestly is worth as much as one it
     * can, so the letters are reported whether they are the expected ones or
     * not. */
    static const struct {
        const char* tag;
        char yes;
        char no;
        const char* what;
    } kQuestions[] = {
        {"-i", 'i', 'n', "interactive"},
        {"*m", 'm', 'M', "job control"},
        {"PS1", 'p', 'P', "has a prompt"},
        {"-t", 't', 'T', "stdin is a terminal"},
        {"-d", 'd', 0, "reached the end"},
    };
    printf("PROBE answers:");
    for (size_t i = 0; i < sizeof kQuestions / sizeof *kQuestions; i++) {
        char yes[8], no[8];
        snprintf(yes, sizeof yes, "MARK-%c", kQuestions[i].yes);
        if (kQuestions[i].no) {
            snprintf(no, sizeof no, "MARK-%c", kQuestions[i].no);
        } else {
            no[0] = 0;
        }
        if (memmem(buf_all, got_all, yes, strlen(yes)) != NULL)
            printf(" %s", kQuestions[i].what);
        else if (no[0] && memmem(buf_all, got_all, no, strlen(no)) != NULL)
            printf(" not-%s", kQuestions[i].what);
    }
    printf("\n");
    fflush(stdout);

    if (waitpid(pid, &status, WNOHANG) == 0) {
        // Still running after the terminal went quiet: a shell waiting for
        // input that is not coming, which is a different answer from a shell
        // that died, and worth telling apart.
        kill(pid, SIGKILL);
        waitpid(pid, &status, 0);
        printf("PROBE child still running after the terminal went quiet\n");
    } else if (waitpid(pid, &status, 0) < 0) {
        printf("PROBE waitpid failed\n");
        return 1;
    }
    if (WIFSIGNALED(status))
        printf("PROBE child died on signal %d\n", WTERMSIG(status));
    else
        printf("PROBE child exit %d\n", WEXITSTATUS(status));
    return 0;
}